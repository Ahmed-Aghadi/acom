use super::*;
use crate::paging::{fingerprint, validate_budget};

impl Workspace {
    pub(crate) fn dashboard(
        &self,
        search: &str,
        sort: &str,
        direction: Option<&str>,
        cursor: Option<&str>,
        since: Option<&str>,
        (limit, max_bytes): (i64, i64),
    ) -> R<Value> {
        validate_budget(max_bytes)?;
        if !(1..=PAGE_LIMIT as i64).contains(&limit) {
            return Err(bad("limit must be 1–200"));
        }
        if search.len() > 4096 {
            return Err(bad("search must be at most 4096 bytes"));
        }
        let descending = match direction {
            None => sort != "name",
            Some("asc") => false,
            Some("desc") => true,
            _ => return Err(bad("direction must be asc or desc")),
        };
        let column = match sort {
            "created" => ",CASE WHEN created_at>0 THEN created_at END created",
            "added" => {
                ",CASE WHEN coalesce(imported_at,created_at)>0 THEN coalesce(imported_at,created_at) END added"
            }
            "name" | "agents" | "working" | "idle" | "paused" | "crashed" | "unread"
            | "last_message" | "last_activity" | "launched" | "last_paused" | "last_resumed"
            | "last_closed" | "last_reopened" | "disk" => "",
            _ => {
                return Err(bad(
                    "sort must be name, created, added, last_message, last_activity, launched, last_paused, last_resumed, last_closed, last_reopened, agents, working, idle, paused, crashed, unread or disk",
                ));
            }
        };
        let valid_version = |s: &str| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit());
        if since.is_some_and(|s| !valid_version(s)) {
            return Err(bad("invalid dashboard revision"));
        }
        let cursor = match cursor {
            None => None,
            Some(cursor) => {
                let (version, id) = cursor
                    .split_once('.')
                    .ok_or_else(|| bad("invalid dashboard cursor"))?;
                if !valid_version(version) || validate_uuid(id).is_err() {
                    return Err(bad("invalid dashboard cursor"));
                }
                Some((version, id))
            }
        };
        let search = search.to_lowercase();
        // Keep registry rows, engine membership and hold releases consistent.
        // Worker changes remain independent and are captured per engine.
        let _lifecycle = self.lifecycle();
        let order = match (sort, descending) {
            ("name", false) => "acom_lower(name),id",
            ("name", true) => "acom_lower(name) DESC,id",
            _ => "id",
        };
        let mut projects = crate::app::rows(
            &self.global.lock().db,
            &format!(
                "SELECT id{column} FROM workspace_projects
             WHERE ?1='' OR instr(acom_lower(name),?1)>0 OR instr(acom_lower(path),?1)>0
             ORDER BY {order}"
            ),
            [&search],
        )?;
        let total = projects.len();
        let sizes = (sort == "disk").then(|| self.project_sizes());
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
            let (counts, unread, held) = if index.is_some() {
                engine.dashboard_counts_for(sort)?
            } else {
                engine.dashboard_counts()?
            };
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
                if let Some(sizes) = &sizes {
                    let size = sizes.get(&id);
                    project["disk"] = json!(size.map(|s| s.bytes));
                    project["disk_as_of"] = json!(size.map(|s| s.as_of));
                } else if sort != "name" && project.get(sort).is_none() {
                    project[sort] = counts[sort].clone();
                }
            }
        }
        if sort != "name" {
            // Stable sorting preserves ascending UUID ties in either direction.
            projects.sort_by(|a, b| {
                let (a, b) = (a[sort].as_u64(), b[sort].as_u64());
                a.is_none()
                    .cmp(&b.is_none())
                    .then_with(|| if descending { b.cmp(&a) } else { a.cmp(&b) })
            });
        }
        // A live count can change without moving any project. Only a change of
        // order invalidates an otherwise usable cursor for the same registry.
        let ids: Vec<_> = projects.iter().map(|p| p["id"].as_str().unwrap()).collect();
        let registry = fingerprint((
            &self.instance_id,
            self.registry_revision()?,
            &search,
            sort,
            descending,
            &ids,
        ));
        let start = if let Some((version, id)) = cursor {
            if version != registry {
                return Err(conflict(
                    "projects, search or order changed; restart dashboard paging",
                ));
            }
            ids.iter()
                .position(|&key| key == id)
                .ok_or_else(|| bad("unknown dashboard cursor project"))?
                + 1
        } else {
            0
        };
        let candidate_count = total - start;
        let mut projects = projects
            .into_iter()
            .skip(start)
            .take(limit as usize)
            .collect::<Vec<_>>();
        // Materialize potentially long paths only for page candidates.
        {
            let st = self.global.lock();
            let mut query = st
                .db
                .prepare_cached("SELECT name,path FROM workspace_projects WHERE id=?1")?;
            for project in &mut projects {
                let (name, path): (String, String) = query
                    .query_row([project["id"].as_str().unwrap()], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })?;
                project["name"] = json!(name);
                project["path"] = json!(path);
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
                    sort,
                    "disk_as_of",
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
                    if original.get(key).is_none() {
                        continue;
                    }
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
        if used + usize::from(page["has_more"] == true) * cursor_overhead > max_bytes as usize {
            return Err(bad("max_bytes too small for dashboard metadata"));
        }
        let revision = fingerprint((&registry, cursor, limit, max_bytes, &page));
        if since == Some(&revision) {
            return Ok(json!({"unchanged":true,"revision":revision}));
        }
        page["revision"] = json!(revision);
        Ok(page)
    }
}
