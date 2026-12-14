//! Reclaim only verified free pages in a stopped project's core database.
use super::*;
use ring::digest::{Context, SHA256};
use rusqlite::{Connection, OpenFlags, backup::Backup, backup::StepResult};
use std::os::unix::fs::MetadataExt;

const MAX_DB_BYTES: u64 = 512 * 1024 * 1024;
const MAX_OPERATION: Duration = Duration::from_secs(30);

struct Target {
    bytes: u64,
    page_size: u64,
    pages: u64,
    free: u64,
    physical: u64,
    token: String,
}

fn physical(path: &Path) -> R<u64> {
    let mut total = 0_u64;
    for suffix in ["", "-journal", "-wal", "-shm"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        let file = PathBuf::from(name);
        match fs::symlink_metadata(file) {
            Ok(meta) if meta.file_type().is_file() && meta.nlink() == 1 => {
                total = total.saturating_add(meta.blocks().saturating_mul(512));
            }
            Ok(_) => {
                return Err(conflict(
                    "core database has an unexpected sidecar type or hard link",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && !suffix.is_empty() => {}
            Err(error) => return Err(crate::archive::io(error)),
        }
    }
    Ok(total)
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        write!(out, "{byte:02x}").unwrap();
    }
    out
}

fn hash_parts(parts: &[&[u8]]) -> String {
    let mut hash = Context::new(&SHA256);
    for part in parts {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    hex(hash.finish().as_ref())
}

fn geometry(db: &Connection, path: &Path, project: &str) -> R<Target> {
    let names = crate::app::rows(db, "PRAGMA database_list", [])?;
    if names.len() != 2
        || names[0]["name"] != "main"
        || names[1]["name"] != "global"
        || names[0]["file"] != path.to_string_lossy().as_ref()
    {
        return Err(conflict("core database has unexpected attachments"));
    }
    if !db.is_autocommit() {
        return Err(conflict("core database has an open transaction"));
    }
    // The attached account store is outside the backup. Refuse a busy or
    // unavailable attachment before taking the core snapshot.
    db.query_row("SELECT 1 FROM global.sqlite_schema LIMIT 1", [], |r| {
        r.get::<_, i64>(0)
    })?;
    let journal: String = db.query_row("PRAGMA main.journal_mode", [], |r| r.get(0))?;
    if journal != "delete" {
        return Err(conflict(
            "core database must use its expected rollback journal mode",
        ));
    }
    let meta = fs::symlink_metadata(path).map_err(crate::archive::io)?;
    if !meta.file_type().is_file() || meta.nlink() != 1 || meta.len() > MAX_DB_BYTES {
        return Err(conflict(
            "core database is linked, invalid, or exceeds the 512 MiB compact limit",
        ));
    }
    let page_size: i64 = db.query_row("PRAGMA main.page_size", [], |r| r.get(0))?;
    let pages: i64 = db.query_row("PRAGMA main.page_count", [], |r| r.get(0))?;
    let free: i64 = db.query_row("PRAGMA main.freelist_count", [], |r| r.get(0))?;
    if page_size <= 0
        || pages < 0
        || free < 0
        || free > pages
        || (pages as u64).saturating_mul(page_size as u64) != meta.len()
    {
        return Err(conflict(
            "core page geometry changed during compact inspection",
        ));
    }
    let bytes = (free as u64).saturating_mul(page_size as u64);
    let physical = physical(path)?;
    let token = hash_parts(&[
        b"acom-core-compact-v1",
        project.as_bytes(),
        &meta.dev().to_le_bytes(),
        &meta.ino().to_le_bytes(),
        &page_size.to_le_bytes(),
        &pages.to_le_bytes(),
        &free.to_le_bytes(),
    ]);
    Ok(Target {
        bytes,
        page_size: page_size as u64,
        pages: pages as u64,
        free: free as u64,
        physical,
        token,
    })
}

fn row(project: &str, name: &str, target: &Target) -> Value {
    json!({"action":"compact","project":project,"project_name":name,"kind":"compact",
        "category":"compact","database":"core","bytes":target.bytes,
        "estimated_bytes":target.bytes,"page_size":target.page_size,"pages":target.pages,
        "free_pages":target.free,"physical_before_bytes":target.physical,
        "estimated_physical_after_bytes":(target.pages-target.free).saturating_mul(target.page_size),
        "minimum_temporary_bytes":target.pages.saturating_mul(target.page_size).saturating_mul(3).saturating_add(64*1024*1024)})
}

pub(super) fn inventory(ws: &Workspace, project: Option<&str>) -> R<Inventory> {
    crate::workspace::require_directory(&ws.home.join("projects"))?;
    let engines = if let Some(id) = project {
        vec![(id.to_owned(), ws.lookup(id)?)]
    } else {
        ws.engines()
    };
    let mut result = Inventory::default();
    let started = Instant::now();
    for (id, engine) in engines {
        if result.scanned >= MAX_ENTRIES || started.elapsed() >= MAX_DURATION {
            result.limited = true;
            break;
        }
        result.scanned += 1;
        let st = match engine.st.try_lock() {
            Ok(st) => st,
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
            Err(TryLockError::WouldBlock) => {
                result.skipped += 1;
                continue;
            }
        };
        if crate::workspace::require_directory(&engine.home).is_err() {
            result.skipped += 1;
            continue;
        }
        let blocked = match require_stopped(&st) {
            Ok(()) => None,
            Err(Fail(409, message)) => Some(message),
            Err(_) => {
                result.skipped += 1;
                continue;
            }
        };
        let path = engine.home.join("acom.db");
        match (st.project(1), geometry(&st.db, &path, &id)) {
            (Ok((name, _)), Ok(target)) if target.free > 0 => {
                let mut item = row(&id, &name, &target);
                item["blocked"] = json!(blocked);
                result.rows.push(item);
            }
            (Ok(_), Ok(_)) => {}
            _ => result.skipped += 1,
        }
    }
    Ok(result)
}

struct Stages(Vec<PathBuf>);
impl Drop for Stages {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

fn reserve(path: &Path) -> R<()> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(crate::archive::io)?;
    Ok(())
}

fn enough_space(path: &Path, size: u64) -> R<()> {
    let c = CString::new(path.as_os_str().as_bytes()).map_err(|_| bad("invalid project path"))?;
    let mut info: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut info) } != 0 {
        return Err(crate::archive::io(std::io::Error::last_os_error()));
    }
    let available = (info.f_bavail as u64).saturating_mul(info.f_frsize as u64);
    if available < size.saturating_mul(3).saturating_add(64 * 1024 * 1024) {
        return Err(conflict(
            "not enough free space for compact staging and rollback journal",
        ));
    }
    Ok(())
}

fn backup(source: &Connection, destination: &mut Connection, started: Instant) -> R<()> {
    let backup = Backup::new(source, destination)?;
    loop {
        if started.elapsed() > MAX_OPERATION {
            return Err(conflict("core compact exceeded its time limit"));
        }
        match backup.step(128)? {
            StepResult::Done => return Ok(()),
            StepResult::More => {}
            _ => return Err(conflict("core database is busy during compact")),
        }
    }
}

unsafe extern "C" fn progress(context: *mut libc::c_void) -> libc::c_int {
    let started = unsafe { &*(context as *const Instant) };
    i32::from(started.elapsed() > MAX_OPERATION)
}

fn vacuum(source: &Connection, destination: &Path, started: &Instant) -> R<()> {
    unsafe {
        rusqlite::ffi::sqlite3_progress_handler(
            source.handle(),
            1000,
            Some(progress),
            started as *const Instant as *mut libc::c_void,
        );
    }
    let result = source.execute(
        "VACUUM main INTO ?1",
        [destination.to_string_lossy().as_ref()],
    );
    unsafe {
        rusqlite::ffi::sqlite3_progress_handler(source.handle(), 0, None, std::ptr::null_mut());
    }
    result?;
    if started.elapsed() > MAX_OPERATION {
        return Err(conflict("core vacuum exceeded its time limit"));
    }
    Ok(())
}

fn digest_database(db: &Connection, started: Instant) -> R<String> {
    let integrity: String = db.query_row("PRAGMA main.integrity_check", [], |r| r.get(0))?;
    if integrity != "ok" {
        return Err(conflict("core integrity check failed"));
    }
    let mut digest = Context::new(&SHA256);
    for pragma in ["PRAGMA main.application_id", "PRAGMA main.user_version"] {
        let value: i64 = db.query_row(pragma, [], |r| r.get(0))?;
        digest.update(&value.to_le_bytes());
    }
    let mut schema = db.prepare(
        "SELECT type,name,tbl_name,sql FROM main.sqlite_schema ORDER BY type,name,tbl_name",
    )?;
    let mut schemas = schema.query([])?;
    let mut tables = Vec::new();
    while let Some(item) = schemas.next()? {
        for column in 0..4 {
            let value: Option<String> = item.get(column)?;
            if let Some(value) = value {
                digest.update(&(value.len() as u64).to_le_bytes());
                digest.update(value.as_bytes());
                if column == 3 && value.to_ascii_uppercase().contains("CREATE VIRTUAL TABLE") {
                    return Err(conflict("virtual tables cannot be compacted safely"));
                }
            } else {
                digest.update(&u64::MAX.to_le_bytes());
            }
        }
        let kind: String = item.get(0)?;
        if kind == "table" {
            tables.push(item.get::<_, String>(1)?);
        }
    }
    drop(schemas);
    drop(schema);
    for table in tables {
        if started.elapsed() > MAX_OPERATION {
            return Err(conflict("core verification exceeded its time limit"));
        }
        let quoted = format!("\"{}\"", table.replace('"', "\"\""));
        let without_rowid: bool = db.query_row(
            "SELECT wr FROM pragma_table_list WHERE schema='main' AND name=?1",
            [&table],
            |r| r.get::<_, i64>(0),
        )? != 0;
        digest.update(table.as_bytes());
        digest.update(&[u8::from(without_rowid)]);
        let sql = if without_rowid {
            format!("SELECT * FROM main.{quoted} ORDER BY {}", {
                let cols: i64 = db.query_row(
                    "SELECT count(*) FROM pragma_table_info(?1)",
                    [&table],
                    |r| r.get(0),
                )?;
                (1..=cols)
                    .map(|n| n.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            })
        } else {
            format!("SELECT rowid,* FROM main.{quoted} ORDER BY rowid")
        };
        let mut statement = db.prepare(&sql)?;
        let columns = statement.column_count();
        let mut rows = statement.query([])?;
        while let Some(item) = rows.next()? {
            if started.elapsed() > MAX_OPERATION {
                return Err(conflict("core verification exceeded its time limit"));
            }
            digest.update(&[0x52]);
            for column in 0..columns {
                use rusqlite::types::ValueRef;
                match item.get_ref(column)? {
                    ValueRef::Null => digest.update(&[0]),
                    ValueRef::Integer(v) => {
                        digest.update(&[1]);
                        digest.update(&v.to_le_bytes());
                    }
                    ValueRef::Real(v) => {
                        digest.update(&[2]);
                        digest.update(&v.to_bits().to_le_bytes());
                    }
                    ValueRef::Text(v) => {
                        digest.update(&[3]);
                        digest.update(&(v.len() as u64).to_le_bytes());
                        digest.update(v);
                    }
                    ValueRef::Blob(v) => {
                        digest.update(&[4]);
                        digest.update(&(v.len() as u64).to_le_bytes());
                        digest.update(v);
                    }
                }
            }
        }
        digest.update(&[0x45]);
    }
    Ok(hex(digest.finish().as_ref()))
}

pub(super) fn manage(ws: &Workspace, project: &str, token: Option<&str>, _by: &str) -> R<Value> {
    let engine = ws.lookup(project)?;
    let mut st = engine.lock();
    require_stopped(&st)?;
    crate::workspace::require_directory(&ws.home.join("projects"))?;
    crate::workspace::require_directory(&engine.home)?;
    let path = engine.home.join("acom.db");
    let target = geometry(&st.db, &path, project)?;
    let (name, _) = st.project(1)?;
    let mut result = row(project, &name, &target);
    if target.free == 0 {
        return Err(conflict("core has no free pages to compact"));
    }
    if token.is_none() {
        result["preview"] = json!(true);
        result["preview_token"] = json!(target.token);
        return Ok(result);
    }
    if token != Some(target.token.as_str()) {
        return Err(conflict("compact preview is stale; preview again"));
    }
    enough_space(&engine.home, target.pages.saturating_mul(target.page_size))?;
    let uuid = crate::harness::try_new_uuid().map_err(crate::archive::io)?;
    let snapshot = engine.home.join(format!(".compact-{uuid}-snapshot.db"));
    let vacuumed = engine.home.join(format!(".compact-{uuid}-vacuum.db"));
    reserve(&snapshot)?;
    let mut stages = Stages(vec![snapshot.clone()]);
    reserve(&vacuumed)?;
    stages.0.push(vacuumed.clone());
    let started = Instant::now();
    let mut copy = Connection::open_with_flags(
        &snapshot,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    backup(&st.db, &mut copy, started)?;
    let before = digest_database(&copy, started)?;
    vacuum(&copy, &vacuumed, &started)?;
    let compacted = Connection::open_with_flags(
        &vacuumed,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    let after = digest_database(&compacted, started)?;
    if before != after {
        return Err(conflict(
            "vacuum changed core schema, records, or public rowids; core was not modified",
        ));
    }
    let replacement_size = fs::symlink_metadata(&vacuumed)
        .map_err(crate::archive::io)?
        .len();
    if replacement_size >= target.pages.saturating_mul(target.page_size) {
        return Err(conflict(
            "the verified database would not be smaller; no change made",
        ));
    }
    if digest_database(&st.db, started)? != before {
        return Err(conflict(
            "core changed during compact staging; core was not modified",
        ));
    }
    backup(&compacted, &mut st.db, started)?;
    result["preview"] = json!(false);
    result["applied"] = json!(true);
    match st
        .db
        .query_row("PRAGMA main.freelist_count", [], |r| r.get::<_, i64>(0))
    {
        Ok(0) => {}
        Ok(remaining) => {
            result["warning"] = json!(format!("Core compacted, but {remaining} free pages remain"))
        }
        Err(error) => {
            result["warning"] = json!(format!(
                "Core compacted, but free pages could not be checked: {error}"
            ))
        }
    }
    match physical(&path) {
        Ok(after) => {
            result["physical_after_bytes"] = json!(after);
            result["reclaimed_physical_bytes"] = json!(target.physical.saturating_sub(after));
        }
        Err(error) => {
            result["warning"] = json!(format!(
                "Core compacted, but physical size could not be checked: {}",
                error.1
            ))
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    struct Fixture {
        home: PathBuf,
        workspace: std::sync::Arc<Workspace>,
        project: String,
    }
    impl Fixture {
        fn new() -> Self {
            let home = std::env::temp_dir()
                .join(format!("acom-compact-test-{}", crate::harness::new_uuid()));
            fs::create_dir_all(home.join("source")).unwrap();
            let workspace =
                Workspace::open(home.join("home"), "http://localhost:1".into()).unwrap();
            let project = workspace
                .add(home.join("source").to_str().unwrap(), "user")
                .unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned();
            Self {
                home,
                workspace,
                project,
            }
        }
        fn populate(&self, implicit: bool) -> (i64, u64) {
            let engine = self.workspace.lookup(&self.project).unwrap();
            let mut st = engine.lock();
            let table = if implicit { "implicit" } else { "explicit" };
            st.db
                .execute_batch(&format!(
                    "CREATE TABLE {table}(id INTEGER{} , body BLOB)",
                    if implicit { "" } else { " PRIMARY KEY" }
                ))
                .unwrap();
            let tx = st.db.transaction().unwrap();
            for n in 0..80_i64 {
                tx.execute(
                    &format!("INSERT INTO {table}(id,body) VALUES(?1,?2)"),
                    params![n, vec![n as u8; 4096]],
                )
                .unwrap();
            }
            tx.commit().unwrap();
            st.db
                .execute(
                    &format!("DELETE FROM {table} WHERE id BETWEEN 20 AND 60"),
                    [],
                )
                .unwrap();
            let rowid = st
                .db
                .query_row(&format!("SELECT rowid FROM {table} WHERE id=61"), [], |r| {
                    r.get(0)
                })
                .unwrap();
            let free: i64 = st
                .db
                .query_row("PRAGMA main.freelist_count", [], |r| r.get(0))
                .unwrap();
            assert!(free > 0);
            (rowid, free as u64)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.home);
        }
    }

    #[test]
    fn reclaims_explicit_key_pages_without_changing_rows() {
        let f = Fixture::new();
        let (rowid, free) = f.populate(false);
        let inventory = inventory(&f.workspace, Some(&f.project)).unwrap();
        assert_eq!(inventory.rows.len(), 1);
        assert_eq!(inventory.rows[0]["database"], "core");
        assert_eq!(inventory.rows[0]["bytes"], free * 4096);
        let preview = manage(&f.workspace, &f.project, None, "user").unwrap();
        let token = preview["preview_token"].as_str().unwrap();
        {
            let engine = f.workspace.lookup(&f.project).unwrap();
            engine
                .lock()
                .db
                .execute(
                    "UPDATE view_revisions SET value=value+1 WHERE name='agents'",
                    [],
                )
                .unwrap();
        }
        assert_eq!(
            manage(&f.workspace, &f.project, None, "user").unwrap()["preview_token"],
            token
        );
        let applied = manage(&f.workspace, &f.project, Some(token), "user").unwrap();
        assert_eq!(applied["applied"], true);
        let engine = f.workspace.lookup(&f.project).unwrap();
        let st = engine.lock();
        let saved: i64 = st
            .db
            .query_row("SELECT rowid FROM explicit WHERE id=61", [], |r| r.get(0))
            .unwrap();
        let after: i64 = st
            .db
            .query_row("PRAGMA main.freelist_count", [], |r| r.get(0))
            .unwrap();
        assert_eq!(saved, rowid);
        assert_eq!(after, 0);
    }

    #[test]
    fn preserves_implicit_rowid_gaps() {
        let f = Fixture::new();
        let (rowid, _) = f.populate(true);
        let engine = f.workspace.lookup(&f.project).unwrap();
        let lock_rowid = {
            let st = engine.lock();
            for name in ["compact-a", "compact-b", "compact-c"] {
                st.db
                    .execute(
                        "INSERT INTO locks(project,name,about,created_at) VALUES(1,?1,'fixture',1)",
                        [name],
                    )
                    .unwrap();
            }
            st.db
                .execute("DELETE FROM locks WHERE name='compact-b'", [])
                .unwrap();
            st.db
                .query_row("SELECT rowid FROM locks WHERE name='compact-c'", [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap()
        };
        let preview = manage(&f.workspace, &f.project, None, "user").unwrap();
        let token = preview["preview_token"].as_str().unwrap();
        assert_eq!(
            manage(&f.workspace, &f.project, Some(token), "user").unwrap()["applied"],
            true
        );
        let engine = f.workspace.lookup(&f.project).unwrap();
        let st = engine.lock();
        let saved: i64 = st
            .db
            .query_row("SELECT rowid FROM implicit WHERE id=61", [], |r| r.get(0))
            .unwrap();
        let saved_lock: i64 = st
            .db
            .query_row("SELECT rowid FROM locks WHERE name='compact-c'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let after: i64 = st
            .db
            .query_row("PRAGMA main.freelist_count", [], |r| r.get(0))
            .unwrap();
        assert_eq!(saved, rowid);
        assert_eq!(saved_lock, lock_rowid);
        assert_eq!(after, 0);
        drop(st);
        assert_eq!(
            manage(&f.workspace, &f.project, Some("wrong"), "user")
                .unwrap_err()
                .0,
            409
        );
    }

    #[test]
    fn verification_detects_a_public_rowid_change() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE locks(project INTEGER, name TEXT, PRIMARY KEY(project,name));
            INSERT INTO locks VALUES(1,'a'); INSERT INTO locks VALUES(1,'b');
            INSERT INTO locks VALUES(1,'c'); DELETE FROM locks WHERE name='b';",
        )
        .unwrap();
        let before = digest_database(&db, Instant::now()).unwrap();
        db.execute("UPDATE locks SET rowid=9 WHERE name='c'", [])
            .unwrap();
        assert_ne!(before, digest_database(&db, Instant::now()).unwrap());
    }
}
