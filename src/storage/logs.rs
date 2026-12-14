use super::*;
use ring::digest::{SHA256, digest};

const SUFFIXES: [&str; 5] = [
    ".err",
    ".activity",
    ".activity-wal",
    ".activity-shm",
    ".activity-journal",
];

#[derive(PartialEq, Eq)]
struct Entry {
    name: String,
    dev: u64,
    ino: u64,
    size: u64,
    blocks: u64,
    ctime: (i64, i64),
    mtime: (i64, i64),
}

impl Entry {
    fn new(name: String, metadata: &Metadata) -> R<Self> {
        if !metadata.is_file() || metadata.nlink() != 1 {
            return Err(bad("captured log must be a regular file with one link"));
        }
        Ok(Self {
            name,
            dev: metadata.dev(),
            ino: metadata.ino(),
            size: metadata.len(),
            blocks: metadata.blocks(),
            ctime: (metadata.ctime(), metadata.ctime_nsec()),
            mtime: (metadata.mtime(), metadata.mtime_nsec()),
        })
    }
}

fn entries(logs: &File, agent: i64) -> R<Vec<Entry>> {
    let mut entries = Vec::new();
    let path = format!("/proc/self/fd/{}", logs.as_raw_fd());
    for suffix in SUFFIXES {
        let name = format!("{agent}{suffix}");
        let metadata = match fs::symlink_metadata(Path::new(&path).join(&name)) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(crate::archive::io(e)),
        };
        entries.push(Entry::new(name, &metadata)?);
    }
    Ok(entries)
}

fn token(project: &str, agent: i64, files: &[Entry]) -> String {
    let mut bytes = format!("logs\0{project}\0{agent}\0").into_bytes();
    for file in files {
        bytes.extend_from_slice(
            format!(
                "{}\0{}:{}:{}:{}:{}:{}:{}:{}\0",
                file.name,
                file.dev,
                file.ino,
                file.size,
                file.blocks,
                file.ctime.0,
                file.ctime.1,
                file.mtime.0,
                file.mtime.1
            )
            .as_bytes(),
        );
    }
    let hash = digest(&SHA256, &bytes);
    hash.as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn rename(from: &File, to: &File, name: &str) -> R<()> {
    let name = CString::new(name).map_err(|_| bad("invalid captured filename"))?;
    let result = unsafe {
        libc::renameat2(
            from.as_raw_fd(),
            name.as_ptr(),
            to.as_raw_fd(),
            name.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result != 0 {
        return Err(crate::archive::io(std::io::Error::last_os_error()));
    }
    Ok(())
}

fn recheck(logs: &File, files: &[Entry], agent: i64) -> R<()> {
    let current = entries(logs, agent)?;
    if current != files {
        return Err(conflict("captured logs changed since preview"));
    }
    Ok(())
}

fn recheck_one(logs: &File, expected: &Entry) -> R<()> {
    let path = PathBuf::from(format!(
        "/proc/self/fd/{}/{}",
        logs.as_raw_fd(),
        expected.name
    ));
    let current = Entry::new(
        expected.name.clone(),
        &fs::symlink_metadata(path).map_err(crate::archive::io)?,
    )?;
    if &current != expected {
        return Err(conflict("captured logs changed since preview"));
    }
    Ok(())
}

pub(super) fn manage(
    ws: &Workspace,
    project: &str,
    agent: i64,
    confirmation: Option<&str>,
    by: &str,
) -> R<Value> {
    manage_with_move(ws, project, agent, confirmation, by, rename)
}

fn manage_with_move(
    ws: &Workspace,
    project: &str,
    agent: i64,
    confirmation: Option<&str>,
    by: &str,
    mut move_file: impl FnMut(&File, &File, &str) -> R<()>,
) -> R<Value> {
    if agent < 1 {
        return Err(bad("agent must be positive"));
    }
    let engine = ws.lookup(project)?;
    let st = engine.lock();
    if st.agent(agent)?.project != 1 {
        return Err(bad("agent does not belong to the selected project"));
    }
    require_stopped(&st)?;
    let projects = directory(&ws.home.join("projects"))?;
    let data = child_directory(
        &projects,
        &CString::new(project).map_err(|_| bad("invalid project ID"))?,
    )
    .map_err(crate::archive::io)?;
    let logs = child_directory(&data, c"logs").map_err(crate::archive::io)?;
    let files = entries(&logs, agent)?;
    let fingerprint = token(project, agent, &files);
    let bytes = files.iter().fold(0_u64, |total, file| {
        total.saturating_add(file.blocks.saturating_mul(512))
    });
    let modified_at = files.iter().map(|file| file.mtime.0).max().unwrap_or(0);
    let count = files.len();
    if confirmation.is_none() {
        return Ok(
            json!({"action":"logs","project":project,"agent":agent,"category":"logs",
            "bytes":bytes,"estimated_bytes":0,"files":count,"modified_at":modified_at,
            "preview":true,"preview_token":fingerprint}),
        );
    }
    if confirmation != Some(fingerprint.as_str()) {
        return Err(conflict("captured logs changed since preview"));
    }
    super::require_evidence_clear(ws, Some(project), Some(agent))?;
    recheck(&logs, &files, agent)?;
    if files.is_empty() {
        return Ok(
            json!({"action":"logs","project":project,"agent":agent,"category":"logs",
            "bytes":0,"estimated_bytes":0,"files":0,"modified_at":0,"preview":false,
            "applied":false,"complete":true,"batch":null,"recoverable_at":null}),
        );
    }
    let trash = directory(&ws.home.join("trash"))?;
    let uuid = crate::harness::try_new_uuid().map_err(crate::archive::io)?;
    let batch = format!("{project}-logs-{uuid}");
    let batch_name = CString::new(batch.clone()).map_err(|_| bad("invalid batch name"))?;
    if unsafe { libc::mkdirat(trash.as_raw_fd(), batch_name.as_ptr(), 0o700) } != 0 {
        return Err(crate::archive::io(std::io::Error::last_os_error()));
    }
    let batch_path = ws.home.join("trash").join(&batch);
    let batch_dir = match child_directory(&trash, &batch_name) {
        Ok(directory) => directory,
        Err(error) => {
            unsafe { libc::unlinkat(trash.as_raw_fd(), batch_name.as_ptr(), libc::AT_REMOVEDIR) };
            return Err(crate::archive::io(error));
        }
    };
    let mut moved: Vec<&str> = Vec::new();
    for file in &files {
        if let Err(error) =
            recheck_one(&logs, file).and_then(|_| move_file(&logs, &batch_dir, &file.name))
        {
            let mut rollback_error = None;
            let mut stranded = 0;
            for name in moved.into_iter().rev() {
                if let Err(failure) = move_file(&batch_dir, &logs, name) {
                    stranded += 1;
                    rollback_error = Some(failure.1);
                }
            }
            if unsafe { libc::unlinkat(trash.as_raw_fd(), batch_name.as_ptr(), libc::AT_REMOVEDIR) }
                != 0
            {
                rollback_error.get_or_insert_with(|| std::io::Error::last_os_error().to_string());
            }
            if let Some(rollback) = rollback_error {
                let _ = st.log_for(
                    agent,
                    by,
                    "captured log move failed and rollback is incomplete",
                );
                let warning = format!(
                    "Move interrupted: {}. Rollback incomplete at {}: {rollback}. Inspect both locations before retrying.",
                    error.1,
                    batch_path.display()
                );
                return Ok(
                    json!({"action":"logs","project":project,"agent":agent,"category":"logs",
                    "preview":false,"applied":stranded>0,"complete":false,"moved_files":stranded,
                    "batch":uuid,"recoverable_at":batch_path,"warning":warning}),
                );
            }
            return Err(error);
        }
        moved.push(&file.name);
    }
    let mut result = json!({"action":"logs","project":project,"agent":agent,"category":"logs",
        "bytes":bytes,"estimated_bytes":0,"files":count,"modified_at":modified_at,
        "preview":false,"applied":true,"complete":true,"batch":uuid,"recoverable_at":batch_path});
    if let Err(error) = st.log_for(agent, by, "moved captured agent logs to trash") {
        result["warning"] = json!(format!(
            "Logs were moved, but the audit entry failed: {}",
            error.1
        ));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Fixture {
        root: PathBuf,
        ws: std::sync::Arc<Workspace>,
        project: String,
    }

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "acom-storage-logs-test-{}",
                crate::harness::new_uuid()
            ));
            fs::create_dir(&root).unwrap();
            let source = root.join("source");
            fs::create_dir(&source).unwrap();
            let ws = Workspace::open(root.join("home"), "http://localhost:1".into()).unwrap();
            let project = ws.add(source.to_str().unwrap(), "user").unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned();
            ws.lookup(&project).unwrap().lock().db.execute(
                "INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES
                 (1,1,'one','synthetic','codex','gpt-6-sol','medium','paused',0,0),
                 (2,1,'two','synthetic','codex','gpt-6-sol','medium','paused',0,0)",
                [],
            ).unwrap();
            Self { root, ws, project }
        }
        fn logs(&self) -> PathBuf {
            self.ws.lookup(&self.project).unwrap().home.join("logs")
        }
        fn preview(&self) -> Value {
            self.call(None).unwrap()
        }
        fn call(&self, token: Option<&str>) -> R<Value> {
            manage(&self.ws, &self.project, 1, token, "user")
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn acknowledgment_and_a_stale_preview_cannot_remove_issue_evidence() {
        use super::super::details::Action;
        let f = Fixture::new();
        let engine = f.ws.lookup(&f.project).unwrap();
        fs::write(f.logs().join("1.err"), b"diagnostic").unwrap();
        fs::write(f.logs().join("2.err"), b"unrelated").unwrap();
        let action = |agent| Action::Logs {
            project: f.project.clone(),
            agent,
        };
        let review = f.ws.manage_storage(action(1), None, "user").unwrap();
        let ticket = review["preview_token"].as_str().unwrap();
        let evidence = engine.issue(crate::issues::ACTIVITY, Some(1));
        evidence.record(json!({"stage":"fixture"}));
        let store = &f.ws.global.issues;
        let issue = store.read(1).unwrap();
        store
            .acknowledge(1, issue["version"].as_i64().unwrap(), true)
            .unwrap();
        assert_eq!(
            f.ws.manage_storage(action(1), Some(ticket.into()), "user")
                .unwrap_err()
                .0,
            409
        );
        assert!(f.ws.manage_storage(action(1), None, "user").is_err());
        assert!(f.ws.manage_storage(action(2), None, "user").is_ok());
        assert!(
            f.ws.clean_logs(&f.project, "logs", true, true, "user")
                .is_err()
        );
        assert_eq!(fs::read(f.logs().join("1.err")).unwrap(), b"diagnostic");
        evidence.resolved();
        // The failed confirmation consumed that review. The owner must see the target again.
        assert!(
            f.ws.manage_storage(action(1), Some(ticket.into()), "user")
                .is_err()
        );
        let reviewed = f.ws.manage_storage(action(1), None, "user").unwrap();
        let applied =
            f.ws.manage_storage(
                action(1),
                Some(reviewed["preview_token"].as_str().unwrap().into()),
                "user",
            )
            .unwrap();
        let purge = || Action::Trash {
            project: Some(f.project.clone()),
            category: "logs".into(),
            batch: applied["batch"].as_str().unwrap().to_owned(),
        };
        let reviewed = f.ws.manage_storage(purge(), None, "user").unwrap();
        evidence.record(json!({"stage":"recurrence"}));
        assert!(
            f.ws.manage_storage(
                purge(),
                Some(reviewed["preview_token"].as_str().unwrap().into()),
                "user"
            )
            .is_err()
        );
        assert_eq!(
            fs::read(Path::new(applied["recoverable_at"].as_str().unwrap()).join("1.err")).unwrap(),
            b"diagnostic"
        );
    }

    #[test]
    fn a_busy_scan_or_late_agent_start_cannot_move_captures() {
        use super::super::details::Action;
        let f = Fixture::new();
        let action = || Action::Logs {
            project: f.project.clone(),
            agent: 1,
        };
        let log = f.logs().join("1.err");
        fs::write(&log, b"keep").unwrap();
        let busy = f.ws.begin_scan().unwrap();
        assert_eq!(
            f.ws.manage_storage(action(), None, "user").unwrap_err().0,
            409
        );
        assert_eq!(f.ws.storage_retention(None).unwrap_err().0, 409);
        drop(busy);
        let reviewed = f.ws.manage_storage(action(), None, "user").unwrap();
        f.ws.lookup(&f.project)
            .unwrap()
            .lock()
            .db
            .execute("UPDATE agents SET state='idle' WHERE id=2", [])
            .unwrap();
        assert_eq!(
            f.ws.manage_storage(
                action(),
                Some(reviewed["preview_token"].as_str().unwrap().into()),
                "user"
            )
            .unwrap_err()
            .0,
            409
        );
        assert_eq!(fs::read(log).unwrap(), b"keep");
    }

    #[test]
    fn move_failure_rolls_back_or_names_the_remaining_batch_without_overwriting_a_new_capture() {
        for collision in [false, true] {
            let f = Fixture::new();
            let activity = f.logs().join("1.activity");
            let err = f.logs().join("1.err");
            fs::write(&err, b"old").unwrap();
            fs::write(&activity, b"keep").unwrap();
            let preview = f.preview();
            let result = manage_with_move(
                &f.ws,
                &f.project,
                1,
                preview["preview_token"].as_str(),
                "user",
                |from, to, name| {
                    if name == "1.activity" {
                        if collision {
                            fs::write(&err, b"new").unwrap();
                        }
                        return Err(conflict("synthetic move failure"));
                    }
                    rename(from, to, name)
                },
            );
            assert_eq!(fs::read(activity).unwrap(), b"keep");
            if collision {
                let result = result.unwrap();
                assert_eq!(result["applied"], true);
                assert_eq!(result["complete"], false);
                assert_eq!(result["moved_files"], 1);
                let batch = Path::new(result["recoverable_at"].as_str().unwrap());
                assert_eq!(fs::read(batch.join("1.err")).unwrap(), b"old");
                assert_eq!(fs::read(err).unwrap(), b"new");
            } else {
                assert_eq!(result.unwrap_err().0, 409);
                assert_eq!(fs::read(err).unwrap(), b"old");
                assert_eq!(fs::read_dir(f.ws.home.join("trash")).unwrap().count(), 0);
            }
        }
    }

    #[test]
    fn moves_only_selected_agent_and_sidecars_to_recoverable_batch() {
        let f = Fixture::new();
        fs::write(f.logs().join("1.err"), b"one").unwrap();
        fs::write(f.logs().join("1.activity"), b"capture").unwrap();
        fs::write(f.logs().join("1.activity-wal"), b"wal").unwrap();
        fs::write(f.logs().join("2.err"), b"two").unwrap();
        let preview = f.preview();
        assert_eq!(preview["files"], 3);
        assert_eq!(preview["estimated_bytes"], 0);
        assert_eq!(preview["preview_token"].as_str().unwrap().len(), 64);
        assert!(f.logs().join("1.err").exists());
        let receipt = f.call(preview["preview_token"].as_str()).unwrap();
        assert_eq!(receipt["applied"], true);
        assert_eq!(receipt["action"], "logs");
        let batch = receipt["batch"].as_str().unwrap();
        assert!(
            receipt["recoverable_at"]
                .as_str()
                .unwrap()
                .ends_with(&format!("{}-logs-{batch}", f.project))
        );
        let trash = PathBuf::from(receipt["recoverable_at"].as_str().unwrap());
        assert_eq!(fs::read(trash.join("1.err")).unwrap(), b"one");
        assert!(trash.join("1.activity-wal").is_file());
        assert!(!f.logs().join("1.err").exists());
        assert_eq!(fs::read(f.logs().join("2.err")).unwrap(), b"two");
        let audit_count: i64 = f.ws.lookup(&f.project).unwrap().lock().db.query_row(
            "SELECT count(*) FROM activity WHERE actor='user' AND what='moved captured agent logs to trash'",
            [], |row| row.get(0),
        ).unwrap();
        assert_eq!(audit_count, 1);
    }

    #[test]
    fn stale_preview_and_active_agents_reject_without_moving() {
        let f = Fixture::new();
        let file = f.logs().join("1.err");
        fs::write(&file, b"old").unwrap();
        let preview = f.preview();
        fs::write(&file, b"new and longer").unwrap();
        assert_eq!(
            f.call(preview["preview_token"].as_str()).unwrap_err().0,
            409
        );
        assert_eq!(fs::read(&file).unwrap(), b"new and longer");
        let engine = f.ws.lookup(&f.project).unwrap();
        engine.lock().set_state(2, "idle").unwrap();
        assert_eq!(f.call(None).unwrap_err().0, 409);
        assert!(file.exists());
    }

    #[test]
    fn links_and_unknown_agent_are_rejected() {
        let f = Fixture::new();
        let file = f.logs().join("1.err");
        fs::write(&file, b"one").unwrap();
        assert!(manage(&f.ws, &f.project, 3, None, "user").is_err());
        fs::hard_link(&file, f.root.join("second-link")).unwrap();
        assert!(manage(&f.ws, &f.project, 1, None, "user").is_err());
        fs::remove_file(f.root.join("second-link")).unwrap();
        fs::remove_file(&file).unwrap();
        symlink(f.root.join("source"), &file).unwrap();
        assert!(manage(&f.ws, &f.project, 1, None, "user").is_err());
        assert_eq!(fs::read_link(&file).unwrap(), f.root.join("source"));
    }

    #[test]
    fn same_size_rewrite_invalidates_fingerprint() {
        let f = Fixture::new();
        let file = f.logs().join("1.err");
        fs::write(&file, b"old").unwrap();
        let preview = f.preview();
        std::thread::sleep(Duration::from_millis(2));
        fs::write(&file, b"new").unwrap();
        assert_eq!(
            f.call(preview["preview_token"].as_str()).unwrap_err().0,
            409
        );
        assert_eq!(fs::read(file).unwrap(), b"new");
    }
}
