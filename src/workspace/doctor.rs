//! Read-only, offline inspection of an installation. The caller owns serve.lock.
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(super) const MAX_ENTRIES: usize = 10_000;
const MAX_ISSUES: usize = 1_000;

struct Report<'a> {
    home: &'a Path,
    deep: bool,
    ok: bool,
    issues: Vec<Value>,
    dropped_issues: u64,
    databases: u64,
    projects: u64,
}

impl Report<'_> {
    fn issue(&mut self, path: &Path, severity: &str, kind: &str, error: &str, guidance: &str) {
        if severity == "error" {
            self.ok = false;
        }
        if self.issues.len() < MAX_ISSUES {
            let relative = path.strip_prefix(self.home).unwrap_or(path);
            self.issues.push(json!({
                "path": relative.to_string_lossy(), "severity": severity,
                "kind": kind, "error": error, "guidance": guidance,
            }));
        } else {
            self.dropped_issues = self.dropped_issues.saturating_add(1);
        }
    }

    fn directory(&mut self, path: &Path, required: bool) -> bool {
        let severity = if required { "error" } else { "warning" };
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => true,
            Ok(_) => {
                self.issue(
                    path,
                    severity,
                    "invalid_directory",
                    "Expected a real directory",
                    "Restore the workspace directory from a verified backup.",
                );
                false
            }
            Err(error) => {
                if required || error.kind() != std::io::ErrorKind::NotFound {
                    self.issue(path, severity, "missing_directory", "Directory is missing or unreadable", "Restore the workspace directory and its permissions from a verified backup.");
                }
                false
            }
        }
    }

    fn database(&mut self, path: &Path, required: bool) -> Option<(File, Connection)> {
        let severity = if required { "error" } else { "warning" };
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) => {
                if required || error.kind() != std::io::ErrorKind::NotFound {
                    self.issue(path, severity, "missing_database", "Database is missing or unreadable", "Restore this database from a verified backup. Do not create an empty replacement.");
                }
                return None;
            }
        };
        if !meta.is_file() || meta.nlink() != 1 || meta.len() == 0 {
            self.issue(
                path,
                severity,
                "unsafe_database",
                "Database is empty or is not a regular, singly linked file",
                "Replace the unsafe file with a verified backup before starting the server.",
            );
            return None;
        }
        for suffix in ["-journal", "-wal", "-shm"] {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            let sidecar = PathBuf::from(name);
            match fs::symlink_metadata(&sidecar) {
                Ok(_) => {
                    self.issue(&sidecar, severity, "restart_recovery_required", "SQLite recovery sidecar is present", "Keep the files together. Let a normal server restart recover them, then rerun the offline doctor.");
                    return None;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {
                    self.issue(
                        &sidecar,
                        severity,
                        "unreadable_sidecar",
                        "Cannot verify SQLite sidecar state",
                        "Check file permissions and rerun before starting the server.",
                    );
                    return None;
                }
            }
        }
        // The fd is opened without following the final component, then held for
        // SQLite's entire read. /proc/self/fd avoids reopening the pathname.
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
        {
            Ok(file) => file,
            Err(_) => {
                self.issue(
                    path,
                    severity,
                    "unreadable_database",
                    "Cannot open database for reading",
                    "Check permissions or restore the database from a verified backup.",
                );
                return None;
            }
        };
        match file.metadata() {
            Ok(opened)
                if opened.is_file()
                    && opened.nlink() == 1
                    && opened.ino() == meta.ino()
                    && opened.dev() == meta.dev() => {}
            _ => {
                self.issue(
                    path,
                    severity,
                    "changed_database",
                    "Database changed while opening",
                    "Stop all writers and rerun the offline doctor.",
                );
                return None;
            }
        }
        let db = match super::recovery::immutable(&file) {
            Ok(db) => db,
            Err(_) => {
                self.issue(
                    path,
                    severity,
                    "invalid_database",
                    "SQLite could not open database",
                    "Restore this database from a verified backup.",
                );
                return None;
            }
        };
        self.databases = self.databases.saturating_add(1);
        let pragma = if self.deep {
            "PRAGMA integrity_check(1)"
        } else {
            "PRAGMA quick_check(1)"
        };
        let result = db.query_row(pragma, [], |row| row.get::<_, String>(0));
        match result {
            Ok(result) if result == "ok" => Some((file, db)),
            _ => {
                self.issue(
                    path,
                    severity,
                    "integrity_failed",
                    "SQLite integrity check failed",
                    "Restore this database from a verified backup or inspect a copy for recovery.",
                );
                None
            }
        }
    }

    fn optional_stores(&mut self, directory: &Path) {
        for name in ["metrics.db", "issues.db"] {
            let path = directory.join(name);
            match fs::symlink_metadata(&path) {
                Ok(_) => {
                    self.database(&path, false);
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => self.issue(
                    &path,
                    "warning",
                    "optional_unreadable",
                    "Cannot inspect optional database",
                    "Check file permissions and rerun.",
                ),
            }
        }
    }

    fn compact_residue(&mut self, directory: &Path) {
        let Ok(entries) = fs::read_dir(directory) else {
            return;
        };
        for (index, entry) in entries.enumerate() {
            if index >= MAX_ENTRIES {
                self.issue(
                    directory,
                    "warning",
                    "scan_limit",
                    "Directory scan limit reached",
                    "Inspect remaining entries manually.",
                );
                break;
            }
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            if name.as_encoded_bytes().starts_with(b".compact-") {
                self.issue(&entry.path(), "warning", "stale_compaction", "Compaction stage remains", "Let startup reconcile the stage. Never replace the live core manually with a temporary copy.");
            } else if name.as_encoded_bytes().starts_with(b".acom-stage-") {
                self.issue(
                    &entry.path(),
                    "warning",
                    "stale_stage",
                    "A temporary operation directory remains",
                    "Preserve this directory until you have verified the installation.",
                );
            }
        }
    }

    fn deep_project_stores(&mut self, directory: &Path) {
        self.optional_stores(directory);
        for subdir in ["logs", "native"] {
            let path = directory.join(subdir);
            match fs::symlink_metadata(&path) {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    self.issue(
                        &path,
                        "warning",
                        "optional_unreadable",
                        "Cannot inspect optional store directory",
                        "Check permissions and rerun.",
                    );
                    continue;
                }
            }
            if !self.directory(&path, false) {
                continue;
            }
            let Ok(entries) = fs::read_dir(&path) else {
                self.issue(
                    &path,
                    "warning",
                    "optional_unreadable",
                    "Cannot read optional store directory",
                    "Check permissions and activity or native backup files.",
                );
                continue;
            };
            for (index, entry) in entries.enumerate() {
                if index >= MAX_ENTRIES {
                    self.issue(
                        &path,
                        "warning",
                        "scan_limit",
                        "Optional store scan limit reached",
                        "Inspect remaining entries manually.",
                    );
                    break;
                }
                let Ok(entry) = entry else { continue };
                let file = entry.path();
                let expected = if subdir == "logs" { "activity" } else { "db" };
                if file.extension().is_some_and(|ext| ext == expected) {
                    self.database(&file, false);
                }
            }
        }
    }
}

/// Inspects an offline workspace without opening an application or creating SQLite files.
pub(crate) fn inspect(home: &Path, deep: bool) -> crate::app::R<Value> {
    let mut report = Report {
        home,
        deep,
        ok: true,
        issues: Vec::new(),
        dropped_issues: 0,
        databases: 0,
        projects: 0,
    };
    if !report.directory(home, true) {
        return Ok(finish(report));
    }
    let layout = home.join("workspace.json");
    if super::validate_layout(&layout).is_err() {
        report.issue(
            &layout,
            "error",
            "invalid_layout",
            "Workspace marker is missing, invalid or unreadable",
            "Restore the matching workspace marker and data from a verified backup.",
        );
    }
    let global = home.join("global");
    let projects_dir = home.join("projects");
    let global_safe = report.directory(&global, true);
    let projects_safe = report.directory(&projects_dir, true);
    let mut registered = BTreeMap::new();
    let mut instance = None;
    let shared = global_safe
        .then(|| report.database(&global.join("shared.db"), true))
        .flatten();
    if global_safe {
        let registry = report.database(&global.join("acom.db"), true);
        if let Some((_fd, db)) = registry.as_ref() {
            check_core_schema(&mut report, db, &global.join("acom.db"));
            match super::recovery::read_registry(db, false) {
                Ok(index) => {
                    instance = Some(index.instance_id);
                    registered.extend(index.projects.into_iter().map(|p| (p.id.clone(),p)));
                }
                Err(_) => report.issue(
                    &global.join("acom.db"), "error", "invalid_registry",
                    "Missing or invalid installation identity, project list or revision, or scan limit exceeded",
                    "Check the registry on a copy. Restore a matching verified backup if the registry is damaged.",
                ),
            }
            for table in ["workspace_removals", "workspace_imports"] {
                let query = format!("SELECT EXISTS(SELECT 1 FROM {table})");
                match db.query_row(&query, [], |row| row.get::<_, bool>(0)) {
                    Ok(false) => (),
                    Ok(true) => report.issue(
                        &global.join("acom.db"),
                        "warning",
                        "interrupted_operation",
                        "A project operation needs reconciliation",
                        "Restart normally after preserving a copy, then rerun the doctor.",
                    ),
                    Err(_) => report.issue(
                        &global.join("acom.db"),
                        "error",
                        "invalid_registry",
                        "Cannot read pending project operations",
                        "Check the registry on a copy before restarting.",
                    ),
                }
            }
        }
        if let Some((_fd, db)) = shared.as_ref() {
            if let Some((_file, main)) = registry.as_ref()
                && super::recovery::compare_registry(main, db).is_err()
            {
                report.issue(
                    &global.join("shared.db"),
                    "error",
                    "recovery_index_mismatch",
                    "Project registry and recovery metadata disagree or cannot be validated",
                    "Preserve both databases and restore a matching pair.",
                );
            }
            if !shared_schema_ok(db) || crate::app::check_saved_configs(db, false).is_err() {
                report.issue(
                    &global.join("shared.db"),
                    "error",
                    "invalid_shared",
                    "Shared schema or saved settings are missing or incompatible",
                    "Restore shared state from a matching verified backup.",
                );
            }
        }
        if deep {
            report.optional_stores(&global);
        }
        report.compact_residue(&global);
    }
    let installation_ok = report.ok;
    let mut candidates = Vec::new();
    let mut seen = BTreeSet::new();
    let mut complete = projects_safe;
    if projects_safe {
        match fs::read_dir(&projects_dir) {
            Ok(entries) => {
                for (index, entry) in entries.enumerate() {
                    if index >= MAX_ENTRIES {
                        complete = false;
                        report.issue(
                            &projects_dir,
                            "error",
                            "scan_limit",
                            "Project scan limit reached",
                            "Inspect remaining project directories manually.",
                        );
                        break;
                    }
                    let Ok(entry) = entry else {
                        complete = false;
                        report.issue(
                            &projects_dir,
                            "error",
                            "unreadable_entry",
                            "Cannot read a project directory entry",
                            "Check directory permissions and rerun.",
                        );
                        continue;
                    };
                    let id = entry.file_name().to_string_lossy().into_owned();
                    let directory = entry.path();
                    if super::validate_uuid(&id).is_err() {
                        report.issue(
                            &directory,
                            "warning",
                            "unexpected_project_entry",
                            "Entry is not a UUID project directory",
                            "Review this entry before removing anything.",
                        );
                        continue;
                    }
                    seen.insert(id.clone());
                    report.projects = report.projects.saturating_add(1);
                    if !report.directory(&directory, true) {
                        continue;
                    }
                    if instance.is_some() && !registered.contains_key(&id) {
                        report.issue(&directory, "error", "unregistered_project", "Project directory has no registry entry", "Preserve this directory and reconcile the project list with a verified backup.");
                    }
                    let core = directory.join("acom.db");
                    if let Some((_fd, db)) = report.database(&core, true) {
                        let valid = core_schema_ok(&db)
                            && db.query_row(
                                "SELECT count(*)=1 AND min(id)=1 FROM projects",
                                [],
                                |row| row.get::<_, bool>(0),
                            ) == Ok(true);
                        if !valid || crate::app::check_stored_schema(&db).is_err() {
                            report.issue(
                                &core,
                                "error",
                                "invalid_project_core",
                                "Invalid project identity or settings",
                                "Restore the project core from a verified backup.",
                            );
                        } else if let (Some(project), Some((_, settings)), Some(instance)) =
                            (registered.get(&id), shared.as_ref(), instance.as_deref())
                        {
                            if super::recovery::check_project_identity(
                                settings, &db, instance, project,
                            )
                            .is_err()
                            {
                                report.issue(&core, "error", "project_identity_mismatch",
                                    "Project identity or settings disagree with the installation",
                                    "Restore matching registry, configuration and project data from a verified backup.");
                            } else if installation_ok {
                                candidates.push(id);
                            }
                        }
                    }
                    report.compact_residue(&directory);
                    if deep {
                        report.deep_project_stores(&directory);
                    }
                }
            }
            Err(_) => {
                complete = false;
                report.issue(
                    &projects_dir,
                    "error",
                    "unreadable_directory",
                    "Cannot list project directories",
                    "Check directory permissions and rerun.",
                );
            }
        }
    }
    for id in registered.keys() {
        if complete && !seen.contains(id) {
            report.issue(
                &projects_dir.join(id),
                "error",
                "missing_project",
                "Registered project directory is missing",
                "Restore the project directory from a verified backup or reconcile the registry.",
            );
        }
    }
    let mut result = finish(report);
    if result["ok"] == false && !candidates.is_empty() {
        candidates.sort();
        result["export_candidates_omitted"] = json!(candidates.len().saturating_sub(100));
        candidates.truncate(100);
        result["export_candidates"] = json!(candidates);
    }
    Ok(result)
}

fn finish(report: Report<'_>) -> Value {
    json!({"ok":report.ok,"deep":report.deep,"issues":report.issues,"issue_overflow":report.dropped_issues,
        "checked":{"databases":report.databases,"projects":report.projects}})
}

pub(super) fn shared_schema_ok(db: &Connection) -> bool {
    let version = db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0));
    let application = db.query_row("PRAGMA application_id", [], |row| row.get::<_, i64>(0));
    let tables = db.query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN ('configs','usage_checks','account_events')", [], |row| row.get::<_, i64>(0));
    version == Ok(2) && application == Ok(1094929735) && tables == Ok(3)
}

pub(super) fn core_schema_ok(db: &Connection) -> bool {
    let version = db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0));
    let application = db.query_row("PRAGMA application_id", [], |row| row.get::<_, i64>(0));
    let tables = db.query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN ('projects','agents','messages')", [], |row| row.get::<_, i64>(0));
    version == Ok(3) && application == Ok(1094929731) && tables == Ok(3)
}

fn check_core_schema(report: &mut Report<'_>, db: &Connection, path: &Path) {
    if !core_schema_ok(db) {
        report.issue(
            path,
            "error",
            "invalid_core_schema",
            "Core database schema is missing or incompatible",
            "Restore a matching core database from a verified backup.",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (PathBuf, String) {
        let home = std::env::temp_dir().join(format!("acom-doctor-{}", crate::harness::new_uuid()));
        let ws =
            crate::workspace::Workspace::open(home.clone(), "http://localhost:1".into()).unwrap();
        let row = ws.add(home.to_str().unwrap(), "user").unwrap();
        (home, row["id"].as_str().unwrap().to_owned())
    }

    #[test]
    fn clean_fixture_and_missing_registry() {
        let (home, id) = fixture();
        let clean = inspect(&home, false).unwrap();
        assert_eq!(clean["ok"], true, "{clean}");
        assert_eq!(clean["checked"]["databases"], 3);
        for suffix in ["-journal", "-wal", "-shm"] {
            assert!(!home.join(format!("global/acom.db{suffix}")).exists());
            assert!(!home.join(format!("global/shared.db{suffix}")).exists());
            assert!(
                !home
                    .join("projects")
                    .join(&id)
                    .join(format!("acom.db{suffix}"))
                    .exists()
            );
        }
        fs::remove_file(home.join("global/acom.db")).unwrap();
        let broken = inspect(&home, false).unwrap();
        assert_eq!(broken["ok"], false);
        assert!(
            broken["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|issue| issue["kind"] == "missing_database"
                    && issue["path"] == "global/acom.db")
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn sidecar_blocks_main_file_inspection_without_changes() {
        let (home, id) = fixture();
        let sidecar = home.join("projects").join(&id).join("acom.db-journal");
        fs::write(&sidecar, b"pending recovery").unwrap();
        let report = inspect(&home, true).unwrap();
        assert_eq!(report["ok"], false);
        assert!(
            report["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|issue| issue["kind"] == "restart_recovery_required")
        );
        assert_eq!(fs::read(&sidecar).unwrap(), b"pending recovery");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn mismatch_is_error_but_optional_history_is_warning() {
        let (home, id) = fixture();
        fs::write(home.join("global/metrics.db"), b"invalid optional history").unwrap();
        let quick = inspect(&home, false).unwrap();
        assert_eq!(quick["ok"], true, "{quick}");
        let deep = inspect(&home, true).unwrap();
        assert_eq!(deep["ok"], true, "{deep}");
        assert!(
            deep["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|issue| issue["severity"] == "warning")
        );
        let core = Connection::open(home.join("projects").join(&id).join("acom.db")).unwrap();
        core.execute("UPDATE projects SET name='other' WHERE id=1", [])
            .unwrap();
        drop(core);
        let broken = inspect(&home, false).unwrap();
        assert_eq!(broken["ok"], false);
        assert!(
            broken["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|issue| issue["kind"] == "project_identity_mismatch")
        );
        fs::remove_dir_all(home).unwrap();
    }
}
