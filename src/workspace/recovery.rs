//! Installation-wide recovery. The server and offline tools share the same
//! exclusive lock. Opening a second process must never clear a running marker.
use super::*;
use rusqlite::{Connection, OpenFlags};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

pub(crate) struct InstallationLock {
    directory: File,
    file: Option<File>,
    pub unclean: bool,
}

fn exclusive(file: &File) -> R<()> {
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    if err.kind() == std::io::ErrorKind::WouldBlock {
        Err(conflict(
            "acom is already running or this home is in use by an offline check",
        ))
    } else {
        Err(io_error(err))
    }
}

impl InstallationLock {
    pub fn acquire(home: &Path, server: bool) -> R<Self> {
        // A restored backup may have no lock file. Take the directory lock
        // first so an offline inspection never needs to create one.
        let directory = File::open(home).map_err(io_error)?;
        exclusive(&directory)?;
        let file = match OpenOptions::new()
            .read(true)
            .write(server)
            .create(server)
            .truncate(false)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .mode(0o600)
            .open(home.join("serve.lock"))
        {
            Ok(file) => {
                let metadata = file.metadata().map_err(io_error)?;
                if !metadata.is_file() || metadata.nlink() != 1 {
                    return Err(conflict("serve.lock must be a regular file with one link"));
                }
                exclusive(&file)?;
                Some(file)
            }
            Err(e) if !server && e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(io_error(e)),
        };
        let unclean = file
            .as_ref()
            .map(File::metadata)
            .transpose()
            .map_err(io_error)?
            .is_some_and(|m| m.len() > 0);
        Ok(Self {
            directory,
            file,
            unclean,
        })
    }

    pub fn mark_running(&self) -> std::io::Result<()> {
        let mut file = self.file.as_ref().expect("server lock");
        file.write_all(b"acom running\n")?;
        file.sync_all()?;
        self.directory.sync_all()
    }

    pub fn mark_stopped(&self) -> std::io::Result<()> {
        let file = self.file.as_ref().expect("server lock");
        file.set_len(0)?;
        file.sync_all()
    }
}

pub(super) fn sync_directory(path: &Path) -> R<()> {
    File::open(path)
        .and_then(|d| d.sync_all())
        .map_err(io_error)
}

fn regular(path: &Path) -> R<()> {
    let meta = fs::symlink_metadata(path).map_err(io_error)?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() == 0 {
        return Err(conflict(
            "missing, empty or linked database. Preserve the whole installation before recovery",
        ));
    }
    Ok(())
}

pub(super) fn no_sidecars(path: &Path) -> R<()> {
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match fs::symlink_metadata(&name) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error(e)),
            Ok(_) => {
                return Err(conflict(
                    "SQLite journal or WAL files are present. Preserve the database and its sidecars together before recovery",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn open_checked(path: &Path, offline: bool, check: bool) -> R<Connection> {
    regular(path)?;
    let db = if offline {
        no_sidecars(path)?;
        immutable(&crate::archive::regular(path)?)?
    } else {
        // A writable connection without CREATE lets SQLite recover a hot
        // rollback journal before any integrity checks or schema writes.
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA synchronous=EXTRA; PRAGMA query_only=ON",
        )?;
        db
    };
    if check {
        let result: String = db.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
        if result != "ok" {
            return Err(conflict(
                "SQLite quick check failed. Preserve this database and restore a verified copy",
            ));
        }
    }
    Ok(db)
}

pub(super) fn check_project(
    home: &Path,
    shared: &Connection,
    instance: &str,
    project: &Project,
    unclean: bool,
) -> R<()> {
    validate_uuid(&project.id)?;
    validate_uuid(&project.source_instance)?;
    let path = home.join("projects").join(&project.id);
    require_directory(&path)?;
    let file = path.join("acom.db");
    let core = open_checked(&file, false, unclean)?;
    if !doctor::core_schema_ok(&core) {
        return Err(conflict("unsupported or incomplete project database"));
    }
    check_project_identity(shared, &core, instance, project)
}

// A registry and its copy in the attached shared store change in the same
// multi-database transaction. Neither old receipts nor large project records
// are duplicated. The copy can rebuild the index, never a missing core.
const MIRROR: &str = "
CREATE TABLE global.registry_identity(id INTEGER PRIMARY KEY CHECK(id=1), instance_id TEXT NOT NULL, revision INTEGER NOT NULL);
CREATE TABLE global.registry_projects(id TEXT PRIMARY KEY, path TEXT NOT NULL UNIQUE, name TEXT NOT NULL,
  created_at INTEGER NOT NULL,source_instance TEXT NOT NULL,imported_at INTEGER);
INSERT INTO global.registry_identity SELECT 1,instance_id,value FROM main.workspace_identity,main.workspace_revision;
INSERT INTO global.registry_projects SELECT id,path,name,created_at,source_instance,imported_at FROM main.workspace_projects;";

fn verify_index(db: &Connection) -> R<()> {
    let matches:bool = db.query_row(
      "SELECT EXISTS(SELECT 1 FROM workspace_identity w,workspace_revision r,global.registry_identity g
      WHERE w.id=1 AND g.id=1 AND r.id=1 AND g.instance_id=w.instance_id AND g.revision=r.value)
      AND NOT EXISTS(SELECT * FROM workspace_projects EXCEPT SELECT * FROM global.registry_projects)
      AND NOT EXISTS(SELECT * FROM global.registry_projects EXCEPT SELECT * FROM workspace_projects)",
      [], |r|r.get(0),
    )?;
    if !matches {
        return Err(conflict(
            "global/acom.db and global/shared.db disagree on the installation identity or registered projects. Keep both and restore a matching pair",
        ));
    }
    Ok(())
}

pub(super) fn initialize_index(db: &Connection) -> R<()> {
    let count: i64 = db.query_row(
        "SELECT count(*) FROM global.sqlite_schema WHERE type='table'
         AND name IN ('registry_identity','registry_projects')",
        [],
        |r| r.get(0),
    )?;
    if count == 1 {
        return Err(conflict(
            "global/shared.db has incomplete registry recovery metadata",
        ));
    }
    if count == 0 {
        let tx = db.unchecked_transaction()?;
        tx.execute_batch(MIRROR)?;
        verify_index(&tx)?;
        tx.commit()?;
        return Ok(());
    }
    verify_index(db)
}

fn insert_project(db: &Connection, project: &Project) -> R<()> {
    db.execute(
        "INSERT INTO workspace_projects(id,path,name,created_at,source_instance,imported_at)
         VALUES(?,?,?,?,?,?)",
        params![
            project.id,
            project.path,
            project.name,
            project.created_at,
            project.source_instance,
            project.imported_at
        ],
    )?;
    Ok(())
}

pub(super) fn register(db: &Connection, project: &Project) -> R<()> {
    insert_project(db, project)?;
    db.execute(
        "INSERT INTO global.registry_projects
         SELECT id,path,name,created_at,source_instance,imported_at FROM workspace_projects WHERE id=?",
        [&project.id],
    )?;
    update_revision(db)
}

pub(super) fn unregister(db: &Connection, id: &str) -> R<()> {
    db.execute("DELETE FROM workspace_projects WHERE id=?", [id])?;
    if db.execute("DELETE FROM global.registry_projects WHERE id=?", [id])? != 1 {
        return Err(conflict("project missing from the recovery index"));
    }
    update_revision(db)
}

fn update_revision(db: &Connection) -> R<()> {
    if db.execute(
        "UPDATE global.registry_identity SET revision=revision+1
       WHERE id=1 AND revision+1=(SELECT value FROM workspace_revision WHERE id=1)
       AND instance_id=(SELECT instance_id FROM workspace_identity WHERE id=1)",
        [],
    )? != 1
    {
        return Err(conflict(
            "the recovery index is out of sync. Stop the server and run acom doctor",
        ));
    }
    Ok(())
}

pub(super) fn check_existing(home: &Path, unclean: bool) -> R<Connection> {
    require_directory(&home.join("projects")).map_err(|e| e.at("projects/"))?;
    let global = home.join("global");
    require_directory(&global).map_err(|e| e.at("global/"))?;
    let registry = open_checked(&global.join("acom.db"), false, unclean)
        .map_err(|e| e.at("global/acom.db"))?;
    if !doctor::core_schema_ok(&registry) || !registry.table_exists(None, "workspace_projects")? {
        return Err(conflict(
            "global/acom.db has an incomplete or unsupported registry",
        ));
    }
    let identity = registry
        .query_row(
            "SELECT instance_id FROM workspace_identity WHERE id=1",
            [],
            |r| r.get::<_, String>(0),
        )
        .map_err(|_| conflict("global/acom.db has no readable installation identity"))?;
    validate_uuid(&identity).map_err(|e| e.at("global/acom.db"))?;
    let shared = open_checked(&global.join("shared.db"), false, unclean)
        .map_err(|e| e.at("global/shared.db"))?;
    if !doctor::shared_schema_ok(&shared) {
        return Err(conflict("global/shared.db is incomplete or unsupported"));
    }
    if shared.table_exists(None, "registry_identity")? {
        let expected: String = shared.query_row(
            "SELECT instance_id FROM registry_identity WHERE id=1",
            [],
            |r| r.get(0),
        )?;
        if expected != identity {
            return Err(conflict(
                "global/acom.db and global/shared.db belong to different installations",
            ));
        }
    }
    Ok(shared)
}

// Offline SQLite reads use a fixed file descriptor and immutable=1, so even
// a WAL-mode input cannot create -shm or -wal in the source directory. Only
// do this while holding the installation lock, after excluding all sidecars.
pub(super) fn immutable(file: &File) -> R<Connection> {
    let db = Connection::open_with_flags(
        format!("file:/proc/self/fd/{}?immutable=1", file.as_raw_fd()),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON")?;
    Ok(db)
}

#[derive(PartialEq)]
pub(super) struct Registry {
    pub(super) instance_id: String,
    revision: i64,
    pub(super) projects: Vec<Project>,
}

pub(super) fn read_registry(db: &Connection, mirror: bool) -> R<Registry> {
    let (identity, rows) = if mirror {
        (
            "SELECT substr(instance_id,1,37),revision FROM registry_identity WHERE id=1",
            "SELECT substr(id,1,37),substr(path,1,4097),substr(name,1,1025),
                    created_at,substr(source_instance,1,37),imported_at FROM registry_projects ORDER BY id LIMIT ?",
        )
    } else {
        (
            "SELECT substr(instance_id,1,37),value FROM workspace_identity,workspace_revision
             WHERE workspace_identity.id=1 AND workspace_revision.id=1",
            "SELECT substr(id,1,37),substr(path,1,4097),substr(name,1,1025),
                    created_at,substr(source_instance,1,37),imported_at FROM workspace_projects ORDER BY id LIMIT ?",
        )
    };
    let (instance_id, revision): (String, i64) =
        db.query_row(identity, [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    validate_uuid(&instance_id)?;
    let projects = db
        .prepare(rows)?
        .query_map([(doctor::MAX_ENTRIES + 1) as i64], project_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if projects.len() > doctor::MAX_ENTRIES || revision < projects.len() as i64 {
        return Err(conflict(
            "the project list exceeds the recovery limit or has an invalid revision",
        ));
    }
    for project in &projects {
        validate_uuid(&project.id)?;
        validate_uuid(&project.source_instance)?;
        if project.created_at < 0
            || project.path.len() > 4096
            || project.name.len() > 1024
            || project.imported_at.is_some_and(|t| t < 0)
            || (project.imported_at.is_none() && project.source_instance != instance_id)
            || !Path::new(&project.path).is_absolute()
        {
            return Err(conflict("invalid project recovery metadata"));
        }
    }
    Ok(Registry {
        instance_id,
        revision,
        projects,
    })
}

pub(super) fn compare_registry(registry: &Connection, shared: &Connection) -> R<()> {
    if (shared.table_exists(None, "registry_identity")?
        || shared.table_exists(None, "registry_projects")?)
        && read_registry(registry, false)? != read_registry(shared, true)?
    {
        return Err(conflict("registry and recovery index disagree"));
    }
    Ok(())
}

pub(super) fn check_project_identity(
    shared: &Connection,
    core: &Connection,
    instance: &str,
    project: &Project,
) -> R<()> {
    let matches: bool = core.query_row(
        "SELECT (SELECT count(*) FROM projects)=1 AND EXISTS(
          SELECT 1 FROM projects p,active_recording_origin a JOIN recording_origins o ON o.id=a.origin_id
          WHERE p.id=1 AND p.path=? AND p.name=? AND a.id=1 AND o.source_instance=? AND o.imported_at IS ?)",
        params![project.path,project.name,instance,project.imported_at],
        |row| row.get(0),
    )?;
    if !matches {
        return Err(conflict(
            "project identity does not match its recovery metadata",
        ));
    }
    let (config, custom): (Option<i64>, bool) = core.query_row(
        "SELECT config, custom IS NOT NULL FROM projects WHERE id=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if config.is_some() == custom {
        return Err(conflict("project must have exactly one configuration"));
    }
    let used: Option<i64> = shared
        .query_row(
            "SELECT config FROM config_uses WHERE project=?",
            [&project.id],
            |row| row.get(0),
        )
        .optional()?;
    if used != config {
        return Err(conflict(
            "project configuration does not match the shared settings",
        ));
    }
    if let Some(id) = config
        && id != 1
        && !shared.query_row(
            "SELECT EXISTS(SELECT 1 FROM configs WHERE id=?)",
            [id],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(conflict("project references a missing configuration"));
    }
    Ok(())
}

fn rebuild_plan(home: &Path) -> R<Registry> {
    validate_layout(&home.join(LAYOUT_FILE))?;
    let global = home.join("global");
    require_directory(&global)?;
    let target = global.join("acom.db");
    match fs::symlink_metadata(&target) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Ok(_) => {
            return Err(conflict(
                "global/acom.db already exists. Restore never overwrites an existing file",
            ));
        }
        Err(e) => return Err(io_error(e)),
    }
    no_sidecars(&target)?;
    let shared = open_checked(&global.join("shared.db"), true, true)
        .map_err(|e| e.at("global/shared.db"))?;
    if !doctor::shared_schema_ok(&shared)
        || !shared.table_exists(None, "registry_identity")?
        || !shared.table_exists(None, "registry_projects")?
    {
        return Err(conflict(
            "no supported registry recovery index in global/shared.db. Restore a matching backup",
        ));
    }
    crate::app::check_saved_configs(&shared, false)
        .map_err(|_| conflict("global/shared.db contains invalid saved settings"))?;
    let plan = read_registry(&shared, true)?;
    let projects = home.join("projects");
    require_directory(&projects)?;
    let mut dirs = std::collections::BTreeSet::new();
    for entry in fs::read_dir(&projects).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let id = entry
            .file_name()
            .into_string()
            .map_err(|_| conflict("unexpected entry in projects"))?;
        if validate_uuid(&id).is_err() || dirs.len() >= plan.projects.len() {
            return Err(conflict(
                "unexpected project or interrupted operation. Preserve the directory for manual review",
            ));
        }
        dirs.insert(id);
    }
    if dirs.iter().ne(plan.projects.iter().map(|p| &p.id)) {
        return Err(conflict(
            "project directories do not match the recovery index",
        ));
    }
    for project in &plan.projects {
        let dir = projects.join(&project.id);
        require_directory(&dir)?;
        let path = format!("projects/{}/acom.db", project.id);
        let core = open_checked(&dir.join("acom.db"), true, true).map_err(|e| e.at(&path))?;
        if !doctor::core_schema_ok(&core) {
            return Err(conflict("unsupported core database").at(&path));
        }
        crate::app::check_stored_schema(&core).map_err(|e| e.at(&path))?;
        check_project_identity(&shared, &core, &plan.instance_id, project)
            .map_err(|e| e.at(&path))?;
    }
    Ok(plan)
}

fn rebuild(home: &Path) -> R<Value> {
    let plan = rebuild_plan(home)?;
    let global = home.join("global");
    let stage = crate::archive::Stage::new(&global)?;
    let path = stage.0.join("acom.db");
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(io_error)?;
    let mut db = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.execute_batch("PRAGMA synchronous=EXTRA")?;
    let tx = db.transaction()?;
    tx.execute_batch(crate::app::SCHEMA)?;
    tx.execute_batch(SCHEMA)?;
    tx.execute(
        "INSERT INTO workspace_identity VALUES(1,?)",
        [&plan.instance_id],
    )?;
    tx.execute("INSERT INTO workspace_start_hold VALUES(1)", [])?;
    for project in &plan.projects {
        insert_project(&tx, project)?;
    }
    tx.execute(
        "UPDATE workspace_revision SET value=? WHERE id=1",
        [plan.revision],
    )?;
    tx.commit()?;
    if read_registry(&db, false)? != plan
        || db.query_row("PRAGMA integrity_check(1)", [], |r| r.get::<_, String>(0))? != "ok"
    {
        return Err(conflict("staged registry failed verification"));
    }
    db.close().map_err(|(_, e)| Fail(500, e.to_string()))?;
    file.sync_all().map_err(io_error)?;
    let directory = File::open(global).map_err(io_error)?;
    let from = File::open(&stage.0).map_err(io_error)?;
    no_sidecars(&home.join("global/acom.db"))?;
    crate::archive::move_exclusive(&from, &directory, "acom.db")?;
    let mut result = json!({"restored":true,"projects":plan.projects.len(),"starts_held":true,
        "notes":"Rebuilt the project registry. Previous global activity and any other records stored only in the missing database could not be recovered. Start the server and review projects before releasing the hold."});
    if let Err(e) = directory.sync_all() {
        result["warning"] = json!(format!(
            "Registry published but directory sync failed: {e}. Check before restarting."
        ));
    }
    Ok(result)
}

pub(crate) fn run(
    home: &Path,
    deep: bool,
    restore: bool,
    export: Option<(&str, &Path)>,
) -> R<Value> {
    require_directory(home)?;
    let lock = InstallationLock::acquire(home, false)?;
    if restore {
        return rebuild(home);
    }
    if let Some((project, destination)) = export {
        return portable::rescue_project(home, project, destination);
    }
    let mut report = doctor::inspect(home, deep)?;
    report["unclean_shutdown"] = json!(lock.unclean);
    if fs::symlink_metadata(home.join("global/acom.db"))
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        report["registry_recovery"] = match rebuild_plan(home) {
            Ok(plan) => json!({"available":true,"projects":plan.projects.len()}),
            Err(e) => json!({"available":false,"reason":e.1}),
        };
    }
    Ok(report)
}
