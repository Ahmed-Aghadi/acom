use super::*;
use std::path::Path;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS global.configs (
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 uuid TEXT NOT NULL UNIQUE DEFAULT(lower(hex(randomblob(16)))),
 name TEXT NOT NULL UNIQUE, settings TEXT NOT NULL);
INSERT INTO global.sqlite_sequence(name,seq) SELECT 'configs',1
 WHERE NOT EXISTS (SELECT 1 FROM global.sqlite_sequence WHERE name='configs');
CREATE TABLE IF NOT EXISTS global.usage (
 provider TEXT NOT NULL, win TEXT NOT NULL, used_pct REAL NOT NULL,
 resets_at INTEGER, at INTEGER NOT NULL, PRIMARY KEY(provider,win));
CREATE TABLE IF NOT EXISTS global.usage_checks (
 provider TEXT PRIMARY KEY, checked_at INTEGER, attempted_at INTEGER,
 next_check INTEGER, error TEXT, in_flight INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS global.usage_observations (
 provider TEXT NOT NULL, win TEXT NOT NULL, used_pct REAL NOT NULL,
 resets_at INTEGER, at INTEGER NOT NULL, PRIMARY KEY(provider,win));
CREATE TABLE IF NOT EXISTS global.account_events (
 id INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, details TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS global.config_change_events ON account_events(json_extract(details,'$.details.config'),id)
 WHERE json_extract(details,'$.kind')='config.changed';
CREATE INDEX IF NOT EXISTS global.shared_lock_scope_events ON account_events(json_extract(details,'$.details.name'),id)
 WHERE json_extract(details,'$.kind')='shared-lock.projects-changed';
CREATE UNIQUE INDEX IF NOT EXISTS global.shared_lock_canceled_tickets ON account_events(json_extract(details,'$.details.ticket'))
 WHERE json_extract(details,'$.kind')='shared-lock.acquire-canceled';
CREATE TABLE IF NOT EXISTS global.command_receipts(id INTEGER PRIMARY KEY AUTOINCREMENT,at INTEGER NOT NULL,response TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS global.inspection_receipts(fingerprint TEXT NOT NULL,receipt INTEGER NOT NULL,
 PRIMARY KEY(fingerprint,receipt));
CREATE TABLE IF NOT EXISTS global.shared_locks (
 id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, about TEXT NOT NULL, projects TEXT,
 max_ttl INTEGER NOT NULL, generation INTEGER NOT NULL DEFAULT 0, holder_project TEXT, holder INTEGER, acquired_at INTEGER, expires_at INTEGER, run_id TEXT);
CREATE INDEX IF NOT EXISTS global.shared_lock_holders ON shared_locks(holder_project,holder);
CREATE TABLE IF NOT EXISTS global.disabled_shared_locks (lock_id INTEGER PRIMARY KEY);
CREATE TRIGGER IF NOT EXISTS global.remove_shared_lock_policy AFTER DELETE ON shared_locks BEGIN
 DELETE FROM disabled_shared_locks WHERE lock_id=OLD.id;
END;
CREATE TABLE IF NOT EXISTS global.shared_lock_queue (
 id INTEGER PRIMARY KEY AUTOINCREMENT, lock_id INTEGER NOT NULL, project TEXT NOT NULL, agent INTEGER NOT NULL, deadline INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS global.shared_queue_order ON shared_lock_queue(lock_id,id);
CREATE TABLE IF NOT EXISTS global.config_uses(project TEXT PRIMARY KEY, config INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS global.view_revisions(name TEXT PRIMARY KEY,value INTEGER NOT NULL);
PRAGMA global.application_id=1094929735;
PRAGMA global.user_version=2;
";

pub(super) const TABLES: &[&str] = &[
    "shared_locks",
    "disabled_shared_locks",
    "configs",
    "config_uses",
    "usage",
    "usage_checks",
    "global_settings",
];

pub(crate) fn check_saved_configs(db: &Connection, attached: bool) -> R<()> {
    let sql = if attached {
        "SELECT id,settings FROM global.configs"
    } else {
        "SELECT id,settings FROM configs"
    };
    for saved in rows(db, sql, [])? {
        let text = saved["settings"].as_str().ok_or_else(|| {
            bad(format!(
                "invalid saved settings type for config {}; saved data has not been changed",
                saved["id"]
            ))
        })?;
        let settings: Settings = serde_json::from_str(text).map_err(|e| {
            bad(format!(
                "invalid saved settings for config {}: {e}; saved data has not been changed",
                saved["id"]
            ))
        })?;
        settings.check().map_err(|e| {
            bad(format!(
                "invalid saved settings for config {}: {}; saved data has not been changed",
                saved["id"], e.1
            ))
        })?;
    }
    Ok(())
}

/// Project and shared-account writes use SQLite's multi-file rollback journal.
/// Metrics are deliberately not attached: their WAL/checkpoint lifecycle is optional.
pub(super) fn initialize(db: &Connection, path: Option<&Path>) -> R<()> {
    db.busy_timeout(Duration::from_secs(5))?;
    if rows(db, "PRAGMA database_list", [])?
        .iter()
        .any(|r| r["name"] == "global")
    {
        return Ok(());
    }
    db.execute(
        "ATTACH DATABASE ?1 AS global",
        [path
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ":memory:".into())],
    )?;
    let version: i64 = db.query_row("PRAGMA global.user_version", [], |r| r.get(0))?;
    let application: i64 = db.query_row("PRAGMA global.application_id", [], |r| r.get(0))?;
    let populated: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM global.sqlite_master WHERE type='table')",
        [],
        |r| r.get(0),
    )?;
    if (populated || version != 0 || application != 0)
        && (version != 2 || application != 1094929735)
    {
        return Err(conflict(
            "unsupported shared data format; keep a backup and use a fresh ACOM_HOME",
        ));
    }
    if populated {
        check_saved_configs(db, true)?;
    }
    db.execute_batch(
        "PRAGMA main.journal_mode=DELETE; PRAGMA main.synchronous=EXTRA;
                      PRAGMA global.journal_mode=DELETE; PRAGMA global.synchronous=EXTRA;",
    )?;
    db.execute_batch(SCHEMA)?;
    db.execute_batch(globals::SCHEMA)?;
    for table in TABLES {
        db.execute(
            "INSERT OR IGNORE INTO global.view_revisions VALUES(?1,0)",
            [table],
        )?;
        let columns: Vec<String> = rows(db, &format!("PRAGMA global.table_info({table})"), [])?
            .into_iter()
            .map(|r| r["name"].as_str().unwrap().into())
            .collect();
        let changed = columns
            .iter()
            .map(|c| format!("OLD.\"{c}\" IS NOT NEW.\"{c}\""))
            .collect::<Vec<_>>()
            .join(" OR ");
        for operation in ["INSERT", "UPDATE", "DELETE"] {
            let when = if operation == "UPDATE" {
                format!("WHEN {changed}")
            } else {
                String::new()
            };
            db.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS global.view_{table}_{operation}
                AFTER {operation} ON {table} {when} BEGIN
                UPDATE view_revisions SET value=value+1 WHERE name='{table}'; END;"
            ))?;
        }
    }
    Ok(())
}

pub(super) fn record(st: &St, kind: &str, details: Value) -> R<()> {
    st.db.execute(
        "INSERT INTO global.account_events(at,details) VALUES(?1,?2)",
        params![now(), json!({"kind":kind,"details":details}).to_string()],
    )?;
    sync(st)
}

/// Replay the shared journal into this project's history exactly once. Advancing
/// the cursor is in the same local transaction as the events it materializes.
pub(super) fn sync(st: &St) -> R<()> {
    let cursor: i64 =
        st.db
            .query_row("SELECT event_id FROM account_cursor WHERE id=1", [], |r| {
                r.get(0)
            })?;
    for row in rows(
        &st.db,
        "SELECT id,at,details FROM global.account_events WHERE id>?1 ORDER BY id LIMIT 256",
        [cursor],
    )? {
        let event: Value = serde_json::from_str(row["details"].as_str().unwrap())
            .map_err(|e| Fail(500, format!("invalid shared account event: {e}")))?;
        for project in rows(&st.db, "SELECT id FROM projects", [])? {
            let project = project["id"].as_i64().unwrap();
            let kind = event["kind"]
                .as_str()
                .ok_or_else(|| Fail(500, "missing account event kind".into()))?;
            let details = &event["details"];
            if kind == "shared-lock.acquire-canceled" {
                if details["project"].as_str() == st.project_key.as_deref() {
                    st.db.execute("INSERT INTO events(project,at,kind,actor,agent,lock,details) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                        params![project,row["at"].as_i64(),kind,details["by"].as_str(),details["agent"].as_i64(),details["name"].as_str(),
                            json!({"global":true,"reason":details["reason"],"ticket":details["ticket"]}).to_string()])?;
                }
                continue;
            }
            if matches!(kind, "shared-lock.created" | "shared-lock.projects-changed") {
                let name = details["name"]
                    .as_str()
                    .ok_or_else(|| Fail(500, "missing shared lock name".into()))?;
                let member = |scope: &Value| {
                    scope.is_null()
                        || scope.as_array().is_some_and(|ids| {
                            ids.iter().any(|v| v.as_str() == st.project_key.as_deref())
                        })
                };
                if kind == "shared-lock.created" {
                    if member(&details["projects"]) {
                        st.db.execute("INSERT INTO events(project,at,kind,actor,lock,details) VALUES(?1,?2,?3,'user',?4,?5)",
                            params![project,row["at"].as_i64(),kind,name,
                                json!({"global":true,"about":details["about"],"max_ttl":details["max_ttl"]}).to_string()])?;
                    }
                    continue;
                }
                let had_access = member(&details["previous"]);
                let has_access = member(&details["projects"]);
                if had_access || has_access {
                    let kind = if has_access {
                        "shared-lock.projects-changed"
                    } else {
                        "shared-lock.access-revoked"
                    };
                    st.db.execute("INSERT INTO events(project,at,kind,actor,lock,details) VALUES(?1,?2,?3,'user',?4,?5)",
                        params![project,row["at"].as_i64(),kind,name,json!({"global":true}).to_string()])?;
                    if !has_access {
                        subscriptions::revoke_shared_lock(st, project, name)?;
                    }
                }
                continue;
            }
            if matches!(
                kind,
                "shared-lock.available" | "lock.disabled" | "lock.enabled"
            ) {
                if st.shared_visible_at(
                    details["name"].as_str().unwrap_or(""),
                    row["id"].as_i64().unwrap(),
                )? {
                    let holder = details["holder_project"]
                        .as_str()
                        .filter(|p| Some(*p) == st.project_key.as_deref())
                        .and(details["holder"].as_i64());
                    st.db.execute("INSERT INTO events(project,at,kind,actor,agent,lock,details) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                        params![project,row["at"].as_i64(),kind,details["by"].as_str().unwrap_or("acom"),holder,details["name"].as_str(),details.to_string()])?;
                }
                continue;
            }
            if kind == "config.changed" {
                let config = details["config"]
                    .as_i64()
                    .ok_or_else(|| Fail(500, "invalid shared config identity".into()))?;
                let previous: Settings = serde_json::from_value(details["previous"].clone())
                    .map_err(|e| Fail(500, format!("invalid previous config settings: {e}")))?;
                previous.check().map_err(|e| Fail(500, e.1))?;
                let applied: bool = st.db.query_row("SELECT EXISTS(SELECT 1 FROM projects WHERE id=?1 AND config=?2 AND custom IS NULL)",params![project,config],|r|r.get(0))?;
                if applied {
                    st.db.execute("INSERT OR IGNORE INTO pending_config_changes(config,previous) VALUES(?1,?2)",
                        params![config,json!(previous).to_string()])?;
                    let later: bool = st.db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM global.account_events WHERE id>?1
                          AND json_extract(details,'$.kind')='config.changed'
                          AND json_extract(details,'$.details.config')=?2)",
                        params![row["id"].as_i64(), config],
                        |r| r.get(0),
                    )?;
                    if !later {
                        let baseline: String = st.db.query_row(
                            "SELECT previous FROM pending_config_changes WHERE config=?1",
                            [config],
                            |r| r.get(0),
                        )?;
                        let baseline: Settings = serde_json::from_str(&baseline).map_err(|e| {
                            Fail(500, format!("invalid pending config settings: {e}"))
                        })?;
                        if baseline != st.settings_for(Some(project)) {
                            App::rules_changed(st, project, &baseline)?;
                            st.event(
                                project,
                                None,
                                None,
                                "project.rules",
                                "acom",
                                json!({"reason":"saved configuration changed"}),
                            )?;
                        }
                        st.db.execute(
                            "DELETE FROM pending_config_changes WHERE config=?1",
                            [config],
                        )?;
                    }
                } else {
                    st.db.execute(
                        "DELETE FROM pending_config_changes WHERE config=?1",
                        [config],
                    )?;
                }
                continue;
            }
            st.db.execute(
                "INSERT INTO events(project,at,kind,actor,details) VALUES(?1,?2,?3,'acom',?4)",
                params![
                    project,
                    row["at"].as_i64(),
                    kind,
                    event["details"].to_string()
                ],
            )?;
        }
        st.db.execute(
            "UPDATE account_cursor SET event_id=?1 WHERE id=1",
            [row["id"].as_i64().unwrap()],
        )?;
    }
    Ok(())
}

/// Use inside the caller's transaction before creating a notification audience
/// or its baseline. A bounded replay must not leave older account events behind it.
pub(super) fn catch_up(st: &St) -> R<()> {
    sync(st)?;
    if pending_events(st)? {
        return Err(Fail(
            503,
            "account event synchronization is pending; retry shortly".into(),
        ));
    }
    Ok(())
}

fn pending_events(st: &St) -> R<bool> {
    Ok(st.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM global.account_events WHERE id>(SELECT event_id FROM account_cursor WHERE id=1))",
        [], |row| row.get(0),
    )?)
}

impl App {
    pub fn config_key(&self, id: i64) -> R<String> {
        if id == 1 {
            return Ok("default".into());
        }
        self.lock()
            .db
            .query_row("SELECT uuid FROM global.configs WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()?
            .ok_or_else(|| not_found("no saved configuration"))
    }

    pub fn config_rowid(&self, key: &str) -> R<i64> {
        if key == "default" {
            return Ok(1);
        }
        if key.len() != 32
            || !key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(bad(
                "configuration ID must be default or a saved configuration's opaque ID",
            ));
        }
        self.lock()
            .db
            .query_row("SELECT id FROM global.configs WHERE uuid=?1", [key], |r| {
                r.get(0)
            })
            .optional()?
            .ok_or_else(|| not_found("no saved configuration"))
    }

    pub fn sync_accounts(&self) -> R<()> {
        let mut st = self.lock();
        if pending_events(&st)? {
            st.atomic(|st| sync(st))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_and_attached_shared_store_use_delete_extra() {
        let root = std::env::temp_dir().join(format!(
            "acom-shared-durability-{}",
            crate::harness::new_uuid()
        ));
        std::fs::create_dir(&root).unwrap();
        let app = App::open(root.clone(), "http://127.0.0.1:0".into()).unwrap();
        let st = app.lock();
        for schema in ["main", "global"] {
            let journal: String = st
                .db
                .query_row(&format!("PRAGMA {schema}.journal_mode"), [], |r| r.get(0))
                .unwrap();
            let sync: i64 = st
                .db
                .query_row(&format!("PRAGMA {schema}.synchronous"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(journal, "delete");
            assert_eq!(sync, 3);
        }
        drop(st);
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn delayed_shared_lock_replay_keeps_events_visible_before_revocation() {
        let root = std::env::temp_dir().join(format!(
            "acom-shared-scope-replay-{}",
            crate::harness::new_uuid()
        ));
        std::fs::create_dir(&root).unwrap();
        let key = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let app = App::open(root.clone(), format!("http://127.0.0.1:0/p/{key}")).unwrap();
        {
            let st = app.lock();
            st.db.execute("INSERT INTO projects(id,path,name,created_at) VALUES(1,'/synthetic','Synthetic',0)",[]).unwrap();
            st.db.execute("INSERT INTO global.shared_locks(name,about,projects,max_ttl) VALUES('device','fixture',?1,60)",
                [json!(["bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"]).to_string()]).unwrap();
            for event in [
                json!({"kind":"shared-lock.available","details":{"name":"device"}}),
                json!({"kind":"shared-lock.projects-changed","details":{
                    "name":"device","previous":["bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"],"projects":null}}),
                json!({"kind":"shared-lock.available","details":{"name":"device"}}),
                json!({"kind":"shared-lock.projects-changed","details":{
                    "name":"device","previous":null,"projects":["bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"]}}),
            ] {
                st.db
                    .execute(
                        "INSERT INTO global.account_events(at,details) VALUES(1,?1)",
                        [event.to_string()],
                    )
                    .unwrap();
            }
        }
        app.sync_accounts().unwrap();
        let kinds = rows(
            &app.lock().db,
            "SELECT kind FROM events WHERE lock='device' ORDER BY id",
            [],
        )
        .unwrap()
        .into_iter()
        .map(|row| row["kind"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            [
                "shared-lock.projects-changed",
                "shared-lock.available",
                "shared-lock.access-revoked"
            ]
        );
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    struct Fixture {
        root: PathBuf,
        app: Arc<App>,
        config: i64,
    }
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "acom-account-barrier-{}",
                crate::harness::new_uuid()
            ));
            std::fs::create_dir(&root).unwrap();
            let app = App::open(root.clone(), "http://127.0.0.1:1".into()).unwrap();
            app.lock().db.execute("INSERT INTO projects(id,path,name,created_at) VALUES(1,'/synthetic','Synthetic',0)",[]).unwrap();
            let config = app.add_config("Test", Settings::default(), "user").unwrap();
            app.set_project_config(1, Some(config), None, "user")
                .unwrap();
            Self { root, app, config }
        }
        fn request() -> LaunchReq {
            LaunchReq {
                task: "Synthetic work".into(),
                harness: Some("codex".into()),
                model: Some("gpt-6-sol".into()),
                effort: Some("medium".into()),
                name: None,
                group: None,
                force: false,
                done: false,
                ack_crashes: true,
            }
        }
        fn create(&self, state: &str) -> i64 {
            self.app
                .lock()
                .atomic(|st| App::create_agent(st, 0, None, 1, Self::request(), state))
                .unwrap()
        }
        fn queue_change(&self) {
            let previous = Settings::default();
            let mut changed = previous.clone();
            changed.auto_resume = false;
            let st = self.app.lock();
            st.db
                .execute(
                    "UPDATE global.configs SET settings=? WHERE id=?",
                    params![json!(changed).to_string(), self.config],
                )
                .unwrap();
            st.db.execute("INSERT INTO global.account_events(at,details) VALUES(1,?)",[json!({"kind":"config.changed","details":{"config":self.config,"previous":previous}}).to_string()]).unwrap();
        }
        fn cursor(&self) -> i64 {
            self.app
                .lock()
                .db
                .query_row("SELECT event_id FROM account_cursor WHERE id=1", [], |r| {
                    r.get(0)
                })
                .unwrap()
        }
        fn notices(&self, id: i64) -> i64 {
            self.app
                .lock()
                .db
                .query_row("SELECT count(*) FROM notices WHERE agent_id=?", [id], |r| {
                    r.get(0)
                })
                .unwrap()
        }
        fn backlog(&self) {
            let st = self.app.lock();
            for _ in 0..257 {
                st.db.execute("INSERT INTO global.account_events(at,details) VALUES(1,?)",[json!({"kind":"usage.observed","details":{"provider":"codex","window":"primary","before_used":10,"used":20}}).to_string()]).unwrap();
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn replaying_multiple_config_edits_reports_only_the_effective_change() {
        let f = Fixture::new();
        let id = f.create("idle");
        let first = Settings::default();
        let mut middle = first.clone();
        middle.auto_resume = false;
        let mut last = middle.clone();
        last.done_closes = false;
        let before = f.notices(id);
        let st = f.app.lock();
        for (previous, current) in [(&first, &middle), (&middle, &last)] {
            st.db
                .execute(
                    "UPDATE global.configs SET settings=?1 WHERE id=?2",
                    params![json!(current).to_string(), f.config],
                )
                .unwrap();
            st.db.execute(
                "INSERT INTO global.account_events(at,details) VALUES(1,?1)",
                [json!({"kind":"config.changed","details":{"config":f.config,"previous":previous}}).to_string()],
            ).unwrap();
        }
        sync(&st).unwrap();
        assert_eq!(
            st.db
                .query_row(
                    "SELECT count(*) FROM notices WHERE agent_id=?1",
                    [id],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            before + 1
        );
        assert_eq!(
            st.db
                .query_row(
                    "SELECT count(*) FROM events WHERE kind='project.rules'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
    }

    #[test]
    fn replay_coalescing_survives_a_page_boundary_and_reopen() {
        let f = Fixture::new();
        let id = f.create("idle");
        let original = Settings::default();
        let mut changed = original.clone();
        changed.auto_resume = false;
        {
            let st = f.app.lock();
            for (previous, current) in [(&original, &changed), (&changed, &original)] {
                st.db
                    .execute(
                        "UPDATE global.configs SET settings=?1 WHERE id=?2",
                        params![json!(current).to_string(), f.config],
                    )
                    .unwrap();
                st.db.execute("INSERT INTO global.account_events(at,details) VALUES(1,?1)",
                    [json!({"kind":"config.changed","details":{"config":f.config,"previous":previous}}).to_string()]).unwrap();
                if current == &changed {
                    for _ in 0..257 {
                        st.db.execute("INSERT INTO global.account_events(at,details) VALUES(1,?1)",
                            [json!({"kind":"usage.observed","details":{"provider":"codex","window":"primary","before_used":10,"used":20}}).to_string()]).unwrap();
                    }
                }
            }
        }
        f.app.sync_accounts().unwrap();
        assert_eq!(f.notices(id), 0);
        assert_eq!(
            f.app
                .lock()
                .db
                .query_row("SELECT count(*) FROM pending_config_changes", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
        let reopened = App::open(f.root.clone(), "http://127.0.0.1:1".into()).unwrap();
        reopened.sync_accounts().unwrap();
        assert_eq!(
            reopened
                .lock()
                .db
                .query_row("SELECT count(*) FROM pending_config_changes", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            reopened
                .lock()
                .db
                .query_row(
                    "SELECT count(*) FROM notices WHERE agent_id=?1",
                    [id],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        assert_eq!(
            reopened
                .lock()
                .db
                .query_row(
                    "SELECT count(*) FROM events WHERE kind='project.rules'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
    }

    #[test]
    fn creation_materializes_old_config_changes_before_allocating_new_audiences() {
        for state in ["idle", "done"] {
            let f = Fixture::new();
            let existing = f.create("idle");
            f.queue_change();
            let new = f.create(state);
            assert_eq!(f.notices(existing), 1);
            assert_eq!(
                f.notices(new),
                0,
                "old changes must not become new-agent notices"
            );
            assert_eq!(f.cursor(), 1);
            assert!(!f.app.settings(Some(1)).auto_resume);
            f.app.sync_accounts().unwrap();
            assert_eq!(f.notices(new), 0);
        }
    }

    #[test]
    fn closed_and_crashed_reactivation_do_not_receive_changes_from_their_absent_audience() {
        let f = Fixture::new();
        let closed = f.create("closed");
        let crashed = f.create("crashed");
        f.queue_change();
        f.app.reopen(closed, "user").unwrap();
        assert_eq!(f.notices(closed), 0);
        assert_eq!(f.notices(crashed), 0);
        assert_eq!(f.app.lock().agent(closed).unwrap().state, "idle");
        f.app
            .lock()
            .atomic(|st| f.app.prepare_resume(st, crashed, "user"))
            .unwrap();
        assert_eq!(f.notices(crashed), 0);
        assert_eq!(f.cursor(), 1);
    }

    #[test]
    fn bounded_barriers_roll_back_creation_resume_reopen_and_cursors() {
        let f = Fixture::new();
        let closed = f.create("closed");
        let paused = f.create("paused");
        f.backlog();
        let before = rows(&f.app.lock().db, "SELECT * FROM agents ORDER BY id", []).unwrap();
        let result = f
            .app
            .lock()
            .atomic(|st| App::create_agent(st, 0, None, 1, Fixture::request(), "idle"));
        assert_eq!(result.unwrap_err().0, 503);
        assert_eq!(f.app.reopen(closed, "user").unwrap_err().0, 503);
        assert_eq!(
            f.app
                .lock()
                .atomic(|st| f.app.prepare_resume(st, paused, "user"))
                .unwrap_err()
                .0,
            503
        );
        assert_eq!(
            rows(&f.app.lock().db, "SELECT * FROM agents ORDER BY id", []).unwrap(),
            before
        );
        assert_eq!(f.cursor(), 0);
        assert_eq!(f.notices(closed), 0);
        assert_eq!(f.notices(paused), 0);
        assert_eq!(
            f.app
                .lock()
                .db
                .query_row(
                    "SELECT count(*) FROM events WHERE kind='usage.observed'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        f.app.sync_accounts().unwrap();
        f.app.reopen(closed, "user").unwrap();
        assert_eq!(f.cursor(), 257);
    }
}
