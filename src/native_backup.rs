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

fn db_at(path: &Path, writable: bool) -> io::Result<Connection> {
    let flags = if writable {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let db = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NOFOLLOW)
        .map_err(invalid)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON")
        .map_err(invalid)?;
    if writable {
        if !db.table_exists(None, "sessions").map_err(invalid)? {
            db.execute_batch("PRAGMA page_size=2048").map_err(invalid)?;
        }
        // Returning freed pages at commit also bounds the on-disk and exported
        // backup when a provider truncates a transcript or removes sidecars.
        db.execute_batch("PRAGMA auto_vacuum=FULL")
            .map_err(invalid)?;
        db.execute_batch(SCHEMA).map_err(invalid)?;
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
) -> io::Result<bool> {
    let mut f = below(&source.root, Path::new(name), false)?;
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
        return Err(session_changed());
    }
    // Growth alone cannot distinguish an append from a rewritten prefix plus
    // an append. Verify changed source files before publishing, but only write
    // chunks whose bytes changed.
    if prior == Some(before) {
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
        f.read_exact(&mut buf[..len])?;
        let hash = digest(&SHA256, &buf[..len]);
        signature.update(hash.as_ref());
        let seq = pos / CHUNK as u64;
        let prior = sql(previous_hash
            .query_row(params![sid, name, seq], |r| r.get::<_, Vec<u8>>(0))
            .optional())?;
        if prior.as_deref() != Some(hash.as_ref()) {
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
    if stamp(&f.metadata()?) != before {
        return Err(session_changed());
    }
    sql(tx.execute(
        "DELETE FROM chunks WHERE session=? AND path=? AND seq>=?",
        params![sid, name, size.div_ceil(CHUNK as u64)],
    ))?;
    sql(tx.execute("UPDATE files SET size=?,dev=?,ino=?,modified=?,nanos=?,changed=?,changed_nanos=?,signature=? WHERE session=? AND path=?",
        params![size,before.1,before.2,before.3,before.4,before.5,before.6,signature.finish().as_ref(),sid,name]))?;
    Ok(true)
}

fn capture(store: &Path, source: &Source<'_>, finished: bool) -> io::Result<()> {
    if !valid_main(source.provider, source.session, source.main) {
        return Err(invalid("unrecognized native transcript location"));
    }
    let mut main = below(&source.root, Path::new(source.main), false)?;
    let files = source_files(source)?;
    let mut db = db_at(store, true)?;
    let tx = sql(db.transaction())?;
    let prior = sql(tx
        .query_row(
            "SELECT id,complete,version,transcript FROM sessions WHERE session=?",
            [source.session],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, bool>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional())?;
    if prior.as_ref().is_some_and(|(_, _, _, p)| p != source.main) {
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
    let mut changed = false;
    for (name, expected) in &files {
        changed |= capture_file(&tx, id, source, name, *expected)?;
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
        sql(tx.execute(
            "DELETE FROM files WHERE session=? AND path=?",
            params![id, path],
        ))?;
        changed = true;
    }
    if changed || !was_complete && finished {
        if source_files(source)? != files {
            return Err(session_changed());
        }
        sql(tx.execute(
            "UPDATE sessions SET captured=?,complete=?,version=? WHERE id=?",
            params![app::now(), finished, known, id],
        ))?;
    }
    sql(tx.commit())?;
    Ok(())
}

#[derive(Debug)]
struct SessionChanged;

impl std::fmt::Display for SessionChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("native session changed during capture")
    }
}

impl std::error::Error for SessionChanged {}

fn session_changed() -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, SessionChanged)
}

fn retry_changed_capture(mut attempt: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let started = Instant::now();
    for _ in 1..CAPTURE_ATTEMPTS {
        let Err(error) = attempt() else {
            return Ok(());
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
) -> io::Result<()> {
    if !safe_session(session) {
        return Err(invalid("invalid provider session identity"));
    }
    let Some(root) = provider_home(provider) else {
        return Ok(());
    };
    let Some(path_on_disk) = source
        .map(Path::to_owned)
        .or_else(|| crate::harness::history_file(provider, session))
    else {
        return Ok(());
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
    if let Some(db) = read_db(&path(home, agent)).map_err(crate::archive::io)? {
        let mut stmt=db.prepare("SELECT s.id,s.session,s.provider,s.version,s.project,s.transcript,s.captured,s.complete,
            count(f.path),coalesce(sum(f.size),0) FROM sessions s LEFT JOIN files f ON f.session=s.id
            WHERE s.id>? GROUP BY s.id ORDER BY s.id LIMIT ?")?;
        let rows=stmt.query_map(params![after,limit+1],|r|Ok(json!({
            "id":r.get::<_,i64>(0)?,"session":r.get::<_,String>(1)?,"provider":r.get::<_,String>(2)?,
            "provider_version":r.get::<_,Option<String>>(3)?,"project_path":r.get::<_,String>(4)?,
            "transcript":r.get::<_,String>(5)?,"captured_at":r.get::<_,i64>(6)?,
            "status":if r.get::<_,bool>(7)?{"captured"}else{"in_progress"},
            "files":r.get::<_,usize>(8)?,"bytes":r.get::<_,u64>(9)?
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
    complete: bool,
}
fn manifest(row: &rusqlite::Row<'_>) -> rusqlite::Result<Manifest> {
    Ok(Manifest {
        id: row.get(0)?,
        session: row.get(1)?,
        provider: row.get(2)?,
        main: row.get(3)?,
        complete: row.get(4)?,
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

pub fn recover(home: &Path, agent: i64, session: &str, destination: &Path) -> R<Value> {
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
    let stage = Stage::new(&handle)?;
    let (files, bytes) = materialize(&tx, &m, Some(&stage.0)).map_err(crate::archive::io)?;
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
    let mut result = json!({"recovered":true,"session":session,"provider":m.provider,"status":if m.complete{"captured"}else{"in_progress"},"destination":target,"transcript":target.join(&m.main),"files":files,"bytes":bytes});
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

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
                let error = capture_file(&tx, sid, &source, &f.main, expected).unwrap_err();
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
                assert!(capture_file(&tx, sid, &source, &f.main, expected[&f.main])?);
                let error = capture_file(
                    &tx,
                    sid,
                    &source,
                    sidecar.to_str().unwrap(),
                    expected[sidecar.to_str().unwrap()],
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
                            capture_file(&tx, sid, &source, &changing.main, expected).unwrap_err();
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
            Err(io::Error::from(io::ErrorKind::WouldBlock))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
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
            Err(session_changed())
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
            Err(io::Error::new(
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
            Err(session_changed())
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
        fs::remove_file(dir.join("removed")).unwrap();
        f.capture(true).unwrap();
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
    fn removed_native_artifacts_release_disk_space() {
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
}
