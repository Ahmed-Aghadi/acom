use super::*;
use ring::digest::{Context, SHA256};
use std::os::unix::fs::MetadataExt;

#[derive(Clone)]
struct Entry {
    path: PathBuf,
    signature: String,
    inode: (u64, u64),
    bytes: u64,
    directory: bool,
}

struct Batch {
    project: Option<String>,
    category: &'static str,
    id: String,
    path: PathBuf,
    bytes: u64,
    files: u64,
    modified_at: i64,
    blocked: Option<String>,
    entries: Vec<Entry>,
    token: String,
}

fn signature(meta: &Metadata) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
        meta.dev(),
        meta.ino(),
        meta.mode(),
        meta.uid(),
        meta.gid(),
        meta.nlink(),
        meta.len(),
        meta.blocks(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
        meta.file_type().is_dir()
    )
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn permitted(category: &str, relative: &Path, directory: bool) -> bool {
    let parts: Vec<_> = relative
        .iter()
        .map(|part| part.to_str().unwrap_or(""))
        .collect();
    match category {
        "logs" | "native" => parts.len() == 1 && !directory && captured_file(category, parts[0]),
        "metrics" => {
            parts.len() == 1
                && !directory
                && matches!(parts[0], "metrics.db" | "metrics.db-wal" | "metrics.db-shm")
        }
        "project" => match parts.as_slice() {
            ["logs" | "native" | "history-trash"] => directory,
            [
                "acom.db" | "acom.db-wal" | "acom.db-shm" | "acom.db-journal" | "metrics.db"
                | "metrics.db-wal" | "metrics.db-shm" | "metrics.db-journal" | "server-url",
            ] => !directory,
            ["logs", file] => !directory && captured_file("logs", file),
            ["native", file] => !directory && captured_file("native", file),
            ["history-trash", id] => directory && crate::workspace::validate_uuid(id).is_ok(),
            ["history-trash", _, file] => {
                !directory && matches!(*file, "metrics.db" | "metrics.db-wal" | "metrics.db-shm")
            }
            _ => false,
        },
        _ => false,
    }
}

fn inspect(batch: &mut Batch, budget: &mut Inventory, started: Instant, review: bool) {
    let root = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&batch.path)
    {
        Ok(file) => file,
        Err(error) => {
            batch.blocked = Some(format!("batch unavailable: {error}"));
            budget.skipped += 1;
            return;
        }
    };
    let root_meta = match root.metadata() {
        Ok(meta) => meta,
        Err(error) => {
            batch.blocked = Some(format!("batch unavailable: {error}"));
            budget.skipped += 1;
            return;
        }
    };
    let mut stack = match Directory::new(root, PathBuf::new()) {
        Ok(dir) => vec![dir],
        Err(error) => {
            batch.blocked = Some(format!("batch unavailable: {error}"));
            budget.skipped += 1;
            return;
        }
    };
    batch.bytes = root_meta.blocks().saturating_mul(512);
    batch.modified_at = root_meta.mtime();
    batch.entries.push(Entry {
        path: PathBuf::new(),
        signature: signature(&root_meta),
        inode: (root_meta.dev(), root_meta.ino()),
        bytes: batch.bytes,
        directory: true,
    });
    let mut seen = HashSet::new();
    seen.insert((root_meta.dev(), root_meta.ino()));
    while let Some(dir) = stack.last_mut() {
        if budget.scanned >= MAX_ENTRIES || started.elapsed() >= MAX_DURATION {
            budget.limited = true;
            batch.blocked = Some("scan limit reached".into());
            break;
        }
        let Some(next) = dir.entries.next() else {
            stack.pop();
            continue;
        };
        budget.scanned += 1;
        let entry = match next {
            Ok(entry) => entry,
            Err(error) => {
                batch.blocked = Some(format!("entry unavailable: {error}"));
                budget.skipped += 1;
                break;
            }
        };
        let relative = dir.relative.join(entry.file_name());
        let meta = match fs::symlink_metadata(entry.path()) {
            Ok(meta) => meta,
            Err(error) => {
                batch.blocked = Some(format!("entry unavailable: {error}"));
                budget.skipped += 1;
                break;
            }
        };
        if !permitted(batch.category, &relative, meta.is_dir())
            || !(meta.is_dir() || meta.is_file())
            || meta.file_type().is_symlink()
            || (meta.is_file() && meta.nlink() != 1)
        {
            batch.blocked = Some("unrecognized entry, link, or special file".into());
            budget.skipped += 1;
            break;
        }
        if !seen.insert((meta.dev(), meta.ino())) {
            batch.blocked = Some("linked entry".into());
            budget.skipped += 1;
            break;
        }
        batch.bytes = batch
            .bytes
            .saturating_add(meta.blocks().saturating_mul(512));
        batch.modified_at = batch.modified_at.max(meta.mtime());
        if meta.is_file() {
            batch.files += 1;
        }
        if review {
            batch.entries.push(Entry {
                path: relative,
                signature: signature(&meta),
                inode: (meta.dev(), meta.ino()),
                bytes: meta.blocks().saturating_mul(512),
                directory: meta.is_dir(),
            });
        }
        if meta.is_dir() {
            match dir.child(&entry.file_name()) {
                Ok(child)
                    if child
                        .file
                        .metadata()
                        .is_ok_and(|m| m.dev() == meta.dev() && m.ino() == meta.ino()) =>
                {
                    stack.push(child)
                }
                _ => {
                    budget.skipped += 1;
                    batch.blocked = Some("directory changed during scan".into());
                    break;
                }
            }
        }
    }
    if !review || batch.blocked.is_some() {
        return;
    }
    batch.entries.sort_by(|a, b| a.path.cmp(&b.path));
    let mut digest = Context::new(&SHA256);
    for field in [
        batch.project.as_deref().unwrap_or(""),
        batch.category,
        &batch.id,
    ] {
        digest.update(field.as_bytes());
        digest.update(&[0]);
    }
    for entry in &batch.entries {
        digest.update(entry.path.as_os_str().as_bytes());
        digest.update(&[0]);
        digest.update(entry.signature.as_bytes());
        digest.update(&[0]);
    }
    batch.token = hex(digest.finish().as_ref());
}

fn candidate(path: PathBuf, project: Option<String>, category: &'static str, id: String) -> Batch {
    Batch {
        project,
        category,
        id,
        path,
        bytes: 0,
        files: 0,
        modified_at: 0,
        blocked: None,
        entries: Vec::new(),
        token: String::new(),
    }
}

fn pending(ws: &Workspace, project: &str) -> R<bool> {
    let st = ws.global.lock();
    Ok(st.db.query_row("SELECT EXISTS(SELECT 1 FROM workspace_removals WHERE project=?1 UNION ALL SELECT 1 FROM workspace_imports WHERE project=?1)", [project], |row| row.get(0))?)
}

fn candidates(
    ws: &Workspace,
    project: Option<&str>,
    inventory: &mut Inventory,
    started: Instant,
) -> R<Vec<Batch>> {
    if let Some(id) = project {
        crate::workspace::validate_uuid(id)?;
    }
    let mut out = Vec::new();
    let trash = ws.home.join("trash");
    let trash_file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&trash)
        .map_err(crate::archive::io)?;
    let trash_dir = Directory::new(trash_file, PathBuf::new()).map_err(crate::archive::io)?;
    for entry in trash_dir.entries {
        if inventory.scanned >= MAX_ENTRIES || started.elapsed() >= MAX_DURATION {
            inventory.limited = true;
            break;
        }
        inventory.scanned += 1;
        let entry = match entry {
            Ok(v) => v,
            Err(_) => {
                inventory.skipped += 1;
                continue;
            }
        };
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            inventory.skipped += 1;
            continue;
        };
        let Some(owner) = name.get(..36) else {
            continue;
        };
        if crate::workspace::validate_uuid(owner).is_err() || project.is_some_and(|p| p != owner) {
            continue;
        }
        let Some(tail) = name.get(37..) else {
            continue;
        };
        if name.as_bytes().get(36) != Some(&b'-') {
            continue;
        }
        let (category, id) = if let Some(id) = tail.strip_prefix("logs-") {
            ("logs", id)
        } else if let Some(id) = tail.strip_prefix("native-") {
            ("native", id)
        } else {
            ("project", tail)
        };
        if crate::workspace::validate_uuid(id).is_err() {
            continue;
        }
        out.push(candidate(
            trash.join(&name),
            Some(owner.to_owned()),
            category,
            id.to_owned(),
        ));
    }
    let metric_roots: Vec<_> = if let Some(id) = project {
        vec![(
            Some(id.to_owned()),
            ws.home.join("projects").join(id).join("history-trash"),
        )]
    } else {
        let mut roots = vec![(None, ws.home.join("global/history-trash"))];
        roots.extend(
            ws.engines()
                .into_iter()
                .map(|(id, engine)| (Some(id), engine.home.join("history-trash"))),
        );
        roots
    };
    for (owner, root) in metric_roots {
        if inventory.scanned >= MAX_ENTRIES || started.elapsed() >= MAX_DURATION {
            inventory.limited = true;
            break;
        }
        inventory.scanned += 1;
        let parent = root.parent().unwrap();
        if !fs::symlink_metadata(parent).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
            || !fs::symlink_metadata(parent.parent().unwrap())
                .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
        {
            inventory.skipped += 1;
            continue;
        }
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&root)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                inventory.skipped += 1;
                continue;
            }
        };
        let directory = match Directory::new(file, PathBuf::new()) {
            Ok(directory) => directory,
            Err(_) => {
                inventory.skipped += 1;
                continue;
            }
        };
        for entry in directory.entries {
            if inventory.scanned >= MAX_ENTRIES || started.elapsed() >= MAX_DURATION {
                inventory.limited = true;
                break;
            }
            inventory.scanned += 1;
            let entry = match entry {
                Ok(v) => v,
                Err(_) => {
                    inventory.skipped += 1;
                    continue;
                }
            };
            let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
                inventory.skipped += 1;
                continue;
            };
            if crate::workspace::validate_uuid(&id).is_ok() {
                out.push(candidate(root.join(&id), owner.clone(), "metrics", id));
            }
        }
    }
    Ok(out)
}

fn blocked(ws: &Workspace, batch: &Batch) -> R<Option<String>> {
    if let Some(owner) = batch.project.as_deref() {
        if pending(ws, owner)? {
            return Ok(Some("project has a pending removal or import".into()));
        }
        if batch.category == "project" && ws.lookup(owner).is_ok() {
            return Ok(Some("project is still registered".into()));
        }
    }
    Ok(None)
}

pub(super) fn inventory(ws: &Workspace, project: Option<&str>) -> R<Inventory> {
    let started = Instant::now();
    let mut inventory = Inventory::default();
    for mut batch in candidates(ws, project, &mut inventory, started)? {
        if inventory.scanned >= MAX_ENTRIES || started.elapsed() >= MAX_DURATION {
            inventory.limited = true;
            break;
        }
        inspect(&mut batch, &mut inventory, started, false);
        if batch.blocked.is_none() {
            batch.blocked = blocked(ws, &batch)?;
        }
        inventory
            .rows
            .push(json!({"kind":"trash", "project":batch.project,
            "category":batch.category,"batch":batch.id,"bytes":batch.bytes,
            "estimated_bytes":if batch.blocked.is_none(){batch.bytes}else{0},
            "files":batch.files,"modified_at":batch.modified_at,"blocked":batch.blocked}));
    }
    Ok(inventory)
}

fn remove_contents(root: &Path, entries: &[Entry]) -> (usize, Option<String>) {
    let root_file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(root)
    {
        Ok(file) => file,
        Err(error) => return (0, Some(format!("batch unavailable: {error}"))),
    };
    let root_meta = match root_file.metadata() {
        Ok(meta) => meta,
        Err(error) => return (0, Some(format!("batch unavailable: {error}"))),
    };
    if signature(&root_meta) != entries[0].signature {
        return (0, Some("batch changed during purge".into()));
    }
    let mut removed = 0;
    let started = Instant::now();
    for entry in entries
        .iter()
        .filter(|e| !e.path.as_os_str().is_empty())
        .rev()
    {
        if started.elapsed() >= MAX_DURATION {
            return (removed, Some("purge time limit reached".into()));
        }
        let mut parent = match root_file.try_clone() {
            Ok(file) => file,
            Err(error) => return (removed, Some(error.to_string())),
        };
        let components: Vec<_> = entry.path.iter().collect();
        for component in &components[..components.len() - 1] {
            let name = match CString::new(component.as_bytes()) {
                Ok(name) => name,
                Err(error) => return (removed, Some(error.to_string())),
            };
            parent = match child_directory(&parent, &name) {
                Ok(file) => file,
                Err(error) => return (removed, Some(error.to_string())),
            };
        }
        let path = PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd()))
            .join(components.last().unwrap());
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) => return (removed, Some(format!("{}: {error}", entry.path.display()))),
        };
        if !entry.directory && signature(&meta) != entry.signature {
            return (
                removed,
                Some(format!("{} changed during purge", entry.path.display())),
            );
        }
        if entry.directory {
            if !meta.is_dir() || meta.file_type().is_symlink() {
                return (
                    removed,
                    Some(format!("{} changed during purge", entry.path.display())),
                );
            }
            if entry.inode != (meta.dev(), meta.ino()) {
                return (
                    removed,
                    Some(format!("{} changed during purge", entry.path.display())),
                );
            }
        }
        let result = if entry.directory {
            fs::remove_dir(&path)
        } else {
            fs::remove_file(&path)
        };
        if let Err(error) = result {
            return (removed, Some(format!("{}: {error}", entry.path.display())));
        }
        removed += 1;
    }
    let root_meta = match fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(error) => return (removed, Some(format!("batch changed: {error}"))),
    };
    if entries[0].inode != (root_meta.dev(), root_meta.ino()) {
        return (removed, Some("batch changed during purge".into()));
    }
    match fs::remove_dir(root) {
        Ok(()) => (removed + 1, None),
        Err(error) => (removed, Some(format!("batch directory: {error}"))),
    }
}

pub(super) fn manage(
    ws: &Workspace,
    project: Option<&str>,
    category: &str,
    batch: &str,
    token: Option<&str>,
    by: &str,
) -> R<Value> {
    let category = match category {
        "logs" => "logs",
        "native" => "native",
        "project" => "project",
        "metrics" => "metrics",
        _ => return Err(bad("unknown trash category")),
    };
    crate::workspace::validate_uuid(batch)?;
    if let Some(id) = project {
        crate::workspace::validate_uuid(id)?;
    }
    // Resolve only the selected batch, pinned to its original parent. A
    // preview must not scan unrelated projects or depend on their validity.
    let metric = if category == "metrics" {
        Some(match project {
            Some(id) => ws.lookup(id)?,
            None => ws.global.clone(),
        })
    } else {
        None
    };
    let history = metric
        .as_ref()
        .map(|engine| {
            engine
                .metric_history
                .try_lock()
                .map_err(|_| conflict("metric history is busy; review this batch again"))
        })
        .transpose()?;
    let (parent, name) = if category == "metrics" {
        let base = if let Some(id) = project {
            let projects = directory(&ws.home.join("projects"))?;
            let name = CString::new(id).map_err(|_| bad("invalid project ID"))?;
            child_directory(&projects, &name).map_err(crate::archive::io)?
        } else {
            directory(&ws.home.join("global"))?
        };
        (
            child_directory(&base, c"history-trash")
                .map_err(|_| conflict("metric trash is unavailable"))?,
            batch.to_owned(),
        )
    } else {
        let owner = project.ok_or_else(|| bad("project is required for this trash category"))?;
        let name = if category == "project" {
            format!("{owner}-{batch}")
        } else {
            format!("{owner}-{category}-{batch}")
        };
        (directory(&ws.home.join("trash"))?, name)
    };
    let path = PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd())).join(name);
    let mut target = candidate(path, project.map(str::to_owned), category, batch.to_owned());
    if let Some(reason) = blocked(ws, &target)? {
        return Err(conflict(reason));
    }
    let mut inventory = Inventory::default();
    inspect(&mut target, &mut inventory, Instant::now(), true);
    if let Some(reason) = target.blocked {
        return Err(conflict(format!("trash batch is blocked: {reason}")));
    }
    match category {
        "metrics" => {
            if ws.global.issues.storage_evidence(project, None, true)? {
                return Err(conflict(
                    "unresolved usage history issue; keep this batch for review",
                ));
            }
        }
        "project" => require_evidence_clear(ws, project, None)?,
        _ => {
            let agents = target
                .entries
                .iter()
                .filter_map(|file| capture_agent(file.path.as_os_str()))
                .collect();
            if ws
                .global
                .issues
                .captured_evidence(project.unwrap(), &agents)?
            {
                return Err(conflict(EVIDENCE_REQUIRED));
            }
        }
    }
    let mut result = json!({"action":"trash","project":project,"category":category,"batch":batch,
        "bytes":target.bytes,"estimated_bytes":target.bytes,"files":target.files,"modified_at":target.modified_at});
    if token.is_none() {
        let mut files: Vec<_> = target
            .entries
            .iter()
            .filter(|entry| !entry.directory)
            .collect();
        files.sort_by_key(|entry| std::cmp::Reverse(entry.bytes));
        result["largest_files"] = Value::Array(
            files
                .into_iter()
                .take(12)
                .map(|entry| json!({"name":entry.path,"bytes":entry.bytes}))
                .collect(),
        );
        result["preview"] = json!(true);
        result["preview_token"] = json!(target.token);
        return Ok(result);
    }
    if token != Some(target.token.as_str()) {
        return Err(conflict("trash batch changed; inspect it again"));
    }
    let (removed, warning) = remove_contents(&target.path, &target.entries);
    drop(history);
    result["removed_entries"] = json!(removed);
    result["complete"] = json!(warning.is_none());
    result["preview"] = json!(false);
    result["applied"] = json!(removed > 0);
    if let Some(error) = warning {
        result["warning"] = json!(format!(
            "Purge incomplete; inspect remaining trash: {error}"
        ));
    }
    let outcome = if result["complete"] == true {
        "purged"
    } else {
        "incomplete purge of"
    };
    if let Err(error) = ws.global.lock().log(
        None,
        by,
        &format!("{outcome} {category} trash batch {batch}"),
    ) {
        result["warning"] = json!(format!(
            "{} Activity record failed: {}",
            result["warning"].as_str().unwrap_or(""),
            error.1
        ));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const PROJECT: &str = "00000000-0000-4000-8000-000000000001";
    const BATCH: &str = "00000000-0000-4000-8000-000000000002";

    struct Fixture {
        ws: std::sync::Arc<Workspace>,
        home: PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let home = std::env::temp_dir()
                .join(format!("acom-trash-test-{}", crate::harness::new_uuid()));
            let ws = Workspace::open(home.clone(), "http://127.0.0.1:0".into()).unwrap();
            Self { ws, home }
        }
        fn batch(&self, category: &str) -> PathBuf {
            let name = if category == "project" {
                format!("{PROJECT}-{BATCH}")
            } else {
                format!("{PROJECT}-{category}-{BATCH}")
            };
            self.home.join("trash").join(name)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.ws.shutdown().unwrap();
            let _ = fs::remove_dir_all(&self.home);
        }
    }

    #[test]
    fn metrics_preview_rejects_changed_and_wrong_token_then_purges() {
        let f = Fixture::new();
        let root = f.home.join("global/history-trash").join(BATCH);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("metrics.db"), b"old").unwrap();
        let first = manage(&f.ws, None, "metrics", BATCH, None, "user").unwrap();
        assert_eq!(first["preview"], true);
        assert!(manage(&f.ws, None, "metrics", BATCH, Some("wrong"), "user").is_err());
        assert!(root.join("metrics.db").exists());
        fs::write(root.join("metrics.db"), b"changed").unwrap();
        assert!(
            manage(
                &f.ws,
                None,
                "metrics",
                BATCH,
                first["preview_token"].as_str(),
                "user"
            )
            .is_err()
        );
        let current = manage(&f.ws, None, "metrics", BATCH, None, "user").unwrap();
        let done = manage(
            &f.ws,
            None,
            "metrics",
            BATCH,
            current["preview_token"].as_str(),
            "user",
        )
        .unwrap();
        assert_eq!(done["applied"], true);
        assert!(!root.exists());
    }

    #[test]
    fn logs_batch_requires_flat_captured_files_without_links() {
        let f = Fixture::new();
        let root = f.batch("logs");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("1.err"), b"log").unwrap();
        assert!(
            inventory(&f.ws, Some(PROJECT))
                .unwrap()
                .rows
                .iter()
                .any(|r| r["category"] == "logs" && r["blocked"].is_null())
        );
        fs::write(root.join("unexpected"), b"secret").unwrap();
        assert!(manage(&f.ws, Some(PROJECT), "logs", BATCH, None, "user").is_err());
        fs::remove_file(root.join("unexpected")).unwrap();
        symlink("/etc/passwd", root.join("2.err")).unwrap();
        assert!(manage(&f.ws, Some(PROJECT), "logs", BATCH, None, "user").is_err());
        fs::remove_file(root.join("2.err")).unwrap();
        std::fs::hard_link(root.join("1.err"), root.join("2.err")).unwrap();
        assert!(manage(&f.ws, Some(PROJECT), "logs", BATCH, None, "user").is_err());
        fs::remove_file(root.join("2.err")).unwrap();
        let preview = manage(&f.ws, Some(PROJECT), "logs", BATCH, None, "user").unwrap();
        let result = manage(
            &f.ws,
            Some(PROJECT),
            "logs",
            BATCH,
            preview["preview_token"].as_str(),
            "user",
        )
        .unwrap();
        assert_eq!(result["applied"], true);
        assert!(!root.exists());
    }

    #[test]
    fn removed_project_allows_only_known_layout() {
        let f = Fixture::new();
        let root = f.batch("project");
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("logs")).unwrap();
        fs::write(root.join("acom.db"), b"old").unwrap();
        fs::write(root.join("logs/1.err"), b"log").unwrap();
        let preview = manage(&f.ws, Some(PROJECT), "project", BATCH, None, "user").unwrap();
        assert_eq!(preview["files"], 2);
        fs::write(root.join("credentials"), b"unknown").unwrap();
        assert!(
            manage(
                &f.ws,
                Some(PROJECT),
                "project",
                BATCH,
                preview["preview_token"].as_str(),
                "user"
            )
            .is_err()
        );
        assert!(root.join("acom.db").exists());
    }

    #[test]
    fn pending_removal_blocks_purge_without_touching_batch() {
        let f = Fixture::new();
        let root = f.batch("logs");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("1.err"), b"old").unwrap();
        f.ws.global.lock().db.execute(
            "INSERT INTO workspace_removals(project,original_path,trash_path,requested_at,actor) VALUES(?1,'x','y',1,'user')",
            [PROJECT],
        ).unwrap();
        let row = inventory(&f.ws, Some(PROJECT))
            .unwrap()
            .rows
            .into_iter()
            .find(|r| r["category"] == "logs")
            .unwrap();
        assert!(row["blocked"].as_str().unwrap().contains("pending"));
        assert!(manage(&f.ws, Some(PROJECT), "logs", BATCH, None, "user").is_err());
        assert!(root.join("1.err").exists());
        f.ws.global
            .lock()
            .db
            .execute("DELETE FROM workspace_removals WHERE project=?", [PROJECT])
            .unwrap();
    }
}
