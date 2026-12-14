use crate::app::{Fail, R, bad, conflict, now};
use crate::workspace::Workspace;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::ffi::{CString, OsStr};
use std::fs::{self, File, Metadata, OpenOptions, ReadDir};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, TryLockError};
use std::time::{Duration, Instant};

pub(crate) mod compact;
mod database;
pub(crate) mod details;
mod logs;
mod ranking;
mod retention;
mod trash;

const MAX_ENTRIES: usize = 100_000;
const MAX_DURATION: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(crate) struct State {
    scan: Mutex<()>,
    cache: Mutex<details::Cache>,
    compactions: Mutex<compact::jobs::Queue>,
}

#[derive(Default)]
struct Inventory {
    rows: Vec<Value>,
    skipped: usize,
    limited: bool,
    scanned: usize,
}

const EVIDENCE_REQUIRED: &str = "unresolved operational issues may need these files, including acknowledged issues. Keep the evidence for review";

fn capture_agent(name: &OsStr) -> Option<i64> {
    name.to_str()?.split_once('.')?.0.parse().ok()
}

fn require_evidence_clear(ws: &Workspace, project: Option<&str>, agent: Option<i64>) -> R<()> {
    if ws.global.issues.storage_evidence(project, agent, false)? {
        return Err(conflict(EVIDENCE_REQUIRED));
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Other,
    Trash,
    Native,
    Logs,
    Metrics,
    Core,
}
#[derive(Clone, Copy)]
struct Class {
    kind: Kind,
    selected: bool,
}

fn directory(path: &Path) -> R<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(crate::archive::io)?;
    if !file.metadata().map_err(crate::archive::io)?.is_dir() {
        return Err(bad("captured path must be a directory"));
    }
    Ok(file)
}

fn child_directory(parent: &File, name: &std::ffi::CStr) -> std::io::Result<File> {
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

struct Directory {
    file: File,
    entries: ReadDir,
    relative: PathBuf,
}
impl Directory {
    fn new(file: File, relative: PathBuf) -> std::io::Result<Self> {
        let entries = fs::read_dir(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
        Ok(Self {
            file,
            entries,
            relative,
        })
    }
    fn child(&self, name: &OsStr) -> std::io::Result<Self> {
        let component = CString::new(name.as_bytes())?;
        Self::new(
            child_directory(&self.file, &component)?,
            self.relative.join(name),
        )
    }
}

fn database_base(name: &str) -> &str {
    name.strip_suffix("-journal")
        .or_else(|| name.strip_suffix("-wal"))
        .or_else(|| name.strip_suffix("-shm"))
        .unwrap_or(name)
}

fn captured_file(directory: &str, name: &str) -> bool {
    let base = database_base(name);
    (base == name || base.ends_with(".activity") || base.ends_with(".db"))
        && crate::archive::allowed(&format!("{directory}/{base}"))
}

fn classify(relative: &Path, projects: &HashSet<String>, selected: Option<&str>) -> Class {
    let parts = relative
        .iter()
        .map(|v| v.to_str().unwrap_or(""))
        .collect::<Vec<_>>();
    let (project, local) = if parts.first() == Some(&"projects")
        && parts.get(1).is_some_and(|id| projects.contains(*id))
    {
        (parts.get(1).copied(), &parts[2..])
    } else if parts.first() == Some(&"global") {
        (None, &parts[1..])
    } else {
        (None, &parts[..])
    };
    let kind = if parts.first() == Some(&"trash")
        || (project.is_some() || parts.first() == Some(&"global"))
            && local.first() == Some(&"history-trash")
    {
        Kind::Trash
    } else if (project.is_some() || parts.first() == Some(&"global")) && local.len() == 1 {
        match database_base(local[0]) {
            "issues.db" if project.is_none() => Kind::Core,
            "acom.db" | "shared.db" => Kind::Core,
            "issues.db" if project.is_none() => Kind::Core,
            "metrics.db" => Kind::Metrics,
            _ => Kind::Other,
        }
    } else if project.is_some() && local.len() == 2 && captured_file(local[0], local[1]) {
        match local[0] {
            "logs" => Kind::Logs,
            "native" => Kind::Native,
            _ => Kind::Other,
        }
    } else {
        Kind::Other
    };
    Class {
        kind,
        selected: project.is_some() && project == selected,
    }
}

#[derive(Default)]
struct Scan {
    inodes: HashMap<(u64, u64), (u64, Class)>,
}
impl Scan {
    fn insert(&mut self, metadata: &Metadata, class: Class) -> bool {
        let key = (metadata.dev(), metadata.ino());
        if let Some((_, previous)) = self.inodes.get_mut(&key) {
            // Count hard links once globally, regardless of traversal order.
            previous.kind = previous.kind.max(class.kind);
            previous.selected |= class.selected;
            false
        } else {
            self.inodes
                .insert(key, (metadata.blocks().saturating_mul(512), class));
            true
        }
    }
    fn report(
        &self,
        home: &Path,
        project: Option<&str>,
        started: i64,
        budget: &Inventory,
    ) -> Value {
        let (mut all, mut chosen) = ([0_u64; 6], [0_u64; 6]);
        for (bytes, class) in self.inodes.values() {
            let index = class.kind as usize;
            all[index] = all[index].saturating_add(*bytes);
            if class.selected {
                chosen[index] = chosen[index].saturating_add(*bytes);
            }
        }
        json!({"home":home.to_string_lossy(),"project":project,"started_at":started,"completed_at":now().max(started),
            "complete":budget.skipped==0 && !budget.limited,"limited":budget.limited,"entries":budget.scanned,"skipped":budget.skipped,
            "bytes":{"project":project.map(|_|chosen.iter().sum::<u64>()),"project_core":project.map(|_|chosen[5]),"project_metrics":project.map(|_|chosen[4]),"project_logs":project.map(|_|chosen[3]),"project_native":project.map(|_|chosen[2]),
                "all_project_logs":all[3],"database":all[5],"metrics":all[4],"native":all[2],"trash":all[1],"other":all[0],"total":all.iter().sum::<u64>()}})
    }
}

fn scan(
    home: &Path,
    project: Option<&str>,
    projects: &HashSet<String>,
    max_entries: usize,
    max_duration: Duration,
) -> R<Value> {
    let started_at = now();
    let started = Instant::now();
    let root = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(home)
        .map_err(|e| Fail(500, format!("cannot inspect data directory: {e}")))?;
    let mut scan = Scan::default();
    let mut budget = Inventory::default();
    walk(
        root,
        &mut budget,
        started,
        max_entries,
        max_duration,
        |relative, metadata| scan.insert(metadata, classify(relative, projects, project)),
    )?;
    Ok(scan.report(home, project, started_at, &budget))
}

// Keep both disk reports on the same no-follow walk. Returning false from
// visit excludes an already attributed directory and its descendants.
fn walk(
    root: File,
    budget: &mut Inventory,
    started: Instant,
    max_entries: usize,
    max_duration: Duration,
    mut visit: impl FnMut(&Path, &Metadata) -> bool,
) -> R<()> {
    let metadata = root.metadata().map_err(crate::archive::io)?;
    budget.scanned += 1;
    if !visit(Path::new(""), &metadata) {
        return Ok(());
    }
    let mut directories = vec![Directory::new(root, PathBuf::new()).map_err(crate::archive::io)?];
    while let Some(directory) = directories.last_mut() {
        if budget.scanned >= max_entries || started.elapsed() >= max_duration {
            budget.limited = true;
            break;
        }
        let Some(entry) = directory.entries.next() else {
            directories.pop();
            continue;
        };
        budget.scanned += 1;
        let Ok(entry) = entry else {
            budget.skipped += 1;
            continue;
        };
        let name = entry.file_name();
        let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
            budget.skipped += 1;
            continue;
        };
        let first = visit(&directory.relative.join(&name), &metadata);
        if metadata.is_dir() && first {
            match directory.child(&name) {
                Ok(child)
                    if child
                        .file
                        .metadata()
                        .is_ok_and(|m| m.dev() == metadata.dev() && m.ino() == metadata.ino()) =>
                {
                    directories.push(child)
                }
                _ => budget.skipped += 1,
            }
        }
    }
    Ok(())
}

fn require_stopped(st: &crate::app::St) -> R<()> {
    if st.shutting_down || !st.procs.is_empty() || !st.stopping_agents.is_empty() || !st.reaped.is_empty()
        || st.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agents WHERE state IN ('working','idle') OR pid IS NOT NULL)",
            [], |r|r.get::<_,bool>(0))?
    {
        return Err(conflict("pause active agents and wait for cleanup before managing storage"));
    }
    Ok(())
}

impl Workspace {
    fn begin_scan(&self) -> R<std::sync::MutexGuard<'_, ()>> {
        let guard = match self.storage.scan.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
            Err(TryLockError::WouldBlock) => {
                return Err(conflict(
                    "a storage calculation is already running; try again later",
                ));
            }
        };
        if self.compaction_active() {
            return Err(conflict(
                "a database compaction is running. Check its progress before scanning or reviewing storage.",
            ));
        }
        Ok(guard)
    }

    pub fn storage_usage(&self, project: Option<&str>) -> R<Value> {
        let _scan = self.begin_scan()?;
        if let Some(project) = project {
            self.lookup(project)?;
        }
        let projects = self.engines().into_iter().map(|(id, _)| id).collect();
        scan(&self.home, project, &projects, MAX_ENTRIES, MAX_DURATION)
    }

    pub fn clean_logs(
        &self,
        project: &str,
        category: &str,
        confirm: bool,
        permanent: bool,
        by: &str,
    ) -> R<Value> {
        self.clean_logs_with_delete(project, category, confirm, permanent, by, |path| {
            fs::remove_dir_all(path)
        })
    }

    fn clean_logs_with_delete(
        &self,
        project: &str,
        category: &str,
        confirm: bool,
        permanent: bool,
        by: &str,
        delete: impl FnOnce(&Path) -> std::io::Result<()>,
    ) -> R<Value> {
        if !matches!(category, "logs" | "native") {
            return Err(bad(
                "cleanup category must be logs or native; core state cannot be deleted",
            ));
        }
        let _scan = confirm.then(|| self.begin_scan()).transpose()?;
        let engine = self.lookup(project)?;
        let st = engine.lock();
        require_stopped(&st)?;
        let mut agents = HashSet::new();
        let mut linked = false;
        crate::workspace::require_directory(&self.home.join("projects"))?;
        crate::workspace::require_directory(&engine.home)?;
        let directory = engine.home.join(category);
        let mut files = 0_u64;
        let mut bytes = 0_u64;
        let mut inodes = HashSet::new();
        if directory.try_exists().map_err(crate::archive::io)? {
            let pinned = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&directory)
                .map_err(crate::archive::io)?;
            let pinned = Directory::new(pinned, PathBuf::new()).map_err(crate::archive::io)?;
            for entry in pinned.entries {
                let entry = entry.map_err(crate::archive::io)?;
                let metadata = fs::symlink_metadata(entry.path()).map_err(crate::archive::io)?;
                if !metadata.is_file()
                    || !captured_file(category, &entry.file_name().to_string_lossy())
                {
                    return Err(bad(
                        "captured directory has unexpected entries; nothing was removed",
                    ));
                }
                linked |= metadata.nlink() != 1;
                agents.extend(capture_agent(&entry.file_name()));
                files += 1;
                if inodes.insert((metadata.dev(), metadata.ino())) {
                    bytes = bytes.saturating_add(metadata.blocks().saturating_mul(512));
                }
                if files > MAX_ENTRIES as u64 {
                    return Err(bad("too many captured files for one cleanup"));
                }
            }
        }
        let blocked = if linked {
            Some("captured directory has hard-linked files. Keep these files for review")
        } else if self.global.issues.captured_evidence(project, &agents)? {
            Some(EVIDENCE_REQUIRED)
        } else {
            None
        };
        if !confirm {
            let mut preview = json!({"preview":true,"project":project,"category":category,"files":files,"bytes":bytes,"permanent":permanent});
            if let Some(reason) = blocked {
                preview["blocked"] = json!(reason);
            }
            return Ok(preview);
        }
        if let Some(reason) = blocked {
            return Err(conflict(reason));
        }
        if files == 0 {
            return Ok(
                json!({"removed":true,"project":project,"category":category,"files":0,"bytes":0,"recoverable_at":null}),
            );
        }
        let trash = self.home.join("trash").join(format!(
            "{project}-{category}-{}",
            crate::harness::try_new_uuid().map_err(crate::archive::io)?
        ));
        crate::workspace::require_directory(&self.home.join("trash"))?;
        fs::rename(&directory, &trash).map_err(crate::archive::io)?;
        self.forget_storage_reports();
        let directory_warning=crate::app::private_directory(&directory).err().map(|error|format!("Captured files were moved, but recreating their empty directory failed: {error}. Restore the directory before resuming agents."));
        let mut result = json!({"removed":true,"project":project,"category":category,"files":files,"bytes":bytes,"recoverable_at":trash,
            "note":"Moved to acom trash; disk space is not reclaimed until the owner removes that trash. Core accounting, messages, history and delivery state are unchanged."});
        if let Err(error) = st.log(Some(1), by, &format!("moved captured {category} to trash")) {
            result["audit_warning"] = json!(error.1);
        }
        // New captures now use the replacement directory. Reclaiming the
        // detached tree can take much longer than the move itself.
        drop(st);
        if permanent {
            match delete(&trash) {
                Ok(()) => {
                    result["recoverable_at"] = Value::Null;
                    result["deleted"] = json!(true);
                    result["note"] = json!(
                        "Captured files permanently deleted. Core accounting, messages, history and delivery state are unchanged."
                    );
                }
                Err(error) => {
                    result["deleted"] = json!(false);
                    result["warning"] =
                        json!(format!("Some captured files may remain in trash: {error}"));
                }
            }
        }
        if let Some(warning) = directory_warning {
            result["warning"] = json!(format!(
                "{} {}",
                warning,
                result["warning"].as_str().unwrap_or("")
            ));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::LaunchReq;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::mpsc;
    const PROJECT: &str = "00000000-0000-4000-8000-000000000001";
    const PEER: &str = "00000000-0000-4000-8000-000000000002";
    pub(super) struct Fixture(pub(super) PathBuf);
    impl Fixture {
        pub(super) fn new() -> Self {
            let root = std::env::temp_dir()
                .join(format!("acom-storage-test-{}", crate::harness::new_uuid()));
            fs::create_dir(&root).unwrap();
            Self(root)
        }
        fn write(&self, name: &str) -> u64 {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"synthetic").unwrap();
            allocated(&path)
        }
        fn scan(&self) -> Value {
            scan(
                &self.0,
                Some(PROJECT),
                &HashSet::from([PROJECT.into(), PEER.into()]),
                MAX_ENTRIES,
                MAX_DURATION,
            )
            .unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn allocated(path: &Path) -> u64 {
        fs::symlink_metadata(path).unwrap().blocks() * 512
    }

    #[test]
    fn reports_separate_project_core_metrics_logs_native_global_and_trash() {
        let f = Fixture::new();
        let core = f.write(&format!("projects/{PROJECT}/acom.db"));
        let metrics = f.write(&format!("projects/{PROJECT}/metrics.db"));
        let logs = f.write(&format!("projects/{PROJECT}/logs/1.err"));
        let native = f.write(&format!("projects/{PROJECT}/native/1.db"));
        let peer = f.write(&format!("projects/{PEER}/logs/1.err"));
        let global = f.write("global/shared.db")
            + f.write("global/issues.db")
            + f.write("global/issues.db-journal");
        let extra = f.write(&format!("projects/{PROJECT}/issues.db"));
        f.write("trash/removed/data");
        let report = f.scan();
        let bytes = &report["bytes"];
        assert_eq!(bytes["project_core"], core);
        assert_eq!(bytes["project_metrics"], metrics);
        assert_eq!(bytes["project_logs"], logs);
        assert_eq!(bytes["project_native"], native);
        assert_eq!(bytes["all_project_logs"], logs + peer);
        assert_eq!(bytes["database"], core + global);
        // Ordinary directories occupy blocks on disk even when tmpfs reports none.
        let projects = f.0.join("projects");
        let directories: u64 = [
            &f.0,
            &projects,
            &projects.join(PROJECT),
            &projects.join(PROJECT).join("logs"),
            &projects.join(PROJECT).join("native"),
            &projects.join(PEER),
            &projects.join(PEER).join("logs"),
            &f.0.join("global"),
        ]
        .into_iter()
        .map(|path| allocated(path))
        .sum();
        assert_eq!(bytes["other"], extra + directories);
        assert_eq!(
            bytes["total"].as_u64().unwrap(),
            [
                "all_project_logs",
                "database",
                "metrics",
                "native",
                "trash",
                "other"
            ]
            .iter()
            .map(|k| bytes[k].as_u64().unwrap())
            .sum::<u64>()
        );
        assert_eq!(report["complete"], true);
    }

    #[test]
    fn sparse_hardlinks_and_symlinks_are_not_overcounted_or_followed() {
        let f = Fixture::new();
        let outside = Fixture::new();
        outside.write("secret");
        let path = f.0.join(format!("projects/{PROJECT}/logs/1.err"));
        f.write(&format!("projects/{PROJECT}/logs/1.err"));
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(1 << 30)
            .unwrap();
        fs::hard_link(&path, f.0.join("alias")).unwrap();
        symlink(&outside.0, f.0.join("external")).unwrap();
        symlink(outside.0.join("missing"), f.0.join("broken")).unwrap();
        let report = f.scan();
        assert_eq!(report["bytes"]["all_project_logs"], allocated(&path));
        assert!(allocated(&path) < 1 << 30);
        assert_eq!(report["complete"], true);
    }

    #[test]
    fn limits_and_unreadable_paths_are_explicit_not_zero_success() {
        let f = Fixture::new();
        f.write("data");
        for (entries, duration) in [(1, MAX_DURATION), (MAX_ENTRIES, Duration::ZERO)] {
            let report = scan(&f.0, None, &HashSet::new(), entries, duration).unwrap();
            assert_eq!(report["limited"], true);
            assert_eq!(report["complete"], false);
        }
        assert!(
            scan(
                &f.0.join("missing"),
                None,
                &HashSet::new(),
                MAX_ENTRIES,
                MAX_DURATION
            )
            .is_err()
        );
        if unsafe { libc::geteuid() } != 0 {
            fs::create_dir(f.0.join("unreadable")).unwrap();
            fs::set_permissions(f.0.join("unreadable"), fs::Permissions::from_mode(0o0)).unwrap();
            let report = f.scan();
            fs::set_permissions(f.0.join("unreadable"), fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(report["complete"], false);
            assert_eq!(report["skipped"], 1);
        }
    }

    #[test]
    fn descriptor_pinning_prevents_replaced_directory_traversal() {
        let f = Fixture::new();
        let outside = Fixture::new();
        fs::create_dir(f.0.join("child")).unwrap();
        let root = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&f.0)
            .unwrap();
        let directory = Directory::new(root, PathBuf::new()).unwrap();
        fs::rename(f.0.join("child"), f.0.join("old")).unwrap();
        symlink(&outside.0, f.0.join("child")).unwrap();
        assert!(directory.child("child".as_ref()).is_err());
        assert!(directory.child("old".as_ref()).is_ok());
    }

    #[test]
    fn cleanup_preview_counts_hardlinked_allocations_once() {
        let root = std::env::temp_dir().join(format!(
            "acom-cleanup-hardlink-test-{}",
            crate::harness::new_uuid()
        ));
        fs::create_dir(&root).unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let workspace = Workspace::open(root.join("home"), "http://localhost:1".into()).unwrap();
        let id = workspace.add(project.to_str().unwrap(), "user").unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let logs = workspace.lookup(&id).unwrap().home.join("logs");
        let first = logs.join("1.err");
        fs::write(&first, b"synthetic captured stderr").unwrap();
        fs::hard_link(&first, logs.join("2.err")).unwrap();
        let preview = workspace
            .clean_logs(&id, "logs", false, true, "user")
            .unwrap();
        assert_eq!(preview["files"], 2);
        assert_eq!(preview["bytes"], allocated(&first));
        assert!(preview["blocked"].is_string());
        assert!(
            workspace
                .clean_logs(&id, "logs", true, true, "user")
                .is_err()
        );
        assert_eq!(fs::read(first).unwrap(), b"synthetic captured stderr");
        drop(workspace);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn permanent_cleanup_releases_project_lock_before_slow_deletion() {
        let f = Fixture::new();
        let project = f.0.join("project");
        fs::create_dir(&project).unwrap();
        let workspace = Workspace::open(f.0.join("home"), "http://localhost:1".into()).unwrap();
        let id = workspace.add(project.to_str().unwrap(), "user").unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let engine = workspace.lookup(&id).unwrap();
        let logs = engine.home.join("logs");
        fs::write(logs.join("1.err"), b"synthetic captured stderr").unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (finish_tx, finish_rx) = mpsc::channel();
        let worker = std::thread::spawn({
            let workspace = workspace.clone();
            let id = id.clone();
            move || {
                workspace.clean_logs_with_delete(&id, "logs", true, true, "user", |trash| {
                    assert!(
                        engine.st.try_lock().is_ok(),
                        "deletion still holds project state lock"
                    );
                    assert!(logs.is_dir());
                    assert_eq!(fs::read_dir(&logs).unwrap().count(), 0);
                    assert!(trash.join("1.err").is_file());
                    started_tx.send(()).unwrap();
                    finish_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                    fs::remove_dir_all(trash)
                })
            }
        });
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let preview = workspace
            .clean_logs(&id, "logs", false, false, "user")
            .unwrap();
        assert_eq!(preview["files"], 0);
        let new_log = workspace.lookup(&id).unwrap().home.join("logs/2.err");
        fs::write(&new_log, b"new synthetic capture").unwrap();
        finish_tx.send(()).unwrap();
        let result = worker.join().unwrap().unwrap();
        assert_eq!(result["deleted"], true);
        assert_eq!(result["recoverable_at"], Value::Null);
        assert!(new_log.is_file());
    }

    #[test]
    fn failed_reclamation_keeps_recoverable_trash_and_reports_applied_move() {
        let f = Fixture::new();
        let project = f.0.join("project");
        fs::create_dir(&project).unwrap();
        let workspace = Workspace::open(f.0.join("home"), "http://localhost:1".into()).unwrap();
        let id = workspace.add(project.to_str().unwrap(), "user").unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let logs = workspace.lookup(&id).unwrap().home.join("logs");
        fs::write(logs.join("1.err"), b"synthetic captured stderr").unwrap();
        let result = workspace
            .clean_logs_with_delete(&id, "logs", true, true, "user", |_| {
                Err(std::io::Error::other("synthetic deletion failure"))
            })
            .unwrap();
        assert_eq!(result["removed"], true);
        assert_eq!(result["deleted"], false);
        assert!(
            result["warning"]
                .as_str()
                .unwrap()
                .contains("synthetic deletion failure")
        );
        assert!(
            Path::new(result["recoverable_at"].as_str().unwrap())
                .join("1.err")
                .is_file()
        );
        assert_eq!(fs::read_dir(logs).unwrap().count(), 0);
    }

    #[test]
    fn failed_move_preserves_original_captured_files() {
        let f = Fixture::new();
        let project = f.0.join("project");
        fs::create_dir(&project).unwrap();
        let workspace = Workspace::open(f.0.join("home"), "http://localhost:1".into()).unwrap();
        let id = workspace.add(project.to_str().unwrap(), "user").unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let logs = workspace.lookup(&id).unwrap().home.join("logs");
        let captured = logs.join("1.err");
        fs::write(&captured, b"original synthetic capture").unwrap();
        let trash = workspace.home.join("trash");
        fs::remove_dir(&trash).unwrap();

        assert!(
            workspace
                .clean_logs(&id, "logs", true, false, "user")
                .is_err()
        );
        assert_eq!(fs::read(&captured).unwrap(), b"original synthetic capture");
        assert!(logs.is_dir());
        assert!(!trash.exists());
    }

    #[test]
    fn restart_retains_detached_capture_in_trash() {
        let f = Fixture::new();
        let project = f.0.join("project");
        fs::create_dir(&project).unwrap();
        let home = f.0.join("home");
        let workspace = Workspace::open(home.clone(), "http://localhost:1".into()).unwrap();
        let id = workspace.add(project.to_str().unwrap(), "user").unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let logs = workspace.lookup(&id).unwrap().home.join("logs");
        fs::write(logs.join("1.err"), b"detached synthetic capture").unwrap();
        let result = workspace
            .clean_logs(&id, "logs", true, false, "user")
            .unwrap();
        let trash = PathBuf::from(result["recoverable_at"].as_str().unwrap());
        assert!(trash.join("1.err").is_file());
        drop(workspace);

        let restarted = Workspace::open(home, "http://localhost:1".into()).unwrap();
        assert!(restarted.lookup(&id).is_ok());
        assert_eq!(fs::read_dir(logs).unwrap().count(), 0);
        assert_eq!(
            fs::read(trash.join("1.err")).unwrap(),
            b"detached synthetic capture"
        );
    }

    #[test]
    fn failed_synthetic_launch_completes_while_old_trash_deletion_waits() {
        let f = Fixture::new();
        let project = f.0.join("project");
        fs::create_dir(&project).unwrap();
        let workspace = Workspace::open(f.0.join("home"), "http://localhost:1".into()).unwrap();
        let id = workspace.add(project.to_str().unwrap(), "user").unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let engine = workspace.lookup(&id).unwrap();
        assert!(!engine.exe.parent().unwrap().join("codex").exists());
        let logs = engine.home.join("logs");
        fs::write(logs.join("1.err"), b"old synthetic capture").unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (finish_tx, finish_rx) = mpsc::channel();
        let worker = std::thread::spawn({
            let workspace = workspace.clone();
            let id = id.clone();
            let engine = engine.clone();
            move || {
                workspace.clean_logs_with_delete(&id, "logs", true, true, "user", |trash| {
                    assert!(engine.st.try_lock().is_ok());
                    started_tx.send(()).unwrap();
                    finish_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                    fs::remove_dir_all(trash)
                })
            }
        });
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let error = engine
            .launch(
                0,
                None,
                Some(1),
                LaunchReq {
                    task: "synthetic launch during cleanup".into(),
                    harness: Some("codex".into()),
                    model: Some("gpt-6-sol".into()),
                    effort: Some("medium".into()),
                    name: None,
                    group: None,
                    force: false,
                    done: false,
                    ack_crashes: false,
                },
            )
            .unwrap_err();
        assert!(error.1.contains("can't start codex"), "{}", error.1);
        let crashed: i64 = engine
            .lock()
            .db
            .query_row(
                "SELECT count(*) FROM agents WHERE state='crashed'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(crashed, 1);
        finish_tx.send(()).unwrap();
        assert_eq!(worker.join().unwrap().unwrap()["deleted"], true);
        assert!(logs.join("1.err").is_file());
    }
}
