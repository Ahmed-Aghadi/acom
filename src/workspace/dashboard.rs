use super::*;
use crate::paging::{fingerprint, validate_budget};

impl Workspace {
    pub(crate) fn dashboard(
        &self,
        search: &str,
        cursor: Option<&str>,
        since: Option<&str>,
        limit: i64,
        max_bytes: i64,
    ) -> R<Value> {
        validate_budget(max_bytes)?;
        if !(1..=PAGE_LIMIT as i64).contains(&limit) {
            return Err(bad("limit must be 1–200"));
        }
        if search.len() > 4096 {
            return Err(bad("search must be at most 4096 bytes"));
        }
        let valid_version = |s: &str| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit());
        if since.is_some_and(|s| !valid_version(s)) {
            return Err(bad("invalid dashboard revision"));
        }
        let search = search.to_lowercase();
        // Keep registry rows, engine membership and hold releases consistent.
        // Worker changes remain independent and are captured per engine.
        let _lifecycle = self.lifecycle();
        let registry = fingerprint((&self.instance_id, self.registry_revision()?, &search));
        let after = match cursor {
            None => None,
            Some(cursor) => {
                let (version, id) = cursor
                    .split_once('.')
                    .ok_or_else(|| bad("invalid dashboard cursor"))?;
                if !valid_version(version) || validate_uuid(id).is_err() {
                    return Err(bad("invalid dashboard cursor"));
                }
                if registry != version {
                    return Err(conflict(
                        "projects or search changed; restart dashboard paging",
                    ));
                }
                Some(id)
            }
        };
        let (mut projects, total) = {
            let st = self.global.lock();
            let matches = "(?1='' OR instr(acom_lower(name),?1)>0 OR instr(acom_lower(path),?1)>0)";
            let after_name: Option<String> = if let Some(id) = after {
                Some(st.db.query_row(
                    &format!("SELECT acom_lower(name) FROM workspace_projects WHERE id=?2 AND {matches}"),
                    params![search, id], |r| r.get(0)
                ).optional()?.ok_or_else(|| bad("unknown dashboard cursor project"))?)
            } else {
                None
            };
            let total: i64 = st.db.query_row(
                &format!("SELECT count(*) FROM workspace_projects WHERE {matches}"),
                [&search],
                |r| r.get(0),
            )?;
            let projects = crate::app::rows(&st.db, &format!(
                "SELECT id,name,path FROM workspace_projects WHERE {matches}
                 AND (?2 IS NULL OR (acom_lower(name),id) > (?2,?3)) ORDER BY acom_lower(name),id LIMIT ?4"
            ),params![search,after_name,after,limit+1])?;
            (projects, total)
        };
        let candidate_count = projects.len();
        projects.truncate(limit as usize);
        let indexes: BTreeMap<String, usize> = projects
            .iter()
            .enumerate()
            .map(|(i, p)| (p["id"].as_str().unwrap().to_owned(), i))
            .collect();
        let engines = self.engines();
        let total_projects = engines.len();
        let mut total_agents = 0;
        let mut total_working = 0;
        let mut total_idle = 0;
        let mut total_paused = 0;
        let mut total_crashed = 0;
        let mut total_unread = 0;
        let mut pause = 0;
        let mut resume = 0;
        let mut restart = 0;
        for (id, engine) in engines {
            let index = indexes.get(&id);
            let (counts, unread, held) = engine.dashboard_counts()?;
            total_agents += counts["agents"].as_i64().unwrap();
            total_working += counts["working"].as_i64().unwrap();
            total_idle += counts["idle"].as_i64().unwrap();
            total_crashed += counts["crashed"].as_i64().unwrap();
            total_unread += unread;
            total_paused += counts["paused"].as_i64().unwrap();
            pause += counts["pause_eligible"].as_i64().unwrap();
            if !held {
                resume += counts["resume_eligible"].as_i64().unwrap();
                restart += counts["restart_paused"].as_i64().unwrap();
            }
            if let Some(i) = index {
                let project = &mut projects[*i];
                for key in ["agents", "working", "idle", "paused", "crashed"] {
                    project[key] = counts[key].clone();
                }
                project["unread"] = json!(unread);
                project["starts_held"] = json!(held);
            }
        }
        let mut page = json!({
            "items":[], "total":total, "total_projects":total_projects, "total_agents":total_agents,
            "total_working":total_working, "total_idle":total_idle, "total_paused":total_paused,
            "total_crashed":total_crashed, "total_unread":total_unread,
            "pause_eligible":pause,"resume_eligible":resume,"restart_paused":restart,
            "startup_hold":self.startup_hold(None)?, "revision":"0000000000000000",
            "has_more":false,"next_cursor":null
        });
        // A cursor has fixed size. Reserve its bytes only when another row
        // follows, so a tight budget can still fit the final complete row.
        let empty_bytes = page.to_string().len();
        let cursor_for =
            |project: &Value| format!("{registry}.{}", project["id"].as_str().unwrap());
        let cursor_overhead = projects.first().map_or(0, |first| {
            let mut continued = page.clone();
            continued["next_cursor"] = json!(cursor_for(first));
            continued["has_more"] = json!(true);
            continued.to_string().len() - empty_bytes
        });
        let mut used = empty_bytes;
        let mut items = Vec::new();
        for mut project in projects {
            let more = items.len() + 1 < candidate_count;
            let available = (max_bytes as usize).saturating_sub(
                used + usize::from(more) * cursor_overhead + usize::from(!items.is_empty()),
            );
            if project.to_string().len() > available {
                if !items.is_empty() {
                    break;
                }
                let original = project;
                project = json!({"id":original["id"],"truncated":true});
                for key in [
                    "name",
                    "agents",
                    "working",
                    "idle",
                    "paused",
                    "crashed",
                    "unread",
                    "starts_held",
                    "path",
                ] {
                    project[key] = original[key].clone();
                    if project.to_string().len() > available {
                        project.as_object_mut().unwrap().remove(key);
                    }
                }
            }
            used += project.to_string().len() + usize::from(!items.is_empty());
            items.push(project);
        }
        if items.len() < candidate_count {
            page["has_more"] = json!(true);
            page["next_cursor"] = json!(cursor_for(items.last().unwrap()));
        }
        page["items"] = Value::Array(items);
        let revision = fingerprint((&registry, after, limit, max_bytes, &page));
        if since == Some(&revision) {
            return Ok(json!({"unchanged":true,"revision":revision}));
        }
        page["revision"] = json!(revision);
        Ok(page)
    }
}
