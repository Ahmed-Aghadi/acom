//! Native transcript bytes are kept separately from readable agent activity.
use crate::app::{self, Fail, R, bad};
use crate::archive::Stage;
use ring::digest::{Context, SHA256, digest};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg(all(test, target_os = "linux"))]
mod io_bench;
mod versioned;
pub use versioned::{
    RevisionNotice, cleanup_revisions, compare_window, list_changes, list_revisions,
};

const CHUNK: usize = 512 * 1024;
const MAX_FILES: usize = 16_384;
const MAX_SESSION: u64 = 32 * 1024 * 1024 * 1024;
const CAPTURE_ATTEMPTS: usize = 3;
const CHANGE_RETRY_DELAY: Duration = Duration::from_millis(50);
const CHANGE_RETRY_BUDGET: Duration = Duration::from_millis(750);
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions(id INTEGER PRIMARY KEY, session TEXT NOT NULL UNIQUE,
 provider TEXT NOT NULL, project TEXT NOT NULL, version TEXT, transcript TEXT NOT NULL,
 captured INTEGER NOT NULL, complete INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS files(session INTEGER NOT NULL REFERENCES sessions(id), path TEXT NOT NULL,
 size INTEGER NOT NULL, dev INTEGER NOT NULL, ino INTEGER NOT NULL, modified INTEGER NOT NULL,
 nanos INTEGER NOT NULL, changed INTEGER NOT NULL, changed_nanos INTEGER NOT NULL, signature BLOB NOT NULL, PRIMARY KEY(session,path)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS chunks(session INTEGER NOT NULL, path TEXT NOT NULL, seq INTEGER NOT NULL,
 size INTEGER NOT NULL, hash BLOB NOT NULL, data BLOB NOT NULL, PRIMARY KEY(session,path,seq),
 FOREIGN KEY(session,path) REFERENCES files(session,path) ON DELETE CASCADE) WITHOUT ROWID;";

fn invalid(text: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text.to_string())
}

fn provider_home(provider: &str) -> Option<PathBuf> {
    let (key, default) = match provider {
        "claude" => ("CLAUDE_CONFIG_DIR", ".claude"),
        "codex" => ("CODEX_HOME", ".codex"),
        _ => return None,
    };
    std::env::var_os(key)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(default)))
}

fn safe_session(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

fn valid_relative(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && path.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part.len() <= 255
                && !part.chars().any(char::is_control)
        })
}

fn valid_main(provider: &str, session: &str, path: &str) -> bool {
    if !safe_session(session) || !valid_relative(path) {
        return false;
    }
    let parts: Vec<_> = path.split('/').collect();
    match (provider, parts.as_slice()) {
        ("claude", ["projects", _, name]) => crate::harness::native_filename(name, session, false),
        ("codex", ["sessions", dirs @ .., name]) => {
            dirs.len() <= 3
                && dirs.iter().all(|d| d.bytes().all(|c| c.is_ascii_digit()))
                && crate::harness::native_filename(name, session, true)
        }
        _ => false,
    }
}

fn allowed_file(provider: &str, session: &str, main: &str, path: &str) -> bool {
    if !valid_relative(path) || !valid_main(provider, session, main) {
        return false;
    }
    if path == main {
        return true;
    }
    provider == "claude"
        && Path::new(path)
            .strip_prefix(Path::new(main).with_extension(""))
            .is_ok_and(|child| !child.as_os_str().is_empty())
}

// Walk through pinned directory descriptors; a renamed/symlinked provider child
// cannot redirect capture to a different tree between enumeration and opening.
fn below(root: &File, relative: &Path, directory: bool) -> io::Result<File> {
    let mut current = root.try_clone()?;
    let mut parts = relative.components().peekable();
    while let Some(component) = parts.next() {
        let Component::Normal(name) = component else {
            return Err(invalid("path must contain only normal components"));
        };
        let need_dir = parts.peek().is_some() || directory;
        current = OpenOptions::new()
            .read(true)
            .custom_flags(
                libc::O_NOFOLLOW | libc::O_NONBLOCK | if need_dir { libc::O_DIRECTORY } else { 0 },
            )
            .open(
                Path::new("/proc/self/fd")
                    .join(current.as_raw_fd().to_string())
                    .join(name),
            )?;
    }
    let m = current.metadata()?;
    if !(if directory { m.is_dir() } else { m.is_file() }) {
        return Err(invalid("expected a regular session file"));
    }
    Ok(current)
}

fn artifact_files(
    root: &File,
    dir: &Path,
    out: &mut Vec<String>,
    entries: &mut usize,
) -> io::Result<()> {
    let pinned = match below(root, dir, true) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if dir.components().count() > 32 {
        return Err(invalid("session artifact path is too deep"));
    }
    for e in fs::read_dir(format!("/proc/self/fd/{}", pinned.as_raw_fd()))? {
        let entry = e?;
        *entries += 1;
        if *entries > MAX_FILES {
            return Err(invalid("session artifact count exceeds capture limit"));
        }
        let kind = entry.file_type()?;
        if kind.is_symlink() || (!kind.is_file() && !kind.is_dir()) {
            continue;
        }
        let child = dir.join(entry.file_name());
        let name = child
            .to_str()
            .filter(|s| valid_relative(s))
            .ok_or_else(|| invalid("invalid session artifact name"))?;
        if kind.is_dir() {
            artifact_files(root, &child, out, entries)?;
        } else {
            out.push(name.into())
        }
    }
    Ok(())
}

fn path(home: &Path, agent: i64) -> PathBuf {
    home.join("native").join(format!("{agent}.db"))
}

fn open_db(path: &Path, flags: OpenFlags) -> io::Result<Connection> {
    let db = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NOFOLLOW)
        .map_err(invalid)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON")
        .map_err(invalid)?;
    Ok(db)
}

fn db_at(path: &Path, writable: bool) -> io::Result<Connection> {
    let new_file = writable && !path.exists();
    let flags = if writable {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let db = open_db(path, flags)?;
    if writable {
        db.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=EXTRA")
            .map_err(invalid)?;
        if !db.table_exists(None, "sessions").map_err(invalid)? {
            db.execute_batch("PRAGMA page_size=2048").map_err(invalid)?;
        }
        // Returning freed pages at commit also bounds the on-disk and exported
        // backup when a provider truncates a transcript or removes sidecars.
        db.execute_batch("PRAGMA auto_vacuum=FULL")
            .map_err(invalid)?;
        db.execute_batch(SCHEMA).map_err(invalid)?;
        db.execute_batch(versioned::SCHEMA).map_err(invalid)?;
        if new_file {
            File::open(path.parent().unwrap_or(Path::new(".")))?.sync_all()?;
        }
    }
    Ok(db)
}

fn version(file: &mut File, provider: &str) -> Option<String> {
    let mut data = Vec::new();
    file.take(128 * 1024).read_to_end(&mut data).ok()?;
    data.split(|b| *b == b'\n').take(150).find_map(|s| {
        let v: Value = serde_json::from_slice(s).ok()?;
        let version = if provider == "codex" && v["type"] == "session_meta" {
            v["payload"]["cli_version"].as_str()
        } else {
            v["version"].as_str()
        }?;
        (version.len() <= 64
            && version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b)))
        .then(|| version.to_string())
    })
}

struct Source<'a> {
    root: File,
    provider: &'a str,
    session: &'a str,
    main: &'a str,
    project: &'a str,
}

type Stamp = (u64, i64, i64, i64, i64, i64, i64);

fn stamp(meta: &fs::Metadata) -> Stamp {
    (
        meta.len(),
        meta.dev() as i64,
        meta.ino() as i64,
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
    )
}

fn source_files(source: &Source<'_>) -> io::Result<std::collections::BTreeMap<String, Stamp>> {
    let mut names = vec![source.main.to_owned()];
    if source.provider == "claude" {
        let mut entries = 1;
        artifact_files(
            &source.root,
            &Path::new(source.main).with_extension(""),
            &mut names,
            &mut entries,
        )?;
    }
    let mut files = std::collections::BTreeMap::new();
    let mut size = 0u64;
    for name in names {
        let metadata = below(&source.root, Path::new(&name), false)?.metadata()?;
        size = size
            .checked_add(metadata.len())
            .filter(|n| *n <= MAX_SESSION)
            .ok_or_else(|| invalid("native session exceeds capture limit"))?;
        files.insert(name, stamp(&metadata));
    }
    Ok(files)
}

fn sql<T>(r: rusqlite::Result<T>) -> io::Result<T> {
    r.map_err(invalid)
}

fn capture_file(
    tx: &Connection,
    sid: i64,
    source: &Source<'_>,
    name: &str,
    expected: Stamp,
    content_changed: bool,
) -> io::Result<bool> {
    let mut f = below(&source.root, Path::new(name), false)
        .map_err(|e| changed_if_missing(e, "open", expected.0))?;
    let m = f.metadata()?;
    let size = m.len();
    if size > MAX_SESSION {
        return Err(invalid("native session file exceeds capture limit"));
    }
    if name == source.main && size == 0 {
        return Err(invalid("native transcript is empty"));
    }
    let prior = sql(tx
        .query_row(
            "SELECT size,dev,ino,modified,nanos,changed,changed_nanos FROM files WHERE session=? AND path=?",
            params![sid, name],
            |r| {
                Ok((
                    r.get::<_, u64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            },
        )
        .optional())?;
    let before = stamp(&m);
    if before != expected {
        return Err(session_changed_stamp("open-stamp", expected, before));
    }
    // A same-size rewrite can share the previous filesystem timestamps.
    // Never discard a byte difference already observed by the comparison.
    if !content_changed && prior == Some(before) {
        return Ok(false);
    }
    sql(tx.execute(
        "INSERT OR IGNORE INTO files VALUES(?,?,0,0,0,0,0,0,0,X'')",
        params![sid, name],
    ))?;

    let mut buf = vec![0; CHUNK];
    let mut pos = 0;
    let mut signature = Context::new(&SHA256);
    let mut previous_hash =
        sql(tx.prepare("SELECT hash FROM chunks WHERE session=? AND path=? AND seq=?"))?;
    while pos < size {
        let len = (size - pos).min(CHUNK as u64) as usize;
        f.read_exact(&mut buf[..len])
            .map_err(|e| changed_if_short(e, &f, "read", before.0))?;
        let hash = digest(&SHA256, &buf[..len]);
        signature.update(hash.as_ref());
        let seq = pos / CHUNK as u64;
        let prior = sql(previous_hash
            .query_row(params![sid, name, seq], |r| r.get::<_, Vec<u8>>(0))
            .optional())?;
        if prior.as_deref() != Some(hash.as_ref()) {
            versioned::archive_displaced(tx, sid, name, seq)?;
            let z = crate::compression::compress(&buf[..len], 3)?;
            if crate::compression::decompress(&z, len)? != buf[..len] {
                return Err(invalid("native backup compression verification failed"));
            }
            sql(tx.execute(
                "INSERT OR REPLACE INTO chunks VALUES(?,?,?,?,?,?)",
                params![sid, name, seq, len, hash.as_ref(), z],
            ))?;
        }
        pos += len as u64;
    }
    let after = stamp(&f.metadata()?);
    if after != before {
        return Err(session_changed_stamp("read-stamp", before, after));
    }
    versioned::archive_trailing(tx, sid, name, size.div_ceil(CHUNK as u64))?;
    sql(tx.execute(
        "DELETE FROM chunks WHERE session=? AND path=? AND seq>=?",
        params![sid, name, size.div_ceil(CHUNK as u64)],
    ))?;
    sql(tx.execute("UPDATE files SET size=?,dev=?,ino=?,modified=?,nanos=?,changed=?,changed_nanos=?,signature=? WHERE session=? AND path=?",
        params![size,before.1,before.2,before.3,before.4,before.5,before.6,signature.finish().as_ref(),sid,name]))?;
    Ok(true)
}

fn capture(
    store: &Path,
    source: &Source<'_>,
    finished: bool,
) -> io::Result<Option<RevisionNotice>> {
    if !valid_main(source.provider, source.session, source.main) {
        return Err(invalid("unrecognized native transcript location"));
    }
    let mut main = below(&source.root, Path::new(source.main), false)?;
    let files = source_files(source).map_err(|e| changed_if_missing(e, "list", 0))?;
    let mut db = db_at(store, true)?;
    let tx = sql(db.transaction())?;
    let prior = sql(tx
        .query_row(
            "SELECT id,complete,version,transcript,captured FROM sessions WHERE session=?",
            [source.session],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, bool>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            },
        )
        .optional())?;
    if prior
        .as_ref()
        .is_some_and(|(_, _, _, p, _)| p != source.main)
    {
        return Err(invalid("native session path changed unexpectedly"));
    }
    let known = prior
        .as_ref()
        .and_then(|r| r.2.clone())
        .or_else(|| version(&mut main, source.provider));
    sql(tx.execute("INSERT OR IGNORE INTO sessions(session,provider,project,version,transcript,captured,complete) VALUES(?,?,?,?,?,0,0)",params![source.session,source.provider,source.project,known,source.main]))?;
    let id = prior
        .as_ref()
        .map_or_else(|| tx.last_insert_rowid(), |r| r.0);
    let was_complete = prior.as_ref().is_some_and(|r| r.1);
    let plan = versioned::prepare(&tx, id, source, &files, prior.as_ref().map(|r| (r.4, r.1)))?;
    let mut changed = false;
    for (name, expected) in &files {
        changed |= capture_file(&tx, id, source, name, *expected, plan.content_changed(name))?;
    }
    // A disappeared sidecar may have been replaced by a directory of the
    // same name. Publish one coherent file set, including removals.
    let mut previous = sql(tx.prepare("SELECT path FROM files WHERE session=?"))?;
    let mut removed = Vec::new();
    for path in sql(previous.query_map([id], |r| r.get::<_, String>(0)))? {
        let path = sql(path)?;
        if !files.contains_key(&path) {
            removed.push(path);
        }
    }
    drop(previous);
    for path in removed {
        versioned::archive_all(&tx, id, &path)?;
        sql(tx.execute(
            "DELETE FROM files WHERE session=? AND path=?",
            params![id, path],
        ))?;
        changed = true;
    }
    let updated = changed || !was_complete && finished;
    let captured_at = app::now();
    if updated {
        if source_files(source).map_err(|e| changed_if_missing(e, "recheck", 0))? != files {
            return Err(session_changed_at("recheck", None, None));
        }
        sql(tx.execute(
            "UPDATE sessions SET captured=?,complete=?,version=? WHERE id=?",
            params![captured_at, finished, known, id],
        ))?;
    }
    let notice = versioned::finalize(&tx, id, plan, finished, updated, captured_at)?;
    sql(tx.commit())?;
    Ok(notice)
}

#[derive(Debug)]
struct SessionChanged {
    stage: &'static str,
    expected: Option<u64>,
    observed: Option<u64>,
    identity_changed: bool,
}

impl std::fmt::Display for SessionChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "native session changed during capture (stage={}",
            self.stage
        )?;
        if let Some(n) = self.expected {
            write!(f, ", expected_bytes={n}")?;
        }
        if let Some(n) = self.observed {
            write!(f, ", observed_bytes={n}")?;
        }
        f.write_str(")")
    }
}

impl std::error::Error for SessionChanged {}

#[cfg(test)]
fn session_changed() -> io::Error {
    session_changed_at("metadata", None, None)
}

fn session_changed_at(
    stage: &'static str,
    expected: Option<u64>,
    observed: Option<u64>,
) -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        SessionChanged {
            stage,
            expected,
            observed,
            identity_changed: false,
        },
    )
}

fn session_changed_stamp(stage: &'static str, expected: Stamp, observed: Stamp) -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        SessionChanged {
            stage,
            expected: Some(expected.0),
            observed: Some(observed.0),
            identity_changed: expected.1 != observed.1 || expected.2 != observed.2,
        },
    )
}

pub(crate) fn change_evidence(error: &io::Error) -> Option<Value> {
    let changed = error.get_ref()?.downcast_ref::<SessionChanged>()?;
    Some(
        json!({"stage":changed.stage,"expected_bytes":changed.expected,
        "observed_bytes":changed.observed,"identity_changed":changed.identity_changed}),
    )
}

fn changed_if_missing(error: io::Error, stage: &'static str, expected: u64) -> io::Error {
    if error.kind() == io::ErrorKind::NotFound {
        session_changed_at(stage, (expected > 0).then_some(expected), None)
    } else {
        error
    }
}

fn changed_if_short(
    error: io::Error,
    file: &File,
    stage: &'static str,
    expected: u64,
) -> io::Error {
    if error.kind() == io::ErrorKind::UnexpectedEof
        && let Ok(meta) = file.metadata()
        && meta.len() != expected
    {
        return session_changed_at(stage, Some(expected), Some(meta.len()));
    }
    error
}

fn retry_changed_capture<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let started = Instant::now();
    for _ in 1..CAPTURE_ATTEMPTS {
        let error = match attempt() {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        if !error.get_ref().is_some_and(|e| e.is::<SessionChanged>())
            || started.elapsed() + CHANGE_RETRY_DELAY >= CHANGE_RETRY_BUDGET
        {
            return Err(error);
        }
        std::thread::sleep(CHANGE_RETRY_DELAY);
        if started.elapsed() >= CHANGE_RETRY_BUDGET {
            return Err(error);
        }
    }
    attempt()
}

pub fn capture_session(
    home: &Path,
    agent: i64,
    provider: &str,
    session: &str,
    project: &str,
    source: Option<&Path>,
    finished: bool,
) -> io::Result<Option<RevisionNotice>> {
    if !safe_session(session) {
        return Err(invalid("invalid provider session identity"));
    }
    let Some(root) = provider_home(provider) else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "provider home unavailable for native backup",
        ));
    };
    let Some(path_on_disk) = source
        .map(Path::to_owned)
        .or_else(|| crate::harness::history_file(provider, session))
    else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "confirmed native transcript unavailable",
        ));
    };
    let main = path_on_disk
        .strip_prefix(&root)
        .ok()
        .and_then(Path::to_str)
        .ok_or_else(|| invalid("transcript outside provider home"))?;
    let source = Source {
        root: File::open(&root)?,
        provider,
        session,
        main,
        project,
    };
    app::private_directory(&home.join("native"))?;
    retry_changed_capture(|| capture(&path(home, agent), &source, finished))
}

fn read_db(store: &Path) -> io::Result<Option<Connection>> {
    if !store.try_exists()? {
        return Ok(None);
    }
    db_at(store, false).map(Some)
}

pub fn list(home: &Path, agent: i64, after: i64, limit: usize, max_bytes: usize) -> R<Value> {
    if after < 0 || !(1..=100).contains(&limit) {
        return Err(bad("after must be nonnegative and limit must be 1–100"));
    }
    crate::paging::validate_budget(max_bytes as i64)?;
    let mut items = Vec::new();
    let mut has_more = false;
    let mut bytes = 128;
    if let Some(mut reader) = read_db(&path(home, agent)).map_err(crate::archive::io)? {
        let db = reader.transaction()?;
        let history = db.table_exists(None, "revisions")?;
        let revision_sql = if history {
            "(SELECT coalesce(max(id),0) FROM revisions WHERE session=s.id)"
        } else {
            "0"
        };
        let retained_sql = if history {
            "(SELECT coalesce(sum(length(h.data)),0) FROM history_blobs h
              WHERE EXISTS (SELECT 1 FROM revision_chunks c JOIN revisions r ON r.id=c.revision
                WHERE r.session=s.id AND c.hash=h.hash AND c.size=h.size))"
        } else {
            "0"
        };
        let mut stmt=db.prepare(&format!("SELECT s.id,s.session,s.provider,s.version,s.project,s.transcript,s.captured,s.complete,
            {revision_sql},{retained_sql},
            count(f.path),coalesce(sum(f.size),0) FROM sessions s LEFT JOIN files f ON f.session=s.id
            WHERE s.id>? GROUP BY s.id ORDER BY s.id LIMIT ?"))?;
        let rows=stmt.query_map(params![after,limit+1],|r|Ok(json!({
            "id":r.get::<_,i64>(0)?,"session":r.get::<_,String>(1)?,"provider":r.get::<_,String>(2)?,
            "provider_version":r.get::<_,Option<String>>(3)?,"project_path":r.get::<_,String>(4)?,
            "transcript":r.get::<_,String>(5)?,"captured_at":r.get::<_,i64>(6)?,
            "status":if r.get::<_,bool>(7)?{"captured"}else{"in_progress"},
            "latest_revision":r.get::<_,i64>(8)?,
            "retained_history_payload_bytes":r.get::<_,u64>(9)?,
            "files":r.get::<_,usize>(10)?,"bytes":r.get::<_,u64>(11)?
        })))?;
        for r in rows {
            let r = r?;
            let size = serde_json::to_vec(&r)
                .map_err(|e| Fail(500, e.to_string()))?
                .len()
                + 1;
            if size + bytes > max_bytes || items.len() == limit {
                if items.is_empty() {
                    return Err(bad("increase max_bytes to fit native session metadata"));
                }
                has_more = true;
                break;
            }
            bytes += size;
            items.push(r);
        }
    }
    let next = has_more.then(|| items.last().unwrap()["id"].clone());
    Ok(json!({"items":items,"has_more":has_more,"next_after":next}))
}

fn stream_file(
    db: &Connection,
    sid: i64,
    path: &str,
    size: u64,
    signature: &[u8],
    out: &mut impl Write,
) -> io::Result<()> {
    // Ask SQLite for the length before projecting the value. A corrupted
    // database can contain a much larger blob than any writer produces.
    let mut stmt=sql(db.prepare("SELECT seq,size,CASE WHEN typeof(hash)='blob' AND length(hash)=32 THEN hash END,length(data),
        CASE WHEN typeof(data)='blob' AND length(data) BETWEEN 1 AND ?3 THEN data END
        FROM chunks WHERE session=?1 AND path=?2 ORDER BY seq"))?;
    let mut rows = sql(stmt.query(params![sid, path, CHUNK * 2]))?;
    let mut n = 0u64;
    let mut sig = Context::new(&SHA256);
    while let Some(row) = sql(rows.next())? {
        let seq: u64 = sql(row.get(0))?;
        let count: usize = sql(row.get(1))?;
        let compressed_size: usize = sql(row.get(3))?;
        if n >= size
            || seq != n / CHUNK as u64
            || count != (size - n).min(CHUNK as u64) as usize
            || !(1..=CHUNK * 2).contains(&compressed_size)
        {
            return Err(invalid("native backup has invalid chunk bounds"));
        }
        let payload = crate::compression::decompress(
            sql(row.get_ref(4))?.as_blob().map_err(invalid)?,
            count,
        )?;
        let hash = digest(&SHA256, &payload);
        if payload.len() != count
            || hash.as_ref() != sql(row.get_ref(2))?.as_blob().map_err(invalid)?
        {
            return Err(invalid("native backup chunk failed verification"));
        }
        sig.update(hash.as_ref());
        out.write_all(&payload)?;
        n += count as u64;
    }
    if n != size || sig.finish().as_ref() != signature {
        return Err(invalid("native backup file failed verification"));
    }
    Ok(())
}

struct Manifest {
    id: i64,
    session: String,
    provider: String,
    main: String,
}
fn manifest(row: &rusqlite::Row<'_>) -> rusqlite::Result<Manifest> {
    Ok(Manifest {
        id: row.get(0)?,
        session: row.get(1)?,
        provider: row.get(2)?,
        main: row.get(3)?,
    })
}

fn materialize(db: &Connection, m: &Manifest, root: Option<&Path>) -> io::Result<(usize, u64)> {
    if !valid_main(&m.provider, &m.session, &m.main) {
        return Err(invalid("invalid native transcript manifest"));
    }
    let mut stmt =
        sql(db.prepare("SELECT path,size,signature FROM files WHERE session=? ORDER BY path"))?;
    let mut rows = sql(stmt.query([m.id]))?;
    let (mut count, mut bytes, mut main) = (0, 0u64, false);
    let mut paths = std::collections::HashSet::<PathBuf>::new();
    while let Some(row) = sql(rows.next())? {
        let path: String = sql(row.get(0))?;
        let size: u64 = sql(row.get(1))?;
        let signature: Vec<u8> = sql(row.get(2))?;
        count += 1;
        bytes = bytes
            .checked_add(size)
            .filter(|x| *x <= MAX_SESSION)
            .ok_or_else(|| invalid("native session exceeds recovery limit"))?;
        if count > MAX_FILES || !allowed_file(&m.provider, &m.session, &m.main, &path) {
            return Err(invalid("invalid file in native session"));
        }
        let name = Path::new(&path);
        if name.ancestors().skip(1).any(|p| paths.contains(p)) {
            return Err(invalid(
                "a native backup path is both a file and a directory",
            ));
        }
        paths.insert(name.to_owned());
        main |= path == m.main && size > 0;
        if let Some(root) = root {
            let path_out = root.join(&path);
            app::private_directory(path_out.parent().unwrap())?;
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path_out)?;
            stream_file(db, m.id, &path, size, &signature, &mut out)?;
            out.sync_all()?;
        } else {
            stream_file(db, m.id, &path, size, &signature, &mut io::sink())?;
        }
    }
    if !main {
        return Err(invalid("native backup lacks its main transcript"));
    }
    Ok((count, bytes))
}

pub fn validate_snapshot(path: &Path) -> io::Result<()> {
    let db = db_at(path, false)?;
    let expected = sql(Connection::open_in_memory())?;
    sql(expected.execute_batch(SCHEMA))?;
    let has_history = sql(db.table_exists(None, "revisions"))?;
    if has_history {
        sql(expected.execute_batch(versioned::SCHEMA))?;
    }
    fn schema(c: &Connection) -> io::Result<Vec<(String, String)>> {
        let mut stmt=sql(c.prepare("SELECT name,coalesce(sql,'') FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*' ORDER BY name LIMIT 16"))?;
        sql(sql(stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))))?.collect())
    }
    if schema(&db)? != schema(&expected)? {
        return Err(invalid("unexpected native backup schema"));
    }
    let invalid_metadata: bool=sql(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE id<=0
            OR typeof(session)!='text' OR length(CAST(session AS BLOB)) NOT BETWEEN 1 AND 128
            OR provider NOT IN ('claude','codex')
            OR typeof(project)!='text' OR length(CAST(project AS BLOB))>4096
            OR (version IS NOT NULL AND (typeof(version)!='text' OR length(CAST(version AS BLOB))>64))
            OR typeof(transcript)!='text' OR length(CAST(transcript AS BLOB))>4096
            OR typeof(captured)!='integer' OR captured<0 OR complete NOT IN (0,1))
         OR EXISTS(SELECT 1 FROM files WHERE typeof(path)!='text' OR length(CAST(path AS BLOB))>4096 OR typeof(size)!='integer' OR size<0 OR size>?1 OR typeof(signature)!='blob' OR length(signature)!=32)
         OR EXISTS(SELECT 1 FROM files GROUP BY session HAVING count(*)>?4 OR sum(size)>?1)
         OR EXISTS(SELECT 1 FROM chunks WHERE typeof(seq)!='integer' OR seq<0 OR typeof(size)!='integer' OR size NOT BETWEEN 1 AND ?2 OR typeof(data)!='blob' OR length(data) NOT BETWEEN 1 AND ?3 OR typeof(hash)!='blob' OR length(hash)!=32)",
        params![MAX_SESSION,CHUNK,CHUNK*2,MAX_FILES],|r|r.get(0)))?;
    if invalid_metadata {
        return Err(invalid("invalid native backup metadata"));
    }
    if sql(db.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0)))? != "ok"
        || sql(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
            [],
            |r| r.get::<_, bool>(0),
        ))?
    {
        return Err(invalid("native backup failed integrity check"));
    }
    let mut stmt = sql(db.prepare("SELECT id,session,provider,transcript,complete FROM sessions"))?;
    let sessions = sql(stmt.query_map([], manifest))?;
    for m in sessions {
        materialize(&db, &sql(m)?, None)?;
    }
    if has_history {
        versioned::validate_history(&db)?;
    }
    Ok(())
}

fn sync_tree(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_tree(&entry.path())?;
        }
    }
    File::open(dir)?.sync_all()
}

#[cfg(test)]
pub fn recover(home: &Path, agent: i64, session: &str, destination: &Path) -> R<Value> {
    recover_revision(home, agent, session, 0, destination)
}

pub fn recover_revision(
    home: &Path,
    agent: i64,
    session: &str,
    revision: i64,
    destination: &Path,
) -> R<Value> {
    if !safe_session(session) || !destination.is_absolute() {
        return Err(bad(
            "specify a session ID and a new absolute destination directory",
        ));
    }
    let basename = destination
        .file_name()
        .ok_or_else(|| bad("recovery destination needs a directory name"))?;
    let dir = destination
        .parent()
        .ok_or_else(|| bad("invalid destination parent"))?;
    let pinned = below(
        &File::open("/").map_err(crate::archive::io)?,
        dir.strip_prefix("/")
            .map_err(|_| bad("expected an absolute parent"))?,
        true,
    )
    .map_err(|e| {
        bad(format!(
            "recovery parent must be an existing directory without symlink components: {e}"
        ))
    })?;
    let handle = PathBuf::from(format!("/proc/self/fd/{}", pinned.as_raw_fd()));
    let parent = fs::read_link(&handle).map_err(crate::archive::io)?;
    let target = parent.join(basename);
    for protected in [
        provider_home("claude"),
        provider_home("codex"),
        Some(app::acom_home()),
        Some(home.to_owned()),
    ]
    .into_iter()
    .flatten()
    {
        let absolute = std::path::absolute(protected).map_err(crate::archive::io)?;
        let canonical = fs::canonicalize(&absolute).unwrap_or(absolute);
        if target.starts_with(&canonical) || canonical.starts_with(&target) {
            return Err(bad(
                "recover to a new directory outside provider and acom homes",
            ));
        }
    }
    if fs::symlink_metadata(handle.join(basename)).is_ok() {
        return Err(bad("recovery destination already exists"));
    }
    let mut db = read_db(&path(home, agent))
        .map_err(crate::archive::io)?
        .ok_or_else(|| app::not_found("agent has no captured native session"))?;
    let tx = db.transaction()?;
    let m = tx
        .query_row(
            "SELECT id,session,provider,transcript,complete FROM sessions WHERE session=?",
            [session],
            manifest,
        )
        .optional()?
        .ok_or_else(|| app::not_found("no captured native session with that ID"))?;
    let selected = versioned::selected_revision(&tx, m.id, revision)?;
    let (captured_at, complete) = versioned::revision_info(&tx, m.id, selected)?;
    let stage = Stage::new(&handle)?;
    let (files, bytes) = versioned::materialize_selected(&tx, &m, selected, Some(&stage.0))
        .map_err(crate::archive::io)?;
    sync_tree(&stage.0).map_err(crate::archive::io)?;
    let from = CString::new(stage.0.as_os_str().as_bytes())
        .map_err(|_| bad("invalid recovery destination"))?;
    let to = CString::new(basename.as_bytes()).map_err(|_| bad("invalid recovery destination"))?;
    let r = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            pinned.as_raw_fd(),
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if r != 0 {
        let err = io::Error::last_os_error();
        return Err(if err.kind() == io::ErrorKind::AlreadyExists {
            bad("recovery destination already exists")
        } else {
            crate::archive::io(err)
        });
    }
    let mut result = json!({"recovered":true,"session":session,"provider":m.provider,"revision":selected,"captured_at":captured_at,"status":if complete{"captured"}else{"in_progress"},"destination":target,"transcript":target.join(&m.main),"files":files,"bytes":bytes});
    if let Err(e) = pinned.sync_all() {
        result["warning"] = json!(format!(
            "Recovered files were published, but synchronizing the directory failed: {e}"
        ))
    }
    Ok(result)
}

#[cfg(test)]
pub fn test_backup(store: &Path) -> io::Result<()> {
    let tmp = Stage::new(&std::env::temp_dir()).map_err(|e| invalid(e.1))?;
    let main = "projects/-example/test-session.jsonl";
    fs::create_dir_all(tmp.0.join(main).parent().unwrap())?;
    fs::write(tmp.0.join(main), b"synthetic native transcript\n")?;
    capture(
        store,
        &Source {
            root: File::open(&tmp.0)?,
            provider: "claude",
            session: "test-session",
            main,
            project: "/example",
        },
        true,
    )
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn native_writer_uses_delete_extra() {
        let stage = Stage::new(&std::env::temp_dir()).unwrap();
        let db = db_at(&stage.0.join("native.db"), true).unwrap();
        let journal: String = db
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        let sync: i64 = db
            .query_row("PRAGMA synchronous", [], |r| r.get(0))
            .unwrap();
        assert_eq!(journal, "delete");
        assert_eq!(sync, 3);
    }

    struct Fixture {
        tmp: Stage,
        home: PathBuf,
        provider_home: PathBuf,
        main: String,
        provider: &'static str,
    }
    impl Fixture {
        fn new(provider: &'static str) -> Self {
            let tmp = Stage::new(&std::env::temp_dir()).unwrap();
            let home = tmp.0.join("acom/project");
            fs::create_dir_all(home.join("native")).unwrap();
            let provider_home = tmp.0.join("provider");
            let main = if provider == "claude" {
                "projects/-example/test-session.jsonl"
            } else {
                "sessions/2026/01/02/rollout-2026-01-02T12-00-00-test-session.jsonl"
            }
            .to_string();
            fs::create_dir_all(provider_home.join(&main).parent().unwrap()).unwrap();
            Self {
                tmp,
                home,
                provider_home,
                main,
                provider,
            }
        }
        fn capture(&self, done: bool) -> io::Result<()> {
            self.capture_notice(done).map(|_| ())
        }
        fn capture_notice(&self, done: bool) -> io::Result<Option<RevisionNotice>> {
            let src = Source {
                root: File::open(&self.provider_home)?,
                provider: self.provider,
                session: "test-session",
                main: &self.main,
                project: "/example",
            };
            capture(&path(&self.home, 1), &src, done)
        }
        fn extract(&self, name: &str) -> PathBuf {
            let out = self.tmp.0.join(name);
            let receipt = recover(&self.home, 1, "test-session", &out).unwrap();
            assert_eq!(receipt["recovered"], true);
            out
        }
    }

    #[test]
    fn new_native_uses_small_pages_and_existing_pages_recover() {
        let fresh = Fixture::new("codex");
        fs::write(fresh.provider_home.join(&fresh.main), b"fresh transcript").unwrap();
        fresh.capture(true).unwrap();
        let db = db_at(&path(&fresh.home, 1), false).unwrap();
        assert_eq!(
            db.query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            2048
        );
        assert_eq!(
            fs::read(fresh.extract("fresh").join(&fresh.main)).unwrap(),
            b"fresh transcript"
        );

        let old = Fixture::new("codex");
        let store = path(&old.home, 1);
        let db = Connection::open(&store).unwrap();
        db.execute_batch("PRAGMA page_size=4096").unwrap();
        db.execute_batch(SCHEMA).unwrap();
        drop(db);
        fs::write(old.provider_home.join(&old.main), b"old transcript").unwrap();
        old.capture(true).unwrap();
        let db = db_at(&store, false).unwrap();
        assert_eq!(
            db.query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            4096
        );
        validate_snapshot(&store).unwrap();
        assert_eq!(
            fs::read(old.extract("old").join(&old.main)).unwrap(),
            b"old transcript"
        );
    }

    #[test]
    fn capture_preserves_artifacts_and_previous_snapshot_on_missing_or_unsafe_sources() {
        let f = Fixture::new("claude");
        let main = f.provider_home.join(&f.main);
        let transcript = br#"{"version":"2.1.test","message":"synthetic"}"#;
        fs::write(&main, transcript).unwrap();
        let spill = Path::new(&f.main)
            .with_extension("")
            .join("tool-results/captured.bin");
        fs::create_dir_all(f.provider_home.join(&spill).parent().unwrap()).unwrap();
        fs::write(f.provider_home.join(&spill), [0, 1, 255, 0]).unwrap();
        let link = f.provider_home.join(&spill).with_file_name("ignored");
        symlink(&main, link).unwrap();
        f.capture(true).unwrap();
        assert!(validate_snapshot(&path(&f.home, 1)).is_ok());
        let page = list(&f.home, 1, 0, 10, 16000).unwrap();
        assert_eq!(page["items"][0]["files"], 2);
        assert_eq!(page["items"][0]["provider_version"], "2.1.test");
        fs::remove_file(&main).unwrap();
        assert!(f.capture(true).is_err());
        symlink(f.provider_home.join(&spill), &main).unwrap();
        assert!(f.capture(true).is_err());
        let alias = f.tmp.0.join("symlink-parent");
        symlink(&f.tmp.0, &alias).unwrap();
        assert!(recover(&f.home, 1, "test-session", &alias.join("unsafe")).is_err());
        assert!(!f.tmp.0.join("unsafe").exists());
        let out = f.extract("restored");
        assert_eq!(fs::read(out.join(&f.main)).unwrap(), transcript);
        assert_eq!(fs::read(out.join(&spill)).unwrap(), [0, 1, 255, 0]);
        assert!(!out.join(spill.with_file_name("ignored")).exists());
        assert!(recover(&f.home, 1, "test-session", &out).is_err());
        assert!(recover(&f.home, 1, "test-session", &f.home.join("overlap")).is_err());
    }

    #[test]
    fn append_rewrite_and_truncation_restore_exact_native_bytes() {
        let f = Fixture::new("codex");
        let main = f.provider_home.join(&f.main);
        let mut data = vec![b'a'; CHUNK * 3 + 50];
        fs::write(&main, &data).unwrap();
        f.capture(false).unwrap();
        assert_eq!(
            list(&f.home, 1, 0, 5, 16000).unwrap()["items"][0]["status"],
            "in_progress"
        );
        let mut file = OpenOptions::new().append(true).open(&main).unwrap();
        file.write_all(b"more").unwrap();
        data.extend_from_slice(b"more");
        f.capture(false).unwrap();
        assert_eq!(fs::read(f.extract("prefix").join(&f.main)).unwrap(), data);
        // Replacement of an earlier chunk accompanied by an append must be
        // detected even at an in-progress checkpoint.
        data[10] = b'b';
        data.extend_from_slice(b"later");
        fs::write(&main, &data).unwrap();
        f.capture(false).unwrap();
        assert_eq!(
            fs::read(f.extract("rewritten-prefix").join(&f.main)).unwrap(),
            data
        );
        f.capture(true).unwrap();
        assert_eq!(fs::read(f.extract("full").join(&f.main)).unwrap(), data);
        data.truncate(92);
        fs::write(&main, &data).unwrap();
        f.capture(true).unwrap();
        assert_eq!(fs::read(f.extract("short").join(&f.main)).unwrap(), data);
        fs::write(&main, b"").unwrap();
        assert!(f.capture(true).is_err());
        assert_eq!(
            fs::read(f.extract("last-good").join(&f.main)).unwrap(),
            data
        );
    }

    #[test]
    fn mixed_capture_reports_the_conflict_instead_of_an_earlier_append() {
        let f = Fixture::new("claude");
        let main = f.provider_home.join(&f.main);
        let output = main.with_extension("").join("tool-results");
        fs::create_dir_all(&output).unwrap();
        fs::write(&main, b"turn").unwrap();
        fs::write(output.join("result"), b"sample 1").unwrap();
        f.capture(true).unwrap();
        fs::write(&main, b"turn two").unwrap();
        fs::write(output.join("result"), b"sample 2").unwrap();
        let notice = f.capture_notice(true).unwrap().unwrap();
        assert_eq!(notice.changes, 2);
        assert_eq!(notice.kind, "rewrite");
        assert_eq!(notice.first_difference, 7);
        let changes =
            list_changes(&f.home, 1, "test-session", notice.change_id - 1, 1, 16000).unwrap();
        assert_eq!(changes["items"][0]["kind"], "rewrite");
        assert_eq!(changes["items"][0]["id"], notice.change_id);
        assert_eq!(changes["items"][0]["revision"], notice.revision);
    }

    #[test]
    fn native_revisions_keep_rewrites_but_not_pure_appends() {
        let f = Fixture::new("codex");
        let main = f.provider_home.join(&f.main);
        fs::write(&main, b"A B C").unwrap();
        f.capture(true).unwrap();
        fs::write(&main, b"A B C D").unwrap();
        f.capture(true).unwrap();
        assert_eq!(
            list_changes(&f.home, 1, "test-session", 0, 20, 16000).unwrap()["items"][0]["kind"],
            "append"
        );
        fs::write(&main, b"A B D").unwrap();
        let notice = f.capture_notice(true).unwrap().unwrap();
        assert_eq!(notice.kind, "rewrite");
        assert_eq!(notice.first_difference, 4);
        assert_eq!(notice.changes, 1);
        let changes = list_changes(&f.home, 1, "test-session", 0, 20, 16000).unwrap();
        assert_eq!(changes["items"][1]["kind"], "rewrite");
        assert_eq!(changes["items"][1]["comparable"], true);
        assert_eq!(changes["items"][0]["comparable"], false);
        assert_eq!(changes["items"][1]["first_difference"], 4);
        let prior = changes["items"][0]["revision"].as_i64().unwrap();
        assert_eq!(notice.previous, prior);
        assert_eq!(
            notice.revision,
            changes["items"][1]["revision"].as_i64().unwrap()
        );
        let out = f.tmp.0.join("prior-version");
        recover_revision(&f.home, 1, "test-session", prior, &out).unwrap();
        assert_eq!(fs::read(out.join(&f.main)).unwrap(), b"A B C D");
        assert_eq!(
            fs::read(f.extract("latest-version").join(&f.main)).unwrap(),
            b"A B D"
        );
        let selected = changes["items"][1]["revision"].as_i64().unwrap();
        let window = compare_window(&f.home, 1, "test-session", selected, &f.main, 4, 4).unwrap();
        assert_eq!(window["before_revision"], prior);
        assert_eq!(window["revision"], selected);
        assert_eq!(window["first_difference"], 4);
        assert_eq!(window["before_hex"], "41204220432044");
        assert_eq!(window["after_hex"], "4120422044");
        assert_eq!(window["old_bytes"], 7);
        assert_eq!(window["new_bytes"], 5);
        assert_eq!(
            window["before_captured_at"],
            changes["items"][1]["before_captured_at"]
        );
        let preview = cleanup_revisions(&f.home, 1, "test-session", prior, None, false).unwrap();
        assert_eq!(preview["latest_revision"], selected);
        assert!(cleanup_revisions(&f.home, 1, "test-session", prior, Some("wrong"), true).is_err());
        fs::write(&main, b"A B D E").unwrap();
        f.capture(true).unwrap();
        fs::write(&main, b"A B D E F").unwrap();
        f.capture(true).unwrap();
        let progress = list_changes(&f.home, 1, "test-session", 0, 20, 16000).unwrap();
        assert_eq!(progress["items"].as_array().unwrap().len(), 3);
        assert_eq!(progress["items"][2]["kind"], "append");
        assert_eq!(progress["items"][2]["old_bytes"], 5);
        assert_eq!(progress["items"][2]["new_bytes"], 9);
        assert!(
            cleanup_revisions(
                &f.home,
                1,
                "test-session",
                prior,
                preview["preview_token"].as_str(),
                true
            )
            .is_err()
        );
        let preview = cleanup_revisions(&f.home, 1, "test-session", prior, None, false).unwrap();
        cleanup_revisions(
            &f.home,
            1,
            "test-session",
            prior,
            preview["preview_token"].as_str(),
            true,
        )
        .unwrap();
        assert!(
            recover_revision(&f.home, 1, "test-session", prior, &f.tmp.0.join("pruned")).is_err()
        );
        let pruned = list_changes(&f.home, 1, "test-session", 0, 20, 16000).unwrap();
        assert_eq!(pruned["items"][1]["revision"], selected);
        assert_eq!(pruned["items"][1]["comparable"], false);
        fs::write(&main, b"A B X E F").unwrap();
        f.capture(true).unwrap();
        let newest =
            list_revisions(&f.home, 1, "test-session", 0, 20, 16000).unwrap()["latest_revision"]
                .as_i64()
                .unwrap();
        assert!(newest > selected);
    }

    #[test]
    fn content_change_overrides_equal_filesystem_stamps() {
        let f = Fixture::new("codex");
        let main = f.provider_home.join(&f.main);
        fs::write(&main, b"keep A").unwrap();
        f.capture(true).unwrap();
        fs::write(&main, b"keep B").unwrap();
        // Model a same-size rewrite within one timestamp tick on a coarse filesystem.
        let s = stamp(&fs::metadata(&main).unwrap());
        let store = path(&f.home, 1);
        db_at(&store, true)
            .unwrap()
            .execute(
                "UPDATE files SET modified=?,nanos=?,changed=?,changed_nanos=?",
                params![s.3, s.4, s.5, s.6],
            )
            .unwrap();
        let change = f.capture_notice(true).unwrap().expect("record the rewrite");
        assert_eq!(change.first_difference, 5);
        assert_eq!(fs::read(f.extract("new").join(&f.main)).unwrap(), b"keep B");
        let old = f.tmp.0.join("old");
        recover_revision(&f.home, 1, "test-session", change.previous, &old).unwrap();
        assert_eq!(fs::read(old.join(&f.main)).unwrap(), b"keep A");
        f.capture(true).unwrap();
        validate_snapshot(&store).unwrap();
    }

    #[test]
    fn early_rewrite_still_checks_later_chunk_metadata() {
        let f = Fixture::new("codex");
        let main = f.provider_home.join(&f.main);
        let mut bytes = vec![b'a'; CHUNK + 37];
        fs::write(&main, &bytes).unwrap();
        f.capture(true).unwrap();
        let db = db_at(&path(&f.home, 1), true).unwrap();
        assert_eq!(
            db.execute("UPDATE chunks SET size=36 WHERE seq=1", [])
                .unwrap(),
            1
        );
        bytes[0] = b'b';
        fs::write(&main, &bytes).unwrap();
        let err = f.capture(true).unwrap_err();
        assert!(err.to_string().contains("invalid chunk bounds"));
        assert_eq!(
            db.query_row("SELECT count(*) FROM revisions", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn versioned_chunks_preserve_rewrite_growth_partial_tail_and_same_size_edit() {
        let f = Fixture::new("codex");
        let main = f.provider_home.join(&f.main);
        let mut data = vec![b'a'; CHUNK * 3 + 7];
        data[0] = b'x';
        let initial = data.clone();
        fs::write(&main, &data).unwrap();
        f.capture(true).unwrap();
        let initial_revision =
            list_revisions(&f.home, 1, "test-session", 0, 10, 16000).unwrap()["latest_revision"]
                .as_i64()
                .unwrap();
        data[11] = b'b';
        data.extend_from_slice(b"growth");
        fs::write(&main, &data).unwrap();
        f.capture(true).unwrap();
        let changes = list_changes(&f.home, 1, "test-session", 0, 10, 16000).unwrap();
        assert_eq!(changes["items"][0]["kind"], "rewrite");
        assert_eq!(changes["items"][0]["first_difference"], 11);
        let store = path(&f.home, 1);
        let db = db_at(&store, true).unwrap();
        let archived: i64 = db
            .query_row("SELECT count(*) FROM history_blobs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(archived, 2);
        let old = f.tmp.0.join("before-growth");
        recover_revision(&f.home, 1, "test-session", initial_revision, &old).unwrap();
        assert_eq!(fs::read(old.join(&f.main)).unwrap(), initial);
        data[CHUNK + 3] = b'c';
        fs::write(&main, &data).unwrap();
        f.capture(true).unwrap();
        validate_snapshot(&store).unwrap();
        assert_eq!(
            fs::read(f.extract("after-same-size").join(&f.main)).unwrap(),
            data
        );
        let middle = changes["items"][0]["revision"].as_i64().unwrap();
        let out = f.tmp.0.join("middle");
        recover_revision(&f.home, 1, "test-session", middle, &out).unwrap();
        assert_eq!(fs::read(out.join(&f.main)).unwrap()[CHUNK + 3], b'a');
        db.execute(
            "DELETE FROM history_blobs WHERE hash IN
             (SELECT hash FROM revision_chunks WHERE revision=? AND seq=0)",
            [initial_revision],
        )
        .unwrap();
        assert!(validate_snapshot(&store).is_err());
        assert!(
            recover_revision(
                &f.home,
                1,
                "test-session",
                initial_revision,
                &f.tmp.0.join("bad")
            )
            .is_err()
        );
    }

    #[test]
    fn changed_source_is_retried_without_publishing_an_incoherent_snapshot() {
        let f = Fixture::new("codex");
        let main = f.provider_home.join(&f.main);
        fs::write(&main, b"previous good transcript").unwrap();
        f.capture(true).unwrap();
        let store = path(&f.home, 1);
        let source = Source {
            root: File::open(&f.provider_home).unwrap(),
            provider: f.provider,
            session: "test-session",
            main: &f.main,
            project: "/example",
        };
        let expected = source_files(&source).unwrap()[&f.main];
        fs::write(&main, b"provider changed this transcript during capture").unwrap();
        let mut attempts = 0;
        retry_changed_capture(|| {
            attempts += 1;
            if attempts == 1 {
                let mut db = db_at(&store, true)?;
                let tx = sql(db.transaction())?;
                let sid: i64 = sql(tx.query_row("SELECT id FROM sessions", [], |r| r.get(0)))?;
                let error = capture_file(&tx, sid, &source, &f.main, expected, false).unwrap_err();
                drop(tx);
                assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
                assert_eq!(
                    fs::read(f.extract("previous").join(&f.main)).unwrap(),
                    b"previous good transcript"
                );
                Err(error)
            } else {
                f.capture(true)
            }
        })
        .unwrap();
        assert_eq!(attempts, 2);
        validate_snapshot(&store).unwrap();
        assert_eq!(
            fs::read(f.extract("current").join(&f.main)).unwrap(),
            b"provider changed this transcript during capture"
        );
    }

    #[test]
    fn changed_sidecar_rolls_back_earlier_file_updates_before_retry() {
        let f = Fixture::new("claude");
        let main = f.provider_home.join(&f.main);
        let sidecar = Path::new(&f.main)
            .with_extension("")
            .join("tool-results/output");
        fs::create_dir_all(f.provider_home.join(&sidecar).parent().unwrap()).unwrap();
        fs::write(&main, b"previous main").unwrap();
        fs::write(f.provider_home.join(&sidecar), b"previous sidecar").unwrap();
        f.capture(true).unwrap();
        let store = path(&f.home, 1);
        let source = Source {
            root: File::open(&f.provider_home).unwrap(),
            provider: f.provider,
            session: "test-session",
            main: &f.main,
            project: "/example",
        };
        fs::write(&main, b"new main").unwrap();
        fs::write(f.provider_home.join(&sidecar), b"intermediate sidecar").unwrap();
        let expected = source_files(&source).unwrap();
        fs::write(f.provider_home.join(&sidecar), b"final sidecar").unwrap();
        let mut attempts = 0;
        retry_changed_capture(|| {
            attempts += 1;
            if attempts == 1 {
                let mut db = db_at(&store, true)?;
                let tx = sql(db.transaction())?;
                let sid: i64 = sql(tx.query_row("SELECT id FROM sessions", [], |r| r.get(0)))?;
                assert!(capture_file(
                    &tx,
                    sid,
                    &source,
                    &f.main,
                    expected[&f.main],
                    true
                )?);
                let error = capture_file(
                    &tx,
                    sid,
                    &source,
                    sidecar.to_str().unwrap(),
                    expected[sidecar.to_str().unwrap()],
                    true,
                )
                .unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
                drop(tx);
                let previous = f.extract("previous-after-rollback");
                assert_eq!(fs::read(previous.join(&f.main)).unwrap(), b"previous main");
                assert_eq!(
                    fs::read(previous.join(&sidecar)).unwrap(),
                    b"previous sidecar"
                );
                Err(error)
            } else {
                f.capture(true)
            }
        })
        .unwrap();
        assert_eq!(attempts, 2);
        validate_snapshot(&store).unwrap();
        let current = f.extract("current-after-retry");
        assert_eq!(fs::read(current.join(&f.main)).unwrap(), b"new main");
        assert_eq!(fs::read(current.join(&sidecar)).unwrap(), b"final sidecar");
    }

    #[test]
    fn changing_agent_retry_does_not_disturb_an_independent_stable_capture() {
        let changing = Fixture::new("codex");
        let stable = Fixture::new("codex");
        // Two different workers share the project's native directory.
        let stable_store = path(&changing.home, 2);
        let stable_source = Source {
            root: File::open(&stable.provider_home).unwrap(),
            provider: stable.provider,
            session: "test-session",
            main: &stable.main,
            project: "/example",
        };
        fs::write(
            changing.provider_home.join(&changing.main),
            b"changing previous",
        )
        .unwrap();
        fs::write(stable.provider_home.join(&stable.main), b"stable previous").unwrap();
        changing.capture(true).unwrap();
        capture(&stable_store, &stable_source, true).unwrap();
        let source = Source {
            root: File::open(&changing.provider_home).unwrap(),
            provider: changing.provider,
            session: "test-session",
            main: &changing.main,
            project: "/example",
        };
        let expected = source_files(&source).unwrap()[&changing.main];
        fs::write(
            changing.provider_home.join(&changing.main),
            b"changing final",
        )
        .unwrap();
        fs::write(stable.provider_home.join(&stable.main), b"stable final").unwrap();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let unstable_job = scope.spawn(|| {
                let mut attempts = 0;
                retry_changed_capture(|| {
                    attempts += 1;
                    if attempts == 1 {
                        barrier.wait();
                        let mut db = db_at(&path(&changing.home, 1), true)?;
                        let tx = sql(db.transaction())?;
                        let sid: i64 =
                            sql(tx.query_row("SELECT id FROM sessions", [], |r| r.get(0)))?;
                        let error =
                            capture_file(&tx, sid, &source, &changing.main, expected, false)
                                .unwrap_err();
                        drop(tx);
                        Err(error)
                    } else {
                        changing.capture(true)
                    }
                })
                .unwrap();
                attempts
            });
            let stable_job = scope.spawn(|| {
                barrier.wait();
                capture(&stable_store, &stable_source, true).unwrap();
            });
            assert_eq!(unstable_job.join().unwrap(), 2);
            stable_job.join().unwrap();
        });
        let changing_store = path(&changing.home, 1);
        validate_snapshot(&changing_store).unwrap();
        validate_snapshot(&stable_store).unwrap();
        assert_eq!(
            fs::read(changing.extract("changing-recovered").join(&changing.main)).unwrap(),
            b"changing final"
        );
        let out = stable.tmp.0.join("stable-recovered");
        recover(&changing.home, 2, "test-session", &out).unwrap();
        assert_eq!(fs::read(out.join(&stable.main)).unwrap(), b"stable final");
    }

    #[test]
    fn unrelated_would_block_errors_are_not_session_changes() {
        let mut calls = 0;
        let error = retry_changed_capture(|| {
            calls += 1;
            Err::<(), _>(io::Error::from(io::ErrorKind::WouldBlock))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(change_evidence(&error).is_none());
        assert_eq!(calls, 1);
    }

    #[test]
    fn capture_retries_only_changed_source_and_preserves_last_good_snapshot_on_exhaustion() {
        let f = Fixture::new("codex");
        fs::write(f.provider_home.join(&f.main), b"good transcript").unwrap();
        f.capture(true).unwrap();
        let mut attempts = 0;
        let error = retry_changed_capture(|| {
            attempts += 1;
            Err::<(), _>(session_changed())
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(attempts, CAPTURE_ATTEMPTS);
        assert_eq!(
            fs::read(f.extract("after-exhaustion").join(&f.main)).unwrap(),
            b"good transcript"
        );
        attempts = 0;
        let error = retry_changed_capture(|| {
            attempts += 1;
            Err::<(), _>(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "not a source change",
            ))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(attempts, 1);
        attempts = 0;
        let error = retry_changed_capture(|| {
            attempts += 1;
            std::thread::sleep(CHANGE_RETRY_BUDGET);
            Err::<(), _>(session_changed())
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(attempts, 1);
    }

    #[test]
    fn an_open_recovery_reads_a_single_snapshot_while_the_next_checkpoint_is_written() {
        let f = Fixture::new("codex");
        let transcript = f.provider_home.join(&f.main);
        let previous = b"previous complete transcript";
        fs::write(&transcript, previous).unwrap();
        f.capture(true).unwrap();
        let store = path(&f.home, 1);
        let mut db = db_at(&store, false).unwrap();
        let read = db.transaction().unwrap();
        let m = read
            .query_row(
                "SELECT id,session,provider,transcript,complete FROM sessions",
                [],
                manifest,
            )
            .unwrap();
        let mut next = OpenOptions::new().append(true).open(transcript).unwrap();
        next.write_all(b" and a later turn").unwrap();
        drop(next);
        std::thread::scope(|scope| {
            let write = scope.spawn(|| f.capture(true));
            let old_copy = f.tmp.0.join("old-capture");
            materialize(&read, &m, Some(&old_copy)).unwrap();
            assert_eq!(fs::read(old_copy.join(&f.main)).unwrap(), previous);
            read.commit().unwrap();
            write.join().unwrap().unwrap();
        });
        assert_eq!(
            fs::read(f.extract("current").join(&f.main)).unwrap(),
            b"previous complete transcript and a later turn"
        );
    }

    #[test]
    fn verified_file_set_tracks_sidecar_deletion_and_file_to_directory_replacement() {
        let f = Fixture::new("claude");
        let main = f.provider_home.join(&f.main);
        fs::write(&main, b"the unchanged conversation").unwrap();
        let results = Path::new(&f.main).with_extension("").join("tool-results");
        let dir = f.provider_home.join(&results);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("removed"), b"obsolete").unwrap();
        fs::write(dir.join("output"), b"old layout").unwrap();
        f.capture(true).unwrap();
        let original =
            list_revisions(&f.home, 1, "test-session", 0, 10, 16000).unwrap()["latest_revision"]
                .as_i64()
                .unwrap();
        fs::remove_file(dir.join("removed")).unwrap();
        f.capture(true).unwrap();
        let newest =
            list_revisions(&f.home, 1, "test-session", 0, 10, 16000).unwrap()["latest_revision"]
                .as_i64()
                .unwrap();
        let removed = results.join("removed");
        let comparison = compare_window(
            &f.home,
            1,
            "test-session",
            newest,
            removed.to_str().unwrap(),
            4,
            8,
        )
        .unwrap();
        assert_eq!(comparison["before_revision"], original);
        assert_eq!(comparison["first_difference"], 0);
        assert_eq!(comparison["old_bytes"], 8);
        assert_eq!(comparison["new_bytes"], 0);
        assert_eq!(comparison["before_hex"], "6f62736f6c657465");
        assert_eq!(comparison["after_hex"], "");
        let prior = f.tmp.0.join("before-removal");
        recover_revision(&f.home, 1, "test-session", original, &prior).unwrap();
        assert_eq!(fs::read(prior.join(&removed)).unwrap(), b"obsolete");
        assert_eq!(
            list(&f.home, 1, 0, 20, 16000).unwrap()["items"][0]["files"],
            2
        );
        fs::remove_file(dir.join("output")).unwrap();
        fs::create_dir(dir.join("output")).unwrap();
        fs::write(dir.join("output/part"), b"new layout").unwrap();
        f.capture(true).unwrap();
        let recovered = f.extract("recovered");
        assert!(!recovered.join(&results).join("removed").exists());
        assert_eq!(
            fs::read(recovered.join(&results).join("output/part")).unwrap(),
            b"new layout"
        );
        // Provider cleanup of the primary must leave the complete snapshot intact.
        fs::remove_dir_all(&dir).unwrap();
        fs::remove_file(main).unwrap();
        assert!(f.capture(true).is_err());
        assert!(
            f.extract("after-cleanup")
                .join(results)
                .join("output/part")
                .is_file()
        );
    }

    #[test]
    fn vanished_listed_source_reports_stable_change_evidence_without_publishing() {
        let f = Fixture::new("codex");
        let main = f.provider_home.join(&f.main);
        fs::write(&main, b"stable transcript").unwrap();
        f.capture(true).unwrap();
        let source = Source {
            root: File::open(&f.provider_home).unwrap(),
            provider: f.provider,
            session: "test-session",
            main: &f.main,
            project: "/example",
        };
        let expected = source_files(&source).unwrap()[&f.main];
        fs::remove_file(&main).unwrap();
        let mut db = db_at(&path(&f.home, 1), true).unwrap();
        let tx = db.transaction().unwrap();
        let sid: i64 = tx
            .query_row("SELECT id FROM sessions", [], |r| r.get(0))
            .unwrap();
        let error = capture_file(&tx, sid, &source, &f.main, expected, false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(change_evidence(&error).unwrap()["stage"], "open");
        assert_eq!(change_evidence(&error).unwrap()["expected_bytes"], 17);
        assert!(
            error
                .to_string()
                .starts_with("native session changed during capture")
        );
        assert!(!error.to_string().contains(&f.main));
        drop(tx);
        assert_eq!(
            fs::read(f.extract("still-good").join(&f.main)).unwrap(),
            b"stable transcript"
        );
    }

    #[test]
    fn removed_native_artifacts_release_disk_space_after_explicit_history_cleanup() {
        let f = Fixture::new("claude");
        fs::write(f.provider_home.join(&f.main), b"conversation").unwrap();
        let artifacts = f.provider_home.join(Path::new(&f.main).with_extension(""));
        fs::create_dir(&artifacts).unwrap();
        let side = artifacts.join("large-result");
        let mut bytes = vec![0; CHUNK * 4];
        File::open("/dev/urandom")
            .unwrap()
            .read_exact(&mut bytes)
            .unwrap();
        fs::write(&side, bytes).unwrap();
        f.capture(true).unwrap();
        let db = path(&f.home, 1);
        let initial = fs::metadata(&db).unwrap().len();
        assert!(initial >= (CHUNK * 4) as u64);

        fs::remove_file(&side).unwrap();
        f.capture(true).unwrap();
        let revisions = list_revisions(&f.home, 1, "test-session", 0, 10, 16000).unwrap();
        let prior = revisions["items"][0]["revision"].as_i64().unwrap();
        let old = f.tmp.0.join("prior-sidecar");
        recover_revision(&f.home, 1, "test-session", prior, &old).unwrap();
        assert_eq!(
            fs::metadata(old.join(&f.main).with_extension("").join("large-result"))
                .unwrap()
                .len(),
            (CHUNK * 4) as u64
        );
        assert!(fs::metadata(&db).unwrap().len() >= initial / 2);
        let preview = cleanup_revisions(&f.home, 1, "test-session", prior, None, false).unwrap();
        cleanup_revisions(
            &f.home,
            1,
            "test-session",
            prior,
            preview["preview_token"].as_str(),
            true,
        )
        .unwrap();
        assert!(fs::metadata(&db).unwrap().len() < initial / 4);
        assert_eq!(
            fs::read(f.extract("recovered").join(f.main)).unwrap(),
            b"conversation"
        );
    }

    #[test]
    #[ignore = "synthetic native database page size comparison"]
    fn benchmark_native_page_sizes() {
        for size in [1024, CHUNK * 4] {
            for page_size in [1024, 2048, 4096] {
                let f = Fixture::new("codex");
                let store = path(&f.home, 1);
                let db = Connection::open(&store).unwrap();
                db.execute_batch(&format!(
                    "PRAGMA page_size={page_size}; PRAGMA auto_vacuum=FULL"
                ))
                .unwrap();
                db.execute_batch(SCHEMA).unwrap();
                drop(db);
                let mut data = vec![b'x'; size];
                if size > CHUNK {
                    let mut state = 0x1234_5678u32;
                    for byte in &mut data {
                        state ^= state << 13;
                        state ^= state >> 17;
                        state ^= state << 5;
                        *byte = state as u8;
                    }
                }
                fs::write(f.provider_home.join(&f.main), &data).unwrap();
                let start = std::time::Instant::now();
                f.capture(true).unwrap();
                let capture = start.elapsed();
                validate_snapshot(&store).unwrap();
                let start = std::time::Instant::now();
                assert_eq!(
                    fs::read(f.extract("recovered").join(&f.main)).unwrap(),
                    data
                );
                let recovery = start.elapsed();
                let meta = fs::metadata(store).unwrap();
                eprintln!(
                    "native {size} source bytes, page {page_size}: file {} allocated {}, capture {capture:?}, recovery {recovery:?}",
                    meta.len(),
                    meta.blocks() * 512
                );
            }
        }
    }

    #[test]
    fn recovery_rejects_oversized_encoded_and_declared_chunk_lengths() {
        let f = Fixture::new("codex");
        fs::write(f.provider_home.join(&f.main), b"hello").unwrap();
        f.capture(true).unwrap();
        let store = path(&f.home, 1);
        let db = db_at(&store, true).unwrap();
        db.execute("UPDATE chunks SET data=zeroblob(?)", [CHUNK * 2 + 1])
            .unwrap();
        assert!(validate_snapshot(&store).is_err());
        let target = f.tmp.0.join("recovery");
        assert!(
            recover(&f.home, 1, "test-session", &target)
                .unwrap_err()
                .1
                .contains("chunk bounds")
        );
        assert!(!target.exists());
        db.execute("UPDATE chunks SET data=X'00',size=?", [CHUNK + 1])
            .unwrap();
        assert!(
            recover(&f.home, 1, "test-session", &target)
                .unwrap_err()
                .1
                .contains("chunk bounds")
        );
    }

    #[test]
    fn corrupt_or_malicious_native_snapshot_is_never_published() {
        let f = Fixture::new("claude");
        fs::write(f.provider_home.join(&f.main), b"hello").unwrap();
        f.capture(true).unwrap();
        let store = path(&f.home, 1);
        let out = f.tmp.0.join("extract");
        let db = db_at(&store, true).unwrap();
        db.execute("UPDATE chunks SET data=X'1234'", []).unwrap();
        assert!(recover(&f.home, 1, "test-session", &out).is_err());
        assert!(!out.exists());
        assert!(validate_snapshot(&store).is_err());
        db.execute("UPDATE sessions SET transcript='../../outside'", [])
            .unwrap();
        assert!(recover(&f.home, 1, "test-session", &out).is_err());
        assert!(!out.exists());
        db.execute_batch("CREATE TRIGGER untrusted AFTER UPDATE ON files BEGIN SELECT 1; END")
            .unwrap();
        assert!(
            validate_snapshot(&store)
                .unwrap_err()
                .to_string()
                .contains("schema")
        );
    }

    #[test]
    #[ignore = "synthetic native revision storage measurement"]
    fn benchmark_native_revision_space() {
        use std::io::{BufRead, Seek, SeekFrom};
        fn checksum(path: &Path) -> Vec<u8> {
            let mut file = File::open(path).unwrap();
            let mut context = Context::new(&SHA256);
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = file.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                context.update(&buf[..n]);
            }
            context.finish().as_ref().to_vec()
        }
        fn measure(f: &Fixture, stage: &str, elapsed: Duration) {
            let store = path(&f.home, 1);
            let db = db_at(&store, false).unwrap();
            let current: (i64, i64) = db
                .query_row(
                    "SELECT count(*),coalesce(sum(length(data)),0) FROM chunks",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            let history: (i64, i64) = db
                .query_row(
                    "SELECT count(*),coalesce(sum(length(data)),0) FROM history_blobs",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            let revisions: i64 = db
                .query_row("SELECT count(*) FROM revisions", [], |r| r.get(0))
                .unwrap();
            let m = fs::metadata(&store).unwrap();
            eprintln!(
                "native-space {}",
                json!({
                    "stage":stage,"source_bytes":fs::metadata(f.provider_home.join(&f.main)).unwrap().len(),
                    "capture_ms":elapsed.as_millis(),"db_file_bytes":m.len(),"db_allocated_bytes":m.blocks()*512,
                    "current_chunks":current.0,"current_payload_bytes":current.1,
                    "history_blobs":history.0,"history_payload_bytes":history.1,
                    "revisions":revisions,
                })
            );
        }
        let f = Fixture::new("codex");
        let main = f.provider_home.join(&f.main);
        let mut source = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&main)
            .unwrap();
        let alphabet = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ+/";
        let mut state = 0x1234_5678_9abc_def0u64;
        let mut row = 0u64;
        while source.metadata().unwrap().len() < 6 * 1024 * 1024 {
            write!(
                source,
                "{{\"kind\":\"fixture\",\"seq\":{row},\"payload\":\""
            )
            .unwrap();
            for _ in 0..240 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                source
                    .write_all(&[alphabet[(state as usize) & 63]])
                    .unwrap();
            }
            source.write_all(b"\"}\n").unwrap();
            row += 1;
        }
        source.sync_all().unwrap();
        drop(source);
        let start = Instant::now();
        f.capture(true).unwrap();
        measure(&f, "initial", start.elapsed());
        let mut source = OpenOptions::new().append(true).open(&main).unwrap();
        for seq in 0..20 {
            writeln!(source, "{{\"kind\":\"tail\",\"seq\":{seq}}}").unwrap();
        }
        source.sync_all().unwrap();
        drop(source);
        let before_first = checksum(&main);
        let start = Instant::now();
        f.capture(true).unwrap();
        measure(&f, "append", start.elapsed());
        let first =
            list_revisions(&f.home, 1, "test-session", 0, 20, 16000).unwrap()["latest_revision"]
                .as_i64()
                .unwrap();
        let mut source = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&main)
            .unwrap();
        source.seek(SeekFrom::Start(55)).unwrap();
        source.write_all(b"!").unwrap();
        source.seek(SeekFrom::End(0)).unwrap();
        source.write_all(b"{\"kind\":\"growth\"}\n").unwrap();
        source.sync_all().unwrap();
        drop(source);
        let before_second = checksum(&main);
        let start = Instant::now();
        f.capture(true).unwrap();
        measure(&f, "early-rewrite-and-growth", start.elapsed());
        let second =
            list_revisions(&f.home, 1, "test-session", 0, 20, 16000).unwrap()["latest_revision"]
                .as_i64()
                .unwrap();
        let mut source = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&main)
            .unwrap();
        source.seek(SeekFrom::Start(CHUNK as u64 + 100)).unwrap();
        source.write_all(b"!").unwrap();
        source.sync_all().unwrap();
        drop(source);
        let before_third = checksum(&main);
        let start = Instant::now();
        f.capture(true).unwrap();
        measure(&f, "same-size-rewrite", start.elapsed());
        let third =
            list_revisions(&f.home, 1, "test-session", 0, 20, 16000).unwrap()["latest_revision"]
                .as_i64()
                .unwrap();
        let source = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&main)
            .unwrap();
        let target = source.metadata().unwrap().len() - 1024 * 1024;
        let mut reader = std::io::BufReader::new(source.try_clone().unwrap());
        reader.seek(SeekFrom::Start(target)).unwrap();
        let mut rest = Vec::new();
        reader.read_until(b'\n', &mut rest).unwrap();
        let end = reader.stream_position().unwrap();
        source.set_len(end).unwrap();
        source.sync_all().unwrap();
        let latest = checksum(&main);
        let start = Instant::now();
        f.capture(true).unwrap();
        measure(&f, "truncation", start.elapsed());
        for (revision, expected, name) in [
            (first, before_first, "first"),
            (second, before_second, "second"),
            (third, before_third, "third"),
        ] {
            let out = f.tmp.0.join(name);
            recover_revision(&f.home, 1, "test-session", revision, &out).unwrap();
            assert_eq!(checksum(&out.join(&f.main)), expected);
        }
        assert_eq!(checksum(&f.extract("latest").join(&f.main)), latest);
        validate_snapshot(&path(&f.home, 1)).unwrap();
    }

    #[test]
    fn history_payload_accounting_counts_shared_blobs_once_for_prune() {
        let f = Fixture::new("codex");
        let main = f.provider_home.join(&f.main);
        let mut data = vec![b'a'; CHUNK * 2 + 23];
        data[CHUNK] = b'b';
        fs::write(&main, &data).unwrap();
        f.capture(true).unwrap();
        let first =
            list_revisions(&f.home, 1, "test-session", 0, 10, 16000).unwrap()["latest_revision"]
                .as_i64()
                .unwrap();
        data[10] = b'x';
        fs::write(&main, &data).unwrap();
        f.capture(true).unwrap();
        let second =
            list_revisions(&f.home, 1, "test-session", 0, 10, 16000).unwrap()["latest_revision"]
                .as_i64()
                .unwrap();
        data[CHUNK + 10] = b'y';
        fs::write(&main, &data).unwrap();
        f.capture(true).unwrap();
        let store = path(&f.home, 1);
        let db = db_at(&store, false).unwrap();
        let total: i64 = db
            .query_row(
                "SELECT coalesce(sum(length(data)),0) FROM history_blobs",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let released: i64 = db
            .query_row(
                "SELECT length(h.data) FROM history_blobs h JOIN revision_chunks c
            ON c.hash=h.hash AND c.size=h.size WHERE c.revision=? AND c.seq=0 LIMIT 1",
                [first],
                |r| r.get(0),
            )
            .unwrap();
        let session = list(&f.home, 1, 0, 10, 16000).unwrap();
        assert_eq!(session["items"][0]["retained_history_payload_bytes"], total);
        let preview = cleanup_revisions(&f.home, 1, "test-session", first, None, false).unwrap();
        assert_eq!(preview["releasable_payload_bytes"], released);
        // A preview for the first revision cannot authorize deleting the second.
        let error = cleanup_revisions(
            &f.home,
            1,
            "test-session",
            second,
            preview["preview_token"].as_str(),
            true,
        )
        .unwrap_err();
        assert_eq!(error.0, 409);
        let other = path(&f.home, 2);
        fs::copy(&store, &other).unwrap();
        let error = cleanup_revisions(
            &f.home,
            2,
            "test-session",
            first,
            preview["preview_token"].as_str(),
            true,
        )
        .unwrap_err();
        assert_eq!(error.0, 409);
        let through_second =
            cleanup_revisions(&f.home, 1, "test-session", second, None, false).unwrap();
        cleanup_revisions(
            &f.home,
            1,
            "test-session",
            first,
            preview["preview_token"].as_str(),
            true,
        )
        .unwrap();
        assert_eq!(
            list(&f.home, 1, 0, 10, 16000).unwrap()["items"][0]["retained_history_payload_bytes"],
            total - released
        );
        let error = cleanup_revisions(
            &f.home,
            1,
            "test-session",
            second,
            through_second["preview_token"].as_str(),
            true,
        )
        .unwrap_err();
        assert_eq!(error.0, 409);
        assert!(
            recover_revision(
                &f.home,
                1,
                "test-session",
                second,
                &f.tmp.0.join("still-retained")
            )
            .is_ok()
        );
    }

    #[test]
    fn prune_preview_keeps_payload_shared_with_another_session() {
        let f = Fixture::new("codex");
        let second_main = "sessions/2026/01/02/rollout-2026-01-02T12-00-00-test-session2.jsonl";
        let source2 = Source {
            root: File::open(&f.provider_home).unwrap(),
            provider: "codex",
            session: "test-session2",
            main: second_main,
            project: "/example",
        };
        let mut original = vec![b'a'; CHUNK + 17];
        original[0] = b'z';
        let mut revised = original.clone();
        revised[0] = b'x';
        let first_path = f.provider_home.join(&f.main);
        let second_path = f.provider_home.join(second_main);
        fs::write(&first_path, &original).unwrap();
        f.capture(true).unwrap();
        let first_revision =
            list_revisions(&f.home, 1, "test-session", 0, 10, 16000).unwrap()["latest_revision"]
                .as_i64()
                .unwrap();
        fs::write(&first_path, &revised).unwrap();
        f.capture(true).unwrap();
        fs::write(&second_path, &original).unwrap();
        capture(&path(&f.home, 1), &source2, true).unwrap();
        let second_revision =
            list_revisions(&f.home, 1, "test-session2", 0, 10, 16000).unwrap()["latest_revision"]
                .as_i64()
                .unwrap();
        fs::write(&second_path, &revised).unwrap();
        capture(&path(&f.home, 1), &source2, true).unwrap();
        let db = db_at(&path(&f.home, 1), false).unwrap();
        let bytes: u64 = db
            .query_row(
                "SELECT coalesce(sum(length(data)),0) FROM history_blobs",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(bytes > 0);
        let listed = list(&f.home, 1, 0, 10, 16000).unwrap();
        assert_eq!(listed["items"][0]["retained_history_payload_bytes"], bytes);
        assert_eq!(listed["items"][1]["retained_history_payload_bytes"], bytes);
        let first_preview =
            cleanup_revisions(&f.home, 1, "test-session", first_revision, None, false).unwrap();
        assert_eq!(first_preview["releasable_payload_bytes"], 0);
        let stale =
            cleanup_revisions(&f.home, 1, "test-session2", second_revision, None, false).unwrap();
        assert_eq!(stale["releasable_payload_bytes"], 0);
        cleanup_revisions(
            &f.home,
            1,
            "test-session",
            first_revision,
            first_preview["preview_token"].as_str(),
            true,
        )
        .unwrap();
        let second_preview =
            cleanup_revisions(&f.home, 1, "test-session2", second_revision, None, false).unwrap();
        assert_eq!(second_preview["releasable_payload_bytes"], bytes);
        let error = cleanup_revisions(
            &f.home,
            1,
            "test-session2",
            second_revision,
            stale["preview_token"].as_str(),
            true,
        )
        .unwrap_err();
        assert_eq!(error.0, 409);
    }

    #[test]
    fn legacy_native_listing_reports_zero_retained_payload_before_migration() {
        let f = Fixture::new("codex");
        let store = path(&f.home, 1);
        let db = Connection::open(&store).unwrap();
        db.execute_batch(SCHEMA).unwrap();
        let data = b"synthetic legacy transcript";
        let hash = digest(&SHA256, data);
        let mut sig = Context::new(&SHA256);
        sig.update(hash.as_ref());
        let compressed = crate::compression::compress(data, 3).unwrap();
        db.execute(
            "INSERT INTO sessions(id,session,provider,project,version,transcript,captured,complete)
            VALUES(1,'test-session','codex','/example',NULL,?,1,1)",
            [&f.main],
        )
        .unwrap();
        db.execute("INSERT INTO files(session,path,size,dev,ino,modified,nanos,changed,changed_nanos,signature)
            VALUES(1,?,?,0,0,0,0,0,0,?)",params![f.main,data.len(),sig.finish().as_ref()]).unwrap();
        db.execute(
            "INSERT INTO chunks(session,path,seq,size,hash,data) VALUES(1,?,0,?,?,?)",
            params![f.main, data.len(), hash.as_ref(), compressed],
        )
        .unwrap();
        drop(db);
        assert_eq!(
            list(&f.home, 1, 0, 10, 16000).unwrap()["items"][0]["retained_history_payload_bytes"],
            0
        );
        validate_snapshot(&store).unwrap();
        let out = f.tmp.0.join("legacy");
        recover_revision(&f.home, 1, "test-session", 0, &out).unwrap();
        assert_eq!(fs::read(out.join(&f.main)).unwrap(), data);
    }
}
