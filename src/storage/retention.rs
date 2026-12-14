//! Explicit, bounded observations. No export, migration or cleanup happens here.
//! Age is per receipt, filesystem entry or superseded revision. Each backing
//! database has a separate read snapshot. There is no cross-store transaction.
use super::*;
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::collections::BTreeMap;

const MAX_ITEMS: usize = 50_000;
const MAX_TIME: Duration = MAX_DURATION;
type Project = std::sync::Arc<crate::app::App>;
const AGES: [&str; 5] = ["lt_7d", "d7_30", "d30_90", "gte_90d", "unknown"];

#[derive(Default, Serialize, Clone)]
struct Amount {
    count: u64,
    logical_bytes: u64,
    allocated_bytes: Option<u64>,
    unique_payload_bytes: u64,
    shared_payload_bytes: u64,
}

impl Amount {
    fn empty(disk: bool) -> Self {
        Self {
            allocated_bytes: disk.then_some(0),
            ..Self::default()
        }
    }
    fn add(&mut self, logical: u64, allocated: Option<u64>) {
        self.count += 1;
        self.logical_bytes = self.logical_bytes.saturating_add(logical);
        if let (Some(total), Some(bytes)) = (&mut self.allocated_bytes, allocated) {
            *total = total.saturating_add(bytes);
        }
    }
}

type Buckets = BTreeMap<&'static str, Amount>;

fn buckets(disk: bool) -> Buckets {
    AGES.into_iter()
        .map(|key| (key, Amount::empty(disk)))
        .collect()
}

#[derive(Serialize)]
struct TypeAmount {
    total: Amount,
    buckets: Buckets,
}

#[derive(Serialize)]
struct Scope {
    scope: &'static str,
    status: &'static str,
    #[serde(flatten)]
    total: Amount,
    archive_allocated_bytes: Option<u64>,
    scanned: usize,
    skipped: usize,
    limited: bool,
    reason: Option<&'static str>,
    buckets: Buckets,
    types: Option<BTreeMap<&'static str, TypeAmount>>,
}

impl Scope {
    fn new(scope: &'static str) -> Self {
        let disk = scope == "trash";
        let types = disk.then(|| {
            [
                "captured_logs",
                "captured_native",
                "removed_project",
                "metrics_history",
                "other",
            ]
            .into_iter()
            .map(|kind| {
                (
                    kind,
                    TypeAmount {
                        total: Amount::empty(true),
                        buckets: buckets(true),
                    },
                )
            })
            .collect()
        });
        Self {
            scope,
            status: "complete",
            total: Amount::empty(disk),
            archive_allocated_bytes: (scope == "native_history").then_some(0),
            scanned: 0,
            skipped: 0,
            limited: false,
            reason: None,
            buckets: buckets(disk),
            types,
        }
    }
    fn add(&mut self, age: &'static str, logical: u64, allocated: Option<u64>) {
        if self.status == "unavailable" {
            self.status = "partial";
        }
        self.total.add(logical, allocated);
        self.buckets.get_mut(age).unwrap().add(logical, allocated);
    }
    fn add_trash(&mut self, kind: &'static str, age: &'static str, logical: u64, allocated: u64) {
        self.add(age, logical, Some(allocated));
        let typed = self.types.as_mut().unwrap().get_mut(kind).unwrap();
        typed.total.add(logical, Some(allocated));
        typed
            .buckets
            .get_mut(age)
            .unwrap()
            .add(logical, Some(allocated));
    }
    fn partial(&mut self, reason: &'static str) {
        self.status = "partial";
        self.limited = true;
        self.reason.get_or_insert(reason);
    }
    fn skip(&mut self, reason: &'static str) {
        self.skipped += 1;
        if self.status == "complete" {
            self.status = "partial";
        }
        self.reason.get_or_insert(reason);
    }
    fn unavailable(&mut self, reason: &'static str) {
        self.status = if self.total.count == 0 {
            "unavailable"
        } else {
            "partial"
        };
        self.reason.get_or_insert(reason);
        self.skipped += 1;
    }
}

fn age(at: i64, now: i64) -> &'static str {
    if at <= 0 || at > now {
        return "unknown";
    }
    match now.saturating_sub(at) {
        n if n < 7 * 86_400 => AGES[0],
        n if n < 30 * 86_400 => AGES[1],
        n if n < 90 * 86_400 => AGES[2],
        _ => AGES[3],
    }
}

fn trash_kind(name: &str) -> &'static str {
    let Some(project) = name.get(..36) else {
        return "other";
    };
    if crate::workspace::validate_uuid(project).is_err() || name.as_bytes().get(36) != Some(&b'-') {
        return "other";
    }
    let tail = &name[37..];
    if tail
        .strip_prefix("logs-")
        .is_some_and(|id| crate::workspace::validate_uuid(id).is_ok())
    {
        "captured_logs"
    } else if tail
        .strip_prefix("native-")
        .is_some_and(|id| crate::workspace::validate_uuid(id).is_ok())
    {
        "captured_native"
    } else if crate::workspace::validate_uuid(tail).is_ok() {
        "removed_project"
    } else {
        "other"
    }
}

struct Budget {
    start: Instant,
    items: usize,
    item_limit: usize,
    time_limit: Duration,
}
impl Budget {
    // Leave at least a tenth of each budget for every later category. A
    // large receipt store should not hide all trash and native observations.
    fn reserve(&mut self, later: u32) {
        self.item_limit = MAX_ITEMS - later as usize * (MAX_ITEMS / 10);
        self.time_limit = MAX_TIME - (MAX_TIME / 10) * later;
    }

    fn take(&mut self, scope: &mut Scope) -> bool {
        if self.spent() {
            scope.partial("scan_limit");
            return false;
        }
        self.items += 1;
        scope.scanned += 1;
        true
    }
    fn spent(&self) -> bool {
        self.items >= self.item_limit || self.start.elapsed() >= self.time_limit
    }
}

fn read_snapshot(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::from_millis(150))?;
    db.execute_batch("BEGIN")?;
    Ok(db)
}

// Use a separate reader so scanning older events never holds the project
// state mutex. octet_length counts UTF-8 bytes without loading the JSON.
fn scan_receipts(path: &Path, scope: &mut Scope, budget: &mut Budget, now: i64) {
    let (ceiling, select, omitted) = if scope.scope == "project_receipts" {
        (
            "SELECT coalesce(max(id),0) FROM events",
            "SELECT at,octet_length(details) FROM events
             WHERE id>?1 AND kind='command.receipt' ORDER BY id DESC",
            "older_events_not_scanned",
        )
    } else {
        (
            "SELECT coalesce(max(id),0) FROM command_receipts",
            "SELECT at,octet_length(response) FROM command_receipts
             WHERE id>?1 ORDER BY id DESC",
            "older_receipts_not_scanned",
        )
    };
    let result = (|| -> rusqlite::Result<()> {
        let db = read_snapshot(path)?;
        let max: i64 = db.query_row(ceiling, [], |r| r.get(0))?;
        let floor = max.saturating_sub(MAX_ITEMS as i64);
        if floor > 0 {
            scope.partial(omitted);
        }
        let mut query = db.prepare(select)?;
        let mut rows = query.query([floor])?;
        while let Some(row) = rows.next()? {
            if !budget.take(scope) {
                break;
            }
            scope.add(age(row.get(0)?, now), row.get(1)?, None);
        }
        Ok(())
    })();
    if result.is_err() {
        scope.unavailable("receipt_store_unavailable");
    } else if budget.start.elapsed() >= budget.time_limit {
        scope.partial("scan_limit");
    }
}

enum TrashRoot<'a> {
    Installation(Option<&'a str>),
    Metrics,
}

fn scan_trash_dir(
    path: &Path,
    source: TrashRoot<'_>,
    scope: &mut Scope,
    budget: &mut Budget,
    now: i64,
    seen: &mut HashSet<(u64, u64)>,
) {
    if budget.spent() {
        scope.partial("scan_limit");
        return;
    }
    let root = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(error)
            if matches!(source, TrashRoot::Metrics)
                && error.kind() == std::io::ErrorKind::NotFound =>
        {
            return;
        }
        Err(_) => {
            scope.unavailable("trash_unavailable");
            return;
        }
    };
    let mut stack = match Directory::new(root, PathBuf::new()) {
        Ok(dir) => vec![(dir, None)],
        Err(_) => {
            scope.unavailable("trash_unavailable");
            return;
        }
    };
    while let Some((dir, parent_kind)) = stack.last_mut() {
        if budget.spent() {
            scope.partial("scan_limit");
            break;
        }
        let Some(entry) = dir.entries.next() else {
            stack.pop();
            continue;
        };
        if !budget.take(scope) {
            break;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                scope.skip("trash_entry_unavailable");
                continue;
            }
        };
        let kind = if let Some(kind) = *parent_kind {
            kind
        } else if let TrashRoot::Installation(selected) = source {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if selected.is_some_and(|id| {
                !name
                    .strip_prefix(id)
                    .is_some_and(|tail| tail.starts_with('-'))
            }) {
                continue;
            }
            trash_kind(&name)
        } else {
            "metrics_history"
        };
        let meta = match fs::symlink_metadata(entry.path()) {
            Ok(meta) => meta,
            Err(_) => {
                scope.skip("trash_entry_unavailable");
                continue;
            }
        };
        let first = seen.insert((meta.dev(), meta.ino()));
        if first {
            let at = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|d| i64::try_from(d.as_secs()).ok())
                .unwrap_or(0);
            scope.add_trash(
                kind,
                age(at, now),
                meta.len(),
                meta.blocks().saturating_mul(512),
            );
        } else {
            scope.skip("hardlink_shared");
        }
        if meta.is_dir() && first {
            match dir.child(&entry.file_name()) {
                Ok(child)
                    if child
                        .file
                        .metadata()
                        .is_ok_and(|m| m.dev() == meta.dev() && m.ino() == meta.ino()) =>
                {
                    stack.push((child, Some(kind)))
                }
                _ => scope.skip("trash_entry_unavailable"),
            }
        }
    }
}

fn trash(
    home: &Path,
    projects: &[Project],
    selected: Option<&str>,
    scope: &mut Scope,
    budget: &mut Budget,
    now: i64,
) {
    if budget.spent() {
        scope.partial("scan_limit");
        return;
    }
    let mut seen = HashSet::new();
    scan_trash_dir(
        &home.join("trash"),
        TrashRoot::Installation(selected),
        scope,
        budget,
        now,
        &mut seen,
    );
    for app in projects {
        scan_trash_dir(
            &app.home.join("history-trash"),
            TrashRoot::Metrics,
            scope,
            budget,
            now,
            &mut seen,
        );
    }
    if selected.is_none() {
        scan_trash_dir(
            &home.join("global/history-trash"),
            TrashRoot::Metrics,
            scope,
            budget,
            now,
            &mut seen,
        );
    }
}

fn native_db(path: &Path, scope: &mut Scope, budget: &mut Budget, now: i64) {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && !m.file_type().is_symlink() => m,
        _ => {
            scope.unavailable("native_archive_unavailable");
            return;
        }
    };
    *scope.archive_allocated_bytes.as_mut().unwrap() = scope
        .archive_allocated_bytes
        .unwrap()
        .saturating_add(meta.blocks().saturating_mul(512));
    let result = (|| -> rusqlite::Result<()> {
        let db = read_snapshot(path)?;
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='revisions')",
            [],
            |r| r.get(0),
        )?;
        if !exists {
            // Earlier native databases have a current copy only. A blank
            // or unrelated file is not a successful zero-byte observation.
            db.prepare("SELECT session FROM sessions LIMIT 0")?;
            return Ok(());
        }
        let max: i64 = db.query_row("SELECT coalesce(max(id),0) FROM revisions", [], |r| {
            r.get(0)
        })?;
        let floor = max.saturating_sub(MAX_ITEMS as i64);
        if floor > 0
            && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM revisions WHERE id<=?)",
                [floor],
                |r| r.get::<_, bool>(0),
            )?
        {
            scope.partial("older_revisions_not_scanned");
        }
        let mut ages = HashMap::<i64, &'static str>::new();
        // The latest revision per session lives in files/chunks. Only
        // superseded revisions contribute to retained history.
        let mut statement = db.prepare(
            "SELECT r.id,r.captured,r.id < (SELECT max(id) FROM revisions WHERE session=r.session)
             FROM revisions r WHERE r.id>? ORDER BY r.id DESC",
        )?;
        let mut rows = statement.query([floor])?;
        while let Some(row) = rows.next()? {
            if !budget.take(scope) {
                return Ok(());
            }
            if !row.get::<_, bool>(2)? {
                continue;
            }
            let id: i64 = row.get(0)?;
            let at: i64 = row.get(1)?;
            let bucket = age(at, now);
            ages.insert(id, bucket);
            scope.add(bucket, 0, None);
        }
        if ages.is_empty() {
            return Ok(());
        }
        let mut statement = db.prepare(
            "SELECT revision,size FROM revision_files WHERE revision>? ORDER BY revision DESC",
        )?;
        let mut rows = statement.query([floor])?;
        while let Some(row) = rows.next()? {
            if !budget.take(scope) {
                return Ok(());
            }
            let revision: i64 = row.get(0)?;
            let size: u64 = row.get(1)?;
            if let Some(bucket) = ages.get(&revision) {
                scope.total.logical_bytes = scope.total.logical_bytes.saturating_add(size);
                let b = scope.buckets.get_mut(bucket).unwrap();
                b.logical_bytes = b.logical_bytes.saturating_add(size);
            }
        }
        let mut blobs = HashMap::<(Vec<u8>, i64), (u64, u8)>::new();
        let mut reused = HashSet::<(Vec<u8>, i64)>::new();
        let mut statement = db.prepare(
            "SELECT c.revision,c.hash,c.size,length(h.data)
             FROM revision_chunks c LEFT JOIN history_blobs h ON h.hash=c.hash AND h.size=c.size
             WHERE c.revision>? ORDER BY c.revision DESC",
        )?;
        let mut rows = statement.query([floor])?;
        while let Some(row) = rows.next()? {
            if !budget.take(scope) {
                break;
            }
            let revision: i64 = row.get(0)?;
            let Some(bucket) = ages.get(&revision) else {
                continue;
            };
            let hash: Vec<u8> = row.get(1)?;
            let size: i64 = row.get(2)?;
            let Some(compressed) = row.get::<_, Option<i64>>(3)? else {
                reused.insert((hash, size));
                continue;
            };
            let bit = 1u8 << AGES.iter().position(|v| v == bucket).unwrap();
            blobs
                .entry((hash, size))
                .and_modify(|v| v.1 |= bit)
                .or_insert((compressed.max(0) as u64, bit));
        }
        // Unchanged chunks can still be backed solely by the current copy.
        // Resolve such references in a single pass. They add no history payload.
        if !reused.is_empty() && !budget.spent() {
            let mut current = db.prepare("SELECT hash,size FROM chunks")?;
            let mut rows = current.query([])?;
            while !reused.is_empty() {
                let Some(row) = rows.next()? else {
                    for _ in &reused {
                        scope.skip("native_blob_missing");
                    }
                    break;
                };
                if !budget.take(scope) {
                    break;
                }
                reused.remove(&(row.get(0)?, row.get(1)?));
            }
        } else if !reused.is_empty() {
            scope.partial("scan_limit");
        }
        // Release the SQLite read transaction before reducing the results.
        db.execute_batch("COMMIT")?;
        for (bytes, mask) in blobs.values() {
            scope.total.unique_payload_bytes =
                scope.total.unique_payload_bytes.saturating_add(*bytes);
            if mask.count_ones() > 1 {
                scope.total.shared_payload_bytes =
                    scope.total.shared_payload_bytes.saturating_add(*bytes);
            }
            for (n, name) in AGES.iter().enumerate() {
                if mask & (1 << n) != 0 {
                    let bucket = scope.buckets.get_mut(name).unwrap();
                    bucket.unique_payload_bytes =
                        bucket.unique_payload_bytes.saturating_add(*bytes);
                    if mask.count_ones() > 1 {
                        bucket.shared_payload_bytes =
                            bucket.shared_payload_bytes.saturating_add(*bytes);
                    }
                }
            }
        }
        Ok(())
    })();
    if result.is_err() {
        scope.unavailable("native_archive_unavailable");
    } else if budget.start.elapsed() >= budget.time_limit {
        scope.partial("scan_limit");
    }
}

fn native(projects: &[Project], scope: &mut Scope, budget: &mut Budget, now: i64) {
    for app in projects {
        if budget.spent() {
            scope.partial("scan_limit");
            return;
        }
        let path = app.home.join("native");
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)
        {
            Ok(f) => f,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                scope.unavailable("native_directory_unavailable");
                continue;
            }
        };
        let dir = match Directory::new(file, PathBuf::new()) {
            Ok(d) => d,
            Err(_) => {
                scope.skip("native_directory_unavailable");
                continue;
            }
        };
        for entry in dir.entries {
            if !budget.take(scope) {
                return;
            }
            let entry = match entry {
                Ok(e) => e,
                Err(_) => {
                    scope.skip("native_entry_unavailable");
                    continue;
                }
            };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name
                .strip_suffix(".db")
                .is_some_and(|n| n.parse::<i64>().is_ok_and(|v| v > 0))
            {
                native_db(&path.join(name.as_ref()), scope, budget, now);
            }
        }
    }
}

impl Workspace {
    pub fn storage_retention(&self, project: Option<&str>) -> R<Value> {
        let _scan = self.begin_scan()?;
        let projects = match project {
            Some(id) => vec![self.lookup(id)?],
            None => self
                .engines()
                .into_iter()
                .map(|(_, engine)| engine)
                .collect(),
        };
        let now = now();
        let mut budget = Budget {
            start: Instant::now(),
            items: 0,
            item_limit: MAX_ITEMS,
            time_limit: MAX_TIME,
        };
        budget.reserve(if project.is_some() { 2 } else { 3 });
        let mut receipts = Scope::new("project_receipts");
        for app in &projects {
            if budget.spent() {
                receipts.partial("scan_limit");
                break;
            }
            scan_receipts(&app.home.join("acom.db"), &mut receipts, &mut budget, now);
        }
        budget.reserve(2);
        let mut global = Scope::new("global_receipts");
        if project.is_some() {
            global.status = "out_of_scope";
            global.reason = Some("installation_only");
        } else if budget.spent() {
            global.partial("scan_limit");
        } else {
            scan_receipts(
                &self.home.join("global/shared.db"),
                &mut global,
                &mut budget,
                now,
            );
        }
        budget.reserve(1);
        let mut discarded = Scope::new("trash");
        trash(
            &self.home,
            &projects,
            project,
            &mut discarded,
            &mut budget,
            now,
        );
        budget.reserve(0);
        let mut history = Scope::new("native_history");
        native(&projects, &mut history, &mut budget, now);
        let complete = [&receipts, &global, &discarded, &history]
            .iter()
            .all(|s| matches!(s.status, "complete" | "out_of_scope"));
        Ok(json!({
            "project": project, "as_of": now, "complete": complete,
            "age_basis": {
                "project_receipts":"event_at", "global_receipts":"receipt_at",
                "trash":"entry_modified_at", "native_history":"revision_captured_at"
            },
            "limits":{"max_items":MAX_ITEMS,"max_seconds":MAX_TIME.as_secs(),"scanned":budget.items},
            "scopes":[receipts,global,discarded,history]
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn age_cutoffs_include_the_lower_edge_and_separate_unknown_times() {
        let day = 86_400;
        let now = day * 120;
        for (offset, expected) in [
            (-1, "unknown"),
            (0, "lt_7d"),
            (day * 7 - 1, "lt_7d"),
            (day * 7, "d7_30"),
            (day * 30, "d30_90"),
            (day * 90, "gte_90d"),
            (now, "unknown"),
        ] {
            assert_eq!(age(now - offset, now), expected);
        }
    }

    #[test]
    fn full_receipt_budget_still_leaves_room_for_later_categories() {
        let mut budget = Budget {
            start: Instant::now(),
            items: 0,
            item_limit: MAX_ITEMS,
            time_limit: MAX_TIME,
        };
        budget.reserve(3);
        budget.items = budget.item_limit - 1;
        let mut first = Scope::new("project_receipts");
        assert!(budget.take(&mut first));
        assert!(!budget.take(&mut first));
        assert_eq!(first.status, "partial");
        assert_eq!(first.reason, Some("scan_limit"));
        for (left, key) in [(2, "global_receipts"), (1, "trash"), (0, "native_history")] {
            budget.reserve(left);
            assert!(budget.take(&mut Scope::new(key)));
        }
        assert_eq!(budget.item_limit, MAX_ITEMS);
        assert_eq!(budget.time_limit, MAX_TIME);
    }
}
