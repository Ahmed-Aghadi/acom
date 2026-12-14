//! Reclaim only verified free pages in a stopped project's core database.
use super::*;
use ring::digest::{Context, SHA256};
use rusqlite::{Connection, OpenFlags, backup::Backup, backup::StepResult, ffi};
use std::os::unix::fs::MetadataExt;

const MIB: u64 = 1024 * 1024;
const MAX_DB_BYTES: u64 = 2048 * MIB;
const LARGE_CORE_THRESHOLD: u64 = 512 * MIB;
const MAX_SQLITE_LENGTH: i32 = 64 * MIB as i32;
const RECORD_LIMIT_ERROR: &str =
    "core exceeds the 64 MiB SQLite value or record limit for compacting databases over 512 MiB";
const MAX_OPERATION: Duration = Duration::from_secs(30);

struct Target {
    bytes: u64,
    page_size: u64,
    pages: u64,
    free: u64,
    physical: u64,
    minimum_temporary_bytes: u64,
    token: String,
}

fn minimum_temporary_bytes(size: u64) -> R<u64> {
    if size > MAX_DB_BYTES {
        return Err(conflict("core database exceeds the 2 GiB compact limit"));
    }
    // Snapshot, vacuumed copy and rollback journal, plus headroom.
    Ok(size * 3 + 64 * MIB)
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
    if !meta.file_type().is_file() || meta.nlink() != 1 {
        return Err(conflict("core database is linked or invalid"));
    }
    let minimum_temporary_bytes = minimum_temporary_bytes(meta.len())?;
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
        minimum_temporary_bytes,
        token,
    })
}

fn row(project: &str, name: &str, target: &Target) -> Value {
    json!({"action":"compact","project":project,"project_name":name,"kind":"compact",
        "category":"compact","database":"core","bytes":target.bytes,
        "estimated_bytes":target.bytes,"page_size":target.page_size,"pages":target.pages,
        "free_pages":target.free,"physical_before_bytes":target.physical,
        "estimated_physical_after_bytes":(target.pages-target.free).saturating_mul(target.page_size),
        "minimum_temporary_bytes":target.minimum_temporary_bytes})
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

fn enough_space(path: &Path, required: u64) -> R<()> {
    let c = CString::new(path.as_os_str().as_bytes()).map_err(|_| bad("invalid project path"))?;
    let mut info: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut info) } != 0 {
        return Err(crate::archive::io(std::io::Error::last_os_error()));
    }
    let available = (info.f_bavail as u64).saturating_mul(info.f_frsize as u64);
    if available < required {
        return Err(conflict(
            "not enough free space for compact staging and rollback journal",
        ));
    }
    Ok(())
}

struct Budget {
    started: Instant,
    large: bool,
}

impl Budget {
    fn new(source_bytes: u64) -> Self {
        Self {
            started: Instant::now(),
            large: source_bytes > LARGE_CORE_THRESHOLD,
        }
    }

    fn expired(&self) -> bool {
        self.started.elapsed() >= MAX_OPERATION
    }

    fn check(&self) -> R<()> {
        if self.expired() {
            return Err(conflict("core compact exceeded its time limit"));
        }
        Ok(())
    }

    // Integrity checks and sorts can do substantial work before yielding a
    // single row. Bound those too, including on the live project connection.
    fn sql<T>(&self, db: &Connection, operation: impl FnOnce() -> R<T>) -> R<T> {
        self.check()?;
        let result = self.with_limits(db, operation);
        self.check()?;
        result
    }

    fn with_limits<T>(&self, db: &Connection, operation: impl FnOnce() -> T) -> T {
        struct Restore<'a> {
            db: &'a Connection,
            length: Option<i32>,
        }
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                unsafe {
                    let db = self.db.handle();
                    ffi::sqlite3_progress_handler(db, 0, None, std::ptr::null_mut());
                    if let Some(length) = self.length {
                        ffi::sqlite3_limit(db, ffi::SQLITE_LIMIT_LENGTH, length);
                    }
                }
            }
        }
        // These connections are private or exclusively locked and have no
        // other progress handler. Unregister before the borrowed budget goes
        // out of scope, including on errors and unwinding.
        let mut restore = Restore { db, length: None };
        unsafe {
            let db = db.handle();
            if self.large {
                // SQLite can materialize an entire value even for a streaming
                // scan. Preserve existing support for large rows on small cores.
                let length = ffi::sqlite3_limit(db, ffi::SQLITE_LIMIT_LENGTH, -1);
                if length > MAX_SQLITE_LENGTH {
                    restore.length = Some(length);
                    ffi::sqlite3_limit(db, ffi::SQLITE_LIMIT_LENGTH, MAX_SQLITE_LENGTH);
                }
            }
            ffi::sqlite3_progress_handler(
                db,
                1000,
                Some(progress),
                self as *const Self as *mut libc::c_void,
            );
        }
        operation()
    }
}

fn backup(source: &Connection, destination: &mut Connection, budget: &Budget) -> R<()> {
    let backup = Backup::new(source, destination)?;
    loop {
        budget.check()?;
        match backup.step(128)? {
            StepResult::Done => return Ok(()),
            StepResult::More => {}
            _ => return Err(conflict("core database is busy during compact")),
        }
    }
}

unsafe extern "C" fn progress(context: *mut libc::c_void) -> libc::c_int {
    let budget = unsafe { &*(context as *const Budget) };
    i32::from(budget.expired())
}

fn compact_error(error: rusqlite::Error) -> Fail {
    if error.sqlite_error_code() == Some(rusqlite::ErrorCode::TooBig) {
        return conflict(RECORD_LIMIT_ERROR);
    }
    error.into()
}

fn digest_database(db: &Connection, budget: &Budget) -> R<String> {
    budget.sql(db, || digest_rows(db, budget))
}

fn digest_rows(db: &Connection, budget: &Budget) -> R<String> {
    // SQLite may return every column of a row at once even when the length
    // limit applies to each value separately. Inspect the on-disk payloads
    // without loading them. Keep per-page iteration for progress interrupts.
    if budget.large
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM dbstat('main') WHERE mx_payload>?1)",
            [MAX_SQLITE_LENGTH],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(conflict(RECORD_LIMIT_ERROR));
    }
    let integrity: String = db
        .query_row("PRAGMA main.integrity_check", [], |r| r.get(0))
        .map_err(compact_error)?;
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
    while let Some(item) = schemas.next().map_err(compact_error)? {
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
    }
    drop(schemas);
    drop(schema);
    let mut tables =
        db.prepare("SELECT name FROM main.sqlite_schema WHERE type='table' ORDER BY name")?;
    let mut names = tables.query([])?;
    while let Some(item) = names.next().map_err(compact_error)? {
        budget.check()?;
        let table: String = item.get(0)?;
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
        while let Some(item) = rows.next().map_err(compact_error)? {
            budget.check()?;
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
        if target.pages * target.page_size > LARGE_CORE_THRESHOLD {
            result["warning"] = json!(
                "Large database. Confirmation checks that each SQLite value, record and index entry fits in 64 MiB. Compaction can stop if verification takes too long."
            );
        }
        return Ok(result);
    }
    if token != Some(target.token.as_str()) {
        return Err(conflict("compact preview is stale; preview again"));
    }
    enough_space(&engine.home, target.minimum_temporary_bytes)?;
    let uuid = crate::harness::try_new_uuid().map_err(crate::archive::io)?;
    let snapshot = engine.home.join(format!(".compact-{uuid}-snapshot.db"));
    let vacuumed = engine.home.join(format!(".compact-{uuid}-vacuum.db"));
    reserve(&snapshot)?;
    let mut stages = Stages(vec![snapshot.clone()]);
    reserve(&vacuumed)?;
    stages.0.push(vacuumed.clone());
    let budget = Budget::new(target.pages * target.page_size);
    let mut copy = Connection::open_with_flags(
        &snapshot,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    backup(&st.db, &mut copy, &budget)?;
    let before = digest_database(&copy, &budget)?;
    budget.sql(&copy, || {
        copy.execute("VACUUM main INTO ?1", [vacuumed.to_string_lossy().as_ref()])
            .map_err(compact_error)
    })?;
    drop(copy);
    let compacted = Connection::open_with_flags(
        &vacuumed,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    let after = digest_database(&compacted, &budget)?;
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
    if digest_database(&st.db, &budget)? != before
        || geometry(&st.db, &path, project)?.token != target.token
    {
        return Err(conflict(
            "core changed during compact staging; core was not modified",
        ));
    }
    ws.require_running()?;
    backup(&compacted, &mut st.db, &budget)?;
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
    fn busy_publication_leaves_core_intact_and_removes_staging_files() {
        let f = Fixture::new();
        f.populate(false);
        let engine = f.workspace.lookup(&f.project).unwrap();
        let path = engine.home.join("acom.db");
        let preview = manage(&f.workspace, &f.project, None, "user").unwrap();
        assert!(preview.get("warning").is_none());
        let token = preview["preview_token"].as_str().unwrap();
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        engine.lock().db.busy_timeout(Duration::ZERO).unwrap();
        let before = fs::read(&path).unwrap();
        let error = manage(&f.workspace, &f.project, Some(token), "user").unwrap_err();
        assert_eq!(error.0, 409, "{error:?}");
        assert!(error.1.contains("busy"), "{error:?}");
        assert_eq!(before, fs::read(&path).unwrap());
        assert!(!fs::read_dir(&engine.home).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .as_bytes()
                .starts_with(b".compact-")
        }));
        blocker.execute_batch("ROLLBACK").unwrap();
        assert_eq!(
            manage(&f.workspace, &f.project, None, "user").unwrap(),
            preview
        );
    }

    #[test]
    fn compact_size_and_disk_boundaries() {
        assert_eq!(minimum_temporary_bytes(512 * MIB).unwrap(), 1600 * MIB);
        assert_eq!(
            minimum_temporary_bytes(512 * MIB + 1).unwrap(),
            1600 * MIB + 3
        );
        assert_eq!(minimum_temporary_bytes(2048 * MIB).unwrap(), 6208 * MIB);
        for bytes in [2048 * MIB + 1, u64::MAX] {
            let error = minimum_temporary_bytes(bytes).unwrap_err();
            assert_eq!(error.0, 409);
            assert!(error.1.contains("2 GiB"));
        }
    }

    fn length_limit(db: &Connection) -> i32 {
        unsafe { ffi::sqlite3_limit(db.handle(), ffi::SQLITE_LIMIT_LENGTH, -1) }
    }

    #[test]
    fn sqlite_interrupt_and_value_limits_are_scoped_to_verification() {
        let db = Connection::open_in_memory().unwrap();
        let original = length_limit(&db);
        assert!(original > MAX_SQLITE_LENGTH);
        let small = Budget::new(512 * MIB);
        assert_eq!(small.with_limits(&db, || length_limit(&db)), original);
        let mut large = Budget::new(512 * MIB + 1);
        assert_eq!(
            large.with_limits(&db, || length_limit(&db)),
            MAX_SQLITE_LENGTH
        );
        assert_eq!(length_limit(&db), original);

        // An expired callback must interrupt work inside SQLite, before any
        // row reaches Rust. A subsequent query must run without that callback.
        let query = || {
            db.query_row(
                "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<10000)
                 SELECT max(x) FROM n",
                [],
                |r| r.get::<_, i64>(0),
            )
        };
        large.started -= MAX_OPERATION;
        let error = large.with_limits(&db, query).unwrap_err();
        assert_eq!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::OperationInterrupted)
        );
        assert_eq!(length_limit(&db), original);
        assert_eq!(query().unwrap(), 10000);
    }

    #[test]
    fn verification_checks_its_budget_even_without_rows() {
        let db = Connection::open_in_memory().unwrap();
        let mut expired = Budget::new(0);
        expired.started -= MAX_OPERATION;
        let error = digest_database(&db, &expired).unwrap_err();
        assert_eq!(error.0, 409);
        assert!(error.1.contains("time limit"));
        digest_database(&db, &Budget::new(0)).unwrap();
    }

    #[test]
    #[ignore = "disk-backed compaction of a retained 65 MiB value"]
    fn retained_oversized_value_is_supported_only_on_small_cores() {
        let f = Fixture::new();
        let engine = f.workspace.lookup(&f.project).unwrap();
        {
            let st = engine.lock();
            st.db
                .execute_batch(
                    "CREATE TABLE fixture(id INTEGER PRIMARY KEY, body BLOB, extra BLOB);
                     INSERT INTO fixture VALUES(2,zeroblob(33*1048576),zeroblob(33*1048576));",
                )
                .unwrap();
            let original = length_limit(&st.db);
            let error = digest_database(&st.db, &Budget::new(512 * MIB + 1)).unwrap_err();
            assert_eq!(error.0, 409, "{error:?}");
            assert!(error.1.contains("64 MiB"), "{error:?}");
            assert_eq!(length_limit(&st.db), original);
            st.db
                .execute_batch(
                    "INSERT INTO fixture VALUES(1,zeroblob(65*1048576),NULL);
                     DELETE FROM fixture WHERE id=2;",
                )
                .unwrap();
        }
        let preview = manage(&f.workspace, &f.project, None, "user").unwrap();
        let token = preview["preview_token"].as_str().unwrap();
        assert_eq!(
            manage(&f.workspace, &f.project, Some(token), "user").unwrap()["applied"],
            true
        );
        let retained: u64 = engine
            .lock()
            .db
            .query_row("SELECT length(body) FROM fixture WHERE id=1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(retained, 65 * MIB);
    }

    #[test]
    #[ignore = "disk-backed compaction of a >512 MiB project, requires 2.5 GiB free"]
    fn compact_large_core() {
        let f = Fixture::new();
        let engine = f.workspace.lookup(&f.project).unwrap();
        let path = engine.home.join("acom.db");
        engine
            .lock()
            .db
            .execute_batch(
                "CREATE TABLE fixture(id INTEGER PRIMARY KEY, body BLOB);
                 WITH RECURSIVE ids(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM ids WHERE n<576)
                 INSERT INTO fixture SELECT n,zeroblob(1048576) FROM ids;
                 DELETE FROM fixture WHERE id%16=0;",
            )
            .unwrap();
        let bytes = fs::metadata(&path).unwrap().len();
        assert!(bytes > 512 * MIB);
        let preview = manage(&f.workspace, &f.project, None, "user").unwrap();
        assert_eq!(preview["minimum_temporary_bytes"], bytes * 3 + 64 * MIB);
        assert!(
            preview["warning"]
                .as_str()
                .is_some_and(|s| s.contains("64 MiB"))
        );
        let token = preview["preview_token"].as_str().unwrap();
        let started = Instant::now();
        let applied = manage(&f.workspace, &f.project, Some(token), "user").unwrap();
        let elapsed = started.elapsed();
        let after = fs::metadata(path).unwrap().len();
        eprintln!("compacted {bytes} to {after} bytes in {elapsed:?}");
        assert_eq!(applied["applied"], true);
        assert!(after < bytes);
        let retained: u64 = engine
            .lock()
            .db
            .query_row("SELECT sum(length(body)) FROM fixture", [], |r| r.get(0))
            .unwrap();
        assert_eq!(retained, 540 * MIB);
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
        let before = digest_database(&db, &Budget::new(0)).unwrap();
        db.execute("UPDATE locks SET rowid=9 WHERE name='c'", [])
            .unwrap();
        assert_ne!(before, digest_database(&db, &Budget::new(0)).unwrap());
    }
}
