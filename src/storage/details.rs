use super::*;
use std::cmp::Reverse;
use std::collections::VecDeque;
use std::sync::Arc;

// Never save an inventory or a review on disk. A continuation reads the
// exact same inventory even if an agent is writing between page requests.
const LIFETIME: Duration = Duration::from_secs(300);
const MAX_REPORTS: usize = 4;
const REPORT_BYTES: usize = 4 * 1024 * 1024;
const MAX_REVIEWS: usize = 32;

#[derive(Default)]
pub(crate) struct Cache {
    reports: VecDeque<Snapshot>,
    reviews: VecDeque<Review>,
    project_sizes: Arc<HashMap<String, ProjectSize>>,
}

#[derive(Clone)]
pub(crate) struct ProjectSize {
    pub bytes: u64,
    pub as_of: i64,
}

#[derive(PartialEq, Eq)]
pub(crate) struct Filter {
    pub view: String,
    pub project: Option<String>,
    pub category: Option<String>,
    pub older_than_days: Option<i64>,
}

struct Snapshot {
    filter: Filter,
    version: String,
    created: Instant,
    summary: Value,
    rows: Vec<Box<str>>,
}

#[derive(PartialEq, Eq)]
pub(crate) enum Action {
    Logs {
        project: String,
        agent: i64,
    },
    Trash {
        project: Option<String>,
        category: String,
        batch: String,
    },
    Compact {
        project: String,
    },
    Compactions {
        projects: Vec<String>,
    },
}

enum Reviewed {
    Single(String),
    Background(Vec<compact::jobs::Plan>),
}

struct Review {
    action: Action,
    ticket: String,
    target: Reviewed,
    created: Instant,
}

fn unique_id() -> R<String> {
    crate::harness::try_new_uuid().map_err(crate::archive::io)
}

impl Filter {
    fn validate(&self) -> R<()> {
        match self.view.as_str() {
            "cleanup" => {
                if !matches!(
                    self.category.as_deref(),
                    None | Some("logs" | "trash" | "compact")
                ) {
                    return Err(bad("category must be logs, trash or compact"));
                }
                if let Some(days) = self.older_than_days {
                    if !(0..=36500).contains(&days) {
                        return Err(bad("older_than_days must be between 0 and 36500"));
                    }
                    if days > 0 && self.category.as_deref() == Some("compact") {
                        return Err(bad("unused database pages have no age"));
                    }
                }
            }
            "projects" | "agents" | "core" => {
                if self.category.is_some() || self.older_than_days.is_some() {
                    return Err(bad("category and older_than_days require the cleanup view"));
                }
            }
            _ => return Err(bad("view must be projects, agents, core or cleanup")),
        }
        Ok(())
    }

    fn scan(&self, ws: &Workspace, as_of: i64) -> R<Inventory> {
        let project = self.project.as_deref();
        match self.view.as_str() {
            "core" => return database::inventory(ws, project),
            "cleanup" => (),
            view => return ranking::inventory(ws, project, view),
        }
        let days = self.older_than_days.unwrap_or_default();
        let mut result = Inventory::default();
        for source in ["logs", "trash", "compact"] {
            if self.category.as_deref().is_some_and(|v| v != source)
                || (source == "compact" && days != 0)
            {
                continue;
            }
            let part = match source {
                "logs" => ranking::inventory(ws, project, "cleanup")?,
                "trash" => trash::inventory(ws, project)?,
                _ => compact::inventory(ws, project)?,
            };
            result.scanned += part.scanned;
            result.skipped += part.skipped;
            result.limited |= part.limited;
            result.rows.extend(part.rows.into_iter().filter(|row| {
                days == 0
                    || row["modified_at"]
                        .as_i64()
                        .is_some_and(|time| time > 0 && time <= as_of - days * 86_400)
            }));
        }
        Ok(result)
    }
}

fn order(row: &Value) -> (Reverse<u64>, &str, &str, u64, &str, &str, &str, &str) {
    (
        Reverse(row["bytes"].as_u64().unwrap_or_default()),
        row["kind"].as_str().unwrap_or_default(),
        row["project"].as_str().unwrap_or_default(),
        row["agent"].as_u64().unwrap_or_default(),
        row["category"].as_str().unwrap_or_default(),
        row["batch"].as_str().unwrap_or_default(),
        row["database"].as_str().unwrap_or_default(),
        row["name"].as_str().unwrap_or_default(),
    )
}

impl Snapshot {
    fn new(ws: &Workspace, filter: Filter) -> R<Self> {
        let as_of = now();
        let Inventory {
            mut rows,
            skipped,
            mut limited,
            scanned,
        } = filter.scan(ws, as_of)?;
        rows.sort_unstable_by(|a, b| order(a).cmp(&order(b)));
        let mut bytes = 0;
        let mut saved = Vec::new();
        let mut sizes = HashMap::new();
        for row in rows {
            let encoded = row.to_string().into_boxed_str();
            bytes += encoded.len() + std::mem::size_of_val(&encoded);
            if bytes > REPORT_BYTES {
                limited = true;
                break;
            }
            if filter.view == "projects" {
                let id = row["project"].as_str().unwrap();
                sizes.insert(
                    id.to_owned(),
                    ProjectSize {
                        bytes: row["bytes"].as_u64().unwrap(),
                        as_of,
                    },
                );
            }
            saved.push(encoded);
        }
        let version = unique_id()?;
        let summary = json!({"view":filter.view, "project":filter.project,
            "category":filter.category,"older_than_days":filter.older_than_days,
            "as_of":as_of,"scanned":scanned,"complete":skipped==0 && !limited,
            "skipped":skipped,"limited":limited,"total":saved.len(),"version":version});
        // The dashboard keeps only the dated measurements. They survive report
        // expiry, and a partial scan must not replace a complete observation.
        if filter.view == "projects" && skipped == 0 && !limited {
            let mut cache = ws.storage_cache();
            if filter.project.is_some() {
                Arc::make_mut(&mut cache.project_sizes).extend(sizes);
            } else {
                cache.project_sizes = Arc::new(sizes);
            }
        }
        Ok(Self {
            filter,
            version,
            summary,
            rows: saved,
            created: Instant::now(),
        })
    }

    fn page(&self, offset: usize, limit: usize) -> R<Value> {
        if offset > self.rows.len() {
            return Err(bad("offset is beyond the end of the inventory"));
        }
        let end = (offset + limit).min(self.rows.len());
        let items = self.rows[offset..end]
            .iter()
            .map(|row| {
                serde_json::from_str::<Value>(row)
                    .map_err(|_| Fail(500, "invalid saved inventory".into()))
            })
            .collect::<R<Vec<_>>>()?;
        let mut result = self.summary.clone();
        result["items"] = Value::Array(items);
        result["offset"] = json!(offset);
        result["limit"] = json!(limit);
        result["has_more"] = json!(end < self.rows.len());
        result["next_offset"] = json!((end < self.rows.len()).then_some(end));
        Ok(result)
    }
}

impl Workspace {
    fn storage_cache(&self) -> std::sync::MutexGuard<'_, Cache> {
        let mut cache = self
            .storage
            .cache
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        cache
            .reports
            .retain(|report| report.created.elapsed() < LIFETIME);
        cache
            .reviews
            .retain(|review| review.created.elapsed() < LIFETIME);
        cache
    }

    pub(super) fn forget_storage_reports(&self) {
        self.storage_cache().reports.clear();
    }

    pub(crate) fn project_sizes(&self) -> Arc<HashMap<String, ProjectSize>> {
        self.storage_cache().project_sizes.clone()
    }

    pub(crate) fn storage_details(
        &self,
        filter: Filter,
        limit: i64,
        offset: Option<i64>,
        version: Option<String>,
    ) -> R<Value> {
        filter.validate()?;
        if !(1..=100).contains(&limit) {
            return Err(bad("limit must be between 1 and 100"));
        }
        if offset.is_some() != version.is_some() || offset.is_some_and(|n| n < 0) {
            return Err(bad("supply a nonnegative offset and version together"));
        }
        if let Some(id) = filter.project.as_deref() {
            self.lookup(id)?;
        }
        if let (Some(offset), Some(version)) = (offset, version) {
            crate::workspace::validate_uuid(&version)
                .map_err(|_| bad("invalid inventory version"))?;
            let cache = self.storage_cache();
            let report = cache
                .reports
                .iter()
                .find(|v| v.version == version && v.filter == filter)
                .ok_or_else(|| conflict("inventory expired or selection changed; scan again"))?;
            return report.page(offset as usize, limit as usize);
        }
        let _scan = self.begin_scan()?;
        let report = Snapshot::new(self, filter)?;
        let response = report.page(0, limit as usize)?;
        if response["has_more"] == true {
            let mut cache = self.storage_cache();
            if cache.reports.len() == MAX_REPORTS {
                cache.reports.pop_front();
            }
            cache.reports.push_back(report);
        }
        Ok(response)
    }

    pub(crate) fn manage_storage(
        self: &std::sync::Arc<Self>,
        action: Action,
        ticket: Option<String>,
        by: &str,
    ) -> R<Value> {
        action.validate()?;
        let _scan = self.begin_scan()?;
        // Only detached batches can refer to removed projects or in-flight
        // import/removal intents. Captures and compaction take the project's
        // state lock and check shutdown themselves.
        let _life = matches!(action, Action::Trash { .. }).then(|| self.lifecycle());
        self.require_running()?;
        // Never treat an inventory row or a caller-computed digest as a review.
        // Tickets bind the exact requested action to the target seen in preview.
        let target = if let Some(ticket) = ticket {
            let mut cache = self.storage_cache();
            let pos = cache
                .reviews
                .iter()
                .position(|r| r.ticket == ticket && r.action == action)
                .ok_or_else(|| {
                    conflict("cleanup preview expired or selection changed; preview again")
                })?;
            Some(
                cache
                    .reviews
                    .remove(pos)
                    .ok_or_else(|| conflict("preview expired"))?
                    .target,
            )
        } else {
            None
        };
        if let Some(target) = target {
            let result = match target {
                Reviewed::Background(plans) => self.enqueue_compactions(plans),
                Reviewed::Single(token) => action.run(self, Some(&token), by),
            };
            self.forget_storage_reports();
            return result;
        }
        let (mut preview, target) = match &action {
            Action::Compactions { projects } => {
                let (preview, plans) = compact::jobs::review(self, projects)?;
                (preview, Reviewed::Background(plans))
            }
            Action::Compact { project } => {
                let plan = compact::preview(self, project, false)?;
                let mut preview = plan.item.clone();
                preview["preview"] = json!(true);
                let target = if plan.background {
                    preview["background"] = json!(true);
                    Reviewed::Background(vec![plan])
                } else {
                    Reviewed::Single(plan.token)
                };
                (preview, target)
            }
            _ => {
                let preview = action.run(self, None, by)?;
                let target = preview["preview_token"]
                    .as_str()
                    .filter(|token| !token.is_empty())
                    .ok_or_else(|| Fail(500, "cleanup preview missing fingerprint".into()))?
                    .to_owned();
                (preview, Reviewed::Single(target))
            }
        };
        let ticket = unique_id()?;
        preview["preview_token"] = json!(ticket);
        preview["expires_in"] = json!(LIFETIME.as_secs());
        let mut cache = self.storage_cache();
        if cache.reviews.len() == MAX_REVIEWS {
            cache.reviews.pop_front();
        }
        cache.reviews.push_back(Review {
            ticket,
            target,
            action,
            created: Instant::now(),
        });
        Ok(preview)
    }
}

impl Action {
    fn validate(&self) -> R<()> {
        use crate::workspace::validate_uuid;
        match self {
            Self::Logs { project, agent } => {
                validate_uuid(project)?;
                if *agent <= 0 {
                    return Err(bad("agent must be a positive ID"));
                }
            }
            Self::Compact { project } => validate_uuid(project)?,
            Self::Compactions { projects } => {
                if !(1..=200).contains(&projects.len()) {
                    return Err(bad("projects must contain 1–200 project IDs"));
                }
                let mut seen = HashSet::new();
                for project in projects {
                    validate_uuid(project)?;
                    if !seen.insert(project) {
                        return Err(bad("projects cannot contain duplicate IDs"));
                    }
                }
            }
            Self::Trash {
                project,
                category,
                batch,
            } => {
                validate_uuid(batch).map_err(|_| bad("batch must be a canonical UUID"))?;
                if let Some(id) = project {
                    validate_uuid(id)?;
                } else if category != "metrics" {
                    return Err(bad(
                        "project is required except for installation metric history",
                    ));
                }
                if !matches!(category.as_str(), "logs" | "native" | "project" | "metrics") {
                    return Err(bad("unknown trash category"));
                }
            }
        }
        Ok(())
    }

    fn run(&self, ws: &Workspace, target: Option<&str>, by: &str) -> R<Value> {
        match self {
            Self::Compact { project } => compact::apply(
                ws,
                project,
                target.ok_or_else(|| bad("missing compact review"))?,
                None,
            ),
            Self::Compactions { .. } => Err(bad("missing background compaction review")),
            Self::Logs { project, agent } => {
                require_evidence_clear(ws, Some(project), Some(*agent))?;
                logs::manage(ws, project, *agent, target, by)
            }
            Self::Trash {
                project,
                category,
                batch,
            } => trash::manage(ws, project.as_deref(), category, batch, target, by),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::tests::Fixture;

    #[test]
    fn versions_and_tickets_expire_and_cannot_cross_a_restart() {
        let root = Fixture::new();
        let home = root.0.join("home");
        let open = || Workspace::open(home.clone(), "http://localhost:1".into()).unwrap();
        let ws = open();
        let folder = root.0.join("a");
        fs::create_dir(&folder).unwrap();
        let project = ws.add(folder.to_str().unwrap(), "user").unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let batch = unique_id().unwrap();
        let path = home.join("trash").join(format!("{project}-logs-{batch}"));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("1.err"), "fixture").unwrap();
        let page = |ws: &Workspace, version: Option<String>| {
            ws.storage_details(
                Filter {
                    view: "core".into(),
                    project: Some(project.clone()),
                    category: None,
                    older_than_days: None,
                },
                1,
                version.as_ref().map(|_| 1),
                version,
            )
        };
        let purge = |ws: &std::sync::Arc<Workspace>, token| {
            ws.manage_storage(
                Action::Trash {
                    project: Some(project.clone()),
                    category: "logs".into(),
                    batch: batch.clone(),
                },
                token,
                "user",
            )
        };
        let snapshot = || {
            page(&ws, None).unwrap()["version"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let preview = || {
            purge(&ws, None).unwrap()["preview_token"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let v = snapshot();
        let ticket = preview();
        {
            let mut state = ws.storage_cache();
            state.reports[0].created -= LIFETIME;
            state.reviews[0].created -= LIFETIME;
        }
        assert_eq!(page(&ws, Some(v)).unwrap_err().0, 409);
        assert_eq!(purge(&ws, Some(ticket)).unwrap_err().0, 409);
        let v = snapshot();
        let ticket = preview();
        drop(ws);
        let ws = open();
        assert_eq!(page(&ws, Some(v)).unwrap_err().0, 409);
        assert_eq!(purge(&ws, Some(ticket)).unwrap_err().0, 409);
        assert_eq!(fs::read(path.join("1.err")).unwrap(), b"fixture");
    }
}
