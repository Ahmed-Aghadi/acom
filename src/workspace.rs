use crate::app::{App, Fail, R, bad, conflict, not_found, now};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
mod dashboard;
mod doctor;
mod portable;
pub(crate) mod recovery;

const LAYOUT_FILE: &str = "workspace.json";
const PAGE_LIMIT: usize = 200;
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS workspace_identity(
  id INTEGER PRIMARY KEY CHECK(id=1),instance_id TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS workspace_projects(
  id TEXT PRIMARY KEY,path TEXT NOT NULL UNIQUE,name TEXT NOT NULL,
  created_at INTEGER NOT NULL,source_instance TEXT NOT NULL,imported_at INTEGER);
CREATE TABLE IF NOT EXISTS workspace_start_hold(id INTEGER PRIMARY KEY CHECK(id=1));
CREATE TABLE IF NOT EXISTS workspace_allowed_starts(project TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS workspace_removals(
  project TEXT PRIMARY KEY,original_path TEXT NOT NULL,trash_path TEXT NOT NULL,
  requested_at INTEGER NOT NULL,actor TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS workspace_imports(project TEXT PRIMARY KEY,stage TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS workspace_revision(id INTEGER PRIMARY KEY CHECK(id=1),value INTEGER NOT NULL);
INSERT OR IGNORE INTO workspace_revision VALUES(1,0);
CREATE TRIGGER IF NOT EXISTS workspace_project_insert AFTER INSERT ON workspace_projects BEGIN
  UPDATE workspace_revision SET value=value+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS workspace_project_delete AFTER DELETE ON workspace_projects BEGIN
  UPDATE workspace_revision SET value=value+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS workspace_project_update AFTER UPDATE ON workspace_projects
WHEN OLD.id IS NOT NEW.id OR OLD.path IS NOT NEW.path OR OLD.name IS NOT NEW.name
  OR OLD.created_at IS NOT NEW.created_at OR OLD.source_instance IS NOT NEW.source_instance
  OR OLD.imported_at IS NOT NEW.imported_at BEGIN
  UPDATE workspace_revision SET value=value+1 WHERE id=1; END;";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Layout {
    format: String,
    version: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct Project {
    id: String,
    path: String,
    name: String,
    created_at: i64,
    source_instance: String,
    imported_at: Option<i64>,
}

fn project_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get(0)?,
        path: row.get(1)?,
        name: row.get(2)?,
        created_at: row.get(3)?,
        source_instance: row.get(4)?,
        imported_at: row.get(5)?,
    })
}

#[derive(Serialize)]
pub struct StartupHold {
    pub active: bool,
    pub project_held: bool,
}

pub struct Workspace {
    pub home: PathBuf,
    pub url: String,
    pub global: Arc<App>,
    pub instance_id: String,
    projects: Mutex<BTreeMap<String, Arc<App>>>,
    lifecycle: Mutex<()>,
    pub(crate) storage: crate::storage::State,
    stopping: AtomicBool,
}

impl Workspace {
    #[cfg(test)]
    pub fn open(home: PathBuf, url: String) -> R<Arc<Self>> {
        Self::open_with_hold(home, url, false)
    }

    #[cfg(test)]
    pub fn open_with_hold(home: PathBuf, url: String, hold: bool) -> R<Arc<Self>> {
        Self::open_for_server(home, url, hold, false)
    }

    pub(crate) fn open_for_server(
        home: PathBuf,
        url: String,
        hold: bool,
        unclean: bool,
    ) -> R<Arc<Self>> {
        let fresh = prepare_layout(&home)?;
        let home = fs::canonicalize(home).map_err(io_error)?;
        let existing = (!fresh)
            .then(|| recovery::check_existing(&home, unclean))
            .transpose()?;
        let url = url.trim_end_matches('/').to_owned();
        let global_home = home.join("global");
        if global_home.try_exists().map_err(io_error)? {
            require_directory(&global_home)?;
        }
        let shared = global_home.join("shared.db");
        let issues = Arc::new(crate::issues::Store::new(global_home.join("issues.db")));
        let global = App::open_shared(
            global_home,
            url.clone(),
            &shared,
            Default::default(),
            issues,
        )?;
        let instance_id = {
            let st = global.lock();
            st.db.execute_batch(SCHEMA)?;
            let saved = st
                .db
                .query_row(
                    "SELECT instance_id FROM workspace_identity WHERE id=1",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            let instance_id = match saved {
                Some(id) => {
                    validate_uuid(&id)?;
                    id
                }
                None => {
                    let id = crate::harness::try_new_uuid().map_err(io_error)?;
                    st.db
                        .execute("INSERT INTO workspace_identity VALUES(1,?)", [&id])?;
                    id
                }
            };
            recovery::initialize_index(&st.db)?;
            if hold {
                let transaction = st.db.unchecked_transaction()?;
                transaction.execute("INSERT OR IGNORE INTO workspace_start_hold VALUES(1)", [])?;
                transaction.execute("DELETE FROM workspace_allowed_starts", [])?;
                st.log(
                    None,
                    "user",
                    "started server with agent starts held for all projects",
                )?;
                transaction.commit()?;
            }
            st.db.execute("DELETE FROM global.shared_lock_queue", [])?;
            instance_id
        };
        crate::app::private_directory(&home.join("projects")).map_err(io_error)?;
        crate::app::private_directory(&home.join("trash")).map_err(io_error)?;
        require_directory(&home.join("projects"))?;
        require_directory(&home.join("trash"))?;
        if fresh {
            recovery::sync_directory(&home.join("global"))?;
            recovery::sync_directory(&home)?;
        }
        let workspace = Arc::new(Self {
            home,
            url,
            global,
            instance_id,
            projects: Mutex::new(BTreeMap::new()),
            lifecycle: Mutex::new(()),
            storage: Default::default(),
            stopping: AtomicBool::new(false),
        });
        workspace
            .global
            .initialize_metric_origin(&workspace.instance_id, None)?;
        workspace.recover_removals()?;
        workspace.recover_imports()?;
        let records = workspace.records()?;
        workspace.recover_unregistered_stages(&records)?;
        if let Some(shared) = existing {
            for project in &records {
                recovery::check_project(
                    &workspace.home,
                    &shared,
                    &workspace.instance_id,
                    project,
                    unclean,
                )
                .map_err(|e| e.at(format!("projects/{}/acom.db", project.id)))?;
            }
        }
        for project in records {
            let directory = workspace.project_directory(&project.id);
            let reconcile_started = now();
            let engine = workspace
                .open_engine(&project.id, directory)
                .map_err(|e| e.at(format!("projects/{}/acom.db", project.id)))?;
            crate::storage::compact::recover_stages(&engine);
            engine.initialize_metric_origin(&workspace.instance_id, project.imported_at)?;
            let reconciled = crate::app::rows(
                &engine.lock().db,
                "SELECT id FROM agents WHERE state='paused' AND pause_reason='restart' AND paused_at>=?",
                [reconcile_started],
            )?;
            for agent in reconciled {
                engine.capture_agent_metrics(agent["id"].as_i64().unwrap(), true);
            }
            workspace.publish_engine(&project, engine);
        }
        workspace
            .global
            .lock()
            .db
            .execute("UPDATE global.usage_checks SET in_flight=0", [])?;
        if unclean {
            let projects = workspace.projects().len();
            eprintln!(
                "Previous startup or shutdown was interrupted. SQLite checks passed for the registry, shared settings and {projects} project databases. Review Issues before resuming interrupted agents."
            );
            workspace
                .global
                .issue(crate::issues::UNCLEAN, None)
                .record(json!({"projects_checked":projects,"databases_checked":projects+2}));
        }
        Ok(workspace)
    }

    fn projects(&self) -> MutexGuard<'_, BTreeMap<String, Arc<App>>> {
        self.projects
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(crate) fn lifecycle(&self) -> MutexGuard<'_, ()> {
        self.lifecycle
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    pub(crate) fn require_running(&self) -> R<()> {
        if self.is_stopping() {
            Err(Fail(503, "the server is stopping".into()))
        } else {
            Ok(())
        }
    }

    fn project_directory(&self, id: &str) -> PathBuf {
        self.home.join("projects").join(id)
    }

    fn engine_url(&self, id: &str) -> String {
        format!("{}/p/{id}", self.url)
    }

    fn records(&self) -> R<Vec<Project>> {
        let st = self.global.lock();
        let mut statement=st.db.prepare("SELECT id,path,name,created_at,source_instance,imported_at FROM workspace_projects ORDER BY id")?;
        statement
            .query_map([], project_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    fn record(&self, id: &str) -> R<Project> {
        validate_uuid(id)?;
        self.global.lock().db.query_row(
            "SELECT id,path,name,created_at,source_instance,imported_at FROM workspace_projects WHERE id=?",[id],project_from_row,
        ).optional()?.ok_or_else(||not_found(format!("no project {id}")))
    }

    fn open_engine(&self, id: &str, directory: PathBuf) -> R<Arc<App>> {
        let engine = App::open_shared(
            directory,
            self.engine_url(id),
            &self.home.join("global/shared.db"),
            self.global.project_names.clone(),
            self.global.issues.clone(),
        )?;
        engine.lock().starts_held = self.startup_hold(Some(id))?.project_held;
        Ok(engine)
    }

    pub fn startup_hold(&self, project: Option<&str>) -> R<StartupHold> {
        Ok(self.global.lock().db.query_row(
            "SELECT active, active AND ?1 IS NOT NULL AND NOT EXISTS
             (SELECT 1 FROM workspace_allowed_starts WHERE project=?1)
             FROM (SELECT EXISTS(SELECT 1 FROM workspace_start_hold) AS active)",
            [project],
            |row| {
                Ok(StartupHold {
                    active: row.get(0)?,
                    project_held: row.get(1)?,
                })
            },
        )?)
    }

    pub fn release_hold(&self, project: Option<&str>, by: &str) -> R<StartupHold> {
        let _lifecycle = self.lifecycle();
        self.require_running()?;
        let targets = self.targets(project)?;
        let state = self.startup_hold(project)?;
        if !state.active || (project.is_some() && !state.project_held) {
            return Ok(state);
        }
        let _available = targets
            .iter()
            .map(|(_, engine)| engine.available())
            .collect::<R<Vec<_>>>()?;
        {
            let st = self.global.lock();
            let transaction = st.db.unchecked_transaction()?;
            if let Some(id) = project {
                transaction.execute("INSERT INTO workspace_allowed_starts VALUES(?)", [id])?;
                st.log(None, by, &format!("released startup hold for project {id}"))?;
            } else {
                transaction.execute("DELETE FROM workspace_start_hold", [])?;
                transaction.execute("DELETE FROM workspace_allowed_starts", [])?;
                st.log(None, by, "released startup hold for all projects")?;
            }
            transaction.commit()?;
        }
        for (_, engine) in &targets {
            engine.lock().starts_held = false;
        }
        Ok(StartupHold {
            active: project.is_some(),
            project_held: false,
        })
    }

    fn publish_engine(&self, project: &Project, engine: Arc<App>) {
        self.global
            .project_names
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .add(&project.id, &project.name);
        self.projects().insert(project.id.clone(), engine);
    }

    pub fn lookup(&self, id: &str) -> R<Arc<App>> {
        validate_uuid(id)?;
        self.projects()
            .get(id)
            .cloned()
            .ok_or_else(|| not_found(format!("no project {id}")))
    }

    pub fn engines(&self) -> Vec<(String, Arc<App>)> {
        self.projects()
            .iter()
            .map(|(id, engine)| (id.clone(), engine.clone()))
            .collect()
    }

    pub fn registry_revision(&self) -> R<i64> {
        Ok(self.global.lock().db.query_row(
            "SELECT value FROM workspace_revision WHERE id=1",
            [],
            |row| row.get(0),
        )?)
    }

    pub fn projects_revision(&self) -> R<String> {
        let _lifecycle = self.lifecycle();
        let mut generations = format!("{}:{}", self.instance_id, self.registry_revision()?);
        for (id, engine) in self.engines() {
            generations.push_str(&format!(":{id}:{}", engine.project_revision()?));
        }
        Ok(crate::paging::fingerprint(generations))
    }

    fn summary(&self, project: &Project, engine: &App) -> R<Value> {
        let ((config, config_name), (counts, unread, _)) = engine.summary_fields()?;
        let active = counts["working"].as_i64().unwrap() + counts["idle"].as_i64().unwrap();
        Ok(json!({
            "id":project.id, "name":project.name, "path":project.path,
            "created_at":project.created_at, "source_instance":project.source_instance,
            "imported_at":project.imported_at, "config":config, "config_name":config_name,
            "agents":counts["agents"], "active":active, "unread":unread
        }))
    }

    pub fn project(&self, id: &str) -> R<Value> {
        let project = self.record(id)?;
        self.summary(&project, self.lookup(id)?.as_ref())
    }

    pub fn first(&self) -> R<Option<Value>> {
        let id = self
            .global
            .lock()
            .db
            .query_row(
                "SELECT id FROM workspace_projects ORDER BY name,id LIMIT 1",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        id.map(|id| self.project(&id)).transpose()
    }

    pub fn list(&self, limit: usize, after: Option<&str>) -> R<Value> {
        let _lifecycle = self.lifecycle();
        if !(1..=PAGE_LIMIT).contains(&limit) {
            return Err(bad(format!("project page limit must be 1–{PAGE_LIMIT}")));
        }
        if let Some(after) = after {
            validate_uuid(after)?;
        }
        let (records, total) = {
            let st = self.global.lock();
            let total: i64 =
                st.db
                    .query_row("SELECT count(*) FROM workspace_projects", [], |row| {
                        row.get(0)
                    })?;
            let mut statement=st.db.prepare("SELECT id,path,name,created_at,source_instance,imported_at FROM workspace_projects WHERE id>? ORDER BY id LIMIT ?")?;
            let records = statement
                .query_map(
                    params![after.unwrap_or(""), (limit + 1) as i64],
                    project_from_row,
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            (records, total)
        };
        let more = records.len() > limit;
        let records: Vec<_> = records.into_iter().take(limit).collect();
        let next = more.then(|| records.last().unwrap().id.clone());
        let items = records
            .iter()
            .map(|project| self.summary(project, self.lookup(&project.id)?.as_ref()))
            .collect::<R<Vec<_>>>()?;
        Ok(json!({"items":items,"total":total,"next":next}))
    }

    pub fn at_path(&self, path: &str) -> R<Value> {
        let canonical = canonical_project(path)?;
        let ids: BTreeMap<_, _> = self
            .records()?
            .into_iter()
            .map(|project| (PathBuf::from(&project.path), project.id))
            .collect();
        for ancestor in canonical.ancestors() {
            if let Some(id) = ids.get(ancestor) {
                return self.project(id);
            }
        }
        Err(not_found(format!(
            "{} isn't in an acom project; add it with `acom project add`",
            canonical.display()
        )))
    }

    pub fn add(&self, path: &str, by: &str) -> R<Value> {
        let _lifecycle = self.lifecycle();
        self.require_running()?;
        let canonical = canonical_project(path)?;
        let path = canonical
            .to_str()
            .ok_or_else(|| bad("project paths must be valid UTF-8"))?;
        let existing = self
            .global
            .lock()
            .db
            .query_row(
                "SELECT id FROM workspace_projects WHERE path=?",
                [path],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        if let Some(id) = existing {
            let mut value = self.project(&id)?;
            value["added"] = json!(false);
            return Ok(value);
        }
        let (id, directory) = self.reserve_directory()?;
        let initialized = (|| {
            let engine = self.open_engine(&id, directory.clone())?;
            // A new project's subscriptions must not replay account events from
            // before the project existed. Existing engines retain their cursor.
            engine.lock().db.execute("UPDATE account_cursor SET event_id=(SELECT coalesce(max(id),0) FROM global.account_events) WHERE id=1",[])?;
            let local = engine.add_project(path, by)?;
            if local["id"] != 1 {
                return Err(conflict("a new engine did not allocate local project 1"));
            }
            engine.initialize_metric_origin(&self.instance_id, None)?;
            let project = Project {
                id: id.clone(),
                path: path.into(),
                name: local["name"]
                    .as_str()
                    .ok_or_else(|| Fail(500, "project name missing".into()))?
                    .into(),
                created_at: now(),
                source_instance: self.instance_id.clone(),
                imported_at: None,
            };
            let mut summary = self.summary(&project, &engine)?;
            recovery::sync_directory(&directory)?;
            recovery::sync_directory(&self.home.join("projects"))?;
            {
                let st = self.global.lock();
                let transaction = st.db.unchecked_transaction()?;
                recovery::register(&transaction, &project)?;
                transaction.execute(
                    "INSERT INTO global.config_uses(project,config) VALUES(?,1)",
                    [&project.id],
                )?;
                st.log(None, by, &format!("added project {}", project.path))?;
                transaction.commit()?;
            }
            self.publish_engine(&project, engine);
            summary["added"] = json!(true);
            Ok(summary)
        })();
        match initialized {
            Ok(value) => Ok(value),
            Err(error) => {
                let trash = self
                    .home
                    .join("trash")
                    .join(format!("unregistered-{id}-{}", now()));
                if let Err(move_error) = fs::rename(&directory, &trash) {
                    return Err(Fail(
                        500,
                        format!(
                            "{}. New unregistered state remains at {}: {move_error}",
                            error.1,
                            directory.display()
                        ),
                    ));
                }
                self.global
                    .lock()
                    .db
                    .execute("DELETE FROM global.config_uses WHERE project=?", [&id])?;
                Err(error)
            }
        }
    }

    fn reserve_directory(&self) -> R<(String, PathBuf)> {
        for _ in 0..16 {
            let id = crate::harness::try_new_uuid().map_err(io_error)?;
            let directory = self.project_directory(&id);
            match fs::DirBuilder::new().mode(0o700).create(&directory) {
                Ok(()) => return Ok((id, directory)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(io_error(error)),
            }
        }
        Err(conflict("could not allocate a unique project identity"))
    }

    fn validate_lock_projects(&self, ids: &[String]) -> R<()> {
        if ids.is_empty() || ids.len() > 200 {
            return Err(bad("select all projects or 1–200 project IDs"));
        }
        let unique: std::collections::BTreeSet<_> = ids.iter().collect();
        if unique.len() != ids.len() {
            return Err(bad("duplicate project ID in lock access"));
        }
        for id in ids {
            self.lookup(id)?;
        }
        Ok(())
    }

    pub fn new_shared_lock(
        &self,
        project: &str,
        name: &str,
        about: &str,
        projects: Option<Vec<String>>,
        max: u32,
    ) -> R<()> {
        let _guard = self.lifecycle();
        self.require_running()?;
        if let Some(ids) = &projects {
            if !ids.iter().any(|id| id == project) {
                return Err(bad("include the current project in the global lock scope"));
            }
            self.validate_lock_projects(ids)?;
        }
        let engine = self.lookup(project)?;
        let _available = engine.available()?;
        engine.new_shared_lock(name, about, projects, max)
    }

    pub fn set_shared_lock_projects(
        &self,
        project: &str,
        name: &str,
        projects: Option<Vec<String>>,
        expected: Option<Option<Vec<String>>>,
    ) -> R<bool> {
        let _guard = self.lifecycle();
        self.require_running()?;
        let engine = self.lookup(project)?;
        if let Some(ids) = &projects {
            self.validate_lock_projects(ids)?;
        }
        let _available = engine.available()?;
        let changed = engine.set_shared_lock_projects(name, projects, expected)?;
        if changed {
            for (_, engine) in self.engines() {
                engine.cv.notify_all();
            }
        }
        Ok(changed)
    }

    pub fn set_shared_lock_enabled(
        &self,
        project: &str,
        name: &str,
        enabled: bool,
        by: &str,
    ) -> R<bool> {
        let _guard = self.lifecycle();
        self.require_running()?;
        let engine = self.lookup(project)?;
        let lease = {
            let _available = engine.available()?;
            engine.shared_lease(name)?
        };
        let holder = match lease {
            Some((id, _)) if id != project => self.lookup(&id)?,
            _ => engine,
        };
        let _available = holder.available()?;
        let changed = holder.set_shared_lock_enabled(name, enabled, by)?;
        if changed {
            for (_, engine) in self.engines() {
                engine.cv.notify_all();
            }
        }
        Ok(changed)
    }

    pub fn remove(&self, id: &str, by: &str) -> R<Value> {
        let _lifecycle = self.lifecycle();
        self.require_running()?;
        let project = self.record(id)?;
        let engine = self.lookup(id)?;
        let _available = engine.available()?;
        let directory = self.project_directory(id);
        require_directory(&self.home.join("projects"))?;
        require_directory(&self.home.join("trash"))?;
        require_directory(&directory)?;
        let trash = self.home.join("trash").join(format!(
            "{id}-{}",
            crate::harness::try_new_uuid().map_err(io_error)?
        ));
        if trash.try_exists().map_err(io_error)? {
            return Err(conflict("the allocated trash destination already exists"));
        }
        {
            let mut st = engine.lock();
            let agents: i64 = st
                .db
                .query_row("SELECT count(*) FROM agents", [], |row| row.get(0))?;
            if agents > 0 || !st.procs.is_empty() || !st.stopping_agents.is_empty() {
                return Err(conflict("only a project without agents can be removed"));
            }
            if st.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM scheduled_launches WHERE state='queued')",
                [],
                |row| row.get::<_, bool>(0),
            )? {
                return Err(conflict(
                    "cancel scheduled launches before removing the project",
                ));
            }
            st.shutting_down = true;
        }
        // The intent makes an interruption between the filesystem move and registry
        // commit recoverable. No project state is recursively deleted.
        let intent = (|| {
            let st = self.global.lock();
            st.db.execute("INSERT INTO workspace_removals(project,original_path,trash_path,requested_at,actor) VALUES(?,?,?,?,?)",params![id,directory.to_string_lossy(),trash.to_string_lossy(),now(),by])?;
            Ok(())
        })();
        if let Err(error) = intent {
            engine.lock().shutting_down = false;
            return Err(error);
        }
        if let Err(error) = fs::rename(&directory, &trash) {
            engine.lock().shutting_down = false;
            self.global
                .lock()
                .db
                .execute("DELETE FROM workspace_removals WHERE project=?", [id])?;
            return Err(io_error(error));
        }
        let committed = self
            .sync_directories()
            .and_then(|_| self.finish_removal(id, &project.path, &trash, by));
        if let Err(error) = committed {
            match fs::rename(&trash, &directory) {
                Ok(()) => {
                    engine.lock().shutting_down = false;
                    self.sync_directories()?;
                    self.global
                        .lock()
                        .db
                        .execute("DELETE FROM workspace_removals WHERE project=?", [id])?;
                    return Err(error);
                }
                Err(restore) => {
                    return Err(Fail(
                        500,
                        format!(
                            "{}. Project is unavailable; state is preserved at {} and removal will reconcile on restart: {restore}",
                            error.1,
                            trash.display()
                        ),
                    ));
                }
            }
        }
        self.projects().remove(id);
        self.global
            .project_names
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        Ok(json!({"id":id,"removed":true,"trash_path":trash,"recoverable":true}))
    }

    fn sync_directories(&self) -> R<()> {
        for directory in ["projects", "trash"] {
            fs::File::open(self.home.join(directory))
                .and_then(|file| file.sync_all())
                .map_err(io_error)?;
        }
        Ok(())
    }

    fn finish_removal(&self, id: &str, path: &str, trash: &Path, by: &str) -> R<()> {
        let st = self.global.lock();
        let transaction = st.db.unchecked_transaction()?;
        transaction.execute("DELETE FROM workspace_allowed_starts WHERE project=?", [id])?;
        recovery::unregister(&transaction, id)?;
        transaction.execute("DELETE FROM global.config_uses WHERE project=?", [id])?;
        transaction.execute("UPDATE global.shared_locks SET projects=(SELECT json_group_array(value) FROM json_each(projects) WHERE value<>?1)
            WHERE EXISTS(SELECT 1 FROM json_each(projects) WHERE value=?1)",[id])?;
        transaction.execute("DELETE FROM global.shared_locks WHERE projects='[]'", [])?;
        transaction.execute("DELETE FROM workspace_removals WHERE project=?", [id])?;
        st.log(
            None,
            by,
            &format!(
                "removed project {path}; saved state moved to {}",
                trash.display()
            ),
        )?;
        transaction.commit()?;
        Ok(())
    }

    fn recover_removals(&self) -> R<()> {
        let pending = {
            let st = self.global.lock();
            let mut statement=st.db.prepare("SELECT project,original_path,trash_path,actor FROM workspace_removals ORDER BY project")?;
            statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (id, original, trash, actor) in pending {
            validate_uuid(&id)?;
            let original = PathBuf::from(original);
            let trash = PathBuf::from(trash);
            if original != self.project_directory(&id)
                || trash.parent() != Some(self.home.join("trash").as_path())
                || !trash
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(&format!("{id}-")))
            {
                return Err(conflict(
                    "invalid saved project removal paths; state has not been moved",
                ));
            }
            match (
                original.try_exists().map_err(io_error)?,
                trash.try_exists().map_err(io_error)?,
            ) {
                (true, false) => {
                    self.global
                        .lock()
                        .db
                        .execute("DELETE FROM workspace_removals WHERE project=?", [&id])?;
                }
                (false, true) => {
                    let project = self.record(&id)?;
                    self.finish_removal(&id, &project.path, &trash, &actor)?;
                }
                _ => {
                    return Err(conflict(format!(
                        "cannot reconcile removal of project {id}: expected exactly one saved state directory"
                    )));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn overview_totals(&self) -> R<Value> {
        let (mut pause, mut resume, mut restart, mut unread) = (0_i64, 0_i64, 0_i64, 0_i64);
        for (_, engine) in self.engines() {
            let (counts, messages, held) = engine.dashboard_counts()?;
            unread = unread.saturating_add(messages);
            pause += counts["pause_eligible"].as_i64().unwrap();
            if !held {
                resume += counts["resume_eligible"].as_i64().unwrap();
                restart += counts["restart_paused"].as_i64().unwrap();
            }
        }
        Ok(
            json!({"pause_eligible":pause,"resume_eligible":resume,"restart_paused":restart,"unread_total":unread}),
        )
    }

    fn targets(&self, project: Option<&str>) -> R<Vec<(String, Arc<App>)>> {
        match project {
            Some(id) => Ok(vec![(id.into(), self.lookup(id)?)]),
            None => Ok(self.engines()),
        }
    }

    fn bulk(&self, project: Option<&str>, by: &str, action: &str) -> R<Value> {
        self.require_running()?;
        let mut results = Vec::new();
        let mut errors = Vec::new();
        for (id, engine) in self.targets(project)? {
            let _available = match engine.available() {
                Ok(guard) => guard,
                Err(e) => {
                    errors.push(json!({"project":id,"status":e.0,"error":e.1}));
                    continue;
                }
            };
            if action != "pause" && engine.lock().starts_held {
                if project.is_some() {
                    return Err(conflict(
                        "allow starts in this project before resuming agents",
                    ));
                }
                results.push(json!({"project":id,"ids":[],"warnings":["Skipped because agent starts are held"]}));
                continue;
            }
            let outcome = match action {
                "pause" => engine.pause_all(Some(1), by),
                "resume" => engine.resume_all(Some(1), by),
                "resume-restart" => engine.resume_restart(Some(1), by),
                _ => unreachable!(),
            };
            match outcome {
                Ok(mut value) => {
                    value["project"] = json!(id);
                    results.push(value)
                }
                Err(error) => errors.push(json!({"project":id,"status":error.0,"error":error.1})),
            }
        }
        let count = |key: &str| {
            results
                .iter()
                .map(|v| v[key].as_array().map_or(0, Vec::len))
                .sum::<usize>()
        };
        let counts = json!({"ids":count("ids"),"warnings":count("warnings"),"errors":errors.len()+count("errors")});
        Ok(json!({"results":results,"errors":errors,"counts":counts}))
    }

    pub fn pause_all(&self, project: Option<&str>, by: &str) -> R<Value> {
        self.bulk(project, by, "pause")
    }
    pub fn resume_all(&self, project: Option<&str>, by: &str) -> R<Value> {
        self.bulk(project, by, "resume")
    }
    pub fn resume_restart(&self, project: Option<&str>, by: &str) -> R<Value> {
        self.bulk(project, by, "resume-restart")
    }

    pub fn tick(&self) -> R<()> {
        if self.is_stopping() {
            return Ok(());
        }
        self.global.capture_account_metrics();
        self.global.sample_metrics();
        let mut errors = Vec::new();
        for (id, engine) in self.engines() {
            // The core is stopped and locked. Skip its tick so other
            // projects' deadlines and account changes keep being processed.
            let directory = engine.directory();
            if directory.is_some() {
                continue;
            }
            let issue = engine.issue(crate::issues::TICK, None);
            if let Err(error) = engine
                .sync_accounts()
                .map_err(|e| e.at("sync shared account state"))
                .and_then(|_| engine.tick())
            {
                let stage = error
                    .1
                    .split_once(':')
                    .map(|(stage, _)| stage)
                    .filter(|stage| {
                        matches!(
                            *stage,
                            "sync shared account state"
                                | "process subscriptions"
                                | "expire locks"
                                | "list projects for limit checks"
                                | "start scheduled launches"
                                | "drain pending wakes"
                        )
                    })
                    .unwrap_or("maintenance");
                issue.record(json!({"stage":stage,"status":error.0}));
                errors.push(format!("project {id}: {}", error.1));
            } else {
                issue.resolved();
            }
            engine.sample_metrics();
        }
        combined_errors(errors)
    }

    pub fn shutdown(&self) -> R<()> {
        let _lifecycle = self.lifecycle();
        self.stopping.store(true, Ordering::Release);
        self.stop_compactions();
        let engines = self.engines();
        for (_, engine) in &engines {
            engine.lock().shutting_down = true;
        }
        let mut errors = Vec::new();
        for (id, engine) in engines {
            if let Err(error) = engine.shutdown() {
                engine
                    .issue(crate::issues::SHUTDOWN, None)
                    .record(json!({"status":error.0}));
                errors.push(format!("project {id}: {}", error.1));
            }
        }
        if let Err(error) = self.global.shutdown() {
            self.global
                .issue(crate::issues::SHUTDOWN, None)
                .record(json!({"status":error.0}));
            errors.push(format!("global state: {}", error.1));
        }
        combined_errors(errors)
    }
}

pub fn validate_uuid(id: &str) -> R<()> {
    if id.len() != 36
        || !id.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
    {
        return Err(bad("project identities must be canonical UUIDs"));
    }
    Ok(())
}

fn canonical_project(path: &str) -> R<PathBuf> {
    let canonical = fs::canonicalize(path).map_err(|error| bad(format!("{path}: {error}")))?;
    if !canonical.is_dir() {
        return Err(bad(format!("{} isn't a folder", canonical.display())));
    }
    if canonical.to_str().is_none() {
        return Err(bad("project paths must be valid UTF-8"));
    }
    Ok(canonical)
}

pub(crate) fn require_directory(path: &Path) -> R<()> {
    let metadata = fs::symlink_metadata(path).map_err(io_error)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(conflict(format!(
            "{} must be a project data directory, not a symlink",
            path.display()
        )));
    }
    Ok(())
}

fn validate_layout(marker: &Path) -> R<()> {
    let metadata = fs::symlink_metadata(marker).map_err(io_error)?;
    if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() > 4096 {
        return Err(conflict("invalid workspace layout marker"));
    }
    let layout: Layout = serde_json::from_reader(crate::archive::regular(marker)?)
        .map_err(|error| conflict(format!("invalid workspace layout marker: {error}")))?;
    if layout.format != "acom-workspace" || layout.version != 1 {
        return Err(conflict(
            "unsupported workspace data format; saved data has not been changed",
        ));
    }
    Ok(())
}

fn prepare_layout(home: &Path) -> R<bool> {
    if fs::symlink_metadata(home.join("acom.db")).is_ok() {
        return Err(conflict(
            "this directory contains the previous acom format; keep it as a backup and select a fresh ACOM_HOME",
        ));
    }
    let marker = home.join(LAYOUT_FILE);
    match fs::symlink_metadata(&marker) {
        Ok(_) => {
            validate_layout(&marker)?;
            Ok(false)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if home.try_exists().map_err(io_error)? {
                for entry in fs::read_dir(home).map_err(io_error)? {
                    let entry = entry.map_err(io_error)?;
                    if !["serve.lock", "port"]
                        .iter()
                        .any(|allowed| entry.file_name() == *allowed)
                    {
                        return Err(conflict(
                            "this directory is not an empty acom workspace; keep it as a backup and select a fresh ACOM_HOME",
                        ));
                    }
                }
            }
            crate::app::private_directory(home).map_err(io_error)?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(marker)
                .map_err(io_error)?;
            file.write_all(b"{\"format\":\"acom-workspace\",\"version\":1}\n")
                .map_err(io_error)?;
            file.sync_all().map_err(io_error)?;
            recovery::sync_directory(home)?;
            Ok(true)
        }
        Err(error) => Err(io_error(error)),
    }
}

fn combined_errors(errors: Vec<String>) -> R<()> {
    if errors.is_empty() {
        return Ok(());
    }
    let count = errors.len();
    let mut text = errors
        .into_iter()
        .take(3)
        .map(|text| text.chars().take(500).collect::<String>())
        .collect::<Vec<_>>()
        .join("; ");
    if count > 3 {
        text.push_str(&format!("; {} additional errors", count - 3));
    }
    Err(Fail(500, text))
}

fn io_error(error: std::io::Error) -> Fail {
    Fail(500, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "acom-workspace-test-{}",
                crate::harness::new_uuid()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn home(&self) -> PathBuf {
            self.0.join("state")
        }

        fn open(&self) -> Arc<Workspace> {
            Workspace::open(self.home(), "http://127.0.0.1:0".into()).unwrap()
        }

        fn project(&self, name: &str) -> String {
            let path = self.0.join(name);
            fs::create_dir_all(&path).unwrap();
            path.to_str().unwrap().into()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn id(value: &Value) -> &str {
        value["id"].as_str().unwrap()
    }

    fn insert_idle(engine: &App) {
        engine.lock().db.execute("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(1,1,'worker','synthetic task','claude','claude-opus-5-5','medium','idle',0,0)",[]).unwrap();
    }

    #[test]
    fn locked_project_reports_maintenance_stage_and_catches_up_on_the_next_pass() {
        let fixture = Fixture::new();
        let ws = fixture.open();
        let first = ws.add(&fixture.project("first"), "user").unwrap();
        let second = ws.add(&fixture.project("second"), "user").unwrap();
        let blocked = ws.lookup(id(&first)).unwrap();
        let other = ws.lookup(id(&second)).unwrap();
        let cursor = |app: &App| -> i64 {
            app.lock()
                .db
                .query_row("SELECT event_id FROM account_cursor WHERE id=1", [], |r| {
                    r.get(0)
                })
                .unwrap()
        };
        let locker = {
            let st = blocked.lock();
            st.db.busy_timeout(std::time::Duration::ZERO).unwrap();
            rusqlite::Connection::open(st.db.path().unwrap()).unwrap()
        };
        ws.tick().unwrap();
        let before = cursor(&blocked);
        locker.execute_batch("BEGIN IMMEDIATE").unwrap();
        blocked
            .sync_accounts()
            .expect("an up-to-date project needs no write lock");
        ws.global
            .record_usage("claude", "five_hour", 3.0, None)
            .unwrap();
        let error = ws.tick().unwrap_err();
        assert_eq!(
            error.1,
            format!(
                "project {}: sync shared account state: database: database is locked",
                id(&first)
            )
        );
        assert_eq!(cursor(&blocked), before);
        let pending = ws
            .global
            .issues
            .list(Default::default(), "open", Default::default())
            .unwrap();
        assert_eq!(pending["total"], 1);
        assert_eq!(pending["items"][0]["project"], id(&first));
        assert_eq!(
            pending["items"][0]["details"]["stage"],
            "sync shared account state"
        );
        assert!(cursor(&other) > before);
        locker.execute_batch("ROLLBACK").unwrap();
        ws.tick().unwrap();
        assert_eq!(cursor(&blocked), cursor(&other));
        assert_eq!(
            ws.global.issues.counts(Default::default()).unwrap()["resolved"],
            1
        );
    }

    #[test]
    fn startup_hold_survives_restarts_and_respects_project_and_manual_pauses() {
        let fixture = Fixture::new();
        let open_held = || {
            Workspace::open_with_hold(fixture.home(), "http://127.0.0.1:0".into(), true).unwrap()
        };
        let state = |ws: &Workspace, id: &str| -> (String, Option<String>) {
            ws.lookup(id)
                .unwrap()
                .lock()
                .db
                .query_row(
                    "SELECT state,pause_reason FROM agents WHERE id=1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap()
        };
        let paused = ("paused".into(), Some("limit".into()));
        let manual = ("paused".into(), Some("user".into()));
        let idle = ("idle".into(), None);
        let ws = fixture.open();
        let ids: Vec<_> = ["first", "second", "keep-paused"].into_iter().map(|name| {
            let project = ws.add(&fixture.project(name), "user").unwrap();
            let engine = ws.lookup(id(&project)).unwrap();
            insert_idle(&engine);
            engine.lock().db.execute("UPDATE agents SET state='paused', pause_reason='limit', pause_from='idle', paused_at=1", []).unwrap();
            id(&project).to_owned()
        }).collect();
        ws.shutdown().unwrap();
        drop(ws);
        let ws = open_held();
        ws.global
            .record_usage("claude", "five_hour", 5.0, None)
            .unwrap();
        ws.tick().unwrap();
        for id in &ids {
            assert_eq!(state(&ws, id), paused);
        }
        assert_eq!(ws.overview_totals().unwrap()["resume_eligible"], 0);
        assert!(ws.resume_all(Some(&ids[1]), "user").is_err());
        let bulk = ws.resume_all(None, "user").unwrap();
        assert_eq!(bulk["counts"], json!({"ids":0,"errors":0,"warnings":3}));
        ws.lookup(&ids[2]).unwrap().keep_paused(1, "user").unwrap();
        // Persistence failure must leave the scheduler held, even on its next tick.
        ws.global.lock().db.execute_batch("CREATE TEMP TRIGGER reject_allow BEFORE INSERT ON workspace_allowed_starts BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
        assert!(ws.release_hold(Some(&ids[0]), "user").is_err());
        ws.tick().unwrap();
        assert_eq!(state(&ws, &ids[0]), paused);
        ws.global
            .lock()
            .db
            .execute_batch("DROP TRIGGER reject_allow")
            .unwrap();
        for _ in 0..2 {
            assert!(ws.release_hold(Some(&ids[0]), "user").unwrap().active);
        }
        ws.shutdown().unwrap();
        drop(ws);
        let ws = fixture.open();
        ws.tick().unwrap();
        assert_eq!(state(&ws, &ids[0]), idle);
        assert_eq!(state(&ws, &ids[1]), paused);
        assert_eq!(state(&ws, &ids[2]), manual);
        let new_project = ws.add(&fixture.project("new"), "user").unwrap();
        assert!(ws.lookup(id(&new_project)).unwrap().lock().starts_held);
        ws.shutdown().unwrap();
        drop(ws);
        let ws = open_held();
        assert!(ws.lookup(&ids[0]).unwrap().lock().starts_held);
        assert!(!ws.release_hold(None, "user").unwrap().active);
        ws.tick().unwrap();
        assert_eq!(state(&ws, &ids[1]), idle);
        assert_eq!(state(&ws, &ids[2]), manual);
        ws.shutdown().unwrap();
        drop(ws);
        let ws = fixture.open();
        assert!(!ws.startup_hold(None).unwrap().active);
        assert!(
            ws.engines()
                .iter()
                .all(|(_, engine)| !engine.lock().starts_held)
        );
    }

    #[test]
    fn existing_shared_locks_default_to_enabled_and_keep_their_switch_on_restart() {
        let fixture = Fixture::new();
        let project = {
            let ws = fixture.open();
            let p = ws.add(&fixture.project("project"), "user").unwrap();
            ws.new_shared_lock(id(&p), "device", "Device", None, 60)
                .unwrap();
            ws.shutdown().unwrap();
            id(&p).to_owned()
        };
        // Recreate a pre-switch shared store with its existing named resource.
        let old = rusqlite::Connection::open(fixture.home().join("global/shared.db")).unwrap();
        old.execute_batch(
            "DROP TRIGGER remove_shared_lock_policy;
            DROP TABLE disabled_shared_locks;
            DELETE FROM view_revisions WHERE name='disabled_shared_locks'",
        )
        .unwrap();
        drop(old);
        {
            let ws = fixture.open();
            let engine = ws.lookup(&project).unwrap();
            let lock = engine
                .shared_lock_view(crate::app::LockLookup::Name("device".into()))
                .unwrap();
            assert_eq!(lock["disabled"], false);
            let first = engine.shared_locks_page(Default::default()).unwrap();
            assert_eq!(first["items"][0]["disabled"], false);
            ws.set_shared_lock_enabled(&project, "device", false, "user")
                .unwrap();
            let updated = engine
                .shared_locks_page(crate::paging::PageQuery {
                    since: Some(first["revision"].as_str().unwrap().to_owned()),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(updated["items"][0]["disabled"], true);
            ws.shutdown().unwrap();
        }
        let ws = fixture.open();
        let engine = ws.lookup(&project).unwrap();
        assert_eq!(
            engine
                .shared_lock_view(crate::app::LockLookup::Name("device".into()))
                .unwrap()["disabled"],
            true
        );
    }

    #[test]
    fn shared_lock_access_edit_preserves_leases_and_cancels_only_removed_tickets() {
        let fixture = Fixture::new();
        let ws = fixture.open();
        let add = |name| id(&ws.add(&fixture.project(name), "user").unwrap()).to_owned();
        let a = add("alpha");
        let b = add("beta");
        let c = add("gamma");
        let holder = ws.lookup(&a).unwrap();
        let revoked = ws.lookup(&b).unwrap();
        let retained = ws.lookup(&c).unwrap();
        for engine in [&holder, &revoked, &retained] {
            insert_idle(engine);
            engine
                .lock()
                .db
                .execute("UPDATE agents SET state='working'", [])
                .unwrap();
        }
        ws.new_shared_lock(&a, "device", "Test", None, 60).unwrap();
        holder.acquire_shared(1, "device", 0, None).unwrap();
        let queue = |engine: &Arc<App>| {
            let engine = Arc::clone(engine);
            std::thread::spawn(move || engine.acquire_shared(1, "device", 20, None))
        };
        let removed_wait = queue(&revoked);
        let kept_wait = queue(&retained);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while holder
            .lock()
            .db
            .query_row("SELECT count(*) FROM global.shared_lock_queue", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
            < 2
        {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        let change = |scope, expected| ws.set_shared_lock_projects(&a, "device", scope, expected);
        let request = Some(vec![c.clone(), a.clone()]);
        let err = change(Some(vec![b.clone()]), None).unwrap_err();
        assert!(err.1.contains("alpha") && err.1.contains("#1"));
        holder
            .lock()
            .db
            .execute_batch(
                "CREATE TRIGGER global.fail_access_journal BEFORE INSERT ON account_events
            WHEN json_extract(NEW.details,'$.kind')='shared-lock.projects-changed'
            BEGIN SELECT RAISE(ABORT,'access journal failed'); END;",
            )
            .unwrap();
        assert!(
            change(request.clone(), None)
                .unwrap_err()
                .1
                .contains("access journal failed")
        );
        assert_eq!(
            holder
                .lock()
                .db
                .query_row("SELECT count(*) FROM global.shared_lock_queue", [], |r| r
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            2
        );
        assert_eq!(
            revoked
                .shared_lock_view(crate::app::LockLookup::Name("device".into()))
                .unwrap()["projects"],
            "all"
        );
        holder
            .lock()
            .db
            .execute_batch("DROP TRIGGER global.fail_access_journal")
            .unwrap();
        // Re-grant before the revoked waiter next sees the queue.
        let waiting = revoked.lock();
        assert!(change(request.clone(), Some(None)).unwrap());
        assert!(!change(Some(vec![a.clone(), c.clone()]), Some(request.clone())).unwrap());
        assert_eq!(change(None, Some(None)).unwrap_err().0, 409);
        assert!(change(None, Some(request)).unwrap());
        drop(waiting);
        assert!(
            removed_wait
                .join()
                .unwrap()
                .unwrap_err()
                .1
                .contains("access was removed")
        );
        holder.release_shared(1, "device", None).unwrap();
        assert!(kept_wait.join().unwrap().unwrap().contains("acquired"));
        revoked.sync_accounts().unwrap();
        assert_eq!(revoked.lock().db.query_row("SELECT count(*) FROM events WHERE kind='shared-lock.access-revoked' AND lock='device'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
        assert_eq!(
            retained
                .lock()
                .db
                .query_row(
                    "SELECT count(*) FROM events WHERE kind='shared-lock.access-revoked'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
    }

    #[test]
    fn shared_lock_access_edit_scopes_delayed_history_and_survives_restart() {
        let fixture = Fixture::new();
        let a;
        let b;
        let lookup = || crate::app::LockLookup::Name("bench".into());
        {
            let ws = fixture.open();
            a = id(&ws.add(&fixture.project("owner"), "user").unwrap()).to_owned();
            b = id(&ws.add(&fixture.project("observer"), "user").unwrap()).to_owned();
            ws.new_shared_lock(&a, "bench", "Shared bench", Some(vec![a.clone()]), 60)
                .unwrap();
            let pulse = || {
                ws.set_shared_lock_enabled(&a, "bench", false, "user")
                    .unwrap();
                ws.set_shared_lock_enabled(&a, "bench", true, "user")
                    .unwrap();
            };
            let observer = ws.lookup(&b).unwrap();
            pulse(); // Before its first grant.
            ws.set_shared_lock_projects(&a, "bench", None, None)
                .unwrap();
            pulse(); // Between grant and revocation.
            ws.set_shared_lock_projects(&a, "bench", Some(vec![a.clone()]), None)
                .unwrap();
            pulse(); // While revoked.
            assert!(observer.shared_lock_view(lookup()).is_err());
            assert!(
                ws.set_shared_lock_projects(&b, "bench", None, None)
                    .is_err()
            );
            ws.set_shared_lock_projects(&a, "bench", Some(vec![b.clone()]), None)
                .unwrap();
            assert!(ws.lookup(&a).unwrap().shared_lock_view(lookup()).is_err());
        }
        let ws = fixture.open();
        let observer = ws.lookup(&b).unwrap();
        observer.sync_accounts().unwrap();
        observer.sync_accounts().unwrap();
        let seen = |kind| {
            observer
                .lock()
                .db
                .query_row(
                    "SELECT count(*) FROM events WHERE kind=?1 AND lock='bench'",
                    [kind],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap()
        };
        assert_eq!(seen("shared-lock.available"), 1);
        assert_eq!(seen("shared-lock.access-revoked"), 1);
        assert_eq!(seen("lock.disabled"), 1);
        assert_eq!(
            observer.shared_lock_view(lookup()).unwrap()["projects"],
            json!([b])
        );
        assert!(ws.lookup(&a).unwrap().shared_lock_view(lookup()).is_err());
    }

    #[test]
    fn disabling_a_shared_lock_preserves_the_lease_and_cancels_waiters_across_projects() {
        let fixture = Fixture::new();
        let ws = fixture.open();
        let add = |name| id(&ws.add(&fixture.project(name), "user").unwrap()).to_owned();
        let owner_id = add("owner");
        let waiting_id = add("waiting");
        let manager_id = add("manager");
        let outsider_id = add("outside");
        ws.new_shared_lock(
            &owner_id,
            "device",
            "Test device",
            Some(vec![
                owner_id.clone(),
                waiting_id.clone(),
                manager_id.clone(),
            ]),
            60,
        )
        .unwrap();
        let owner = ws.lookup(&owner_id).unwrap();
        let waiting = ws.lookup(&waiting_id).unwrap();
        for engine in [&owner, &waiting] {
            insert_idle(engine);
            engine
                .lock()
                .db
                .execute("UPDATE agents SET state='working'", [])
                .unwrap();
        }
        let view = || {
            owner
                .shared_lock_view(crate::app::LockLookup::Name("device".into()))
                .unwrap()
        };
        let count = |engine: &App, sql: &str| {
            engine
                .lock()
                .db
                .query_row(sql, [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        let switch = |enabled| ws.set_shared_lock_enabled(&manager_id, "device", enabled, "user");
        owner.acquire_shared(1, "device", 0, Some(42)).unwrap();
        let held = view();
        let waiter = waiting.clone();
        let join = std::thread::spawn(move || waiter.acquire_shared(1, "device", 20, None));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while count(&owner, "SELECT count(*) FROM global.shared_lock_queue") == 0 {
            assert!(std::time::Instant::now() < end);
            std::thread::yield_now();
        }
        // Keep the waiter asleep across BOTH transitions; checking the disabled
        // flag only when it next runs would incorrectly allow the canceled claim.
        let waiting_guard = waiting.lock();
        assert_eq!(
            ws.set_shared_lock_enabled(&outsider_id, "device", false, "user")
                .unwrap_err()
                .0,
            404
        );
        owner
            .lock()
            .db
            .execute_batch(
                "CREATE TRIGGER reject_disable_notice BEFORE INSERT ON notices
          BEGIN SELECT RAISE(ABORT,'reject notification'); END;",
            )
            .unwrap();
        assert!(switch(false).is_err());
        assert_eq!(view()["disabled"], false);
        assert_eq!(
            count(&owner, "SELECT count(*) FROM global.shared_lock_queue"),
            1
        );
        owner
            .lock()
            .db
            .execute_batch("DROP TRIGGER reject_disable_notice")
            .unwrap();
        assert!(switch(false).unwrap());
        assert!(!switch(false).unwrap());
        let disabled = view();
        assert_eq!(disabled["disabled"], true);
        for key in [
            "holder",
            "holder_project",
            "acquired_at",
            "expires_at",
            "generation",
        ] {
            assert_eq!(disabled[key], held[key]);
        }
        assert_eq!(
            count(
                &owner,
                "SELECT count(*) FROM notices WHERE agent_id=1 AND text LIKE '%device was disabled%'"
            ),
            1
        );
        assert_eq!(
            count(&owner, "SELECT count(*) FROM global.shared_lock_queue"),
            0
        );
        assert!(
            owner
                .acquire_shared(1, "device", 0, Some(8))
                .unwrap_err()
                .1
                .contains("disabled")
        );
        assert_eq!(view()["expires_at"], held["expires_at"]);
        assert!(switch(true).unwrap());
        assert_eq!(count_events(&owner, "shared-lock.available"), 0);
        // A later access edit must not overwrite why this ticket was canceled.
        ws.set_shared_lock_projects(
            &manager_id,
            "device",
            Some(vec![manager_id.clone(), owner_id.clone()]),
            None,
        )
        .unwrap();
        ws.set_shared_lock_projects(
            &manager_id,
            "device",
            Some(vec![
                manager_id.clone(),
                owner_id.clone(),
                waiting_id.clone(),
            ]),
            None,
        )
        .unwrap();
        drop(waiting_guard);
        assert!(join.join().unwrap().unwrap_err().1.contains("disabled"));

        assert!(switch(false).unwrap());
        owner.release_shared(1, "device", None).unwrap();
        assert!(
            waiting
                .acquire_shared(1, "device", 0, None)
                .unwrap_err()
                .1
                .contains("disabled")
        );
        assert_eq!(count_events(&owner, "shared-lock.available"), 0);
        assert!(switch(true).unwrap());
        assert!(!switch(true).unwrap());
        waiting.sync_accounts().unwrap();
        assert_eq!(count_events(&waiting, "shared-lock.available"), 1);
        assert_eq!(
            count(
                &waiting,
                "SELECT count(*) FROM events WHERE kind='lock.disabled' AND actor='user'"
            ),
            2
        );
        let outsider = ws.lookup(&outsider_id).unwrap();
        outsider.sync_accounts().unwrap();
        assert_eq!(
            count(&outsider, "SELECT count(*) FROM events WHERE lock='device'"),
            0
        );
        waiting.acquire_shared(1, "device", 0, None).unwrap();
        assert!(switch(false).unwrap());
        waiting
            .lock()
            .db
            .execute(
                "UPDATE global.shared_locks SET expires_at=0 WHERE name='device'",
                [],
            )
            .unwrap();
        waiting.tick().unwrap();
        assert!(view()["holder"].is_null());
        assert_eq!(view()["disabled"], true);
        assert_eq!(
            count(
                &waiting,
                "SELECT count(*) FROM events WHERE kind='lock.expired' AND lock='device'"
            ),
            1
        );
        assert_eq!(count_events(&waiting, "shared-lock.available"), 1);
    }

    #[test]
    fn restart_releases_interrupted_shared_claims_after_cleanup() {
        let f = Fixture::new();
        let p = {
            let ws = f.open();
            let p = id(&ws.add(&f.project("one"), "user").unwrap()).to_owned();
            let engine = ws.lookup(&p).unwrap();
            insert_idle(&engine);
            engine
                .lock()
                .db
                .execute("UPDATE agents SET state='working'", [])
                .unwrap();
            ws.new_shared_lock(&p, "device", "Shared", None, 60)
                .unwrap();
            engine.acquire_shared(1, "device", 0, None).unwrap();
            p
        };
        let ws = f.open();
        let engine = ws.lookup(&p).unwrap();
        assert!(engine.shared_holder("device").is_err());
        assert_eq!(
            engine
                .lock()
                .db
                .query_row("SELECT state FROM agents", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "paused"
        );
        assert_eq!(count_events(&engine, "shared-lock.available"), 1);
    }

    #[test]
    fn new_state_directories_are_private_without_changing_existing_parents() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let fixture = Fixture::new();
        fs::set_permissions(&fixture.0, fs::Permissions::from_mode(0o755)).unwrap();
        let workspace = fixture.open();
        let project = workspace.add(&fixture.project("sample"), "user").unwrap();
        let engine = workspace.lookup(id(&project)).unwrap();
        for path in [
            fixture.home(),
            fixture.home().join("projects"),
            fixture.home().join("trash"),
            engine.home.clone(),
            engine.home.join("logs"),
        ] {
            assert_eq!(
                fs::metadata(&path).unwrap().mode() & 0o777,
                0o700,
                "{}",
                path.display()
            );
        }
        assert_eq!(fs::metadata(&fixture.0).unwrap().mode() & 0o777, 0o755);
        workspace.shutdown().unwrap();
    }

    #[test]
    fn independent_projects_have_stable_uuid_and_local_agent_ids() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        let a = workspace.add(&fixture.project("sample-a"), "user").unwrap();
        let b = workspace.add(&fixture.project("sample-b"), "user").unwrap();
        assert_ne!(id(&a), id(&b));
        validate_uuid(id(&a)).unwrap();
        validate_uuid(id(&b)).unwrap();
        let engine_a = workspace.lookup(id(&a)).unwrap();
        let engine_b = workspace.lookup(id(&b)).unwrap();
        insert_idle(&engine_a);
        insert_idle(&engine_b);
        assert_eq!(engine_a.lock().agent(1).unwrap().name, "worker");
        assert_eq!(engine_b.lock().agent(1).unwrap().name, "worker");
        assert_ne!(engine_a.home, engine_b.home);
        assert_eq!(engine_a.url, format!("http://127.0.0.1:0/p/{}", id(&a)));
        assert_eq!(workspace.project(id(&a)).unwrap()["agents"], 1);
        assert!(!workspace.global.home.join("logs/1.err").exists());
        assert!(workspace.remove(id(&a), "user").is_err());
        assert!(!engine_a.lock().shutting_down);
        workspace.shutdown().unwrap();
        let instance = workspace.instance_id.clone();
        drop(engine_a);
        drop(engine_b);
        drop(workspace);
        let reopened = fixture.open();
        assert_eq!(reopened.instance_id, instance);
        assert_eq!(
            reopened
                .lookup(id(&a))
                .unwrap()
                .lock()
                .agent(1)
                .unwrap()
                .name,
            "worker"
        );
        reopened.shutdown().unwrap();
    }

    #[test]
    fn path_lookup_uses_closest_registered_parent_and_add_is_idempotent() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        let parent = fixture.project("sample");
        let child = fixture.project("sample/subproject");
        let a = workspace.add(&parent, "user").unwrap();
        let b = workspace.add(&child, "user").unwrap();
        let repeated = workspace.add(&format!("{parent}/."), "user").unwrap();
        assert_eq!(id(&a), id(&repeated));
        assert_eq!(repeated["added"], false);
        let nested = fixture.project("sample/subproject/nested");
        assert_eq!(id(&workspace.at_path(&nested).unwrap()), id(&b));
        assert_eq!(id(&workspace.at_path(&parent).unwrap()), id(&a));
        assert!(workspace.at_path(&fixture.project("outside")).is_err());
        workspace.shutdown().unwrap();
    }

    #[test]
    fn bounded_project_pages_and_invalid_inputs_have_no_side_effects() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        for name in ["sample-a", "sample-b", "sample-c"] {
            workspace.add(&fixture.project(name), "user").unwrap();
        }
        let first = workspace.list(2, None).unwrap();
        assert_eq!(first["items"].as_array().unwrap().len(), 2);
        assert_eq!(first["total"], 3);
        let second = workspace.list(2, first["next"].as_str()).unwrap();
        assert_eq!(second["items"].as_array().unwrap().len(), 1);
        assert!(second["next"].is_null());
        assert_ne!(first["items"][1]["id"], second["items"][0]["id"]);
        assert!(workspace.list(0, None).is_err());
        assert!(workspace.list(PAGE_LIMIT + 1, None).is_err());
        assert!(workspace.lookup("../outside").is_err());
        assert!(workspace.remove("not-a-uuid", "user").is_err());
        assert_eq!(workspace.list(10, None).unwrap()["total"], 3);
        workspace.shutdown().unwrap();
    }

    #[test]
    fn workspace_summary_matches_project_counts_after_message_and_config_changes() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        let added = workspace.add(&fixture.project("sample"), "user").unwrap();
        let engine = workspace.lookup(id(&added)).unwrap();
        assert_eq!(added["config"], "default");
        assert_eq!(added["config_name"], "Default");
        insert_idle(&engine);
        let (thread, _) = engine
            .create_thread(
                0,
                Some(1),
                crate::app::ThreadReq {
                    title: "updates".into(),
                    members: vec!["1".into()],
                    include_user: true,
                    watch: vec![],
                    private: false,
                    joinable: true,
                },
            )
            .unwrap();
        engine.post(1, thread, "first update").unwrap();
        let config = workspace
            .global
            .add_config("Synthetic", crate::app::Settings::default(), "user")
            .unwrap();
        engine
            .set_project_config(1, Some(config), None, "user")
            .unwrap();

        let expected = engine.project_view(1).unwrap();
        let summary = workspace.project(id(&added)).unwrap();
        for field in ["config", "config_name", "agents", "active", "unread"] {
            let expected = if field == "config" {
                json!(
                    engine
                        .config_key(expected[field].as_i64().unwrap())
                        .unwrap()
                )
            } else {
                expected[field].clone()
            };
            assert_eq!(summary[field], expected, "{field}");
        }
        assert_eq!(summary["unread"], 1);
        assert_eq!(workspace.list(1, None).unwrap()["items"][0], summary);
        engine.post(1, thread, "second update").unwrap();
        assert_eq!(workspace.project(id(&added)).unwrap()["unread"], 2);
        engine
            .set_project_config(1, None, Some(crate::app::Settings::default()), "user")
            .unwrap();
        let custom = workspace.project(id(&added)).unwrap();
        assert!(custom["config"].is_null());
        assert_eq!(custom["config_name"], "Custom");
        engine.set_project_config(1, Some(1), None, "user").unwrap();
        let restored = workspace.project(id(&added)).unwrap();
        assert_eq!(restored["config"], "default");
        assert_eq!(restored["config_name"], "Default");
        assert_eq!(restored["unread"], 2);
        workspace.shutdown().unwrap();
    }

    #[test]
    fn removal_moves_only_an_empty_projects_state_to_recoverable_trash() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        let path = fixture.project("sample");
        let added = workspace.add(&path, "user").unwrap();
        let engine = workspace.lookup(id(&added)).unwrap();
        let result = workspace.remove(id(&added), "user").unwrap();
        assert_eq!(result["recoverable"], true);
        assert_eq!(result["removed"], true);
        assert!(
            Path::new(result["trash_path"].as_str().unwrap())
                .join("acom.db")
                .is_file()
        );
        assert!(!engine.home.exists());
        assert!(engine.lock().shutting_down);
        assert!(workspace.lookup(id(&added)).is_err());
        assert_eq!(workspace.list(10, None).unwrap()["total"], 0);
        assert!(Path::new(&path).is_dir());
        let new = workspace.add(&path, "user").unwrap();
        assert_ne!(id(&new), id(&added));
        assert_ne!(workspace.lookup(id(&new)).unwrap().home, engine.home);
        workspace.shutdown().unwrap();
    }

    #[test]
    fn failed_removal_restores_registry_directory_and_engine_availability() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        let added = workspace.add(&fixture.project("sample"), "user").unwrap();
        let engine = workspace.lookup(id(&added)).unwrap();
        workspace.global.lock().db.execute_batch("CREATE TRIGGER reject_project_removal BEFORE DELETE ON workspace_projects BEGIN SELECT RAISE(ABORT,'injected removal failure'); END;").unwrap();
        assert!(workspace.remove(id(&added), "user").is_err());
        assert!(engine.home.is_dir());
        assert!(!engine.lock().shutting_down);
        assert!(workspace.lookup(id(&added)).is_ok());
        assert_eq!(
            workspace
                .global
                .lock()
                .db
                .query_row("SELECT count(*) FROM workspace_removals", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        workspace.shutdown().unwrap();
    }

    #[test]
    fn invalid_removal_preconditions_do_not_shut_down_registered_engine() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        let added = workspace.add(&fixture.project("sample"), "user").unwrap();
        let engine = workspace.lookup(id(&added)).unwrap();
        let saved = engine.home.with_extension("saved");
        fs::rename(&engine.home, &saved).unwrap();
        assert!(workspace.remove(id(&added), "user").is_err());
        assert!(!engine.lock().shutting_down);
        fs::rename(saved, &engine.home).unwrap();
        workspace.shutdown().unwrap();
    }

    #[test]
    fn interrupted_removal_is_completed_or_rolled_back_at_startup() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        let a = workspace.add(&fixture.project("sample-a"), "user").unwrap();
        let b = workspace.add(&fixture.project("sample-b"), "user").unwrap();
        workspace.shutdown().unwrap();
        for (project, moved) in [(&a, true), (&b, false)] {
            let original = workspace.project_directory(id(project));
            let trash = workspace
                .home
                .join("trash")
                .join(format!("{}-interrupted", id(project)));
            workspace.global.lock().db.execute("INSERT INTO workspace_removals(project,original_path,trash_path,requested_at,actor) VALUES(?,?,?,?,?)",params![id(project),original.to_string_lossy(),trash.to_string_lossy(),now(),"user"]).unwrap();
            if moved {
                fs::rename(original, trash).unwrap();
            }
        }
        drop(workspace);
        let reopened = fixture.open();
        assert!(reopened.lookup(id(&a)).is_err());
        assert!(reopened.lookup(id(&b)).is_ok());
        assert_eq!(reopened.list(10, None).unwrap()["total"], 1);
        assert_eq!(
            reopened
                .global
                .lock()
                .db
                .query_row("SELECT count(*) FROM workspace_removals", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        reopened.shutdown().unwrap();
    }

    #[test]
    fn old_or_unknown_layout_is_rejected_before_creating_new_state() {
        let fixture = Fixture::new();
        fs::create_dir(fixture.home()).unwrap();
        fs::write(fixture.home().join("acom.db"), b"old data preserved").unwrap();
        assert!(Workspace::open(fixture.home(), "http://127.0.0.1:0".into()).is_err());
        assert_eq!(
            fs::read(fixture.home().join("acom.db")).unwrap(),
            b"old data preserved"
        );
        assert!(!fixture.home().join("global").exists());
        assert!(!fixture.home().join(LAYOUT_FILE).exists());
        let fixture = Fixture::new();
        fs::create_dir(fixture.home()).unwrap();
        fs::write(
            fixture.home().join(LAYOUT_FILE),
            br#"{"format":"acom-workspace","version":999}"#,
        )
        .unwrap();
        assert!(Workspace::open(fixture.home(), "http://127.0.0.1:0".into()).is_err());
        assert!(!fixture.home().join("global").exists());
    }

    #[test]
    fn stopped_workspace_refuses_new_projects_and_bulk_actions() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        workspace.shutdown().unwrap();
        assert!(workspace.add(&fixture.project("sample"), "user").is_err());
        assert!(workspace.pause_all(None, "user").is_err());
        assert_eq!(workspace.list(10, None).unwrap()["total"], 0);
        assert!(workspace.tick().is_ok());
    }

    #[test]
    fn project_and_global_bulk_controls_preserve_project_qualification() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        let a = workspace.add(&fixture.project("sample-a"), "user").unwrap();
        let b = workspace.add(&fixture.project("sample-b"), "user").unwrap();
        let first = workspace.lookup(id(&a)).unwrap();
        let second = workspace.lookup(id(&b)).unwrap();
        insert_idle(&first);
        insert_idle(&second);
        assert_eq!(workspace.overview_totals().unwrap()["pause_eligible"], 2);
        let result = workspace.pause_all(Some(id(&a)), "user").unwrap();
        assert_eq!(result["results"][0]["project"], id(&a));
        assert_eq!(first.lock().agent(1).unwrap().state, "paused");
        assert_eq!(second.lock().agent(1).unwrap().state, "idle");
        workspace.pause_all(None, "user").unwrap();
        assert_eq!(workspace.overview_totals().unwrap()["resume_eligible"], 2);
        let result = workspace.resume_restart(None, "user").unwrap();
        assert!(result["errors"].as_array().unwrap().is_empty());
        assert_eq!(workspace.overview_totals().unwrap()["resume_eligible"], 2);
        let result = workspace.resume_all(Some(id(&a)), "user").unwrap();
        assert!(result["errors"].as_array().unwrap().is_empty());
        assert_eq!(first.lock().agent(1).unwrap().state, "idle");
        assert_eq!(second.lock().agent(1).unwrap().state, "paused");
        workspace.shutdown().unwrap();
    }

    fn count_events(engine: &App, kind: &str) -> i64 {
        engine
            .lock()
            .db
            .query_row("SELECT count(*) FROM events WHERE kind=?", [kind], |row| {
                row.get(0)
            })
            .unwrap()
    }

    fn cursor(engine: &App) -> i64 {
        engine
            .lock()
            .db
            .query_row(
                "SELECT event_id FROM account_cursor WHERE id=1",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn account_events_replay_once_per_project_and_retry_after_transaction_failure() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        let a = workspace.add(&fixture.project("sample-a"), "user").unwrap();
        let b = workspace.add(&fixture.project("sample-b"), "user").unwrap();
        let first = workspace.lookup(id(&a)).unwrap();
        let second = workspace.lookup(id(&b)).unwrap();
        first
            .record_usage("claude", "five_hour", 90.0, None)
            .unwrap();
        assert_eq!(count_events(&first, "usage.observed"), 1);
        assert_eq!(count_events(&second, "usage.observed"), 0);
        second.sync_accounts().unwrap();
        second.sync_accounts().unwrap();
        assert_eq!(count_events(&second, "usage.observed"), 1);
        let saved_cursor = cursor(&second);
        second.lock().db.execute_batch("CREATE TRIGGER reject_account_event BEFORE INSERT ON events WHEN NEW.kind='usage.observed' BEGIN SELECT RAISE(ABORT,'injected event storage failure'); END;").unwrap();
        first
            .record_usage("claude", "five_hour", 70.0, None)
            .unwrap();
        assert!(second.sync_accounts().is_err());
        assert_eq!(cursor(&second), saved_cursor);
        assert_eq!(count_events(&second, "usage.observed"), 1);
        second
            .lock()
            .db
            .execute_batch("DROP TRIGGER reject_account_event;")
            .unwrap();
        second.sync_accounts().unwrap();
        second.sync_accounts().unwrap();
        assert_eq!(count_events(&second, "usage.observed"), 2);
        assert!(cursor(&second) > saved_cursor);
        workspace.shutdown().unwrap();
    }

    #[test]
    fn shared_usage_and_local_event_failure_roll_back_together() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        let added = workspace.add(&fixture.project("sample"), "user").unwrap();
        let engine = workspace.lookup(id(&added)).unwrap();
        engine
            .record_usage("claude", "five_hour", 90.0, None)
            .unwrap();
        let before = cursor(&engine);
        engine.lock().db.execute_batch("CREATE TRIGGER reject_account_event BEFORE INSERT ON events WHEN NEW.kind='usage.observed' BEGIN SELECT RAISE(ABORT,'injected event storage failure'); END;").unwrap();
        assert!(
            engine
                .record_usage("claude", "five_hour", 70.0, None)
                .is_err()
        );
        assert_eq!(cursor(&engine), before);
        assert_eq!(count_events(&engine, "usage.observed"), 1);
        let st = workspace.global.lock();
        assert_eq!(
            st.db
                .query_row(
                    "SELECT used_pct FROM global.usage WHERE provider='claude' AND win='five_hour'",
                    [],
                    |row| row.get::<_, f64>(0)
                )
                .unwrap(),
            90.0
        );
        assert_eq!(
            st.db
                .query_row("SELECT max(id) FROM global.account_events", [], |row| row
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            before
        );
        drop(st);
        workspace.shutdown().unwrap();
    }

    #[test]
    fn new_project_does_not_replay_preexisting_account_history() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        workspace
            .global
            .record_usage("claude", "five_hour", 90.0, None)
            .unwrap();
        let added = workspace.add(&fixture.project("sample"), "user").unwrap();
        let engine = workspace.lookup(id(&added)).unwrap();
        engine.sync_accounts().unwrap();
        assert_eq!(count_events(&engine, "usage.observed"), 0);
        workspace
            .global
            .record_usage("claude", "five_hour", 70.0, None)
            .unwrap();
        engine.sync_accounts().unwrap();
        assert_eq!(count_events(&engine, "usage.observed"), 1);
        workspace.shutdown().unwrap();
    }

    #[test]
    fn shared_config_references_protect_deletion_and_roll_back_local_changes() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        let added = workspace.add(&fixture.project("sample"), "user").unwrap();
        let engine = workspace.lookup(id(&added)).unwrap();
        let config = workspace
            .global
            .add_config("Synthetic", crate::app::Settings::default(), "user")
            .unwrap();
        workspace.global.lock().db.execute_batch("CREATE TRIGGER global.reject_config_reference BEFORE INSERT ON config_uses BEGIN SELECT RAISE(ABORT,'injected reference storage failure'); END;").unwrap();
        assert!(
            engine
                .set_project_config(1, Some(config), None, "user")
                .is_err()
        );
        assert_eq!(
            engine
                .lock()
                .db
                .query_row("SELECT config FROM projects WHERE id=1", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            workspace
                .global
                .lock()
                .db
                .query_row(
                    "SELECT config FROM global.config_uses WHERE project=?",
                    [id(&added)],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        workspace
            .global
            .lock()
            .db
            .execute_batch("DROP TRIGGER global.reject_config_reference;")
            .unwrap();
        engine
            .set_project_config(1, Some(config), None, "user")
            .unwrap();
        assert!(workspace.global.remove_config(config, "user").is_err());
        assert_eq!(
            workspace.project(id(&added)).unwrap()["config"],
            engine.config_key(config).unwrap()
        );
        workspace.remove(id(&added), "user").unwrap();
        workspace.global.remove_config(config, "user").unwrap();
        workspace.shutdown().unwrap();
    }

    #[test]
    fn registry_revision_changes_only_with_registry_data() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        let before = workspace.registry_revision().unwrap();
        let added = workspace.add(&fixture.project("sample"), "user").unwrap();
        let after = workspace.registry_revision().unwrap();
        assert!(after > before);
        workspace
            .global
            .lock()
            .db
            .execute(
                "UPDATE workspace_projects SET name=name WHERE id=?",
                [id(&added)],
            )
            .unwrap();
        assert_eq!(workspace.registry_revision().unwrap(), after);
        workspace
            .global
            .record_usage("claude", "five_hour", 20.0, None)
            .unwrap();
        assert_eq!(workspace.registry_revision().unwrap(), after);
        workspace.remove(id(&added), "user").unwrap();
        assert!(workspace.registry_revision().unwrap() > after);
        workspace.shutdown().unwrap();
    }

    #[test]
    fn shared_config_changes_replay_ttl_and_notices_atomically_after_restart() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        let a = workspace.add(&fixture.project("sample-a"), "user").unwrap();
        let b = workspace.add(&fixture.project("sample-b"), "user").unwrap();
        let first = workspace.lookup(id(&a)).unwrap();
        let second = workspace.lookup(id(&b)).unwrap();
        insert_idle(&first);
        insert_idle(&second);
        let config = workspace
            .global
            .add_config("shared", crate::app::Settings::default(), "user")
            .unwrap();
        first
            .set_project_config(1, Some(config), None, "user")
            .unwrap();
        second
            .set_project_config(1, Some(config), None, "user")
            .unwrap();
        for engine in [&first, &second] {
            engine.lock().db.execute("INSERT INTO locks(project,name,about,created_at,holder,expires_at) VALUES(1,'shared-work','synthetic',0,1,?)",[now()+800]).unwrap();
        }
        let old_cursor = cursor(&second);
        let notices_before: i64 = second
            .lock()
            .db
            .query_row("SELECT count(*) FROM notices", [], |row| row.get(0))
            .unwrap();
        second.lock().db.execute_batch("CREATE TRIGGER reject_rule_event BEFORE INSERT ON events WHEN NEW.kind='project.rules' BEGIN SELECT RAISE(ABORT,'injected event failure'); END;").unwrap();
        let settings = crate::app::Settings {
            max_lock_ttl_secs: 30,
            ..crate::app::Settings::default()
        };
        workspace
            .global
            .put_config(config, None, settings, "user")
            .unwrap();
        first.sync_accounts().unwrap();
        let deadline: i64 = first
            .lock()
            .db
            .query_row(
                "SELECT expires_at FROM locks WHERE name='shared-work'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!((now() + 29..=now() + 30).contains(&deadline));
        assert!(second.sync_accounts().is_err());
        assert_eq!(cursor(&second), old_cursor);
        let (unchanged_deadline,unchanged_notices):(i64,i64)=second.lock().db.query_row("SELECT (SELECT expires_at FROM locks WHERE name='shared-work'),(SELECT count(*) FROM notices)",[],|row|Ok((row.get(0)?,row.get(1)?))).unwrap();
        assert!(unchanged_deadline > now() + 700);
        assert_eq!(unchanged_notices, notices_before);
        second
            .lock()
            .db
            .execute_batch("DROP TRIGGER reject_rule_event;")
            .unwrap();
        drop(first);
        drop(second);
        drop(workspace);
        let workspace = fixture.open();
        let second = workspace.lookup(id(&b)).unwrap();
        second.sync_accounts().unwrap();
        let applied_cursor = cursor(&second);
        let applied_events = count_events(&second, "project.rules");
        assert_eq!(applied_events, 1);
        second.sync_accounts().unwrap();
        assert_eq!(cursor(&second), applied_cursor);
        assert_eq!(count_events(&second, "project.rules"), applied_events);
        let deadline: i64 = second
            .lock()
            .db
            .query_row(
                "SELECT expires_at FROM locks WHERE name='shared-work'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(deadline <= now() + 30);
        workspace.shutdown().unwrap();
    }

    #[test]
    fn restart_checkpoints_interrupted_usage_without_refreshing_numeric_evidence() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        let project = workspace.add(&fixture.project("sample"), "user").unwrap();
        let engine = workspace.lookup(id(&project)).unwrap();
        insert_idle(&engine);
        engine
            .lock()
            .db
            .execute("UPDATE agents SET state='working' WHERE id=1", [])
            .unwrap();
        engine
            .record_tokens(
                1,
                crate::harness::TokenUsage {
                    source: crate::harness::TokenSource::ClaudeStreamStart(
                        "synthetic-message".into(),
                    ),
                    counts: [Some(10), Some(0), Some(0), Some(2)],
                    total: Some(12),
                },
            )
            .unwrap();
        let series = crate::metrics::Series {
            entity: "agent:1".into(),
            metric: "total_tokens".into(),
            kind: crate::metrics::Kind::Counter,
        };
        let before = engine.metric_latest(&series, 10, None, 16000).unwrap();
        let observed = before["items"][0]["point"]["value_observed_at"].clone();
        drop(engine);
        drop(workspace);
        let workspace = fixture.open();
        let engine = workspace.lookup(id(&project)).unwrap();
        let after = engine.metric_latest(&series, 10, None, 16000).unwrap();
        assert_eq!(after["items"][0]["point"]["quality"], "partial");
        assert_eq!(after["items"][0]["point"]["value_observed_at"], observed);
        assert_eq!(after["items"][0]["point"]["value"]["value"], "12");
        workspace.shutdown().unwrap();
    }

    #[test]
    fn concurrent_adds_allocate_one_project_and_failed_adds_stay_unregistered() {
        let fixture = Fixture::new();
        let workspace = fixture.open();
        let path = fixture.project("sample");
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let workspace = workspace.clone();
                let path = path.clone();
                std::thread::spawn(move || workspace.add(&path, "user").unwrap())
            })
            .collect();
        let results: Vec<_> = handles
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect();
        assert!(results.iter().all(|project| id(project) == id(&results[0])));
        assert_eq!(
            results
                .iter()
                .filter(|project| project["added"] == true)
                .count(),
            1
        );
        workspace.global.lock().db.execute_batch("CREATE TRIGGER reject_new_project BEFORE INSERT ON workspace_projects BEGIN SELECT RAISE(ABORT,'injected registry storage failure'); END;").unwrap();
        assert!(workspace.add(&fixture.project("other"), "user").is_err());
        assert_eq!(workspace.list(10, None).unwrap()["total"], 1);
        assert_eq!(
            fs::read_dir(workspace.home.join("projects"))
                .unwrap()
                .count(),
            1
        );
        assert_eq!(
            fs::read_dir(workspace.home.join("trash")).unwrap().count(),
            1
        );
        workspace.shutdown().unwrap();
    }
}
