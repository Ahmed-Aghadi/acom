use super::*;
use recovery::{no_sidecars, open_checked};
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

fn copy_database(source: &Path, target: &Path) -> R<()> {
    no_sidecars(source)?;
    let meta = fs::symlink_metadata(source).map_err(io_error)?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() == 0 {
        return Err(conflict(format!(
            "{} must be a nonempty regular database with one link",
            source.display()
        )));
    }
    let mut input = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(source)
        .map_err(io_error)?;
    let opened = input.metadata().map_err(io_error)?;
    if opened.dev() != meta.dev() || opened.ino() != meta.ino() || opened.len() != meta.len() {
        return Err(conflict(
            "database changed while opening for offline export",
        ));
    }
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
        .map_err(io_error)?;
    io::copy(&mut input, &mut output).map_err(io_error)?;
    output.sync_all().map_err(io_error)?;
    let after = input.metadata().map_err(io_error)?;
    let path_after = fs::symlink_metadata(source).map_err(io_error)?;
    if after.len() != meta.len()
        || after.modified().map_err(io_error)? != meta.modified().map_err(io_error)?
        || after.ctime() != meta.ctime()
        || after.ctime_nsec() != meta.ctime_nsec()
        || path_after.dev() != meta.dev()
        || path_after.ino() != meta.ino()
    {
        return Err(conflict("database changed during offline export"));
    }
    no_sidecars(source)?;
    Ok(())
}

fn checked_settings(text: &str) -> R<Settings> {
    let settings: Settings = serde_json::from_str(text)
        .map_err(|error| bad(format!("invalid saved project settings: {error}")))?;
    crate::app::portable::check_settings(&settings)?;
    Ok(settings)
}

pub(crate) fn rescue_project(home: &Path, id: &str, destination: &Path) -> R<Value> {
    validate_uuid(id)?;
    if !destination.is_absolute()
        || !matches!(destination.to_str(), Some(path) if path.ends_with(".tar") || path.ends_with(".tar.zst"))
    {
        return Err(bad(
            "offline export destination must be an absolute .tar or .tar.zst path",
        ));
    }
    require_directory(home)?;
    let home = fs::canonicalize(home).map_err(io_error)?;
    let parent = fs::canonicalize(
        destination
            .parent()
            .ok_or_else(|| bad("destination needs a parent directory"))?,
    )
    .map_err(io_error)?;
    if parent.starts_with(&home) {
        return Err(bad("offline export destination must be outside ACOM_HOME"));
    }
    let destination = parent.join(
        destination
            .file_name()
            .ok_or_else(|| bad("destination needs a filename"))?,
    );
    validate_layout(&home.join(LAYOUT_FILE))?;
    let global = home.join("global");
    let projects = home.join("projects");
    let project_dir = projects.join(id);
    for directory in [&global, &projects, &project_dir] {
        require_directory(directory)?;
    }
    let shared_db = open_checked(&global.join("shared.db"), true, true)
        .map_err(|e| e.at("global/shared.db"))?;
    let registry_db =
        open_checked(&global.join("acom.db"), true, true).map_err(|e| e.at("global/acom.db"))?;
    if !doctor::shared_schema_ok(&shared_db) || !doctor::core_schema_ok(&registry_db) {
        return Err(conflict("unsupported shared database or registry format"));
    }
    let instance: String = registry_db.query_row(
        "SELECT instance_id FROM workspace_identity WHERE id=1",
        [],
        |row| row.get(0),
    )?;
    validate_uuid(&instance)?;
    let project = registry_db.query_row(
        "SELECT id,path,name,created_at,source_instance,imported_at FROM workspace_projects WHERE id=?",
        [id], project_from_row,
    ).optional()?.ok_or_else(||not_found("project is absent from the workspace registry"))?;
    validate_uuid(&project.source_instance)?;
    if project.created_at < 0 {
        return Err(conflict("invalid project creation time in registry"));
    }
    let stage = Stage::new(&parent)?;
    let staged = stage.0.join("acom.db");
    copy_database(&project_dir.join("acom.db"), &staged)?;
    let core_db = crate::app::portable::validate_state(&staged)?;
    if !doctor::core_schema_ok(&core_db) {
        return Err(conflict("unsupported project database format"));
    }
    let (config, custom): (Option<i64>, Option<String>) =
        core_db.query_row("SELECT config,custom FROM projects WHERE id=1", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    let configuration = if let Some(custom) = custom {
        Configuration::Snapshot {
            name: None,
            key: None,
            settings: Box::new(checked_settings(&custom)?),
        }
    } else if config == Some(1) {
        Configuration::Default {
            fingerprint: default_fingerprint(),
        }
    } else {
        let config = config.ok_or_else(|| conflict("project has no saved configuration"))?;
        let named: Option<(String, String, String)> = shared_db
            .query_row(
                "SELECT name,uuid,settings FROM configs WHERE id=?",
                [config],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let (name, key, settings) =
            named.ok_or_else(|| conflict("project's named configuration is missing"))?;
        if name.trim().is_empty()
            || name == "Default"
            || key.len() != 32
            || !key
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(conflict(
                "project's named configuration identity is invalid",
            ));
        }
        Configuration::Snapshot {
            name: Some(name),
            key: Some(key),
            settings: Box::new(checked_settings(&settings)?),
        }
    };
    recovery::check_project_identity(&shared_db, &core_db, &instance, &project)?;
    recovery::compare_registry(&registry_db, &shared_db)?;
    let manifest = Manifest {
        format: "acom-project".into(),version:1,project:project.id,source_instance:project.source_instance,
        created_at:project.created_at,exported_at:now(),configuration,
        metrics_error:Some("Metric history was omitted by offline rescue export".into()),
        warnings:vec!["Offline rescue export omits metric history, activity logs, native backups, and issue records.".into()],
    };
    let size = fs::metadata(&staged).map_err(io_error)?.len();
    publish_archive(
        &stage,
        &destination,
        manifest,
        vec![("acom.db".into(), staged, size)],
        "The archive contains private project data and the effective settings.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        root: PathBuf,
        workspace: std::sync::Arc<Workspace>,
        id: String,
    }

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "acom-rescue-{}",
                crate::harness::try_new_uuid().unwrap()
            ));
            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join("source")).unwrap();
            let workspace =
                Workspace::open(root.join("home"), "http://localhost:1".into()).unwrap();
            let project = workspace
                .add(root.join("source").to_str().unwrap(), "user")
                .unwrap();
            let id = project["id"].as_str().unwrap().to_owned();
            Self {
                root,
                workspace,
                id,
            }
        }
        fn destination(&self) -> PathBuf {
            self.root.join("rescue.tar.zst")
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn rescue_exports_importable_core_and_effective_named_settings() {
        let fixture = Fixture::new();
        let mut settings = Settings::default();
        settings.limits.max_agents_created = Some(3);
        let config = fixture
            .workspace
            .global
            .add_config("Rescue", settings.clone(), "user")
            .unwrap();
        fixture
            .workspace
            .lookup(&fixture.id)
            .unwrap()
            .set_project_config(1, Some(config), None, "user")
            .unwrap();
        let archive = fixture.destination();
        let result = rescue_project(&fixture.workspace.home, &fixture.id, &archive).unwrap();
        assert_eq!(result["files"], 2);
        let stage = Stage::new(&fixture.root).unwrap();
        let (manifest, files, _) = read_archive(archive.to_str().unwrap(), &stage.0, None).unwrap();
        assert_eq!(files.len(), 2);
        match manifest.configuration {
            Configuration::Snapshot {
                name,
                settings: saved,
                ..
            } => {
                assert_eq!(name.as_deref(), Some("Rescue"));
                assert_eq!(*saved, settings);
            }
            _ => panic!("expected named settings"),
        }
        assert!(rescue_project(&fixture.workspace.home, &fixture.id, &archive).is_err());
    }

    #[test]
    fn rescue_rejects_sidecars_and_missing_named_config_without_publication() {
        let fixture = Fixture::new();
        let archive = fixture.destination();
        let sidecar = fixture
            .workspace
            .home
            .join("projects")
            .join(&fixture.id)
            .join("acom.db-journal");
        fs::write(&sidecar, b"pending").unwrap();
        assert!(
            rescue_project(&fixture.workspace.home, &fixture.id, &archive)
                .unwrap_err()
                .1
                .contains("recovery")
        );
        assert!(!archive.exists());
        fs::remove_file(sidecar).unwrap();
        fixture
            .workspace
            .lookup(&fixture.id)
            .unwrap()
            .lock()
            .db
            .execute("UPDATE projects SET config=999,custom=NULL WHERE id=1", [])
            .unwrap();
        assert!(
            rescue_project(&fixture.workspace.home, &fixture.id, &archive)
                .unwrap_err()
                .1
                .contains("missing")
        );
        assert!(!archive.exists());
    }

    #[test]
    fn rescue_preserves_custom_settings_and_rejects_destination_in_home() {
        let fixture = Fixture::new();
        let mut settings = Settings::default();
        settings.limits.max_agents_created = Some(7);
        fixture
            .workspace
            .lookup(&fixture.id)
            .unwrap()
            .set_project_config(1, None, Some(settings.clone()), "user")
            .unwrap();
        let inside = fixture.workspace.home.join("inside.tar");
        assert!(rescue_project(&fixture.workspace.home, &fixture.id, &inside).is_err());
        assert!(!inside.exists());
        let archive = fixture.destination();
        rescue_project(&fixture.workspace.home, &fixture.id, &archive).unwrap();
        let stage = Stage::new(&fixture.root).unwrap();
        let (manifest, _, _) = read_archive(archive.to_str().unwrap(), &stage.0, None).unwrap();
        match manifest.configuration {
            Configuration::Snapshot {
                name,
                key,
                settings: saved,
            } => {
                assert!(name.is_none() && key.is_none());
                assert_eq!(*saved, settings);
            }
            _ => panic!("expected custom settings"),
        }
    }

    #[test]
    fn rescue_rejects_registry_core_identity_mismatch() {
        let fixture = Fixture::new();
        fixture
            .workspace
            .global
            .lock()
            .db
            .execute(
                "UPDATE workspace_projects SET path=? WHERE id=?",
                rusqlite::params![fixture.root.join("other").to_str().unwrap(), fixture.id],
            )
            .unwrap();
        let archive = fixture.destination();
        assert!(
            rescue_project(&fixture.workspace.home, &fixture.id, &archive)
                .unwrap_err()
                .1
                .contains("identity")
        );
        assert!(!archive.exists());
    }
}
