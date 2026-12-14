//! Private per-agent activity. The timeline indexes selected spans of the captured stream:
//! expanding an entry never needs a second copy of the message or tool result.
use crate::app::{Fail, R, bad, conflict, not_found};
use crate::compression;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json, value::RawValue};
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

mod parse;
use parse::{View, classify, kind_name, row};

/// A native-only event's bounded type label, when the activity parser has no rule for it.
/// The caller records this label without copying the native event's payload.
pub(crate) fn unknown_native_shape(v: &Value) -> Option<String> {
    // These frequent rollout frames are deliberately omitted from the timeline.
    if matches!(
        v["type"].as_str(),
        Some("response_item" | "turn_context" | "session_meta")
    ) {
        return None;
    }
    (!classify(SIDE, v).known).then(|| {
        let kind = kind_name(v);
        if kind.is_empty() {
            "unrecognized".into()
        } else {
            kind
        }
    })
}

const FRAME: usize = 128 * 1024;
const PART: usize = 8 * 1024;
const SCHEMA: &str = "
CREATE TABLE frames(pos INTEGER PRIMARY KEY CHECK(pos>=0),size INTEGER NOT NULL CHECK(size BETWEEN 1 AND 131072),
 data BLOB NOT NULL CHECK(length(data) BETWEEN 1 AND 133120)) STRICT;
CREATE TABLE entries(id INTEGER PRIMARY KEY CHECK(id>0),revision INTEGER UNIQUE NOT NULL CHECK(revision>=id),
 turn INTEGER NOT NULL CHECK(turn>=0),key TEXT CHECK(length(CAST(key AS BLOB))<=312),at INTEGER NOT NULL CHECK(at>=0),
 updated INTEGER NOT NULL CHECK(updated>=0),kind TEXT NOT NULL CHECK(length(kind)<=16),phase TEXT NOT NULL CHECK(length(phase)<=16),
 title TEXT NOT NULL CHECK(length(CAST(title AS BLOB))<=244),background INTEGER NOT NULL CHECK(background IN (0,1)),
 occurrences INTEGER NOT NULL DEFAULT 1 CHECK(occurrences>0),UNIQUE(turn,key)) STRICT;
CREATE INDEX active_tasks ON entries(turn,background,phase);
CREATE TABLE payload(entry INTEGER NOT NULL REFERENCES entries(id),slot INTEGER NOT NULL CHECK(slot IN (0,1)),
 size INTEGER NOT NULL CHECK(size>=0),PRIMARY KEY(entry,slot)) WITHOUT ROWID,STRICT;
CREATE TABLE parts(entry INTEGER NOT NULL,slot INTEGER NOT NULL,offset INTEGER NOT NULL CHECK(offset>=0),
 pos INTEGER NOT NULL CHECK(pos>=0),size INTEGER NOT NULL CHECK(size BETWEEN 1 AND 8204),quoted INTEGER NOT NULL CHECK(quoted IN (0,1)),
 PRIMARY KEY(entry,slot,offset),FOREIGN KEY(entry,slot) REFERENCES payload(entry,slot) DEFERRABLE INITIALLY DEFERRED) WITHOUT ROWID,STRICT;
CREATE TABLE live(singleton INTEGER PRIMARY KEY CHECK(singleton=1), turn INTEGER NOT NULL CHECK(turn>=0),reply INTEGER NOT NULL CHECK(reply IN (0,1)),
 open INTEGER NOT NULL CHECK(open IN (0,1)),generation TEXT NOT NULL CHECK(length(generation)=32 AND generation NOT GLOB '*[^0-9a-f]*')) STRICT;
INSERT INTO live VALUES(1,0,0,0,lower(hex(randomblob(16))));";

fn ioerr(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}
fn fail(e: impl std::fmt::Display) -> Fail {
    Fail(500, format!("agent activity: {e}"))
}
fn read_db(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.execute_batch("PRAGMA trusted_schema=OFF;PRAGMA query_only=ON")?;
    Ok(db)
}
fn db_schema(db: &Connection) -> rusqlite::Result<Vec<(String, String, String)>> {
    db.prepare("SELECT type,name,sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY type,name")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect()
}
pub fn validate_snapshot(path: &Path) -> io::Result<()> {
    let db = read_db(path).map_err(ioerr)?;
    let expected = Connection::open_in_memory().map_err(ioerr)?;
    expected.execute_batch(SCHEMA).map_err(ioerr)?;
    if db_schema(&db).map_err(ioerr)? != db_schema(&expected).map_err(ioerr)? {
        return Err(ioerr("invalid activity database schema"));
    }
    // Reject oversized compressed cells using SQLite's length metadata before an integrity scan or blob read.
    let invalid_frame: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM frames
             WHERE size NOT BETWEEN 1 AND ?1 OR length(data) NOT BETWEEN 1 AND ?2)",
            [FRAME as i64, (FRAME + 2048) as i64],
            |row| row.get(0),
        )
        .map_err(ioerr)?;
    if invalid_frame {
        return Err(ioerr("invalid activity frame length"));
    }
    let integrity: String = db
        .query_row("PRAGMA quick_check(1)", [], |r| r.get(0))
        .map_err(ioerr)?;
    if integrity != "ok" {
        return Err(ioerr("invalid activity database contents"));
    }
    let invalid:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check) OR (SELECT count(*) FROM live)!=1",[],|r|r.get(0)).map_err(ioerr)?;
    if invalid {
        return Err(ioerr("invalid activity index references"));
    }
    let stream_size = visit_records(&db, |_, _, _| Ok(()))?;
    validate_payloads(&db, stream_size)
}

// The writer assigns each payload a contiguous sequence of disjoint source spans. Reading
// in physical order bounds validation to one extra decompression per referenced frame.
fn validate_payloads(db: &Connection, stream_size: i64) -> io::Result<()> {
    let missing: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM payload p WHERE size>?1 OR
             (size>0 AND NOT EXISTS(
                 SELECT 1 FROM parts WHERE entry=p.entry AND slot=p.slot AND offset=0)))",
            [stream_size],
            |row| row.get(0),
        )
        .map_err(ioerr)?;
    if missing {
        return Err(ioerr("missing activity detail parts"));
    }
    let mut stmt = db
        .prepare(
            "SELECT p.entry,p.slot,p.offset,p.pos,p.size,p.quoted,b.size FROM parts p
        JOIN payload b ON b.entry=p.entry AND b.slot=p.slot ORDER BY p.pos",
        )
        .map_err(ioerr)?;
    let mut parts = stmt.query([]).map_err(ioerr)?;
    let mut reader = FrameReader::new(db);
    let mut owner = None;
    let mut declared: i64 = 0;
    let mut decoded: i64 = 0;
    let mut source_end = 0;
    while let Some(r) = parts.next().map_err(ioerr)? {
        let key = (
            r.get::<_, i64>(0).map_err(ioerr)?,
            r.get::<_, i64>(1).map_err(ioerr)?,
        );
        let offset: i64 = r.get(2).map_err(ioerr)?;
        let pos: i64 = r.get(3).map_err(ioerr)?;
        let size: i64 = r.get(4).map_err(ioerr)?;
        if Some(key) != owner {
            if decoded != declared || pos < source_end {
                return Err(ioerr("overlapping or incomplete activity payload"));
            }
            owner = Some(key);
            decoded = 0;
            declared = r.get(6).map_err(ioerr)?;
        } else if pos != source_end {
            return Err(ioerr("discontinuous activity source span"));
        }
        source_end = pos
            .checked_add(size)
            .filter(|end| *end <= stream_size)
            .ok_or_else(|| ioerr("activity source span exceeds capture"))?;
        if offset != decoded {
            return Err(ioerr("discontinuous activity detail offsets"));
        }
        let source = reader.span(pos, size).map_err(|e| ioerr(e.1))?;
        let text = decode(&source, r.get(5).map_err(ioerr)?).map_err(|e| ioerr(e.1))?;
        decoded = decoded
            .checked_add(text.len() as i64)
            .filter(|n| *n <= declared)
            .ok_or_else(|| ioerr("activity detail exceeds declared length"))?;
    }
    if decoded != declared {
        return Err(ioerr("incomplete activity payload"));
    }
    Ok(())
}

#[derive(Default)]
pub struct Capture {
    writers: Mutex<HashMap<i64, Arc<Mutex<Writer>>>>,
}
pub fn path(home: &Path, id: i64) -> PathBuf {
    home.join("logs").join(format!("{id}.activity"))
}
impl Capture {
    fn writer(&self, home: &Path, id: i64) -> R<Arc<Mutex<Writer>>> {
        let mut writers = self.writers.lock().unwrap();
        if let Some(writer) = writers.get(&id) {
            return Ok(writer.clone());
        }
        let writer = Arc::new(Mutex::new(Writer::open(&path(home, id))?));
        writers.insert(id, writer.clone());
        Ok(writer)
    }
    pub fn write(
        &self,
        home: &Path,
        id: i64,
        source: u8,
        line: impl AsRef<[u8]>,
        at: i64,
    ) -> R<bool> {
        let writer = self.writer(home, id)?;
        let mut writer = writer.lock().unwrap();
        writer.add(source, line.as_ref(), at)
    }
    pub fn flush(&self, id: i64) -> R<()> {
        let writer = self.writers.lock().unwrap().get(&id).cloned();
        if let Some(writer) = writer {
            writer.lock().unwrap().flush()?;
        }
        Ok(())
    }
    pub fn finish(&self, id: i64) -> R<()> {
        let writer = self.writers.lock().unwrap().remove(&id);
        if let Some(writer) = writer {
            let mut writer = writer.lock().unwrap();
            retry_flush(|| writer.flush())?;
        }
        Ok(())
    }
}
fn retry_flush(mut flush: impl FnMut() -> R<()>) -> R<()> {
    for _ in 0..2 {
        match flush() {
            Ok(()) => return Ok(()),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    }
    flush()
}
pub const CLAUDE: u8 = b'C';
pub const CODEX: u8 = b'X';
pub const SIDE: u8 = b'N';
pub const INPUT: u8 = b'I';
pub const START: u8 = b'S';
pub const END: u8 = b'E';

struct Pending {
    at: i64,
    source: u8,
    line: Vec<u8>,
}
struct Writer {
    db: Connection,
    pending: Vec<Pending>,
    bytes: usize,
    last_output: Option<i64>,
}
impl Writer {
    fn open(path: &Path) -> R<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let created = match std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
        {
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
            Err(e) => return Err(fail(e)),
        };
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(std::time::Duration::from_secs(3))?;
        db.execute_batch("PRAGMA journal_mode=DELETE;PRAGMA synchronous=EXTRA;PRAGMA trusted_schema=OFF;PRAGMA foreign_keys=ON")?;
        if !db.table_exists(None, "frames")? {
            db.execute_batch("PRAGMA page_size=2048")?;
            let tx = db.unchecked_transaction()?;
            tx.execute_batch(SCHEMA)?;
            tx.commit()?;
        }
        if created {
            std::fs::File::open(path.parent().unwrap_or(Path::new(".")))
                .and_then(|parent| parent.sync_all())
                .map_err(fail)?;
        }
        Ok(Self {
            db,
            pending: vec![],
            bytes: 0,
            last_output: None,
        })
    }
    fn add(&mut self, source: u8, line: &[u8], at: i64) -> R<bool> {
        // Retry a failed commit before adding more output to an already full buffer.
        if self.bytes >= FRAME {
            self.flush()?
        }
        self.bytes += line.len() + 24;
        self.pending.push(Pending {
            at,
            source,
            line: line.to_owned(),
        });
        if self.bytes >= FRAME || matches!(source, START | END) {
            self.flush()?
        }
        let newest = matches!(source.to_ascii_uppercase(), CLAUDE | CODEX)
            && self.last_output.is_none_or(|prev| at > prev);
        if newest {
            self.last_output = Some(at)
        }
        Ok(newest)
    }
    fn flush(&mut self) -> R<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let tx = self.db.transaction()?;
        let mut pos = tx
            .query_row(
                "SELECT pos+size FROM frames ORDER BY pos DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0i64);
        let mut revision =
            tx.query_row("SELECT coalesce(max(revision),0) FROM entries", [], |r| {
                r.get(0)
            })?;
        let mut turn: i64 = tx.query_row("SELECT turn FROM live", [], |r| r.get(0))?;
        let mut raw = Vec::with_capacity(self.bytes.min(FRAME));
        for record in &self.pending {
            let prefix = format!("{} {} ", record.at, record.source as char);
            append_bytes(&tx, &mut raw, &mut pos, prefix.as_bytes())?;
            let origin = pos + raw.len() as i64;
            append_bytes(&tx, &mut raw, &mut pos, &record.line)?;
            append_bytes(&tx, &mut raw, &mut pos, b"\n")?;
            let line = std::str::from_utf8(&record.line).unwrap_or("");
            let mut view = match record.source.to_ascii_uppercase() {
                START | END => {
                    let is_start = record.source == START;
                    if is_start {
                        turn = line.parse().map_err(fail)?
                    }
                    tx.execute(
                        "UPDATE live SET turn=?1,open=?2,reply=0",
                        [turn, i64::from(is_start)],
                    )?;
                    let title = if is_start {
                        format!("Turn {turn} started")
                    } else {
                        format!("Turn {turn} {line}")
                    };
                    View {
                        rows: vec![row(
                            "turn",
                            if is_start { "started" } else { "ended" },
                            title,
                        )],
                        ..View::default()
                    }
                }
                _ => match serde_json::from_str(line) {
                    Ok(v) => classify(record.source.to_ascii_uppercase(), &v),
                    Err(_) => View {
                        rows: vec![row("unknown", "info", "Unrecognized non-JSON output")],
                        ..View::default()
                    },
                },
            };
            if let Some(reply) = view.reply {
                tx.execute("UPDATE live SET reply=?1", [reply])?;
            }
            let mut fields = Vec::new();
            for r in &mut view.rows {
                if r.kind == "unknown" {
                    r.key = Some(format!("unknown:{}", r.title));
                }

                let previous = if r.key.is_some() {
                    tx.query_row(
                        "SELECT id,phase FROM entries WHERE turn=? AND key=?",
                        params![turn, r.key],
                        |q| Ok((q.get::<_, i64>(0)?, q.get::<_, String>(1)?)),
                    )
                    .optional()?
                } else {
                    None
                };
                // Claude also emits block_stop for non-thinking blocks, and reuses indices per message.
                if r.kind == "thinking"
                    && r.preserve_title
                    && previous.as_ref().is_none_or(|p| p.1 != "started")
                {
                    continue;
                }
                if r.kind == "thinking"
                    && r.phase == "started"
                    && let Some((previous_id, _)) = &previous
                {
                    tx.execute("UPDATE entries SET key=NULL WHERE id=?", [previous_id])?;
                }
                if previous.as_ref().is_some_and(|p| {
                    r.preserve_title
                        && matches!(p.1.as_str(), "completed" | "failed")
                        && r.phase == "progress"
                }) {
                    continue;
                }
                revision += 1_i64;
                tx.execute("INSERT INTO entries(id,revision,turn,key,at,updated,kind,phase,title,background)
                    VALUES(?1,?1,?2,?3,?4,?4,?5,?6,?7,?8)
                    ON CONFLICT(turn,key) DO UPDATE SET revision=excluded.revision,updated=excluded.updated,
                    phase=excluded.phase,title=CASE WHEN ?9 THEN entries.title ELSE excluded.title END,
                    background=max(entries.background,excluded.background),
                    occurrences=entries.occurrences+CASE WHEN excluded.kind='unknown' THEN 1 ELSE 0 END",
                    params![revision,turn,r.key,record.at,r.kind,r.phase,r.title,r.background,r.preserve_title])?;
                let id = if let Some(k) = &r.key {
                    tx.query_row(
                        "SELECT id FROM entries WHERE turn=? AND key=?",
                        params![turn, k],
                        |r| r.get(0),
                    )?
                } else {
                    revision
                };
                for (slot, pointer) in r.pointers.iter().enumerate() {
                    if let Some(raw) = pointer
                        .as_ref()
                        .and_then(|p| raw_pointer(line, p, &mut fields))
                    {
                        write_payload(
                            &tx,
                            id,
                            slot as i32,
                            raw,
                            origin + (raw.as_ptr() as usize - record.line.as_ptr() as usize) as i64,
                        )?;
                    }
                }
            }
            if let Some(keys) = view.tasks {
                // An authoritative list can retire a task even without individual notifications.
                let active=tx.prepare("SELECT id,key FROM entries WHERE turn=? AND background=1 AND phase IN ('started','progress')")?
                    .query_map([turn],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?)))?.collect::<Result<Vec<_>,_>>()?;
                for (id, key) in active {
                    if !keys.contains(&key) {
                        revision += 1;
                        tx.execute(
                            "UPDATE entries SET phase='ended',updated=?,revision=? WHERE id=?",
                            params![record.at, revision, id],
                        )?;
                    }
                }
            }
        }
        insert_frames(&tx, &raw, &mut pos)?;
        tx.commit()?;
        self.pending.clear();
        self.bytes = 0;
        Ok(())
    }
}
// Retain at most one incomplete frame, even for a single multi-megabyte tool result.
fn append_bytes(db: &Connection, buffer: &mut Vec<u8>, pos: &mut i64, mut bytes: &[u8]) -> R<()> {
    if !buffer.is_empty() {
        let take = bytes.len().min(FRAME - buffer.len());
        buffer.extend_from_slice(&bytes[..take]);
        if buffer.len() < FRAME {
            return Ok(());
        }
        insert_frames(db, buffer, pos)?;
        buffer.clear();
        bytes = &bytes[take..];
    }
    let full = bytes.len() / FRAME * FRAME;
    insert_frames(db, &bytes[..full], pos)?;
    buffer.extend_from_slice(&bytes[full..]);
    Ok(())
}
fn insert_frames(db: &Connection, bytes: &[u8], pos: &mut i64) -> R<()> {
    for frame in bytes.chunks(FRAME) {
        let data = compression::compress(frame, 1).map_err(fail)?;
        db.execute(
            "INSERT INTO frames VALUES(?,?,?)",
            params![*pos, frame.len() as i64, data],
        )?;
        *pos += frame.len() as i64;
    }
    Ok(())
}
enum Fields<'a> {
    Object(HashMap<String, &'a RawValue>),
    Array(Vec<&'a RawValue>),
}

// Consecutive details share parent objects and arrays. Keep only the path to the last
// field so indexing many sibling blocks scans their containing array once.
fn raw_pointer<'a>(
    mut value: &'a str,
    pointer: &str,
    parents: &mut Vec<(&'a str, Fields<'a>)>,
) -> Option<&'a str> {
    for (depth, segment) in pointer.strip_prefix('/')?.split('/').enumerate() {
        if parents
            .get(depth)
            .is_none_or(|(previous, _)| !std::ptr::eq(*previous, value))
        {
            parents.truncate(depth);
            let fields = if value.trim_start().starts_with('[') {
                Fields::Array(serde_json::from_str(value).ok()?)
            } else {
                Fields::Object(serde_json::from_str(value).ok()?)
            };
            parents.push((value, fields));
        }
        value = match &parents[depth].1 {
            Fields::Array(entries) => entries.get(segment.parse::<usize>().ok()?)?,
            Fields::Object(entries) => entries.get(segment)?,
        }
        .get();
    }
    (value != "null").then_some(value)
}
// Split at JSON token boundaries. Each part can be independently unescaped, including UTF-16 surrogate pairs.
fn split_part(s: &str, quoted: bool) -> usize {
    if s.len() <= PART {
        return s.len();
    }
    let mut i = 0;
    while i < PART && i < s.len() {
        if quoted && s.as_bytes()[i] == b'\\' {
            i += if s.as_bytes().get(i + 1) == Some(&b'u') {
                if s.get(i + 2..i + 4).is_some_and(|x| {
                    matches!(x.to_ascii_lowercase().as_str(), "d8" | "d9" | "da" | "db")
                }) {
                    12
                } else {
                    6
                }
            } else {
                2
            }
        } else {
            i += s[i..].chars().next().unwrap().len_utf8()
        }
    }
    i
}
fn decode(s: &str, quoted: bool) -> R<String> {
    if quoted {
        serde_json::from_str(&format!("\"{s}\"")).map_err(fail)
    } else {
        Ok(s.to_owned())
    }
}
fn write_payload(db: &Connection, id: i64, slot: i32, raw: &str, mut pos: i64) -> R<()> {
    let quoted = raw.starts_with('"');
    let mut text = if quoted {
        pos += 1;
        &raw[1..raw.len() - 1]
    } else {
        raw
    };
    db.execute(
        "DELETE FROM parts WHERE entry=? AND slot=?",
        params![id, slot],
    )?;
    let mut offset = 0i64;
    while !text.is_empty() {
        let size = split_part(text, quoted);
        let decoded = decode(&text[..size], quoted)?.len();
        db.execute(
            "INSERT INTO parts VALUES(?,?,?,?,?,?)",
            params![id, slot, offset, pos, size as i64, quoted],
        )?;
        pos += size as i64;
        offset += decoded as i64;
        text = &text[size..]
    }
    db.execute("INSERT INTO payload VALUES(?,?,?) ON CONFLICT(entry,slot) DO UPDATE SET size=excluded.size",params![id,slot,offset])?;
    Ok(())
}
fn load_frame(raw_size: i64, compressed: &[u8]) -> R<Vec<u8>> {
    if !(1..=FRAME as i64).contains(&raw_size) {
        return Err(fail("invalid activity frame size"));
    }
    compression::decompress(compressed, raw_size as usize).map_err(fail)
}
struct FrameReader<'a> {
    db: &'a Connection,
    start: i64,
    bytes: Vec<u8>,
}
impl<'a> FrameReader<'a> {
    fn new(db: &'a Connection) -> Self {
        Self {
            db,
            start: 0,
            bytes: Vec::new(),
        }
    }
    fn span(&mut self, mut pos: i64, len: i64) -> R<String> {
        if pos < 0 || !(1..=PART as i64 + 12).contains(&len) {
            return Err(fail("invalid activity detail span"));
        }
        let end = pos
            .checked_add(len)
            .ok_or_else(|| fail("invalid activity cursor"))?;
        let mut bytes = Vec::with_capacity(len as usize);
        while pos < end {
            if !(self.start..self.start.saturating_add(self.bytes.len() as i64)).contains(&pos) {
                let mut stmt = self.db.prepare_cached(
                    "SELECT pos,size,CASE WHEN size BETWEEN 1 AND ?2
                     AND length(data) BETWEEN 1 AND ?3 THEN data END
                     FROM frames WHERE pos<=?1 ORDER BY pos DESC LIMIT 1",
                )?;
                let mut rows = stmt.query([pos, FRAME as i64, (FRAME + 2048) as i64])?;
                let frame = rows.next()?.ok_or_else(|| fail("missing activity frame"))?;
                self.start = frame.get(0)?;
                if self.start < 0 {
                    return Err(fail("invalid activity frame position"));
                }
                self.bytes = load_frame(frame.get(1)?, frame.get_ref(2)?.as_blob().map_err(fail)?)?;
            }
            let offset = (pos - self.start) as usize;
            let source = self
                .bytes
                .get(offset..)
                .filter(|b| !b.is_empty())
                .ok_or_else(|| fail("missing activity frame"))?;
            let take = source.len().min((end - pos) as usize);
            bytes.extend_from_slice(&source[..take]);
            pos += take as i64;
        }
        String::from_utf8(bytes).map_err(fail)
    }
}

fn empty_summary() -> Value {
    json!({"reply_finished":false,"latest":null,"background_tasks":[],"background_task_count":0})
}
fn check_generation(tx: &Connection, expected: Option<&str>) -> R<String> {
    let generation: String = tx.query_row("SELECT generation FROM live", [], |r| r.get(0))?;
    if expected.is_some_and(|s| s != generation) {
        return Err(conflict("activity was replaced; reload the latest page"));
    }
    Ok(generation)
}
pub fn page(
    path: &Path,
    before: Option<i64>,
    after: Option<i64>,
    limit: usize,
    budget: usize,
    working: bool,
    generation: Option<&str>,
) -> R<Value> {
    if before.is_some() && after.is_some()
        || before.is_some_and(|n| n <= 0)
        || after.is_some_and(|n| n < 0)
    {
        return Err(bad(
            "use a positive before entry ID or a nonnegative after revision",
        ));
    }
    if !path.try_exists().map_err(fail)? {
        if generation.is_some() || before.is_some() || after.is_some_and(|n| n != 0) {
            return Err(conflict("activity was cleared; reload the latest page"));
        }
        return Ok(
            json!({"items":[],"generation":null,"has_more":false,"next_before":null,"next_after":0,"latest_revision":0,"summary":empty_summary()}),
        );
    }
    let mut db = read_db(path)?;
    let tx = db.transaction()?;
    let generation = check_generation(&tx, generation)?;
    let latest: i64 = tx.query_row("SELECT coalesce(max(revision),0) FROM entries", [], |r| {
        r.get(0)
    })?;
    if after.is_some_and(|n| n > latest) {
        return Err(conflict("activity was cleared; reload the latest page"));
    }
    let mut summary = empty_summary();
    if working {
        let (turn, reply, open): (i64, bool, bool) =
            tx.query_row("SELECT turn,reply,open FROM live", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
        if open {
            summary["reply_finished"] = json!(reply);
            let count:i64=tx.query_row("SELECT count(*) FROM entries WHERE turn=? AND background=1 AND phase IN ('started','progress')",[turn],|r|r.get(0))?;
            summary["background_task_count"] = json!(count);
            if budget >= 2048 {
                let mut stmt=tx.prepare("SELECT key,title FROM entries WHERE turn=? AND background=1 AND phase IN ('started','progress') ORDER BY id DESC LIMIT 3")?;
                summary["background_tasks"]=json!(stmt.query_map([turn],|r|{
                    let k:String=r.get(0)?; Ok(json!({"id":k.strip_prefix("task:").unwrap_or(&k),"title":r.get::<_,String>(1)?}))
                })?.collect::<Result<Vec<_>,_>>()?);
            }
        }
    }
    if budget >= 1536 {
        summary["latest"]=tx.query_row("SELECT id,title,kind,phase,updated FROM entries ORDER BY revision DESC LIMIT 1",[],|r|{
            Ok(json!({"id":r.get::<_,i64>(0)?,"title":r.get::<_,String>(1)?,"kind":r.get::<_,String>(2)?,"phase":r.get::<_,String>(3)?,"updated_at":r.get::<_,i64>(4)?}))
        }).optional()?.unwrap_or(Value::Null);
        if summary.to_string().len() > budget / 2 {
            summary["background_tasks"] = json!([]);
        }
        if summary.to_string().len() > budget / 2 {
            summary["latest"] = Value::Null;
        }
    }
    let mut body = json!({"items":[],"has_more":false,"next_before":null,"next_after":latest,"latest_revision":latest,"summary":summary,"generation":generation});
    let mut used = body.to_string().len() + 32;
    let (condition, cursor) = match after {
        Some(n) => ("revision>? ORDER BY revision ASC", n),
        None => ("id<? ORDER BY id DESC", before.unwrap_or(i64::MAX)),
    };
    let sql=format!("SELECT id,revision,at,updated,kind,phase,CASE WHEN occurrences>1 THEN title || ' (' || occurrences || ' events)' ELSE title END,EXISTS(SELECT 1 FROM payload WHERE entry=e.id AND size>0),turn
      FROM entries e WHERE {condition} LIMIT ?");
    let mut stmt = tx.prepare(&sql)?;
    let mut q = stmt.query(params![cursor, limit as i64 + 1])?;
    let mut items = vec![];
    let mut more = false;
    while let Some(r) = q.next()? {
        if items.len() == limit {
            more = true;
            break;
        }
        let mut entry = json!({"turn":r.get::<_,i64>(8)?,"id":r.get::<_,i64>(0)?,"revision":r.get::<_,i64>(1)?,"at":r.get::<_,i64>(2)?,"updated_at":r.get::<_,i64>(3)?,"kind":r.get::<_,String>(4)?,"phase":r.get::<_,String>(5)?,"title":r.get::<_,String>(6)?,"has_detail":r.get::<_,bool>(7)?});
        if items.is_empty() {
            while used + entry.to_string().len() + 1 > budget {
                let title = entry["title"].as_str().unwrap();
                if title.is_empty() {
                    return Err(bad("max_bytes too small for activity entry metadata"));
                }
                entry["title"] = json!(&title[..title.floor_char_boundary(title.len() / 2)]);
            }
        }
        let n = entry.to_string().len() + 1;
        if used + n > budget {
            more = true;
            break;
        }
        used += n;
        items.push(entry);
    }
    if after.is_none() {
        items.reverse()
    }
    if after.is_some() {
        body["next_after"] = items
            .last()
            .map(|i| i["revision"].clone())
            .unwrap_or(json!(latest));
    }
    body["next_before"] = items.iter().filter_map(|i| i["id"].as_i64()).min().into();
    body["items"] = Value::Array(items);
    body["has_more"] = json!(more);
    Ok(body)
}

#[cfg(test)]
pub fn detail(
    path: &Path,
    id: i64,
    offset: i64,
    revision: Option<i64>,
    budget: usize,
    generation: Option<&str>,
) -> R<Value> {
    detail_for(path, id, offset, revision, budget, generation, true)
}
pub fn detail_for(
    path: &Path,
    id: i64,
    offset: i64,
    revision: Option<i64>,
    budget: usize,
    generation: Option<&str>,
    owner: bool,
) -> R<Value> {
    if offset < 0 || offset > 0 && revision.is_none() {
        return Err(bad(
            "a continuation requires a nonnegative offset and an entry revision",
        ));
    }
    if !path.try_exists().map_err(fail)? {
        return Err(not_found("activity entry does not exist"));
    }
    let mut db = read_db(path)?;
    let tx = db.transaction()?;
    let generation = check_generation(&tx, generation)?;
    let (current, private): (i64, bool) = tx
        .query_row(
            "SELECT revision,kind='input' FROM entries WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| not_found("activity entry does not exist"))?;
    if private && !owner {
        return Err(crate::app::Fail(
            403,
            "only the owner can read captured inputs".into(),
        ));
    }
    if revision.is_some_and(|v| v != current) {
        return Err(conflict("activity entry changed; reopen details"));
    }
    let slots = tx
        .prepare("SELECT slot,size FROM payload WHERE entry=? AND size>0 ORDER BY slot")?
        .query_map([id], |r| Ok((r.get::<_, i32>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    let total = slots
        .iter()
        .try_fold((slots.len() as i64 - 1).max(0), |sum, s| {
            sum.checked_add(s.1)
        })
        .ok_or_else(|| fail("invalid activity detail size"))?;
    if offset > total {
        return Err(bad("offset exceeds activity detail size"));
    }
    // Reserve for metadata. A byte may expand up to six times when JSON-escaped.
    let cap = (budget.saturating_sub(160)) / 6;
    let mut bytes = String::new();
    let mut base = 0i64;
    let mut reader = FrameReader::new(&tx);
    for (index, (slot, size)) in slots.into_iter().enumerate() {
        if index > 0 {
            if offset <= base && bytes.len() < cap {
                bytes.push('\n')
            }
            base += 1
        }
        let from = (offset - base).max(0);
        if from < size && bytes.len() < cap {
            let mut stmt=tx.prepare("SELECT offset,pos,size,quoted FROM parts WHERE entry=?1 AND slot=?2 AND offset>=(
                SELECT max(offset) FROM parts WHERE entry=?1 AND slot=?2 AND offset<=?3) ORDER BY offset")?;
            let mut q = stmt.query(params![id, slot, from])?;
            let mut expected = from;
            let mut first = true;
            let mut capped = false;
            while let Some(r) = q.next()? {
                let part_start: i64 = r.get(0)?;
                let part = decode(&reader.span(r.get(1)?, r.get(2)?)?, r.get(3)?)?;
                let end = part_start
                    .checked_add(part.len() as i64)
                    .filter(|n| *n <= size)
                    .ok_or_else(|| fail("activity detail exceeds declared length"))?;
                if (first && !(part_start <= from && from < end))
                    || (!first && part_start != expected)
                {
                    return Err(fail("discontinuous activity detail offsets"));
                }
                let low = if first {
                    (from - part_start) as usize
                } else {
                    0
                };
                first = false;
                expected = end;
                if !part.is_char_boundary(low) {
                    return Err(bad("offset must be a UTF-8 byte boundary"));
                }
                let rem = &part[low..];
                let cut = rem.floor_char_boundary(rem.len().min(cap - bytes.len()));
                bytes.push_str(&rem[..cut]);
                if cut < rem.len() || bytes.len() == cap {
                    capped = true;
                    break;
                }
            }
            if !capped && expected != size {
                return Err(fail("incomplete activity detail"));
            }
        }
        base += size;
        // Stop at the first partial slot rather than skipping into the next.
        if offset + (bytes.len() as i64) < base {
            break;
        }
    }
    let next = offset + bytes.len() as i64;
    if next == offset && next < total {
        return Err(fail("activity detail cursor did not advance"));
    }
    Ok(
        json!({"text":bytes,"next_offset":next,"has_more":next<total,"revision":current,"generation":generation}),
    )
}
fn visit_frames(
    db: &Connection,
    mut visit: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<i64> {
    let mut pos = 0_i64;
    let mut stmt = db
        .prepare("SELECT pos,size,CASE WHEN length(data)<=? THEN data END FROM frames ORDER BY pos")
        .map_err(ioerr)?;
    let mut q = stmt.query([(FRAME + 2048) as i64]).map_err(ioerr)?;
    while let Some(r) = q.next().map_err(ioerr)? {
        if r.get::<_, i64>(0).map_err(ioerr)? != pos {
            return Err(ioerr("unexpected activity frame position"));
        }
        let bytes = load_frame(
            r.get(1).map_err(ioerr)?,
            r.get_ref(2).map_err(ioerr)?.as_blob().map_err(ioerr)?,
        )
        .map_err(|e| ioerr(e.1))?;
        pos = pos
            .checked_add(bytes.len() as i64)
            .ok_or_else(|| ioerr("activity stream size exceeds supported range"))?;
        visit(&bytes)?;
    }
    Ok(pos)
}
/// Visit fragments so even a very large captured tool result can be exported one frame at a time.
fn visit_records(
    db: &Connection,
    mut visit: impl FnMut(u8, &[u8], bool) -> io::Result<()>,
) -> io::Result<i64> {
    let mut header = Vec::with_capacity(24);
    let mut source = None;
    let size = visit_frames(db, |bytes| {
        for segment in bytes.split_inclusive(|b| *b == b'\n') {
            let complete = segment.ends_with(b"\n");
            let mut rest = if complete {
                &segment[..segment.len() - 1]
            } else {
                segment
            };
            while source.is_none() && !rest.is_empty() {
                let (b, next) = rest.split_first().unwrap();
                header.push(*b);
                rest = next;
                if header.len() > 24 {
                    return Err(ioerr("invalid captured event header"));
                }
                if header.ends_with(b" ") && header.len() >= 4 && header[header.len() - 3] == b' ' {
                    let tag = header[header.len() - 2];
                    if !matches!(
                        tag.to_ascii_uppercase(),
                        CLAUDE | CODEX | START | END | SIDE | INPUT
                    ) || !header[..header.len() - 3].iter().all(u8::is_ascii_digit)
                    {
                        return Err(ioerr("invalid captured event header"));
                    }
                    source = Some(tag);
                    header.clear();
                }
            }
            if let Some(tag) = source {
                visit(tag, rest, complete)?
            } else if complete {
                return Err(ioerr("incomplete captured event header"));
            }
            if complete {
                source = None
            }
        }
        Ok(())
    })?;
    if source.is_some() || !header.is_empty() {
        return Err(ioerr("incomplete captured event"));
    }
    Ok(size)
}
pub fn export_stdout(path: &Path, out: &mut impl io::Write) -> io::Result<()> {
    let db = read_db(path).map_err(ioerr)?;
    visit_records(&db, |source, fragment, complete| {
        if matches!(source.to_ascii_uppercase(), CLAUDE | CODEX) {
            out.write_all(fragment)?;
            if complete && source.is_ascii_uppercase() {
                out.write_all(b"\n")?
            }
        }
        Ok(())
    })?;
    Ok(())
}
pub fn coverage(path: &Path) -> io::Result<Value> {
    coverage_with_limit(path, 32 * 1024 * 1024)
}
fn coverage_with_limit(path: &Path, limit: usize) -> io::Result<Value> {
    let mut counts = BTreeMap::<String, [usize; 3]>::new();
    let mut partial = Vec::new();
    let mut oversized = false;
    let db = read_db(path).map_err(ioerr)?;
    visit_records(&db, |source, fragment, complete| {
        let source = source.to_ascii_uppercase();
        if !matches!(source, CLAUDE | CODEX | SIDE) {
            return Ok(());
        }
        oversized |= partial.len().saturating_add(fragment.len()) > limit;
        if !oversized {
            partial.extend_from_slice(fragment)
        }
        if !complete {
            return Ok(());
        }
        let (kind, class) = if oversized {
            ("oversized-record".into(), 2)
        } else {
            match serde_json::from_slice(&partial) {
                Ok(v) => {
                    let view = classify(source, &v);
                    (
                        kind_name(&v),
                        if !view.known {
                            2
                        } else if view.rows.is_empty() {
                            1
                        } else {
                            0
                        },
                    )
                }
                Err(_) => ("non-json".to_owned(), 2),
            }
        };
        partial.clear();
        oversized = false;
        counts
            .entry(format!(
                "{}/{kind}",
                if source == CLAUDE { "claude" } else { "codex" }
            ))
            .or_default()[class] += 1;
        Ok(())
    })?;
    Ok(json!(counts.into_iter().map(|(event,[displayed,omitted,unknown])|json!({"event":event,"displayed":displayed,"omitted":omitted,"unknown":unknown})).collect::<Vec<_>>()))
}

#[cfg(test)]
mod tests;
