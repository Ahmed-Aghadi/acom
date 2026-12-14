//! Reclaim only verified free pages in a stopped project's core database.
use super::*;
use ring::digest::{Context, SHA256};
use rusqlite::{Connection, OpenFlags, backup::Backup, backup::StepResult, ffi};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) mod jobs;
use jobs::Progress;

const MIB: u64 = 1024 * 1024;
const BACKGROUND_THRESHOLD: u64 = 2048 * MIB;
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
    version: String,
}

fn minimum_temporary_bytes(size: u64) -> R<u64> {
    // Snapshot, vacuumed copy and rollback journal, plus headroom.
    size.checked_mul(3)
        .and_then(|bytes| bytes.checked_add(64 * MIB))
        .ok_or_else(|| conflict("core staging space estimate is too large"))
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
    // A queued project may be reached a long time after confirmation. Even
    // writes that reused an existing page invalidate that queued review.
    let version = hash_parts(&[
        token.as_bytes(),
        &meta.mtime().to_le_bytes(),
        &meta.mtime_nsec().to_le_bytes(),
        &meta.ctime().to_le_bytes(),
        &meta.ctime_nsec().to_le_bytes(),
    ]);
    Ok(Target {
        bytes,
        page_size: page_size as u64,
        pages: pages as u64,
        free: free as u64,
        physical,
        minimum_temporary_bytes,
        token,
        version,
    })
}

fn row(project: &str, name: &str, target: &Target) -> Value {
    json!({"action":"compact","project":project,"project_name":name,"kind":"compact",
        "category":"compact","database":"core","bytes":target.bytes,
        "estimated_bytes":target.bytes,"page_size":target.page_size,"pages":target.pages,
        "database_bytes":target.pages*target.page_size,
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
    // Brief lock holds from the dashboard and the once-per-second tick should
    // rarely hide stopped projects. Bound retries for the entire scan too.
    let mut retries_left = 64;
    'projects: for (id, engine) in engines {
        if result.scanned >= MAX_ENTRIES || started.elapsed() >= MAX_DURATION {
            result.limited = true;
            break;
        }
        result.scanned += 1;
        let mut attempts = 0;
        let st = loop {
            match engine.st.try_lock() {
                Ok(st) => break st,
                Err(TryLockError::Poisoned(error)) => break error.into_inner(),
                Err(TryLockError::WouldBlock) => {
                    if attempts >= 8 || retries_left == 0 || started.elapsed() >= MAX_DURATION {
                        result.skipped += 1;
                        continue 'projects;
                    }
                    retries_left -= 1;
                    attempts += 1;
                    std::thread::sleep(Duration::from_millis(1));
                }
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

const STAGE_PREFIX: &str = ".compact-stage-";
const STAGE_MARKER: &str = "owner";
const STAGE_FILES: &[&str] = &[
    STAGE_MARKER,
    "snapshot.db",
    "snapshot.db-journal",
    "snapshot.db-wal",
    "snapshot.db-shm",
    "vacuum.db",
    "vacuum.db-journal",
    "vacuum.db-wal",
    "vacuum.db-shm",
];

struct Stages(PathBuf);
impl Drop for Stages {
    fn drop(&mut self) {
        let _ = remove_stage(&self.0);
    }
}

fn stage_marker(uuid: &str, source: &fs::Metadata) -> String {
    format!(
        "acom-core-stage-v1\n{uuid}\n{}\n{}\n",
        source.dev(),
        source.ino()
    )
}

fn create_stage(home: &Path, source: &Path, uuid: &str) -> R<(Stages, PathBuf, PathBuf)> {
    let meta = fs::symlink_metadata(source).map_err(crate::archive::io)?;
    if !meta.file_type().is_file() || meta.nlink() != 1 {
        return Err(conflict("core database is linked or invalid"));
    }
    let dir = home.join(format!("{STAGE_PREFIX}{uuid}"));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(crate::archive::io)?;
    let stages = Stages(dir.clone());
    let marker = dir.join(STAGE_MARKER);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&marker)
        .map_err(crate::archive::io)?;
    file.write_all(stage_marker(uuid, &meta).as_bytes())
        .map_err(crate::archive::io)?;
    file.sync_all().map_err(crate::archive::io)?;
    fs::File::open(&dir)
        .and_then(|file| file.sync_all())
        .map_err(crate::archive::io)?;
    fs::File::open(home)
        .and_then(|file| file.sync_all())
        .map_err(crate::archive::io)?;
    let snapshot = dir.join("snapshot.db");
    let vacuumed = dir.join("vacuum.db");
    reserve(&snapshot)?;
    reserve(&vacuumed)?;
    Ok((stages, snapshot, vacuumed))
}

fn verified_stage(dir: &Path, source: &fs::Metadata) -> bool {
    let Some(uuid) = dir
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(STAGE_PREFIX))
    else {
        return false;
    };
    if crate::workspace::validate_uuid(uuid).is_err() {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return false;
    };
    if !meta.file_type().is_dir() || meta.mode() & 0o777 != 0o700 || meta.uid() != source.uid() {
        return false;
    }
    let marker = dir.join(STAGE_MARKER);
    let Ok(meta) = fs::symlink_metadata(&marker) else {
        return false;
    };
    if !meta.file_type().is_file()
        || meta.nlink() != 1
        || meta.uid() != source.uid()
        || meta.len() > 128
        || meta.mode() & 0o777 != 0o600
    {
        return false;
    }
    let Ok(contents) = fs::read_to_string(marker) else {
        return false;
    };
    contents == stage_marker(uuid, source)
}

fn remove_stage(dir: &Path) -> std::io::Result<()> {
    let directory = fs::symlink_metadata(dir)?;
    if !directory.file_type().is_dir() {
        return Err(std::io::Error::other("invalid stage directory"));
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        if files.len() >= STAGE_FILES.len() {
            return Err(std::io::Error::other("too many stage entries"));
        }
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            return Err(std::io::Error::other("unknown stage entry"));
        };
        if !STAGE_FILES.contains(&name.as_str()) {
            return Err(std::io::Error::other("unknown stage entry"));
        }
        let meta = fs::symlink_metadata(entry.path())?;
        if !meta.file_type().is_file() || meta.nlink() != 1 || meta.uid() != directory.uid() {
            return Err(std::io::Error::other("linked stage entry"));
        }
        files.push(entry.path());
    }
    // Retain the evidence of ownership until every large copy is gone.
    files.sort_by_key(|path| path.ends_with(STAGE_MARKER));
    for path in files {
        fs::remove_file(path)?;
    }
    fs::File::open(dir)?.sync_all()?;
    fs::remove_dir(dir)?;
    fs::File::open(
        dir.parent()
            .ok_or_else(|| std::io::Error::other("missing stage parent"))?,
    )?
    .sync_all()
}

pub(crate) fn recover_stages(engine: &crate::app::App) {
    const MAX_SCAN: usize = 4096;
    let mut recovered = 0_u64;
    let mut residual = 0_u64;
    let mut limited = false;
    let core = engine.home.join("acom.db");
    let source = fs::symlink_metadata(&core)
        .ok()
        .filter(|meta| meta.file_type().is_file() && meta.nlink() == 1);
    let mut sound = None;
    match fs::read_dir(&engine.home) {
        Ok(entries) => {
            for (index, entry) in entries.enumerate() {
                if index >= MAX_SCAN {
                    limited = true;
                    break;
                }
                let Ok(entry) = entry else {
                    residual += 1;
                    continue;
                };
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if !name.starts_with(".compact-") {
                    continue;
                }
                let Some(source) = &source else {
                    residual += 1;
                    continue;
                };
                let dir = entry.path();
                if !verified_stage(&dir, source) {
                    residual += 1;
                    continue;
                }
                let healthy = *sound.get_or_insert_with(|| {
                    let db = engine.lock();
                    db.db
                        .query_row("PRAGMA main.integrity_check", [], |row| {
                            row.get::<_, String>(0)
                        })
                        .is_ok_and(|result| result == "ok")
                });
                if !healthy || remove_stage(&dir).is_err() {
                    residual += 1;
                    continue;
                }
                recovered += 1;
            }
        }
        Err(_) => {
            limited = true;
        }
    }
    if recovered > 0 {
        engine
            .issue(crate::issues::COMPACTION_RECOVERED, None)
            .subject("stage")
            .record(json!({"stage_directories":recovered}));
    }
    let review = engine
        .issue(crate::issues::COMPACTION_REVIEW, None)
        .subject("stage");
    if residual > 0 || limited {
        review.record(json!({"residual_entries":residual,"scan_limited":limited}));
        eprintln!("compaction recovery: project has scratch entries requiring review");
    } else {
        review.resolved();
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
    timed: bool,
    cancel: Option<Arc<AtomicBool>>,
}

impl Budget {
    fn new(source_bytes: u64) -> Self {
        Self {
            started: Instant::now(),
            large: source_bytes > LARGE_CORE_THRESHOLD,
            timed: true,
            cancel: None,
        }
    }

    fn expired(&self) -> bool {
        (self.timed && self.started.elapsed() >= MAX_OPERATION)
            || self
                .cancel
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Acquire))
    }

    fn check(&self) -> R<()> {
        if self.expired() {
            if !self.timed {
                return Err(conflict("compaction cancelled before publication"));
            }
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

fn inspect(
    ws: &Workspace,
    project: &str,
    engine: &crate::app::App,
    st: &crate::app::St,
) -> R<(Value, Target)> {
    ws.require_running()?;
    require_stopped(st)?;
    crate::workspace::require_directory(&ws.home.join("projects"))?;
    crate::workspace::require_directory(&engine.home)?;
    let path = engine.home.join("acom.db");
    let target = geometry(&st.db, &path, project)?;
    let (name, _) = st.project(1)?;
    if target.free == 0 {
        return Err(conflict("core has no free pages to compact"));
    }
    Ok((row(project, &name, &target), target))
}

pub(super) fn preview(ws: &Workspace, project: &str, queued: bool) -> R<jobs::Plan> {
    let engine = ws.lookup(project)?;
    let (mut item, target) = inspect(ws, project, &engine, &engine.lock())?;
    let size = target.pages * target.page_size;
    let background = queued || size > BACKGROUND_THRESHOLD;
    if size > LARGE_CORE_THRESHOLD {
        item["warning"] = json!(if background {
            "This may take a long time. Each SQLite value, encoded record and index entry must fit in 64 MiB. The project is locked during compaction."
        } else {
            "Large database. Confirmation checks that each SQLite value, record and index entry fits in 64 MiB. Compaction can stop if verification takes too long."
        });
    }
    Ok(jobs::Plan {
        project: project.to_owned(),
        token: if background {
            target.version
        } else {
            target.token
        },
        background,
        item,
    })
}

pub(super) fn apply(
    ws: &Workspace,
    project: &str,
    token: &str,
    progress: Option<&Progress>,
) -> R<Value> {
    let engine = ws.lookup(project)?;
    let cancel = progress.map(Progress::cancel_flag);
    engine.compact_exclusive(cancel.as_deref(), |st| {
        let (mut result, target) = inspect(ws, project, &engine, st)?;
        let expected = if progress.is_some() {
            &target.version
        } else {
            &target.token
        };
        if token != expected {
            return Err(conflict("compact preview is stale; preview again"));
        }
        enough_space(&engine.home, target.minimum_temporary_bytes)?;
        let mut budget = Budget::new(target.pages * target.page_size);
        if let Some(progress) = progress {
            budget.timed = false;
            budget.cancel = cancel.clone();
            progress.phase("snapshot")?;
        }
        let path = engine.home.join("acom.db");
        let uuid = crate::harness::try_new_uuid().map_err(crate::archive::io)?;
        let (_stages, snapshot, vacuumed) = create_stage(&engine.home, &path, &uuid)?;
        let mut copy = Connection::open_with_flags(
            &snapshot,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        backup(&st.db, &mut copy, &budget)?;
        if let Some(progress) = progress {
            progress.phase("checking")?;
        }
        let before = digest_database(&copy, &budget)?;
        if let Some(progress) = progress {
            progress.phase("compacting")?;
        }
        budget.sql(&copy, || {
            copy.execute("VACUUM main INTO ?1", [vacuumed.to_string_lossy().as_ref()])
                .map_err(compact_error)
        })?;
        drop(copy);
        if let Some(progress) = progress {
            progress.phase("verifying")?;
        }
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
            || geometry(&st.db, &path, project)?.version != target.version
        {
            return Err(conflict(
                "core changed during compact staging; core was not modified",
            ));
        }
        ws.require_running()?;
        if let Some(progress) = progress {
            // The job lock serializes the last cancellation check with the
            // transition to publication. From here the current copy finishes.
            progress.phase("applying")?;
            budget.cancel = None;
        }
        backup(&compacted, &mut st.db, &budget)?;
        result["preview"] = json!(false);
        result["applied"] = json!(true);
        match st
            .db
            .query_row("PRAGMA main.freelist_count", [], |r| r.get::<_, i64>(0))
        {
            Ok(0) => {}
            Ok(remaining) => {
                result["warning"] =
                    json!(format!("Core compacted, but {remaining} free pages remain"))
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    fn manage(ws: &Workspace, project: &str, token: Option<&str>, _by: &str) -> R<Value> {
        if let Some(token) = token {
            return apply(ws, project, token, None);
        }
        let plan = preview(ws, project, false)?;
        let mut item = plan.item;
        item["preview_token"] = json!(plan.token);
        Ok(item)
    }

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

    #[test]
    fn recovery_removes_only_marked_disposable_stages() {
        let f = Fixture::new();
        let engine = f.workspace.lookup(&f.project).unwrap();
        let core = engine.home.join("acom.db");
        let before = fs::read(&core).unwrap();
        let id = crate::harness::new_uuid();
        let (stage, snapshot, _) = create_stage(&engine.home, &core, &id).unwrap();
        let clean = stage.0.clone();
        fs::write(&snapshot, b"scratch").unwrap();
        std::mem::forget(stage);

        let id = crate::harness::new_uuid();
        let (stage, _, _) = create_stage(&engine.home, &core, &id).unwrap();
        let unknown = stage.0.clone();
        fs::write(unknown.join("unexpected"), b"keep").unwrap();
        std::mem::forget(stage);

        let id = crate::harness::new_uuid();
        let (stage, _, _) = create_stage(&engine.home, &core, &id).unwrap();
        let linked = stage.0.clone();
        std::os::unix::fs::symlink(&core, linked.join("snapshot.db-journal")).unwrap();
        std::mem::forget(stage);

        let id = crate::harness::new_uuid();
        let (stage, _, _) = create_stage(&engine.home, &core, &id).unwrap();
        let mismatched = stage.0.clone();
        fs::write(mismatched.join(STAGE_MARKER), b"wrong source").unwrap();
        std::mem::forget(stage);

        let legacy = engine.home.join(format!(
            ".compact-{}-snapshot.db",
            crate::harness::new_uuid()
        ));
        fs::write(&legacy, b"unmarked").unwrap();
        recover_stages(&engine);
        assert!(!clean.exists());
        assert!(unknown.join("unexpected").exists());
        assert!(linked.join("snapshot.db-journal").exists());
        assert!(mismatched.join(STAGE_MARKER).exists());
        assert!(legacy.exists());
        assert_eq!(fs::read(&core).unwrap(), before);
    }

    #[test]
    fn startup_recovers_interrupted_stage() {
        let home = std::env::temp_dir().join(format!(
            "acom-compact-restart-test-{}",
            crate::harness::new_uuid()
        ));
        fs::create_dir_all(home.join("source")).unwrap();
        let workspace = Workspace::open(home.join("home"), "http://localhost:1".into()).unwrap();
        let project = workspace
            .add(home.join("source").to_str().unwrap(), "user")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let engine = workspace.lookup(&project).unwrap();
        let core = engine.home.join("acom.db");
        let before = fs::symlink_metadata(&core).unwrap();
        let id = crate::harness::new_uuid();
        let (stage, _, _) = create_stage(&engine.home, &core, &id).unwrap();
        let leftover = stage.0.clone();
        std::mem::forget(stage);
        drop(engine);
        drop(workspace);

        let workspace = Workspace::open(home.join("home"), "http://localhost:1".into()).unwrap();
        assert!(!leftover.exists());
        let engine = workspace.lookup(&project).unwrap();
        let after = fs::symlink_metadata(engine.home.join("acom.db")).unwrap();
        assert_eq!((after.dev(), after.ino()), (before.dev(), before.ino()));
        drop(engine);
        drop(workspace);
        fs::remove_dir_all(home).unwrap();
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.workspace.stop_compactions();
            let _ = fs::remove_dir_all(&self.home);
        }
    }

    impl Fixture {
        fn queue(&self, single: bool, ticket: Option<&Value>) -> Value {
            use crate::storage::details::Action;
            let action = if single {
                Action::Compact {
                    project: self.project.clone(),
                }
            } else {
                Action::Compactions {
                    projects: vec![self.project.clone()],
                }
            };
            self.workspace
                .manage_storage(
                    action,
                    ticket.map(|r| r["preview_token"].as_str().unwrap().into()),
                    "user",
                )
                .unwrap()
        }

        fn wait_for(&self, id: &str, snapshot: bool) -> Value {
            let started = Instant::now();
            loop {
                let status = self.workspace.compaction_status(Some(id), false).unwrap();
                let job = &status["job"];
                if snapshot && job["items"][0]["phase"] == "snapshot"
                    || !matches!(job["state"].as_str(), Some("running" | "cancelling"))
                {
                    return job.clone();
                }
                assert!(started.elapsed().as_secs() < 300, "{job}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn wait_item(&self, id: &str, state: &str) {
            let start = Instant::now();
            loop {
                let status = self.workspace.compaction_status(Some(id), false).unwrap();
                if status["job"]["items"][0]["state"] == state {
                    return;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(3),
                    "expected {state}, got {status}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[test]
    fn queue_is_cancellable_while_waiting_and_releases_the_scan_reservation() {
        let f = Fixture::new();
        let (_, free) = f.populate(false);
        let reviewed = f.queue(false, None);
        let engine = f.workspace.lookup(&f.project).unwrap();
        let st = engine.lock();
        let queued = f.queue(false, Some(&reviewed));
        let id = queued["job"]["id"].as_str().unwrap();
        assert_eq!(queued["job"]["state"], "running");
        assert_eq!(f.workspace.storage_usage(None).unwrap_err().0, 409);
        f.wait_item(id, "running");
        let cancel = f.workspace.compaction_status(Some(id), true).unwrap();
        assert_eq!(cancel["job"]["state"], "cancelling");
        f.wait_item(id, "cancelled");
        drop(st);
        let job = f.wait_for(id, false);
        assert_eq!(job["state"], "cancelled");
        assert_eq!(job["items"][0]["state"], "cancelled");
        let second = f.queue(false, None);
        assert_eq!(second["items"][0]["free_pages"], free);
        let queued = f.queue(false, Some(&second));
        let next = queued["job"]["id"].as_str().unwrap();
        assert_ne!(id, next);
        assert_eq!(f.wait_for(next, false)["items"][0]["state"], "completed");
        assert_eq!(f.wait_for(id, false), job);
        f.workspace.storage_usage(None).unwrap();
    }

    #[test]
    fn a_busy_project_is_skipped_without_waiting_for_its_maintenance_guard() {
        let f = Fixture::new();
        let (_, free) = f.populate(false);
        let review = f.queue(false, None);
        let engine = f.workspace.lookup(&f.project).unwrap();
        let hold = engine.available().unwrap();
        let queued = f.queue(false, Some(&review));
        let id = queued["job"]["id"].as_str().unwrap();
        f.wait_item(id, "skipped");
        let job = f.wait_for(id, false);
        assert!(job["items"][0]["error"].as_str().unwrap().contains("busy"));
        drop(hold);
        assert_eq!(f.queue(false, None)["items"][0]["free_pages"], free);
    }

    #[test]
    fn shutdown_drains_worker_before_reopen_and_does_not_replay_a_queue() {
        use crate::storage::details::Action;
        let f = Fixture::new();
        f.populate(false);
        let queued_review = f.queue(false, None);
        let unused = f.queue(false, None);
        let engine = f.workspace.lookup(&f.project).unwrap();
        let st = engine.lock();
        let queued = f.queue(false, Some(&queued_review));
        let id = queued["job"]["id"].as_str().unwrap();
        let ws = f.workspace.clone();
        let stop = std::thread::spawn(move || ws.shutdown());
        let started = Instant::now();
        while !f.workspace.is_stopping() {
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::yield_now();
        }
        drop(st);
        stop.join().unwrap().unwrap();
        assert_eq!(
            f.workspace.compaction_status(Some(id), false).unwrap()["job"]["state"],
            "cancelled"
        );
        let reopened = Workspace::open(f.home.join("home"), "http://localhost:1".into()).unwrap();
        assert!(reopened.compaction_status(None, false).unwrap()["job"].is_null());
        let action = Action::Compactions {
            projects: vec![f.project.clone()],
        };
        assert_eq!(
            reopened
                .manage_storage(
                    action,
                    Some(unused["preview_token"].as_str().unwrap().into()),
                    "user"
                )
                .unwrap_err()
                .0,
            409
        );
        // Opening the workspace may reuse pages for restart bookkeeping. A
        // published compact copy would have shrunk the main file.
        let current = preview(&reopened, &f.project, true).unwrap();
        assert_eq!(
            current.item["database_bytes"],
            queued_review["items"][0]["database_bytes"]
        );
        let retained: u64 = reopened
            .lookup(&f.project)
            .unwrap()
            .lock()
            .db
            .query_row("SELECT count(*) FROM explicit", [], |r| r.get(0))
            .unwrap();
        assert_eq!(retained, 39);
        reopened.shutdown().unwrap();
    }

    #[test]
    fn background_work_obeys_cancellation_instead_of_the_interactive_deadline() {
        let db = Connection::open_in_memory().unwrap();
        let signal = Arc::new(AtomicBool::new(false));
        let mut budget = Budget::new(3 * 1024 * MIB);
        budget.started -= MAX_OPERATION * 3;
        budget.timed = false;
        budget.cancel = Some(signal.clone());
        digest_database(&db, &budget).unwrap();
        let error = budget.sql(&db, || {
            signal.store(true, Ordering::Release);
            db.query_row(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<1000000) SELECT max(i) FROM n",
                [], |row|row.get::<_, i64>(0),
            ).map_err(compact_error)
        }).unwrap_err();
        assert!(error.1.contains("cancelled"), "{error:?}");
        digest_database(&db, &Budget::new(0)).unwrap();
    }

    #[test]
    #[ignore = "cancels and then compacts a synthetic database over 2 GiB, requires 9 GiB free"]
    fn compact_multi_gib_core_in_background() {
        let f = Fixture::new();
        let engine = f.workspace.lookup(&f.project).unwrap();
        let path = engine.home.join("acom.db");
        enough_space(&engine.home, 9 * 1024 * MIB).unwrap();
        engine
            .lock()
            .db
            .execute_batch(
                "BEGIN;
             CREATE TABLE fixture(id INTEGER PRIMARY KEY, body BLOB);
             WITH RECURSIVE ids(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM ids WHERE n<2056)
             INSERT INTO fixture SELECT n,zeroblob(1048576) FROM ids;
             DELETE FROM fixture WHERE id>16;
             COMMIT;",
            )
            .unwrap();
        let bytes = fs::metadata(&path).unwrap().len();
        assert!(bytes > BACKGROUND_THRESHOLD);
        let review = f.queue(true, None);
        assert_eq!(review["background"], true);
        assert_eq!(review["database_bytes"], bytes);
        assert_eq!(review["minimum_temporary_bytes"], bytes * 3 + 64 * MIB);
        assert!(review["warning"].as_str().unwrap().contains("long time"));
        let started = f.queue(true, Some(&review));
        let id = started["job"]["id"].as_str().unwrap();
        assert_eq!(f.wait_for(id, true)["items"][0]["phase"], "snapshot");
        f.workspace.compaction_status(Some(id), true).unwrap();
        assert_eq!(f.wait_for(id, false)["items"][0]["state"], "cancelled");
        assert_eq!(fs::metadata(&path).unwrap().len(), bytes);
        let review = f.queue(true, None);
        let start = Instant::now();
        let started = f.queue(true, Some(&review));
        let job = f.wait_for(started["job"]["id"].as_str().unwrap(), false);
        let after = fs::metadata(&path).unwrap().len();
        eprintln!(
            "compacted {bytes} to {after} bytes in {:?}",
            start.elapsed()
        );
        assert_eq!(job["items"][0]["state"], "completed", "{job}");
        assert!(after < bytes);
        assert!(
            job["items"][0]["reclaimed_physical_bytes"]
                .as_u64()
                .unwrap()
                > 0
        );
        let retained: u64 = engine
            .lock()
            .db
            .query_row("SELECT sum(length(body)) FROM fixture", [], |r| r.get(0))
            .unwrap();
        assert_eq!(retained, 16 * MIB);
        assert!(!fs::read_dir(&engine.home).unwrap().any(|file| {
            file.unwrap()
                .file_name()
                .as_bytes()
                .starts_with(b".compact-")
        }));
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
        assert_eq!(
            minimum_temporary_bytes(2048 * MIB + 1).unwrap(),
            6208 * MIB + 3
        );
        assert_eq!(minimum_temporary_bytes(5120 * MIB).unwrap(), 15424 * MIB);
        assert_eq!(minimum_temporary_bytes(u64::MAX).unwrap_err().0, 409);
        assert_eq!(minimum_temporary_bytes(u64::MAX / 3).unwrap_err().0, 409);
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
