use super::*;
use std::collections::BTreeMap;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS revisions(
 id INTEGER PRIMARY KEY AUTOINCREMENT, session INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
 captured INTEGER NOT NULL, complete INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS revisions_session ON revisions(session,id);
CREATE TABLE IF NOT EXISTS revision_files(
 revision INTEGER NOT NULL REFERENCES revisions(id) ON DELETE CASCADE, path TEXT NOT NULL,
 size INTEGER NOT NULL, signature BLOB NOT NULL, PRIMARY KEY(revision,path)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS revision_chunks(
 revision INTEGER NOT NULL, path TEXT NOT NULL, seq INTEGER NOT NULL, size INTEGER NOT NULL, hash BLOB NOT NULL,
 PRIMARY KEY(revision,path,seq), FOREIGN KEY(revision,path) REFERENCES revision_files(revision,path) ON DELETE CASCADE) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS revision_chunks_content ON revision_chunks(hash,size);
CREATE TABLE IF NOT EXISTS history_blobs(
 hash BLOB NOT NULL, size INTEGER NOT NULL, data BLOB NOT NULL, PRIMARY KEY(hash,size)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS native_changes(
 id INTEGER PRIMARY KEY AUTOINCREMENT, session INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
 before_revision INTEGER NOT NULL, revision INTEGER NOT NULL, path TEXT NOT NULL, kind TEXT NOT NULL,
 first_difference INTEGER NOT NULL, old_bytes INTEGER NOT NULL, new_bytes INTEGER NOT NULL,
 before_captured_at INTEGER NOT NULL, after_captured_at INTEGER NOT NULL,
 before_complete INTEGER NOT NULL, after_complete INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS native_changes_session ON native_changes(session,id);
CREATE TABLE IF NOT EXISTS history_state(session INTEGER PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
 generation INTEGER NOT NULL);";

#[derive(Clone, Debug)]
pub struct RevisionNotice {
    pub change_id: i64,
    pub revision: i64,
    pub previous: i64,
    pub changes: usize,
    pub kind: String,
    pub first_difference: u64,
}

#[derive(Clone)]
struct Delta {
    path: String,
    kind: &'static str,
    offset: u64,
    old: u64,
    new: u64,
}

impl Delta {
    fn conflicts(&self) -> bool {
        !matches!(self.kind, "append" | "added")
    }
}

pub(super) struct Plan {
    prior: Option<(i64, bool)>,
    old_revision: Option<i64>,
    deltas: Vec<Delta>,
    rewrite: bool,
}

impl Plan {
    pub(super) fn content_changed(&self, path: &str) -> bool {
        self.deltas
            .binary_search_by(|delta| delta.path.as_str().cmp(path))
            .is_ok()
    }
}

fn current_revision(db: &Connection, session: i64) -> io::Result<Option<i64>> {
    sql(db.query_row(
        "SELECT max(id) FROM revisions WHERE session=?",
        [session],
        |r| r.get(0),
    ))
}

fn old_chunk(
    db: &Connection,
    session: i64,
    path: &str,
    seq: u64,
) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let row = sql(db.query_row(
        "SELECT size,hash,length(data),CASE WHEN typeof(data)='blob' AND length(data) BETWEEN 1 AND ?4 THEN data END
         FROM chunks WHERE session=?1 AND path=?2 AND seq=?3",
        params![session,path,seq,CHUNK*2],
        |r| Ok((r.get::<_,usize>(0)?,r.get::<_,Vec<u8>>(1)?,r.get::<_,usize>(2)?,r.get::<_,Option<Vec<u8>>>(3)?)),
    ))?;
    if row.0 == 0 || row.0 > CHUNK || row.1.len() != 32 || !(1..=CHUNK * 2).contains(&row.2) {
        return Err(invalid("native backup has invalid chunk bounds"));
    }
    let compressed = row
        .3
        .ok_or_else(|| invalid("native backup has invalid chunk bounds"))?;
    let plain = crate::compression::decompress(&compressed, row.0)?;
    if digest(&SHA256, &plain).as_ref() != row.1 {
        return Err(invalid("native backup chunk failed verification"));
    }
    Ok((plain, compressed))
}

fn old_chunk_metadata(
    db: &Connection,
    session: i64,
    path: &str,
    seq: u64,
) -> io::Result<(usize, Vec<u8>)> {
    let (size, hash) = sql(db.query_row(
        "SELECT size,CASE WHEN typeof(hash)='blob' AND length(hash)=32 THEN hash END
         FROM chunks WHERE session=? AND path=? AND seq=?",
        params![session, path, seq],
        |r| Ok((r.get::<_, usize>(0)?, r.get::<_, Option<Vec<u8>>>(1)?)),
    ))?;
    let hash = hash.ok_or_else(|| invalid("native backup chunk failed verification"))?;
    if size == 0 || size > CHUNK {
        return Err(invalid("native backup has invalid chunk bounds"));
    }
    Ok((size, hash))
}

// The comparison streams one chunk at a time. A changed mtime alone does not
// create a content revision; a rewritten prefix followed by growth does.
fn inspect_file(
    db: &Connection,
    session: i64,
    source: &Source<'_>,
    path: &str,
    old: u64,
    expected: Stamp,
) -> io::Result<Option<Delta>> {
    let mut file = below(&source.root, Path::new(path), false)
        .map_err(|e| changed_if_missing(e, "compare-open", expected.0))?;
    let observed = stamp(&file.metadata()?);
    if observed != expected {
        return Err(session_changed_stamp(
            "compare-open-stamp",
            expected,
            observed,
        ));
    }
    let new = expected.0;
    let mut offset = None;
    let mut pos = 0u64;
    let mut buf = vec![0; CHUNK];
    while pos < old.min(new) {
        let seq = pos / CHUNK as u64;
        let (chunk_size, hash) = old_chunk_metadata(db, session, path, seq)?;
        let required = (old.min(new) - pos).min(CHUNK as u64) as usize;
        if chunk_size != (old - pos).min(CHUNK as u64) as usize {
            return Err(invalid("native backup has invalid chunk bounds"));
        }
        // Keep checking the old chunk layout after the first difference. The
        // capture pass reads and hashes the whole new file before publication.
        if offset.is_some() {
            pos += required as u64;
            continue;
        }
        file.read_exact(&mut buf[..required])
            .map_err(|e| changed_if_short(e, &file, "compare-read", expected.0))?;
        if required != chunk_size || digest(&SHA256, &buf[..required]).as_ref() != hash {
            let (plain, _) = old_chunk(db, session, path, seq)?;
            offset = plain[..required]
                .iter()
                .zip(&buf[..required])
                .position(|(a, b)| a != b)
                .map(|n| pos + n as u64);
        }
        pos += required as u64;
    }
    let observed = stamp(&file.metadata()?);
    if observed != expected {
        return Err(session_changed_stamp(
            "compare-read-stamp",
            expected,
            observed,
        ));
    }
    let first = offset.or_else(|| (old != new).then_some(old.min(new)));
    let Some(offset) = first else { return Ok(None) };
    let kind = if new < old && offset == new {
        "truncation"
    } else if new > old && offset == old {
        "append"
    } else {
        "rewrite"
    };
    Ok(Some(Delta {
        path: path.into(),
        kind,
        offset,
        old,
        new,
    }))
}

pub(super) fn prepare(
    db: &Connection,
    session: i64,
    source: &Source<'_>,
    current: &BTreeMap<String, Stamp>,
    prior: Option<(i64, bool)>,
) -> io::Result<Plan> {
    let Some((prior_at, prior_complete)) = prior else {
        return Ok(Plan {
            prior: None,
            old_revision: None,
            deltas: Vec::new(),
            rewrite: false,
        });
    };
    let old_revision = match current_revision(db, session)? {
        Some(id) => id,
        None => {
            sql(db.execute(
                "INSERT INTO revisions(session,captured,complete) VALUES(?,?,?)",
                params![session, prior_at, prior_complete],
            ))?;
            db.last_insert_rowid()
        }
    };
    let mut old = BTreeMap::new();
    let mut stmt = sql(db.prepare("SELECT path,size FROM files WHERE session=? ORDER BY path"))?;
    for row in sql(stmt.query_map([session], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?))
    }))? {
        let (path, size) = sql(row)?;
        old.insert(path, size);
    }
    drop(stmt);
    let mut deltas = Vec::new();
    for (path, stamp) in current {
        if let Some(size) = old.remove(path) {
            if let Some(delta) = inspect_file(db, session, source, path, size, *stamp)? {
                deltas.push(delta);
            }
        } else {
            deltas.push(Delta {
                path: path.clone(),
                kind: "added",
                offset: 0,
                old: 0,
                new: stamp.0,
            });
        }
    }
    for (path, size) in old {
        deltas.push(Delta {
            path,
            kind: "removed",
            offset: 0,
            old: size,
            new: 0,
        });
    }
    deltas.sort_by(|a, b| a.path.cmp(&b.path));
    let rewrite = deltas.iter().any(Delta::conflicts);
    if rewrite {
        sql(db.execute(
            "INSERT INTO revision_files(revision,path,size,signature)
            SELECT ?1,path,size,signature FROM files WHERE session=?2",
            params![old_revision, session],
        ))?;
        sql(db.execute(
            "INSERT INTO revision_chunks(revision,path,seq,size,hash)
            SELECT ?1,path,seq,size,hash FROM chunks WHERE session=?2",
            params![old_revision, session],
        ))?;
    }
    Ok(Plan {
        prior: Some((prior_at, prior_complete)),
        old_revision: Some(old_revision),
        deltas,
        rewrite,
    })
}

pub(super) fn archive_displaced(
    db: &Connection,
    session: i64,
    path: &str,
    seq: u64,
) -> io::Result<()> {
    let old: Option<(Vec<u8>, usize)> = sql(db
        .query_row(
            "SELECT hash,size FROM chunks WHERE session=? AND path=? AND seq=?",
            params![session, path, seq],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional())?;
    if let Some((hash, size)) = old {
        let (plain, compressed) = old_chunk(db, session, path, seq)?;
        if plain.len() != size || digest(&SHA256, &plain).as_ref() != hash {
            return Err(invalid("native backup chunk failed verification"));
        }
        let referenced: bool = sql(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM revision_chunks WHERE hash=? AND size=?)",
            params![hash, size],
            |r| r.get(0),
        ))?;
        if referenced {
            sql(db.execute(
                "INSERT OR IGNORE INTO history_blobs(hash,size,data) VALUES(?,?,?)",
                params![hash, size, compressed],
            ))?;
        }
    }
    Ok(())
}

pub(super) fn archive_trailing(
    db: &Connection,
    session: i64,
    path: &str,
    from: u64,
) -> io::Result<()> {
    let mut stmt = sql(
        db.prepare("SELECT seq FROM chunks WHERE session=? AND path=? AND seq>=? ORDER BY seq")
    )?;
    let seqs: Vec<u64> = sql(stmt.query_map(params![session, path, from], |r| r.get(0)))?
        .collect::<rusqlite::Result<_>>()
        .map_err(invalid)?;
    drop(stmt);
    for seq in seqs {
        archive_displaced(db, session, path, seq)?;
    }
    Ok(())
}

pub(super) fn archive_all(db: &Connection, session: i64, path: &str) -> io::Result<()> {
    archive_trailing(db, session, path, 0)
}

pub(super) fn finalize(
    db: &Connection,
    session: i64,
    plan: Plan,
    finished: bool,
    updated: bool,
    now: i64,
) -> io::Result<Option<RevisionNotice>> {
    if !updated {
        return Ok(None);
    }
    let old_id = plan.old_revision;
    let revision = match (plan.rewrite, old_id) {
        (false, Some(id)) => {
            sql(db.execute(
                "UPDATE revisions SET captured=?,complete=? WHERE id=?",
                params![now, finished, id],
            ))?;
            id
        }
        _ => {
            sql(db.execute(
                "INSERT INTO revisions(session,captured,complete) VALUES(?,?,?)",
                params![session, now, finished],
            ))?;
            db.last_insert_rowid()
        }
    };
    let mut notice = None;
    if let Some((old_at, old_complete)) = plan.prior {
        for d in &plan.deltas {
            if !plan.rewrite {
                let previous: Option<(i64, String, u64)> = sql(db
                    .query_row(
                        "SELECT id,kind,new_bytes FROM native_changes
                     WHERE session=? AND revision=? AND path=? ORDER BY id DESC LIMIT 1",
                        params![session, revision, d.path],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional())?;
                if let Some((id, kind, size)) = previous
                    && matches!(kind.as_str(), "append" | "added")
                    && size == d.old
                {
                    sql(db.execute("UPDATE native_changes SET new_bytes=?,after_captured_at=?,after_complete=? WHERE id=?",
                        params![d.new,now,finished,id]))?;
                    continue;
                }
            }
            sql(db.execute("INSERT INTO native_changes(session,before_revision,revision,path,kind,first_difference,old_bytes,new_bytes,before_captured_at,after_captured_at,before_complete,after_complete)
                VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
                params![session,old_id.unwrap(),revision,d.path,d.kind,d.offset,d.old,d.new,old_at,now,old_complete,finished]))?;
            // A checkpoint may append the transcript and rewrite a supporting
            // file. Point at the first conflict, independent of path order.
            if notice.is_none() && d.conflicts() {
                notice = Some(RevisionNotice {
                    change_id: db.last_insert_rowid(),
                    revision,
                    previous: old_id.unwrap(),
                    changes: plan.deltas.len(),
                    kind: d.kind.into(),
                    first_difference: d.offset,
                });
            }
        }
    }
    sql(bump_generation(db, session))?;
    Ok(notice)
}

fn bump_generation(db: &Connection, session: i64) -> rusqlite::Result<usize> {
    db.execute(
        "INSERT INTO history_state(session,generation) VALUES(?1,1)
        ON CONFLICT(session) DO UPDATE SET generation=generation+1",
        [session],
    )
}

fn history_reader(home: &Path, agent: i64) -> R<Connection> {
    read_db(&path(home, agent))
        .map_err(crate::archive::io)?
        .ok_or_else(|| app::not_found("agent has no captured native session"))
}

fn open_session(db: &Connection, session: &str) -> R<i64> {
    if !safe_session(session) {
        return Err(bad("invalid provider session identity"));
    }
    db.query_row("SELECT id FROM sessions WHERE session=?", [session], |r| {
        r.get(0)
    })
    .optional()?
    .ok_or_else(|| app::not_found("no captured native session with that ID"))
}

fn checked_page(after: i64, limit: usize, max_bytes: usize) -> R<()> {
    if after < 0 || !(1..=100).contains(&limit) {
        return Err(bad("after must be nonnegative and limit must be 1–100"));
    }
    crate::paging::validate_budget(max_bytes as i64)
}

fn page(items: Vec<Value>, more: bool, key: &str, latest: Option<i64>) -> Value {
    let next = more.then(|| items.last().unwrap()["id"].clone());
    let mut value = json!({"items":items,"has_more":more,"next_after":next});
    if let Some(id) = latest {
        value[key] = json!(id);
    }
    value
}

pub fn list_revisions(
    home: &Path,
    agent: i64,
    session: &str,
    after: i64,
    limit: usize,
    max_bytes: usize,
) -> R<Value> {
    checked_page(after, limit, max_bytes)?;
    let mut reader = history_reader(home, agent)?;
    let db = reader.transaction()?;
    let sid = open_session(&db, session)?;
    if !db.table_exists(None, "revisions")? {
        return Ok(json!({"items":[],"has_more":false,"next_after":null,"latest_revision":0}));
    }
    let latest = current_revision(&db, sid)
        .map_err(crate::archive::io)?
        .unwrap_or(0);
    let mut stmt = db.prepare(
        "SELECT r.id,r.captured,r.complete,
        CASE WHEN r.id=?2 THEN (SELECT count(*) FROM files WHERE session=?1)
             ELSE (SELECT count(*) FROM revision_files WHERE revision=r.id) END,
        CASE WHEN r.id=?2 THEN (SELECT coalesce(sum(size),0) FROM files WHERE session=?1)
             ELSE (SELECT coalesce(sum(size),0) FROM revision_files WHERE revision=r.id) END
        FROM revisions r WHERE r.session=?1 AND r.id>?3 ORDER BY r.id LIMIT ?4",
    )?;
    let rows = stmt.query_map(params![sid, latest, after, limit + 1], |r| {
        let id: i64 = r.get(0)?;
        Ok(
            json!({"id":id,"revision":id,"captured_at":r.get::<_,i64>(1)?,
            "complete":r.get::<_,bool>(2)?,"files":r.get::<_,i64>(3)?,
            "bytes":r.get::<_,u64>(4)?,"latest":id==latest}),
        )
    })?;
    let mut items = Vec::new();
    let mut bytes = 160usize;
    let mut more = false;
    for row in rows {
        let item = row?;
        let len = serde_json::to_vec(&item)
            .map_err(|e| Fail(500, e.to_string()))?
            .len()
            + 1;
        if items.len() == limit || bytes + len > max_bytes {
            if items.is_empty() {
                return Err(bad("increase max_bytes to fit native revision metadata"));
            }
            more = true;
            break;
        }
        bytes += len;
        items.push(item);
    }
    Ok(page(items, more, "latest_revision", Some(latest)))
}

pub fn list_changes(
    home: &Path,
    agent: i64,
    session: &str,
    after: i64,
    limit: usize,
    max_bytes: usize,
) -> R<Value> {
    checked_page(after, limit, max_bytes)?;
    let mut reader = history_reader(home, agent)?;
    let db = reader.transaction()?;
    let sid = open_session(&db, session)?;
    if !db.table_exists(None, "native_changes")? {
        return Ok(json!({"items":[],"has_more":false,"next_after":null}));
    }
    let mut stmt = db.prepare(
        "SELECT id,before_revision,revision,path,kind,first_difference,old_bytes,new_bytes,
        before_captured_at,after_captured_at,before_complete,after_complete,
        before_revision<>revision AND EXISTS(SELECT 1 FROM revisions r
          WHERE r.session=native_changes.session AND r.id=native_changes.before_revision)
        FROM native_changes WHERE session=? AND id>? ORDER BY id LIMIT ?",
    )?;
    let rows = stmt.query_map(params![sid, after, limit + 1], |r| {
        Ok(
            json!({"id":r.get::<_,i64>(0)?,"before_revision":r.get::<_,i64>(1)?,
            "revision":r.get::<_,i64>(2)?,"path":r.get::<_,String>(3)?,
            "kind":r.get::<_,String>(4)?,"first_difference":r.get::<_,u64>(5)?,
            "old_bytes":r.get::<_,u64>(6)?,"new_bytes":r.get::<_,u64>(7)?,
            "before_captured_at":r.get::<_,i64>(8)?,"after_captured_at":r.get::<_,i64>(9)?,
            "before_complete":r.get::<_,bool>(10)?,"after_complete":r.get::<_,bool>(11)?,
            "comparable":r.get::<_,bool>(12)?}),
        )
    })?;
    let mut items = Vec::new();
    let mut bytes = 128usize;
    let mut more = false;
    for row in rows {
        let item = row?;
        let len = serde_json::to_vec(&item)
            .map_err(|e| Fail(500, e.to_string()))?
            .len()
            + 1;
        if items.len() == limit || bytes + len > max_bytes {
            if items.is_empty() {
                return Err(bad("increase max_bytes to fit native change metadata"));
            }
            more = true;
            break;
        }
        bytes += len;
        items.push(item);
    }
    Ok(page(items, more, "latest_revision", None))
}

pub(super) fn selected_revision(db: &Connection, sid: i64, requested: i64) -> R<i64> {
    if requested < 0 {
        return Err(bad("revision must be nonnegative"));
    }
    if !db.table_exists(None, "revisions")? {
        return if requested == 0 {
            Ok(0)
        } else {
            Err(app::not_found("native revision unavailable"))
        };
    }
    let latest = current_revision(db, sid)
        .map_err(crate::archive::io)?
        .unwrap_or(0);
    let selected = if requested == 0 { latest } else { requested };
    if selected != 0
        && !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM revisions WHERE id=? AND session=?)",
            params![selected, sid],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(app::not_found("native revision unavailable"));
    }
    Ok(selected)
}

pub(super) fn revision_info(db: &Connection, sid: i64, selected: i64) -> R<(i64, bool)> {
    if selected == 0 {
        return Ok(db.query_row(
            "SELECT captured,complete FROM sessions WHERE id=?",
            [sid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?);
    }
    Ok(db.query_row(
        "SELECT captured,complete FROM revisions WHERE id=? AND session=?",
        params![selected, sid],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn historical_chunk(db: &Connection, hash: &[u8], size: usize) -> io::Result<Vec<u8>> {
    if hash.len() != 32 || size == 0 || size > CHUNK {
        return Err(invalid("native backup has invalid chunk bounds"));
    }
    let fetch = |table: &str| -> io::Result<Option<Vec<u8>>> {
        let q = format!(
            "SELECT CASE WHEN typeof(data)='blob' AND length(data) BETWEEN 1 AND ?3 THEN data END FROM {table} WHERE hash=?1 AND size=?2 LIMIT 1"
        );
        sql(db
            .query_row(&q, params![hash, size, CHUNK * 2], |r| {
                r.get::<_, Option<Vec<u8>>>(0)
            })
            .optional())
        .map(|v| v.flatten())
    };
    let compressed = fetch("history_blobs")?
        .or(fetch("chunks")?)
        .ok_or_else(|| invalid("native revision lacks a shared chunk"))?;
    let plain = crate::compression::decompress(&compressed, size)?;
    if digest(&SHA256, &plain).as_ref() != hash {
        return Err(invalid("native revision chunk failed verification"));
    }
    Ok(plain)
}

fn stream_historical_file(
    db: &Connection,
    revision: i64,
    path: &str,
    size: u64,
    signature: &[u8],
    out: &mut impl Write,
) -> io::Result<()> {
    if signature.len() != 32 || size > MAX_SESSION {
        return Err(invalid("invalid native revision file metadata"));
    }
    let mut stmt = sql(db.prepare(
        "SELECT seq,size,hash FROM revision_chunks WHERE revision=? AND path=? ORDER BY seq",
    ))?;
    let mut rows = sql(stmt.query(params![revision, path]))?;
    let mut n = 0u64;
    let mut sig = Context::new(&SHA256);
    while let Some(row) = sql(rows.next())? {
        let seq: u64 = sql(row.get(0))?;
        let count: usize = sql(row.get(1))?;
        let hash: Vec<u8> = sql(row.get(2))?;
        if n >= size || seq != n / CHUNK as u64 || count != (size - n).min(CHUNK as u64) as usize {
            return Err(invalid("native revision has invalid chunk bounds"));
        }
        let plain = historical_chunk(db, &hash, count)?;
        sig.update(&hash);
        out.write_all(&plain)?;
        n += count as u64;
    }
    if n != size || sig.finish().as_ref() != signature {
        return Err(invalid("native revision file failed verification"));
    }
    Ok(())
}

pub(super) fn materialize_selected(
    db: &Connection,
    m: &Manifest,
    selected: i64,
    root: Option<&Path>,
) -> io::Result<(usize, u64)> {
    let latest = if sql(db.table_exists(None, "revisions"))? {
        current_revision(db, m.id)?
    } else {
        None
    };
    if selected == 0 || latest == Some(selected) {
        return materialize(db, m, root);
    }
    if !valid_main(&m.provider, &m.session, &m.main) {
        return Err(invalid("invalid native transcript manifest"));
    }
    let mut stmt = sql(
        db.prepare("SELECT path,size,signature FROM revision_files WHERE revision=? ORDER BY path")
    )?;
    let mut rows = sql(stmt.query([selected]))?;
    let (mut count, mut bytes, mut main) = (0usize, 0u64, false);
    let mut paths = std::collections::HashSet::<PathBuf>::new();
    while let Some(row) = sql(rows.next())? {
        let path: String = sql(row.get(0))?;
        let size: u64 = sql(row.get(1))?;
        let signature: Vec<u8> = sql(row.get(2))?;
        count += 1;
        bytes = bytes
            .checked_add(size)
            .filter(|n| *n <= MAX_SESSION)
            .ok_or_else(|| invalid("native revision exceeds recovery limit"))?;
        if count > MAX_FILES || !allowed_file(&m.provider, &m.session, &m.main, &path) {
            return Err(invalid("invalid file in native revision"));
        }
        let name = Path::new(&path);
        if name.ancestors().skip(1).any(|p| paths.contains(p)) {
            return Err(invalid(
                "a native revision path is both a file and a directory",
            ));
        }
        paths.insert(name.to_owned());
        main |= path == m.main && size > 0;
        if let Some(root) = root {
            let output = root.join(&path);
            app::private_directory(output.parent().unwrap())?;
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(output)?;
            stream_historical_file(db, selected, &path, size, &signature, &mut out)?;
            out.sync_all()?;
        } else {
            stream_historical_file(db, selected, &path, size, &signature, &mut io::sink())?;
        }
    }
    if !main {
        return Err(invalid("native revision lacks its main transcript"));
    }
    Ok((count, bytes))
}

pub(super) fn validate_history(db: &Connection) -> io::Result<()> {
    let invalid_metadata:bool=sql(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM revisions WHERE id<=0 OR captured<0 OR complete NOT IN (0,1))
         OR EXISTS(SELECT 1 FROM revision_files WHERE typeof(path)!='text' OR length(CAST(path AS BLOB))>4096
           OR typeof(size)!='integer' OR size<0 OR size>?1 OR typeof(signature)!='blob' OR length(signature)!=32)
         OR EXISTS(SELECT 1 FROM revision_files GROUP BY revision HAVING count(*)>?4 OR sum(size)>?1)
         OR EXISTS(SELECT 1 FROM revision_chunks WHERE typeof(seq)!='integer' OR seq<0 OR
           typeof(size)!='integer' OR size NOT BETWEEN 1 AND ?2 OR typeof(hash)!='blob' OR length(hash)!=32)
         OR EXISTS(SELECT 1 FROM history_blobs WHERE typeof(size)!='integer' OR size NOT BETWEEN 1 AND ?2
           OR typeof(hash)!='blob' OR length(hash)!=32 OR typeof(data)!='blob' OR length(data) NOT BETWEEN 1 AND ?3)
         OR EXISTS(SELECT 1 FROM native_changes WHERE before_revision<=0 OR revision<=0 OR
           typeof(path)!='text' OR length(CAST(path AS BLOB))>4096 OR kind NOT IN ('append','added','rewrite','truncation','removed')
           OR first_difference<0 OR old_bytes<0 OR new_bytes<0 OR first_difference>max(old_bytes,new_bytes)
           OR before_captured_at<0 OR after_captured_at<0
           OR before_complete NOT IN (0,1) OR after_complete NOT IN (0,1))
         OR EXISTS(SELECT 1 FROM history_state WHERE generation<0)",
        params![MAX_SESSION,CHUNK,CHUNK*2,MAX_FILES],|r|r.get(0)))?;
    if invalid_metadata {
        return Err(invalid("invalid native revision metadata"));
    }
    let mut stmt = sql(db.prepare(
        "SELECT r.id,s.id,s.session,s.provider,s.transcript
        FROM revisions r JOIN sessions s ON s.id=r.session
        WHERE r.id<(SELECT max(id) FROM revisions WHERE session=r.session) ORDER BY r.id",
    ))?;
    let revisions = sql(stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            Manifest {
                id: r.get(1)?,
                session: r.get(2)?,
                provider: r.get(3)?,
                main: r.get(4)?,
            },
        ))
    }))?;
    for row in revisions {
        let (id, m) = sql(row)?;
        materialize_selected(db, &m, id, None)?;
    }
    let mut stmt = sql(db.prepare("SELECT hash,size FROM history_blobs"))?;
    let blobs = sql(stmt.query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, usize>(1)?))))?;
    for row in blobs {
        let (hash, size) = sql(row)?;
        historical_chunk(db, &hash, size)?;
    }
    Ok(())
}

fn file_size(db: &Connection, sid: i64, selected: i64, latest: i64, path: &str) -> R<Option<u64>> {
    let q = if selected == latest {
        "SELECT size FROM files WHERE session=? AND path=?"
    } else {
        "SELECT size FROM revision_files WHERE revision=? AND path=?"
    };
    Ok(db
        .query_row(
            q,
            params![if selected == latest { sid } else { selected }, path],
            |r| r.get(0),
        )
        .optional()?)
}

fn selected_chunk(
    db: &Connection,
    sid: i64,
    selected: i64,
    latest: i64,
    path: &str,
    seq: u64,
) -> io::Result<Vec<u8>> {
    if selected == latest {
        return old_chunk(db, sid, path, seq).map(|v| v.0);
    }
    let (size, hash): (usize, Vec<u8>) = sql(db.query_row(
        "SELECT size,hash FROM revision_chunks WHERE revision=? AND path=? AND seq=?",
        params![selected, path, seq],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ))?;
    historical_chunk(db, &hash, size)
}

fn window(
    db: &Connection,
    sid: i64,
    selected: i64,
    latest: i64,
    path: &str,
    range: std::ops::Range<u64>,
    size: u64,
) -> io::Result<Vec<u8>> {
    let mut result = Vec::with_capacity((range.end - range.start) as usize);
    let mut pos = range.start;
    let end = range.end.min(size);
    while pos < end {
        let seq = pos / CHUNK as u64;
        let chunk = selected_chunk(db, sid, selected, latest, path, seq)?;
        let begin = (pos % CHUNK as u64) as usize;
        if begin >= chunk.len() {
            return Err(invalid("native revision has invalid chunk bounds"));
        }
        let n = (end - pos).min((chunk.len() - begin) as u64) as usize;
        result.extend_from_slice(&chunk[begin..begin + n]);
        pos += n as u64;
    }
    Ok(result)
}

fn hex(data: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(data.len() * 2);
    for byte in data {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 15) as usize] as char);
    }
    out
}

pub fn compare_window(
    home: &Path,
    agent: i64,
    session: &str,
    revision: i64,
    path: &str,
    before: usize,
    after: usize,
) -> R<Value> {
    if !valid_relative(path) || before > 4096 || after > 4096 || before + after == 0 {
        return Err(bad(
            "specify a valid relative path and 1–4096 before/after bytes",
        ));
    }
    let mut reader = history_reader(home, agent)?;
    let db = reader.transaction()?;
    let sid = open_session(&db, session)?;
    let selected = selected_revision(&db, sid, revision)?;
    let latest = current_revision(&db, sid)
        .map_err(crate::archive::io)?
        .unwrap_or(0);
    let previous: i64 = db
        .query_row(
            "SELECT max(id) FROM revisions WHERE session=? AND id<?",
            params![sid, selected],
            |r| r.get::<_, Option<i64>>(0),
        )?
        .ok_or_else(|| app::not_found("no earlier native revision to compare"))?;
    let offset: u64 = db
        .query_row(
            "SELECT first_difference FROM native_changes
        WHERE session=? AND before_revision=? AND revision=? AND path=? ORDER BY id LIMIT 1",
            params![sid, previous, selected, path],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| app::not_found("path did not change in this native revision"))?;
    let old = file_size(&db, sid, previous, latest, path)?.unwrap_or(0);
    let new = file_size(&db, sid, selected, latest, path)?.unwrap_or(0);
    let (old_at, _) = revision_info(&db, sid, previous)?;
    let (new_at, _) = revision_info(&db, sid, selected)?;
    let start = offset.saturating_sub(before as u64);
    let range = start..start.saturating_add((before + after) as u64);
    let old_data =
        window(&db, sid, previous, latest, path, range.clone(), old).map_err(crate::archive::io)?;
    let new_data =
        window(&db, sid, selected, latest, path, range, new).map_err(crate::archive::io)?;
    Ok(
        json!({"before_revision":previous,"revision":selected,"path":path,
        "first_difference":offset,"old_bytes":old,"new_bytes":new,
        "before_captured_at":old_at,"after_captured_at":new_at,
        "before_start":start,"after_start":start,
        "before_hex":hex(&old_data),"after_hex":hex(&new_data)}),
    )
}

fn preview(db: &Connection, store: &Path, session: &str, through: i64) -> R<Value> {
    let sid = open_session(db, session)?;
    let latest = current_revision(db, sid)
        .map_err(crate::archive::io)?
        .unwrap_or(0);
    if through <= 0
        || through >= latest
        || !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM revisions WHERE id=? AND session=?)",
            params![through, sid],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(bad("through must identify an existing historical revision"));
    }
    // Displaced chunks are shared across sessions. A cleanup in another
    // session can change the amount released by this very same selection.
    let generation: i64 = db.query_row(
        "SELECT coalesce(sum(generation),0) FROM history_state",
        [],
        |r| r.get(0),
    )?;
    let (versions, bytes): (i64, u64) = db.query_row(
        "SELECT count(*),coalesce((SELECT sum(size) FROM revision_files
            WHERE revision IN (SELECT id FROM revisions WHERE session=?1 AND id<=?2)),0)
         FROM revisions WHERE session=?1 AND id<=?2",
        params![sid, through],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let releasable_payload_bytes: u64 = db.query_row(
        "SELECT coalesce(sum(length(h.data)),0) FROM history_blobs h
         WHERE EXISTS (SELECT 1 FROM revision_chunks c JOIN revisions r ON r.id=c.revision
             WHERE r.session=?1 AND r.id<=?2 AND c.hash=h.hash AND c.size=h.size)
         AND NOT EXISTS (SELECT 1 FROM revision_chunks c JOIN revisions r ON r.id=c.revision
             WHERE (r.session<>?1 OR r.id>?2) AND c.hash=h.hash AND c.size=h.size)",
        params![sid, through],
        |r| r.get(0),
    )?;
    let mut fingerprint = Context::new(&SHA256);
    fingerprint.update(store.as_os_str().as_bytes());
    fingerprint.update(&[0]);
    fingerprint.update(session.as_bytes());
    fingerprint.update(&[0]);
    for value in [sid, latest, through, generation, versions] {
        fingerprint.update(&value.to_be_bytes());
    }
    fingerprint.update(&bytes.to_be_bytes());
    fingerprint.update(&releasable_payload_bytes.to_be_bytes());
    Ok(json!({"through":through,"latest_revision":latest,
        "preview_token":hex(fingerprint.finish().as_ref()),
        "versions":versions,"bytes":bytes,
        "releasable_payload_bytes":releasable_payload_bytes}))
}

pub fn cleanup_revisions(
    home: &Path,
    agent: i64,
    session: &str,
    through: i64,
    expected_token: Option<&str>,
    confirm: bool,
) -> R<Value> {
    if !safe_session(session) {
        return Err(bad("invalid provider session identity"));
    }
    let store = path(home, agent);
    if !confirm {
        let mut reader = history_reader(home, agent)?;
        let db = reader.transaction()?;
        if !db.table_exists(None, "revisions")? {
            return Err(bad("no historical native revisions to clean up"));
        }
        return preview(&db, &store, session, through);
    }
    let expected = expected_token
        .filter(|v| !v.is_empty())
        .ok_or_else(|| bad("confirmed cleanup requires the preview token"))?;
    if !store.try_exists().map_err(crate::archive::io)? {
        return Err(app::not_found("agent has no captured native session"));
    }
    // Confirmation must never create a missing store or migrate an old one.
    let mut db = open_db(&store, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(crate::archive::io)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !tx.table_exists(None, "revisions")? {
        return Err(bad("no historical native revisions to clean up"));
    }
    let result = preview(&tx, &store, session, through)?;
    if result["preview_token"] != expected {
        return Err(crate::app::conflict(
            "native history changed; preview cleanup again",
        ));
    }
    let sid = open_session(&tx, session)?;
    tx.execute(
        "DELETE FROM revisions WHERE session=? AND id<=?",
        params![sid, through],
    )?;
    tx.execute("DELETE FROM history_blobs WHERE NOT EXISTS(
        SELECT 1 FROM revision_chunks WHERE revision_chunks.hash=history_blobs.hash AND revision_chunks.size=history_blobs.size)",[])?;
    bump_generation(&tx, sid)?;
    tx.commit()?;
    let mut result = result;
    result["cleaned"] = json!(true);
    Ok(result)
}
