use super::*;
use rusqlite::OptionalExtension;
use std::collections::BTreeMap;

#[derive(Default)]
struct Totals {
    bytes: u64,
    core: u64,
    logs: u64,
    native: u64,
    metrics: u64,
    other: u64,
    activity: u64,
    stderr: u64,
    files: u64,
    log_files: u64,
    linked: bool,
    log_modified_at: Option<i64>,
    modified_at: Option<i64>,
}

impl Totals {
    fn seen(&mut self, metadata: &Metadata) {
        if metadata.is_file() {
            self.files = self.files.saturating_add(1);
        }
        self.modified_at = Some(
            self.modified_at
                .map_or(metadata.mtime(), |time| time.max(metadata.mtime())),
        );
    }

    fn add(&mut self, bytes: u64, kind: FileKind) {
        self.bytes = self.bytes.saturating_add(bytes);
        match kind {
            FileKind::Core => self.core = self.core.saturating_add(bytes),
            FileKind::Metrics => self.metrics = self.metrics.saturating_add(bytes),
            FileKind::Activity => {
                self.logs = self.logs.saturating_add(bytes);
                self.activity = self.activity.saturating_add(bytes);
            }
            FileKind::Stderr => {
                self.logs = self.logs.saturating_add(bytes);
                self.stderr = self.stderr.saturating_add(bytes);
            }
            FileKind::Native => self.native = self.native.saturating_add(bytes),
            FileKind::Other => self.other = self.other.saturating_add(bytes),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum FileKind {
    Other,
    Native,
    Stderr,
    Activity,
    Metrics,
    Core,
}

impl FileKind {
    fn rank(self) -> u8 {
        match self {
            Self::Other => 0,
            Self::Native => 1,
            Self::Stderr | Self::Activity => 2,
            Self::Metrics => 3,
            Self::Core => 4,
        }
    }
}

#[derive(Clone)]
struct Attribution {
    project: String,
    agent: Option<i64>,
    kind: FileKind,
    bytes: u64,
}

fn file_kind(relative: &Path, metadata: &Metadata) -> (FileKind, Option<i64>) {
    if !metadata.is_file() {
        return (FileKind::Other, None);
    }
    let mut parts = relative.iter().map(|part| part.to_str().unwrap_or(""));
    match (parts.next(), parts.next(), parts.next()) {
        (Some(name), None, None) => (
            match database_base(name) {
                "acom.db" => FileKind::Core,
                "metrics.db" => FileKind::Metrics,
                _ => FileKind::Other,
            },
            None,
        ),
        (Some(folder @ ("logs" | "native")), Some(name), None) if captured_file(folder, name) => {
            let agent = name.split_once('.').and_then(|(id, _)| id.parse().ok());
            let kind = if folder == "native" {
                FileKind::Native
            } else if name.ends_with(".err") {
                FileKind::Stderr
            } else {
                FileKind::Activity
            };
            (kind, agent)
        }
        _ => (FileKind::Other, None),
    }
}

fn better(candidate: &Attribution, previous: &Attribution) -> bool {
    candidate.kind.rank() > previous.kind.rank()
        || candidate.kind.rank() == previous.kind.rank()
            && (candidate.kind > previous.kind
                || candidate.kind == previous.kind
                    && (&candidate.project, candidate.agent.unwrap_or(i64::MAX))
                        < (&previous.project, previous.agent.unwrap_or(i64::MAX)))
}

fn scan_project(
    project: &str,
    home: &Path,
    inventory: &mut Inventory,
    mut agent_totals: Option<&mut BTreeMap<i64, Totals>>,
    inodes: &mut HashMap<(u64, u64), Attribution>,
    started: Instant,
) -> R<Totals> {
    let mut totals = Totals::default();
    let root = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(home)
    {
        Ok(root) => root,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            inventory.skipped += 1;
            return Ok(totals);
        }
        Err(error) => {
            return Err(Fail(
                500,
                format!("cannot inspect project directory {project}: {error}"),
            ));
        }
    };
    walk(
        root,
        inventory,
        started,
        MAX_ENTRIES,
        MAX_DURATION,
        |relative, metadata| {
            let (kind, agent) = file_kind(relative, metadata);
            totals.seen(metadata);
            if let (Some(id), Some(agents)) = (agent, agent_totals.as_mut()) {
                let total = agents.entry(id).or_default();
                total.seen(metadata);
                if matches!(kind, FileKind::Activity | FileKind::Stderr) {
                    total.linked |= metadata.nlink() != 1;
                    total.log_files = total.log_files.saturating_add(1);
                    total.log_modified_at = Some(
                        total
                            .log_modified_at
                            .map_or(metadata.mtime(), |time| time.max(metadata.mtime())),
                    );
                }
            }
            let candidate = Attribution {
                project: project.to_owned(),
                agent: agent.filter(|_| agent_totals.is_some()),
                kind,
                bytes: metadata.blocks().saturating_mul(512),
            };
            let key = (metadata.dev(), metadata.ino());
            match inodes.entry(key) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(candidate);
                    true
                }
                std::collections::hash_map::Entry::Occupied(mut slot) => {
                    if better(&candidate, slot.get()) {
                        slot.insert(candidate);
                    }
                    false
                }
            }
        },
    )?;
    Ok(totals)
}

pub(super) fn inventory(ws: &Workspace, project: Option<&str>, view: &str) -> R<Inventory> {
    if !matches!(view, "projects" | "agents" | "cleanup") {
        return Err(bad(
            "storage inventory view must be projects, agents or cleanup",
        ));
    }
    if let Some(project) = project {
        ws.lookup(project)?;
    }
    crate::workspace::require_directory(&ws.home.join("projects"))?;
    let mut blocked = HashMap::new();
    let mut names = HashMap::new();
    {
        let st = ws.global.lock();
        let mut query = st.db.prepare("SELECT id,substr(name,1,256) FROM workspace_projects WHERE (?1 IS NULL OR id=?1) ORDER BY id LIMIT ?2")?;
        let rows = query.query_map(rusqlite::params![project, MAX_ENTRIES], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (id, name) = row?;
            names.insert(id, name);
        }
    }
    let engines = ws.engines();
    let mut inventory = Inventory::default();
    let mut projects = BTreeMap::<String, Totals>::new();
    let mut agents = BTreeMap::<(String, i64), (String, Totals)>::new();
    let mut inodes = HashMap::<(u64, u64), Attribution>::new();
    let started = Instant::now();
    for (id, engine) in engines {
        if project.is_some_and(|selected| selected != id) {
            continue;
        }
        let mut agent_totals = BTreeMap::new();
        if inventory.scanned >= MAX_ENTRIES
            || started.elapsed() >= MAX_DURATION
            || inventory.limited
        {
            inventory.limited = true;
            break;
        }
        let totals = scan_project(
            &id,
            &engine.home,
            &mut inventory,
            (view != "projects").then_some(&mut agent_totals),
            &mut inodes,
            started,
        )?;
        projects.insert(id.clone(), totals);
        if view == "agents" && !inventory.limited {
            let st = engine.lock();
            let mut query = st
                .db
                .prepare("SELECT id,substr(name,1,256) FROM agents ORDER BY id LIMIT ?1")?;
            let remaining = MAX_ENTRIES.saturating_sub(inventory.scanned);
            let rows = query.query_map(
                [i64::try_from(remaining.saturating_add(1)).unwrap_or(i64::MAX)],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )?;
            for row in rows {
                if inventory.scanned >= MAX_ENTRIES || started.elapsed() >= MAX_DURATION {
                    inventory.limited = true;
                    break;
                }
                let (agent_id, name) = row?;
                inventory.scanned += 1;
                agents.insert(
                    (id.clone(), agent_id),
                    (name, agent_totals.remove(&agent_id).unwrap_or_default()),
                );
            }
        } else if view == "cleanup" && !inventory.limited {
            let st = engine.lock();
            if let Err(error) = require_stopped(&st) {
                if error.0 != 409 {
                    return Err(error);
                }
                blocked.insert(id.clone(), error.1);
            }
            let mut query = st
                .db
                .prepare("SELECT substr(name,1,256) FROM agents WHERE id=?1")?;
            for (agent_id, total) in agent_totals {
                if total.log_files == 0 {
                    continue;
                }
                if inventory.scanned >= MAX_ENTRIES || started.elapsed() >= MAX_DURATION {
                    inventory.limited = true;
                    break;
                }
                inventory.scanned += 1;
                let name = query
                    .query_row([agent_id], |row| row.get::<_, String>(0))
                    .optional()?;
                if let Some(name) = name {
                    agents.insert((id.clone(), agent_id), (name, total));
                }
            }
        }
    }
    for attribution in inodes.values() {
        if let Some(total) = projects.get_mut(&attribution.project) {
            total.add(attribution.bytes, attribution.kind);
        }
        if let Some(agent) = attribution.agent
            && let Some((_, total)) = agents.get_mut(&(attribution.project.clone(), agent))
        {
            total.add(attribution.bytes, attribution.kind);
        }
    }
    match view {
        "projects" => {
            for (id, total) in projects {
                inventory.rows.push(json!({"kind":"project","project":id,"project_name":names.get(&id),
                    "agent":null,"name":null,"bytes":total.bytes,"core_bytes":total.core,"logs_bytes":total.logs,
                    "native_bytes":total.native,"metrics_bytes":total.metrics,"other_bytes":total.other,
                    "files":total.files,"modified_at":total.modified_at}));
            }
        }
        "agents" => {
            for ((id, agent), (name, total)) in agents {
                inventory.rows.push(
                    json!({"kind":"agent","project":id,"project_name":names.get(&id),
                    "agent":agent,"name":name,"bytes":total.bytes,"activity_bytes":total.activity,
                    "stderr_bytes":total.stderr,"logs_bytes":total.logs,"native_bytes":total.native,
                    "files":total.files,"modified_at":total.modified_at}),
                );
            }
        }
        "cleanup" => {
            for ((id, agent), (name, total)) in agents {
                if total.log_files == 0 {
                    continue;
                }
                let reason = if total.linked {
                    Some("hard-linked log files require manual review")
                } else {
                    blocked.get(&id).map(String::as_str)
                };
                inventory.rows.push(json!({"kind":"logs","project":id,"project_name":names.get(&id),"blocked":reason,
                    "agent":agent,"name":name,"bytes":total.logs,"estimated_bytes":0,
                    "activity_bytes":total.activity,"stderr_bytes":total.stderr,"logs_bytes":total.logs,
                    "files":total.log_files,"modified_at":total.log_modified_at}));
            }
        }
        _ => unreachable!(),
    }
    Ok(inventory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    static TEST: Mutex<()> = Mutex::new(());

    struct Fixture {
        root: PathBuf,
        ws: std::sync::Arc<Workspace>,
        project: String,
    }

    impl Fixture {
        fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("acom-ranking-{}", crate::harness::new_uuid()));
            fs::create_dir(&root).unwrap();
            let source = root.join("source");
            fs::create_dir(&source).unwrap();
            let ws = Workspace::open(root.join("home"), "http://localhost:1".into()).unwrap();
            let project = ws.add(source.to_str().unwrap(), "user").unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned();
            let engine = ws.lookup(&project).unwrap();
            {
                let st = engine.lock();
                st.db.execute("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(1,1,'first','test','codex','gpt-6-sol','high','closed',0,1)", []).unwrap();
                st.db.execute("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(2,1,'second','test','codex','gpt-6-sol','high','closed',0,1)", []).unwrap();
            }
            Self { root, ws, project }
        }

        fn path(&self, suffix: &str) -> PathBuf {
            self.ws.lookup(&self.project).unwrap().home.join(suffix)
        }

        fn write(&self, suffix: &str) -> u64 {
            let path = self.path(suffix);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"synthetic capture").unwrap();
            path.symlink_metadata().unwrap().blocks() * 512
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn ranks_registered_projects_agents_and_actionable_logs() {
        let _serial = TEST.lock().unwrap();
        let f = Fixture::new();
        let activity = f.write("logs/1.activity");
        let stderr = f.write("logs/1.err");
        let native = f.write("native/1.db-wal");
        let orphan = f.write("logs/9.err");
        let unrecognized = f.write("logs/1.err-journal");
        let projects = inventory(&f.ws, None, "projects").unwrap();
        assert_eq!(projects.rows.len(), 1);
        let project = &projects.rows[0];
        assert_eq!(project["kind"], "project");
        assert_eq!(project["project"], f.project);
        assert_eq!(project["logs_bytes"], activity + stderr + orphan);
        assert_eq!(project["native_bytes"], native);
        assert!(project["other_bytes"].as_u64().unwrap() >= unrecognized);
        assert_eq!(
            project["bytes"].as_u64().unwrap(),
            [
                "core_bytes",
                "logs_bytes",
                "native_bytes",
                "metrics_bytes",
                "other_bytes"
            ]
            .iter()
            .map(|field| project[*field].as_u64().unwrap())
            .sum::<u64>()
        );
        assert!(project["modified_at"].as_i64().is_some());
        assert_eq!(projects.skipped, 0);
        assert!(!projects.limited);

        let agents = inventory(&f.ws, Some(&f.project), "agents").unwrap();
        assert_eq!(agents.rows.len(), 2);
        assert_eq!(agents.rows[0]["agent"], 1);
        assert_eq!(agents.rows[0]["name"], "first");
        assert_eq!(agents.rows[0]["activity_bytes"], activity);
        assert_eq!(agents.rows[0]["stderr_bytes"], stderr);
        assert_eq!(agents.rows[0]["native_bytes"], native);
        assert_eq!(agents.rows[1]["bytes"], 0);
        assert_eq!(agents.rows[1]["files"], 0);

        let cleanup = inventory(&f.ws, Some(&f.project), "cleanup").unwrap();
        assert_eq!(cleanup.rows.len(), 1);
        assert_eq!(cleanup.rows[0]["kind"], "logs");
        assert_eq!(cleanup.rows[0]["agent"], 1);
        assert_eq!(cleanup.rows[0]["bytes"], activity + stderr);
        assert_eq!(cleanup.rows[0]["estimated_bytes"], 0);
        assert_eq!(cleanup.rows[0]["files"], 2);
    }

    #[test]
    fn hardlinks_and_symlinks_are_attributed_once_without_following() {
        let _serial = TEST.lock().unwrap();
        let f = Fixture::new();
        let activity = f.write("logs/1.activity");
        fs::hard_link(f.path("logs/1.activity"), f.path("logs/2.activity")).unwrap();
        let outside = f.root.join("outside");
        fs::write(&outside, b"outside").unwrap();
        symlink(&outside, f.path("logs/1.err")).unwrap();
        let agents = inventory(&f.ws, None, "agents").unwrap();
        assert_eq!(agents.rows[0]["bytes"], activity);
        assert_eq!(agents.rows[0]["files"], 1);
        assert_eq!(agents.rows[1]["bytes"], 0);
        assert_eq!(agents.rows[1]["files"], 1);
        assert_eq!(inventory(&f.ws, None, "cleanup").unwrap().rows.len(), 2);
    }

    #[test]
    fn omitted_project_includes_all_registered_projects_and_selected_scope_does_not() {
        let _serial = TEST.lock().unwrap();
        let f = Fixture::new();
        let second_source = f.root.join("second");
        fs::create_dir(&second_source).unwrap();
        let second = f.ws.add(second_source.to_str().unwrap(), "user").unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let logs = f.ws.lookup(&second).unwrap().home.join("logs/7.err");
        fs::write(&logs, b"orphaned").unwrap();
        let all = inventory(&f.ws, None, "projects").unwrap();
        assert_eq!(all.rows.len(), 2);
        assert!(
            all.rows
                .iter()
                .any(|row| row["project"] == second && row["logs_bytes"].as_u64().unwrap() > 0)
        );
        let selected = inventory(&f.ws, Some(&f.project), "projects").unwrap();
        assert_eq!(selected.rows.len(), 1);
        assert_eq!(selected.rows[0]["project"], f.project);
        assert!(inventory(&f.ws, None, "cleanup").unwrap().rows.is_empty());
    }

    #[test]
    fn hardlinked_core_outweighs_log_capture_bytes() {
        let _serial = TEST.lock().unwrap();
        let f = Fixture::new();
        let core = f.path("acom.db");
        let core_bytes = core.symlink_metadata().unwrap().blocks() * 512;
        fs::hard_link(&core, f.path("logs/1.err")).unwrap();
        let project = &inventory(&f.ws, None, "projects").unwrap().rows[0];
        assert!(project["core_bytes"].as_u64().unwrap() >= core_bytes);
        assert_eq!(project["logs_bytes"], 0);
        let cleanup = inventory(&f.ws, None, "cleanup").unwrap();
        assert_eq!(cleanup.rows[0]["files"], 1);
        assert_eq!(cleanup.rows[0]["bytes"], 0);
    }

    #[test]
    fn invalid_scope_and_missing_project_directory_are_explicit() {
        let _serial = TEST.lock().unwrap();
        let f = Fixture::new();
        assert!(inventory(&f.ws, None, "unexpected").is_err());
        assert!(inventory(&f.ws, Some("not-a-uuid"), "projects").is_err());
        let home = f.ws.lookup(&f.project).unwrap().home.clone();
        let detached = f.root.join("detached");
        fs::rename(&home, &detached).unwrap();
        let result = inventory(&f.ws, Some(&f.project), "projects").unwrap();
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.rows[0]["bytes"], 0);
        assert_eq!(result.skipped, 1);
    }
}
