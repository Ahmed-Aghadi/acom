use super::*;
use crate::app::{conflict, rows};
use rusqlite::{OptionalExtension, params};

fn query_values(q: &Query) -> R<Vec<(String, String)>> {
    let mut values = Vec::new();
    for part in q.0.split('&').filter(|v| !v.is_empty()) {
        let (key, value) = part
            .split_once('=')
            .ok_or_else(|| bad("query parameters must use name=value"))?;
        let key = strict_decode(key)?;
        if values.iter().any(|(previous, _)| previous == &key) {
            return Err(bad(format!("query parameter {key:?} must not be repeated")));
        }
        values.push((key, strict_decode(value)?));
    }
    Ok(values)
}

fn encode_query(values: &[(String, String)]) -> String {
    values
        .iter()
        .map(|(k, v)| format!("{}={}", crate::encode(k), crate::encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn local_input(
    method: &str,
    path: &[&str],
    q: &Query,
    b: &Value,
    project: &str,
) -> R<(String, Value)> {
    let mut query = query_values(q)?;
    for (key, value) in &mut query {
        if key == "project" {
            if value != project {
                return Err(bad("project must match the project in the request path"));
            }
            *value = "1".into();
        }
    }
    let mut body = b.clone();
    if let Some(value) = body.get_mut("project") {
        if value.as_str() != Some(project) {
            return Err(bad("project must match the project in the request path"));
        }
        *value = json!(1);
    }
    if method == "GET"
        && matches!(
            path,
            ["agents"]
                | ["threads"]
                | ["tags"]
                | ["messages", "search"]
                | ["locks"]
                | ["locks", _]
                | ["activity", ..]
                | ["history", ..]
                | ["watch"]
                | ["settings"]
                | ["limits"]
        )
        && !query.iter().any(|(k, _)| k == "project")
    {
        query.push(("project".into(), "1".into()));
    }
    if method == "POST"
        && matches!(
            path,
            ["agents"] | ["threads"] | ["locks"] | ["locks", "free" | "enable" | "disable"]
        )
        && body.get("project").is_none()
        && body["agent"].as_i64().unwrap_or(0) == 0
    {
        body["project"] = json!(1);
    }
    Ok((encode_query(&query), body))
}

fn allowed_query(q: &Query, allowed: &str) -> R<()> {
    for (key, _) in query_values(q)? {
        if !allowed.split_ascii_whitespace().any(|v| v == key) {
            return Err(bad(format!("unknown query parameter {key:?}")));
        }
    }
    Ok(())
}

fn lock_projects(value: &Value) -> R<Option<Vec<String>>> {
    if value.as_str() == Some("all") {
        return Ok(None);
    }
    let ids = value
        .as_array()
        .filter(|ids| (1..=200).contains(&ids.len()))
        .ok_or_else(|| bad("projects must be all or 1–200 project IDs"))?;
    let mut projects = Vec::with_capacity(ids.len());
    for id in ids {
        let id = id.as_str().ok_or_else(|| bad("expected project IDs"))?;
        crate::workspace::validate_uuid(id)?;
        projects.push(id.to_owned());
    }
    projects.sort_unstable();
    if projects.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(bad("duplicate project ID in lock access"));
    }
    Ok(Some(projects))
}

fn config_public(ws: &Workspace, mut value: Value) -> R<Value> {
    let id = value["id"]
        .as_i64()
        .ok_or_else(|| Fail(500, "configuration identity missing".into()))?;
    value["id"] = json!(ws.global.config_key(id)?);
    value["projects"] = json!(
        rows(
            &ws.global.lock().db,
            "SELECT project FROM global.config_uses WHERE config=?1 ORDER BY project",
            [id]
        )?
        .into_iter()
        .map(|r| r["project"].clone())
        .collect::<Vec<_>>()
    );
    Ok(value)
}

fn list_page(ws: &Workspace, kind: &str, q: &Query) -> R<Value> {
    allowed_query(q, "cursor revision since limit max_bytes")?;
    let limit = q.int("limit")?.unwrap_or(50);
    let max_bytes = q.int("max_bytes")?.unwrap_or(16000);
    crate::paging::validate_budget(max_bytes)?;
    if !(1..=200).contains(&limit) {
        return Err(bad("limit must be 1–200"));
    }
    if q.get("since").is_some() && (q.get("cursor").is_some() || q.get("revision").is_some()) {
        return Err(bad("since is only for a fresh page without a cursor"));
    }
    let base = if kind == "projects" {
        ws.projects_revision()?
    } else {
        ws.registry_revision()?.to_string()
    };
    let shared: i64 = ws.global.lock().db.query_row(
        "SELECT coalesce(sum(value),0) FROM global.view_revisions WHERE name IN ('configs','config_uses')",[],|r|r.get(0))?;
    let revision = fingerprint(&format!("{}:{kind}:{base}:{shared}", ws.instance_id));
    if q.get("since").as_deref() == Some(&revision) {
        return Ok(json!({"unchanged":true,"revision":revision}));
    }
    if q.get("revision").is_some_and(|r| r != revision) {
        return Err(conflict(
            "collection changed; restart paging without a cursor",
        ));
    }
    let cursor = q.get("cursor");
    let after = match cursor.as_deref() {
        None => None,
        Some(cursor) => {
            let (saved, key) = cursor
                .split_once('.')
                .ok_or_else(|| bad("invalid collection cursor"))?;
            if saved != revision {
                return Err(conflict(
                    "collection changed; restart paging without a cursor",
                ));
            }
            let valid = if kind == "projects" {
                crate::workspace::validate_uuid(key).is_ok()
            } else {
                key == "default"
                    || key.len() == 32
                        && key
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            };
            if !valid {
                return Err(bad("invalid collection cursor"));
            }
            Some(key)
        }
    };
    let (candidates, total) = if kind == "projects" {
        let page = ws.list((limit as usize + 1).min(200), after)?;
        let mut items = page["items"].as_array().unwrap().clone();
        // At the maximum page length retain an extra candidate as evidence that
        // another page exists without exposing an unbounded registry read.
        if limit == 200 && page["next"].is_string() {
            items.push(json!({"id":page["next"],"truncated":true}));
        }
        (items, page["total"].as_i64().unwrap())
    } else {
        let st = ws.global.lock();
        let sql =
            "SELECT uuid id,name FROM global.configs UNION ALL SELECT 'default' id,'Default' name";
        let count: i64 = st
            .db
            .query_row(&format!("SELECT count(*) FROM ({sql})"), [], |r| r.get(0))?;
        let items = rows(
            &st.db,
            &format!("SELECT * FROM ({sql}) WHERE id>?1 ORDER BY id LIMIT ?2"),
            params![after.unwrap_or(""), limit + 1],
        )?;
        drop(st);
        let items = items
            .into_iter()
            .map(|item| {
                let id = ws.global.config_rowid(item["id"].as_str().unwrap())?;
                config_public(ws, ws.global.config_view(id)?)
            })
            .collect::<R<Vec<_>>>()?;
        (items, count)
    };
    let current = if kind == "projects" {
        ws.projects_revision()?
    } else {
        ws.registry_revision()?.to_string()
    };
    let shared_now: i64 = ws.global.lock().db.query_row(
        "SELECT coalesce(sum(value),0) FROM global.view_revisions WHERE name IN ('configs','config_uses')",[],|r|r.get(0))?;
    if current != base || shared_now != shared {
        return Err(conflict(
            "collection changed; restart paging without a cursor",
        ));
    }
    let count = candidates.len();
    let envelope = |items: &[Value]| {
        let more = items.len() < count;
        json!({"items":items,"total":total,"revision":revision,"has_more":more,
            "next_cursor":if more { items.last().and_then(|v|v["id"].as_str()).map(|id|format!("{revision}.{id}")) } else { None }})
    };
    let mut items = Vec::new();
    for item in candidates.into_iter().take(limit as usize) {
        items.push(item.clone());
        if envelope(&items).to_string().len() > max_bytes as usize {
            items.pop();
            if items.is_empty() {
                items.push(json!({"id":item["id"],"truncated":true}));
            }
            break;
        }
    }
    let value = envelope(&items);
    if value.to_string().len() > max_bytes as usize {
        return Err(bad("max_bytes too small for collection metadata"));
    }
    Ok(value)
}

fn overview(ws: &Workspace, q: &Query) -> R<Value> {
    overview_with(ws, q, || {})
}

fn overview_with(ws: &Workspace, q: &Query, mut after_project_read: impl FnMut()) -> R<Value> {
    allowed_query(q, "project since offset version max_bytes")?;
    for _ in 0..3 {
        let initial = ws.projects_revision()?;
        let project = match q.get("project") {
            Some(id) => Some(ws.project(&id)?),
            None => ws.first()?,
        };
        after_project_read();
        let id = project.as_ref().and_then(|p| p["id"].as_str());
        let engine = match id {
            Some(id) => ws.lookup(id)?,
            None => ws.global.clone(),
        };
        let counts = ws.overview_totals()?;
        let hold = json!(ws.startup_hold(id)?);
        let since = q.get("since");
        let mut value = {
            let directory = engine.directory();
            if directory.is_some() {
                // Keep the project picker and progress navigation usable even
                // on a cold reload. No project-local reads until publication.
                json!({"compacting":true, "compaction_background":ws.compaction_active(), "url":engine.url})
            } else {
                engine.overview_since(id.map(|_| 1), since.as_deref(), |revision| {
                    crate::paging::fingerprint((&initial, revision, &counts, &hold))
                })?
            }
        };
        if ws.projects_revision()? != initial {
            continue;
        }
        if value["unchanged"] == true {
            return Ok(value);
        }
        value = engine.public_value(value);
        value["project"] = json!(project);
        for key in [
            "pause_eligible",
            "resume_eligible",
            "restart_paused",
            "unread_total",
        ] {
            value[key] = counts[key].clone();
        }
        value["startup_hold"] = hold;
        value["revisions"]["projects"] = json!(initial);
        return record(&engine, value, q);
    }
    Err(conflict("overview changed while reading; retry"))
}

pub(super) fn route_workspace(
    ws: &Arc<Workspace>,
    method: &str,
    p: &[&str],
    q: &Query,
    b: &Value,
) -> R<Reply> {
    let mut body = b.clone();
    if b["via"].as_i64().is_some_and(|id| id > 0) {
        let origin = b["via_project"]
            .as_str()
            .or(match p {
                ["p", id, ..] => Some(*id),
                _ => None,
            })
            .ok_or_else(|| {
                bad("via requires via_project so agent IDs are not ambiguous across projects")
            })?;
        ws.lookup(origin)?
            .agent_project(b["via"].as_i64().unwrap())?;
        body["via_project"] = json!(origin);
    }
    let reply = route_inner(ws, method, p, q, &body)?;
    if method != "GET"
        && !matches!(p, ["p", ..])
        // Bounded in-memory reviews and job reports must be complete. Saving
        // these to permanent receipts would retain short-lived review tokens.
        && !matches!(p, ["storage", "compactions", ..])
        && let Reply::Json(value) = reply
    {
        return Ok(Reply::Json(compact_global(
            ws,
            value,
            matches!(p, ["projects", "inspect-archive"]),
        )));
    }
    Ok(reply)
}

fn compact_global(ws: &Workspace, value: Value, dedupe_inspection: bool) -> Value {
    let response = value.to_string();
    if response.len() <= 16000 {
        return value;
    }
    let mut compact = json!({"result_truncated":true,"counts":value.get("counts").filter(|v|v.is_object()).cloned().unwrap_or_else(||json!({}))});
    for (key, item) in value.as_object().into_iter().flatten() {
        if let Some(items) = item.as_array() {
            if compact["counts"].get(key).is_none() {
                compact["counts"][key] = json!(items.len());
            }
        } else if item.to_string().len() < 512 {
            compact[key] = item.clone();
        }
    }
    let stored: R<i64> = (|| {
        let st = ws.global.lock();
        let digest = dedupe_inspection.then(|| fingerprint(&response));
        if let Some(digest) = digest.as_deref() {
            let existing = st.db.query_row(
                "SELECT r.id FROM global.inspection_receipts i JOIN global.command_receipts r ON r.id=i.receipt WHERE i.fingerprint=?1 AND r.response=?2 LIMIT 1",
                params![digest, &response],
                |row| row.get(0),
            ).optional()?;
            if let Some(id) = existing {
                return Ok(id);
            }
        }
        let transaction = st.db.unchecked_transaction()?;
        transaction.execute(
            "INSERT INTO global.command_receipts(at,response) VALUES(?1,?2)",
            params![crate::app::now(), response],
        )?;
        let id = st.db.last_insert_rowid();
        if let Some(digest) = digest {
            transaction.execute(
                "INSERT INTO global.inspection_receipts(fingerprint,receipt) VALUES(?1,?2)",
                params![digest, id],
            )?;
        }
        transaction.commit()?;
        Ok(id)
    })();
    match stored {
        Ok(id) => {
            compact["receipt_event"] = json!(id);
            compact["receipt_path"] = json!(format!("/global-receipts/{id}"));
        }
        Err(error) => {
            compact["receipt_error"] = json!(format!(
                "Action completed but full receipt could not be saved: {}. Inspect state before retrying.",
                error.1.chars().take(300).collect::<String>()
            ))
        }
    }
    compact
}

fn route_inner(ws: &Arc<Workspace>, method: &str, p: &[&str], q: &Query, b: &Value) -> R<Reply> {
    use Reply::Json as J;
    if ws.is_stopping() {
        return Err(Fail(503, "the server is stopping".into()));
    }
    if method == "GET" && b.as_object().is_none_or(|v| !v.is_empty()) {
        return Err(bad("GET requests do not accept body fields"));
    }
    if method == "GET" && p.is_empty() {
        allowed_query(q, "project thread message")?;
        if let Some(project) = q.get("project") {
            crate::workspace::validate_uuid(&project)?;
        }
        for key in ["thread", "message"] {
            if let Some(value) = q.get(key) {
                id(&value)?;
            }
        }
        return Ok(Reply::Html(UI));
    }
    if let ["p", project, local @ ..] = p {
        let engine = ws.lookup(project)?;
        if local.is_empty()
            || matches!(
                local,
                ["configs", ..]
                    | ["storage", ..]
                    | ["dashboard", ..]
                    | ["global-settings"]
                    | ["projects", ..]
                    | ["pause-all"]
                    | ["resume-all"]
                    | ["resume-restart"]
                    | ["release-hold"]
            )
        {
            return Err(bad("this is a server-wide route; omit the project prefix"));
        }
        let (query, body) = local_input(method, local, q, b, project)?;
        // Avoid queuing routine refreshes behind a multi-gigabyte copy. Do
        // not keep the guard across long polls or global operations.
        drop(engine.available()?);
        if method == "POST" && local == ["locks", "access"] && body["global"] != true {
            return Err(bad(
                "editing project access requires a global lock (global: true)",
            ));
        }
        if method == "POST" && body["global"] == true {
            if local == ["locks"] {
                archive_body(
                    &Query(&query),
                    &body,
                    &["project", "global", "name", "about", "projects", "max_ttl"],
                )?;
                let projects = body
                    .get("projects")
                    .map(lock_projects)
                    .transpose()?
                    .flatten();
                let max = body
                    .get("max_ttl")
                    .map(|v| {
                        v.as_u64()
                            .and_then(|n| u32::try_from(n).ok())
                            .filter(|n| *n > 0)
                            .ok_or_else(|| bad("max_ttl must be a positive 32-bit integer"))
                    })
                    .transpose()?
                    .unwrap_or(900);
                ws.new_shared_lock(
                    project,
                    &text(&body, "name")?,
                    &text(&body, "about")?,
                    projects,
                    max,
                )?;
                return Ok(J(json!({"created":true})));
            }
            if local == ["locks", "access"] {
                archive_body(
                    &Query(&query),
                    &body,
                    &["project", "global", "name", "projects", "expected_projects"],
                )?;
                let projects = lock_projects(&body["projects"])?;
                let expected = body
                    .get("expected_projects")
                    .map(lock_projects)
                    .transpose()?;
                let changed = ws.set_shared_lock_projects(
                    project,
                    &text(&body, "name")?,
                    projects.clone(),
                    expected,
                )?;
                return Ok(J(
                    json!({"changed":changed,"projects":projects.map_or_else(|| json!("all"), |ids| json!(ids))}),
                ));
            }
            if let ["locks", action @ ("enable" | "disable")] = local {
                archive_body(&Query(&query), &body, &["project", "global", "name"])?;
                let enabled = *action == "enable";
                let changed =
                    ws.set_shared_lock_enabled(project, &text(&body, "name")?, enabled, "user")?;
                return Ok(J(json!({"disabled":!enabled,"changed":changed})));
            }
            if local == ["locks", "free"] {
                archive_body(&Query(&query), &body, &["project", "global", "name"])?;
                let name = text(&body, "name")?;
                let (holder, generation) = engine.shared_holder(&name)?;
                ws.lookup(&holder)?.free_shared(&name, generation, "user")?;
                return Ok(J(json!({"released":true})));
            }
        }
        let reply = route(&engine, method, local, &Query(&query), &body)?;
        return Ok(match reply {
            J(value) => J(engine.public_value(value)),
            Reply::Delivered(value, confirm) => {
                Reply::Delivered(engine.public_value(value), confirm)
            }
            other => other,
        });
    }
    if let Some(reply) = metrics_api::route_project_metrics(ws, method, p, q, b) {
        return reply;
    }
    if let Some(reply) = metrics_api::route_metrics(&ws.global, method, p, q, b) {
        return reply;
    }
    if matches!(p, ["storage", "manage" | "compactions", ..])
        && b["via"].as_i64().is_some_and(|id| id > 0)
    {
        return Err(Fail(403, "only the user can manage storage".into()));
    }
    match (method, p) {
        ("GET", ["issues"] | ["issues", "summary"]) => {
            let summary = p.len() == 2;
            allowed_query(
                q,
                if summary {
                    "project agent_id"
                } else {
                    "project agent_id state before after through since revision max_bytes limit"
                },
            )?;
            let project = q.get("project");
            let filter = crate::issues::Filter {
                project: project.as_deref(),
                agent: q.int("agent_id")?,
            };
            let store = &ws.global.issues;
            if summary {
                return Ok(J(store.counts(filter)?));
            }
            Ok(J(store.list(
                filter,
                q.get("state").as_deref().unwrap_or("open"),
                page(q)?,
            )?))
        }
        ("GET", ["issues", key]) => {
            allowed_query(q, "project offset max_bytes version")?;
            let value = ws.global.issues.read(id(key)?)?;
            check_issue_project(&value, q.get("project").as_deref())?;
            Ok(J(record(&ws.global, value, q)?))
        }
        ("POST", ["issues", key, action @ ("acknowledge" | "reopen")]) => {
            archive_body(q, b, &["version", "project"])?;
            let key = id(key)?;
            let version = int(b, "version")?;
            if b.get("project").is_some() {
                let project = text(b, "project")?;
                check_issue_project(&ws.global.issues.read(key)?, Some(&project))?;
            }
            Ok(J(ws.global.issues.acknowledge(
                key,
                version,
                *action == "acknowledge",
            )?))
        }
        ("GET", ["storage"]) => {
            allowed_query(q, "project")?;
            Ok(J(ws.storage_usage(q.get("project").as_deref())?))
        }
        ("GET", ["storage", "retention"]) => {
            allowed_query(q, "project")?;
            Ok(J(ws.storage_retention(q.get("project").as_deref())?))
        }
        ("GET", ["storage", "details"]) => {
            allowed_query(
                q,
                "project view category older_than_days limit offset version",
            )?;
            let filter = crate::storage::details::Filter {
                view: q.get("view").unwrap_or_else(|| "projects".into()),
                project: q.get("project"),
                category: q.get("category"),
                older_than_days: q.int("older_than_days")?,
            };
            Ok(J(ws.storage_details(
                filter,
                q.int("limit")?.unwrap_or(25),
                q.int("offset")?,
                q.get("version"),
            )?))
        }
        ("GET", ["storage", "compactions"] | ["storage", "compactions", _]) => {
            allowed_query(q, "")?;
            Ok(J(ws.compaction_status(p.get(2).copied(), false)?))
        }
        ("POST", ["storage", "compactions", job, "cancel"]) => {
            archive_body(q, b, &[])?;
            Ok(J(ws.compaction_status(Some(job), true)?))
        }
        ("POST", ["storage", "compactions"]) => {
            archive_body(q, b, &["projects", "confirm", "preview_token"])?;
            let projects = b["projects"]
                .as_array()
                .filter(|rows| (1..=200).contains(&rows.len()))
                .ok_or_else(|| bad("projects must be an array of 1–200 project IDs"))?
                .iter()
                .map(|key| {
                    key.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| bad("expected project IDs"))
                })
                .collect::<R<Vec<_>>>()?;
            let action = crate::storage::details::Action::Compactions { projects };
            Ok(J(ws.manage_storage(
                action,
                cleanup_ticket(b)?,
                &user(b),
            )?))
        }
        ("POST", ["storage", "manage"]) => {
            use crate::storage::details::Action;
            let action = match text(b, "action")?.as_str() {
                "logs" => {
                    archive_body(
                        q,
                        b,
                        &["action", "project", "agent", "confirm", "preview_token"],
                    )?;
                    Action::Logs {
                        project: text(b, "project")?,
                        agent: int(b, "agent")?,
                    }
                }
                "trash" => {
                    archive_body(
                        q,
                        b,
                        &[
                            "action",
                            "project",
                            "category",
                            "batch",
                            "confirm",
                            "preview_token",
                        ],
                    )?;
                    Action::Trash {
                        project: b.get("project").map(|_| text(b, "project")).transpose()?,
                        category: text(b, "category")?,
                        batch: text(b, "batch")?,
                    }
                }
                "compact" => {
                    archive_body(q, b, &["action", "project", "confirm", "preview_token"])?;
                    Action::Compact {
                        project: text(b, "project")?,
                    }
                }
                _ => return Err(bad("action must be logs, trash or compact")),
            };
            Ok(J(ws.manage_storage(
                action,
                cleanup_ticket(b)?,
                &user(b),
            )?))
        }
        ("POST", ["projects", project, "cleanup"]) => {
            archive_body(
                q,
                b,
                &["category", "confirm", "permanent", "via", "via_project"],
            )?;
            Ok(J(ws.clean_logs(
                project,
                &text(b, "category")?,
                archive_bool(b, "confirm", false)?,
                archive_bool(b, "permanent", false)?,
                &user(b),
            )?))
        }
        ("POST", ["projects", project, "export"]) => {
            archive_body(
                q,
                b,
                &["destination", "logs", "native", "via", "via_project"],
            )?;
            Ok(J(ws.export_project(
                project,
                &text(b, "destination")?,
                archive_bool(b, "logs", false)?,
                archive_bool(b, "native", false)?,
                &user(b),
            )?))
        }
        ("POST", ["projects", "inspect-archive"]) => {
            archive_body(q, b, &["source", "via", "via_project"])?;
            Ok(J(ws.inspect_archive(&text(b, "source")?)?))
        }
        ("POST", ["projects", "import"]) => {
            archive_body(
                q,
                b,
                &[
                    "source",
                    "path",
                    "accept_default_change",
                    "version",
                    "via",
                    "via_project",
                ],
            )?;
            Ok(J(ws.import_project(
                &text(b, "source")?,
                &text(b, "path")?,
                archive_bool(b, "accept_default_change", false)?,
                &user(b),
                &text(b, "version")?,
            )?))
        }
        ("GET", ["global-receipts", receipt]) => {
            allowed_query(q, "offset version max_bytes")?;
            let st = ws.global.lock();
            let saved: Option<String> = st
                .db
                .query_row(
                    "SELECT response FROM global.command_receipts WHERE id=?1",
                    [id(receipt)?],
                    |r| r.get(0),
                )
                .optional()?;
            drop(st);
            let value = serde_json::from_str(&saved.ok_or_else(|| not_found("no global receipt"))?)
                .map_err(|e| Fail(500, e.to_string()))?;
            Ok(J(record(&ws.global, value, q)?))
        }
        ("GET", ["dashboard", "usage"]) => {
            allowed_query(q, "since offset version max_bytes")?;
            Ok(J(record(
                &ws.global,
                ws.global.dashboard_usage(q.get("since").as_deref())?,
                q,
            )?))
        }
        ("GET", ["dashboard", "global-locks"]) => {
            allowed_query(q, "before after through revision since limit max_bytes")?;
            Ok(J(ws.global.shared_locks_page(page(q)?)?))
        }
        ("GET", ["dashboard", "global-locks", lock]) => {
            allowed_query(q, "offset version max_bytes")?;
            Ok(J(record(
                &ws.global,
                ws.global
                    .shared_lock_view(crate::app::LockLookup::Id(id(lock)?))?,
                q,
            )?))
        }
        ("GET", ["dashboard"]) => {
            allowed_query(q, "search sort direction cursor since limit max_bytes")?;
            Ok(J(ws.dashboard(
                &q.get("search").unwrap_or_default(),
                q.get("sort").as_deref().unwrap_or("name"),
                q.get("direction").as_deref(),
                q.get("cursor").as_deref(),
                q.get("since").as_deref(),
                (
                    q.int("limit")?.unwrap_or(50),
                    q.int("max_bytes")?.unwrap_or(16000),
                ),
            )?))
        }
        ("GET", ["overview"]) => Ok(J(overview(ws, q)?)),
        ("GET", ["projects"]) if q.get("path").is_some() => {
            validate_request(method, p, q, b)?;
            Ok(J(record(
                &ws.global,
                ws.at_path(&q.get("path").unwrap())?,
                q,
            )?))
        }
        ("GET", [kind @ ("projects" | "configs")]) => Ok(J(list_page(ws, kind, q)?)),
        ("POST", ["projects"]) => {
            validate_request(method, p, q, b)?;
            Ok(J(ws.add(&text(b, "path")?, &user(b))?))
        }
        ("GET", ["projects", project]) => {
            validate_request(method, &["projects", "1"], q, b)?;
            Ok(J(record(&ws.global, ws.project(project)?, q)?))
        }
        ("POST", ["projects", project, "remove"]) => {
            validate_request(method, &["projects", "1", "remove"], q, b)?;
            Ok(J(ws.remove(project, &user(b))?))
        }
        ("PUT", ["projects", project, "config"]) => {
            let engine = ws.lookup(project)?;
            let mut body = b.clone();
            if let Some(key) = b.get("config").filter(|v| !v.is_null()) {
                body["config"] = json!(
                    ws.global.config_rowid(
                        key.as_str()
                            .ok_or_else(|| bad("config must be a saved configuration ID"))?
                    )?
                );
            }
            route(&engine, method, &["projects", "1", "config"], q, &body)
        }
        ("GET", ["configs", key]) => {
            validate_request(method, &["configs", "1"], q, b)?;
            let id = ws.global.config_rowid(key)?;
            Ok(J(record(
                &ws.global,
                config_public(ws, ws.global.config_view(id)?)?,
                q,
            )?))
        }
        ("POST", ["configs"]) => {
            validate_request(method, p, q, b)?;
            let id = ws
                .global
                .add_config(&text(b, "name")?, settings(b, "settings")?, &user(b))?;
            Ok(J(json!({"id":ws.global.config_key(id)?})))
        }
        ("PUT", ["configs", key]) => {
            validate_request(method, &["configs", "1"], q, b)?;
            ws.global.patch_config(
                ws.global.config_rowid(key)?,
                opt_text(b, "name").as_deref(),
                b.get("settings")
                    .map(|_| settings(b, "settings"))
                    .transpose()?,
                &user(b),
            )?;
            Ok(J(json!({"saved":true})))
        }
        ("POST", ["configs", key, "remove"]) => {
            validate_request(method, &["configs", "1", "remove"], q, b)?;
            ws.global
                .remove_config(ws.global.config_rowid(key)?, &user(b))?;
            Ok(J(json!({"removed":true})))
        }
        ("POST", [action @ ("pause-all" | "resume-all" | "resume-restart" | "release-hold")]) => {
            let project = b
                .get("project")
                .map(|p| {
                    p.as_str()
                        .ok_or_else(|| bad("project must be a project UUID"))
                })
                .transpose()?;
            let mut body = b.clone();
            if project.is_some() {
                body["project"] = json!(1);
            }
            validate_request(method, p, q, &body)?;
            let result = match *action {
                "pause-all" => ws.pause_all(project, &user(b)),
                "resume-all" => ws.resume_all(project, &user(b)),
                "release-hold" => Ok(json!(ws.release_hold(project, &user(b))?)),
                _ => ws.resume_restart(project, &user(b)),
            }?;
            Ok(J(result))
        }
        (
            _,
            []
            | ["assets", ..]
            | ["help"]
            | ["guide"]
            | ["models"]
            | ["catalog"]
            | ["agent-query"]
            | ["global-settings"]
            | ["folders"]
            | ["usage", "check"],
        ) => route(&ws.global, method, p, q, b),
        ("GET", ["settings"] | ["limits"]) if q.get("project").is_none() => {
            route(&ws.global, method, p, q, b)
        }
        _ => Err(bad(
            "project-owned commands require /p/<project UUID>/ in the URL",
        )),
    }
}

fn check_issue_project(issue: &Value, project: Option<&str>) -> R<()> {
    if let Some(id) = project {
        crate::workspace::validate_uuid(id)?;
        if issue["project"] != id {
            return Err(not_found("issue does not belong to this project"));
        }
    }
    Ok(())
}

fn cleanup_ticket(b: &Value) -> R<Option<String>> {
    match (archive_bool(b, "confirm", false)?, b.get("preview_token")) {
        (false, None) => Ok(None),
        (true, Some(Value::String(token))) if !token.trim().is_empty() => Ok(Some(token.clone())),
        _ => Err(bad(
            "confirm=true and a nonempty preview_token must be supplied together",
        )),
    }
}

fn archive_body(q: &Query, b: &Value, allowed: &[&str]) -> R<()> {
    allowed_query(q, "")?;
    let object = b
        .as_object()
        .ok_or_else(|| bad("request body must be an object"))?;
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(bad(format!("unknown body field {key:?}")));
        }
    }
    for key in ["destination", "source", "path"] {
        if let Some(value) = b.get(key)
            && value.as_str().is_none_or(|s| s.trim().is_empty())
        {
            return Err(bad(format!("{key} must be a nonempty string")));
        }
    }
    if let Some(via) = b.get("via")
        && via.as_i64().is_none_or(|n| n < 0)
    {
        return Err(bad("via must be a nonnegative agent ID"));
    }
    if let Some(project) = b.get("via_project")
        && project
            .as_str()
            .is_none_or(|id| crate::workspace::validate_uuid(id).is_err())
    {
        return Err(bad("via_project must be a project UUID"));
    }
    Ok(())
}

fn archive_bool(b: &Value, key: &str, default: bool) -> R<bool> {
    b.get(key)
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| bad(format!("{key} must be boolean")))
        })
        .unwrap_or(Ok(default))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Fixture {
        root: PathBuf,
        ws: Arc<Workspace>,
        ids: Vec<String>,
    }
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "acom-workspace-api-test-{}",
                crate::harness::new_uuid()
            ));
            std::fs::create_dir(&root).unwrap();
            let ws = Workspace::open(root.join("data"), "http://localhost:1".into()).unwrap();
            let mut ids = Vec::new();
            for name in ["one", "two"] {
                let path = root.join(name);
                std::fs::create_dir(&path).unwrap();
                let project = ws.add(path.to_str().unwrap(), "user").unwrap();
                let id = project["id"].as_str().unwrap().to_owned();
                ws.lookup(&id).unwrap().lock().db.execute_batch("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(1,1,'Worker','Synthetic task','codex','gpt-6-sol','medium','closed',0,0); INSERT INTO threads VALUES(1,1,'Notes',0,0); INSERT INTO members(thread_id,agent_id) VALUES(1,0); INSERT INTO messages VALUES(1,1,1,'Synthetic message',0);").unwrap();
                ids.push(id);
            }
            Self { root, ws, ids }
        }
        fn request(&self, method: &str, path: &str, query: &str, body: Value) -> R<Value> {
            let parts = path
                .trim_matches('/')
                .split('/')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            match route_workspace(&self.ws, method, &parts, &Query(query), &body)? {
                Reply::Json(value) => Ok(value),
                Reply::Delivered(value, confirm) => {
                    confirm(true)?;
                    Ok(value)
                }
                _ => Err(bad("expected JSON")),
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn compaction_does_not_block_other_projects_or_the_directory() {
        let f = Fixture::new();
        let id = &f.ids[0];
        let other = format!("project={}", f.ids[1]);
        let before = f
            .request("GET", "/dashboard", "sort=launched", json!({}))
            .unwrap();
        let projects = f.request("GET", "/projects", "", json!({})).unwrap();
        let revision = f.ws.projects_revision().unwrap();
        let engine = f.ws.lookup(id).unwrap();
        let (ready, wait) = std::sync::mpsc::channel();
        let (release, proceed) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            engine.compact_exclusive(None, |_| {
                ready.send(()).unwrap();
                proceed
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .expect("a directory read blocked on project state");
                Ok(())
            })
        });
        wait.recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        assert_eq!(f.ws.projects_revision().unwrap(), revision);
        assert_eq!(
            f.request("GET", "/dashboard", "sort=launched", json!({}))
                .unwrap(),
            before
        );
        assert_eq!(
            f.request("GET", "/projects", "", json!({})).unwrap(),
            projects
        );
        assert_eq!(
            f.request("GET", "/overview", &other, json!({})).unwrap()["project"]["id"],
            f.ids[1]
        );
        let busy = f
            .request("GET", "/overview", &format!("project={id}"), json!({}))
            .unwrap();
        assert_eq!(busy["project"]["id"], *id);
        assert_eq!(busy["compacting"], true);
        assert_eq!(busy["compaction_background"], false);
        assert_eq!(busy["revisions"]["projects"], revision);
        f.ws.tick().unwrap();
        assert_eq!(
            f.request("GET", &format!("/p/{id}/agents"), "", json!({}))
                .unwrap_err()
                .0,
            409
        );
        let error = f.ws.remove(id, "user").unwrap_err();
        assert!(error.1.contains("compacted"), "{error:?}");
        release.send(()).unwrap();
        worker.join().unwrap().unwrap();
        f.request("GET", &format!("/p/{id}/agents"), "", json!({}))
            .unwrap();
    }

    #[test]
    #[ignore = "local synthetic warm overview polling benchmark"]
    fn benchmark_warm_overview() {
        let fixture = Fixture::new();
        for id in &fixture.ids {
            let engine = fixture.ws.lookup(id).unwrap();
            engine.lock().db.execute_batch(
                "WITH RECURSIVE n(i) AS (VALUES(2) UNION ALL SELECT i+1 FROM n WHERE i<500)
                INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
                SELECT i,1,'Worker '||i,'Synthetic task','codex','gpt-6-sol','medium','closed',0,0 FROM n;
                WITH RECURSIVE n(i) AS (VALUES(2) UNION ALL SELECT i+1 FROM n WHERE i<1000)
                INSERT INTO messages SELECT i,1,1,'Message',i FROM n;"
            ).unwrap();
        }
        let project = format!("project={}", fixture.ids[0]);
        let first = overview(&fixture.ws, &Query(&project)).unwrap();
        let query = format!("{project}&since={}", first["revision"].as_str().unwrap());
        let start = std::time::Instant::now();
        for _ in 0..100 {
            let value = overview(&fixture.ws, &Query(&query)).unwrap();
            assert_eq!(value["unchanged"], true);
        }
        eprintln!(
            "100 unchanged workspace polls (2 projects, 1000 agents, 2000 messages): {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn overview_does_not_publish_a_mixed_project_summary_and_revision() {
        let f = Fixture::new();
        let engine = f.ws.lookup(&f.ids[0]).unwrap();
        let selected = format!("project={}", f.ids[0]);
        let query = Query(&selected);
        let mut changed = false;
        let result = overview_with(&f.ws, &query, &mut || {
            if !changed {
                engine
                    .lock()
                    .db
                    .execute("INSERT INTO user_reads VALUES(1,1)", [])
                    .unwrap();
                changed = true;
            }
        })
        .unwrap();
        assert_eq!(result["project"]["unread"], json!(0));
        assert_eq!(result["unread_total"], json!(1));
        let poll = f
            .request(
                "GET",
                "/overview",
                &format!(
                    "project={}&since={}",
                    f.ids[0],
                    result["revision"].as_str().unwrap()
                ),
                json!({}),
            )
            .unwrap();
        assert_eq!(poll["unchanged"], true);
    }

    #[test]
    fn sorted_pages_reject_since_with_revision_even_when_current() {
        let f = Fixture::new();
        for kind in ["projects", "configs"] {
            let fresh = f
                .request("GET", &format!("/{kind}"), "", json!({}))
                .unwrap();
            let revision = fresh["revision"].as_str().unwrap();
            let query = format!("since={revision}&revision=stale");
            assert_eq!(
                f.request("GET", &format!("/{kind}"), &query, json!({}))
                    .unwrap_err()
                    .0,
                400
            );
        }
    }

    #[test]
    fn overview_counts_project_locks_and_unread_membership_messages() {
        let f = Fixture::new();
        let engine = f.ws.lookup(&f.ids[0]).unwrap();
        let update = |sql: &str| engine.lock().db.execute_batch(sql).unwrap();
        let counts = |project: &str| {
            let overview = f
                .request("GET", "/overview", &format!("project={project}"), json!({}))
                .unwrap();
            (
                overview["resource_counts"].clone(),
                overview["project"]["unread"].clone(),
            )
        };
        update(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<17)
                INSERT INTO locks(project,name,about,created_at) SELECT 1,'lock-'||i,'',0 FROM n;
                INSERT INTO lock_controls VALUES(1,'lock-1',1,1);
                INSERT INTO messages VALUES(2,1,0,'Own reply',0);
                DELETE FROM members WHERE thread_id=1 AND agent_id=0;
                INSERT INTO messages VALUES(3,1,1,'During absence',0);
                INSERT INTO members(thread_id,agent_id) VALUES(1,0);
                INSERT INTO messages VALUES(4,1,1,'New arrival',0);
                INSERT INTO user_reads VALUES(1,1);",
        );
        assert_eq!(
            counts(&f.ids[0]),
            (json!({"locks":{"held":0,"total":17}}), json!(1))
        );
        assert_eq!(
            counts(&f.ids[1]),
            (json!({"locks":{"held":0,"total":0}}), json!(1))
        );
        update(
            "UPDATE locks SET holder=1 WHERE name='lock-1'; UPDATE user_reads SET message_id=4;",
        );
        assert_eq!(
            counts(&f.ids[0]),
            (json!({"locks":{"held":1,"total":17}}), json!(0))
        );
        update("INSERT INTO messages VALUES(5,1,1,'Another arrival',0);");
        assert_eq!(counts(&f.ids[0]).1, 1);
        update("DELETE FROM members WHERE thread_id=1 AND agent_id=0;");
        assert_eq!(counts(&f.ids[0]).1, 0);
    }

    #[test]
    fn installation_resources_include_restricted_locks_and_shared_account_readings() {
        let f = Fixture::new();
        let get = |path: &str, query: &str| f.request("GET", path, query, json!({}));
        let first = f.ws.lookup(&f.ids[0]).unwrap();
        first
            .new_shared_lock("Device", "Tests", Some(vec![f.ids[0].clone()]), 90)
            .unwrap();
        first
            .new_shared_lock("Spare", "Reserved", Some(vec![]), 30)
            .unwrap();
        let path = "/dashboard/global-locks";
        let locks = get(path, "limit=1").unwrap();
        assert_eq!(locks["total"], 2);
        assert_eq!(locks["items"][0]["name"], "Spare");
        assert_eq!(
            get(
                path,
                &format!(
                    "before={}&through={}&revision={}",
                    locks["next_before"],
                    locks["through"],
                    locks["revision"].as_str().unwrap()
                )
            )
            .unwrap()["items"][0]["name"],
            "Device"
        );
        assert_eq!(
            get(&format!("/p/{}/global-locks", f.ids[1]), "").unwrap()["total"],
            0
        );
        assert_eq!(
            get(&format!("/p/{}/global-locks/1", f.ids[1]), "")
                .unwrap_err()
                .0,
            404
        );
        assert_eq!(get("/dashboard/global-locks/999", "").unwrap_err().0, 404);
        assert_eq!(
            get("/dashboard/global-locks/1", "").unwrap()["projects"],
            json!([f.ids[0]])
        );
        for path in ["/dashboard/usage", "/dashboard/global-locks"] {
            assert!(get(path, "project=1").is_err());
            assert!(get(&format!("/p/{}{path}", f.ids[0]), "").is_err());
        }
        let usage = "/dashboard/usage";
        let empty = get(usage, "").unwrap();
        let since = format!("since={}", empty["revision"].as_str().unwrap());
        assert_eq!(get(usage, &since).unwrap()["unchanged"], true);
        first
            .lock()
            .db
            .execute(
                "INSERT INTO global.usage VALUES('claude','five_hour',42,NULL,1)",
                [],
            )
            .unwrap();
        let shared = get(usage, &since).unwrap();
        assert_eq!(shared["usage"][0]["used_pct"], 42.0);
        assert_eq!(
            get(&format!("/p/{}/limits", f.ids[1]), "").unwrap()["usage"],
            shared["usage"]
        );
    }

    #[test]
    fn dashboard_pages_aggregate_all_engines_and_poll_current_counts() {
        let f = Fixture::new();
        let get = |query: &str| f.request("GET", "/dashboard", query, json!({})).unwrap();
        let poll = |query: &str, page: &Value| {
            get(&format!(
                "{query}&since={}",
                page["revision"].as_str().unwrap()
            ))
        };
        let first = get("limit=1");
        assert_eq!(first["total_projects"], 2);
        assert_eq!(first["total_agents"], 2);
        assert_eq!(first["items"][0]["id"], f.ids[0]);
        assert_eq!(first["items"][0]["unread"], 1);
        let unread = first["total_unread"].as_i64().unwrap();
        assert_eq!(unread, f.ws.overview_totals().unwrap()["unread_total"]);
        assert_eq!(first["items"][0]["starts_held"], false);
        assert_eq!(poll("limit=1", &first)["unchanged"], true);
        let next_query = format!("limit=1&cursor={}", first["next_cursor"].as_str().unwrap());
        let second = get(&next_query);
        assert_eq!(second["items"][0]["id"], f.ids[1]);
        assert_eq!(second["has_more"], false);
        assert_eq!(poll(&next_query, &second)["unchanged"], true);

        let one = f.ws.lookup(&f.ids[0]).unwrap();
        one.lock()
            .db
            .execute_batch(
                "UPDATE agents SET state='idle';
            INSERT INTO user_reads(thread_id,message_id) VALUES(1,1);",
            )
            .unwrap();
        let updated = poll("limit=1", &first);
        assert_eq!(updated["pause_eligible"], 1);
        assert_eq!(updated["items"][0]["idle"], 1);
        assert_eq!(updated["total_idle"], 1);
        assert_eq!(get("search=TWO")["total_unread"], unread - 1);
        assert_eq!(updated["items"][0]["unread"], 0);
        one.lock()
            .db
            .execute("UPDATE agents SET state='working'", [])
            .unwrap();
        let working = poll("limit=1", &updated);
        assert_eq!(working["items"][0]["working"], 1);
        assert_eq!(working["items"][0]["idle"], 0);

        let two = f.ws.lookup(&f.ids[1]).unwrap();
        two.lock()
            .db
            .execute(
                "UPDATE agents SET state='paused',pause_reason='restart'",
                [],
            )
            .unwrap();
        let next = poll(&next_query, &second);
        assert_eq!(next["items"][0]["paused"], 1);
        assert_eq!(next["resume_eligible"], 1);
        assert_eq!(next["restart_paused"], 1);

        f.ws.global
            .lock()
            .db
            .execute("INSERT INTO workspace_start_hold VALUES(1)", [])
            .unwrap();
        for (_, engine) in f.ws.engines() {
            engine.lock().starts_held = true;
        }
        let held = poll(&next_query, &next);
        assert_eq!(
            held["startup_hold"],
            json!({"active":true,"project_held":false})
        );
        assert_eq!(held["items"][0]["starts_held"], true);
        assert_eq!(held["resume_eligible"], 0);
        assert_eq!(held["restart_paused"], 0);
        f.ws.release_hold(Some(&f.ids[1]), "user").unwrap();
        let released = poll(&next_query, &held);
        assert_eq!(released["items"][0]["starts_held"], false);
        assert_eq!(released["resume_eligible"], 1);

        let filtered = get("search=TWO");
        assert_eq!(filtered["total"], 1);
        assert_eq!(filtered["total_agents"], 2);
        assert_eq!(filtered["total_paused"], 1);
        assert_eq!(filtered["total_working"], 1);
        assert_eq!(filtered["items"][0]["id"], f.ids[1]);
        one.lock()
            .db
            .execute("UPDATE agents SET state='crashed'", [])
            .unwrap();
        assert_eq!(get("search=TWO")["total_crashed"], 1);
        assert_eq!(get("search=%25")["total"], 0);
        assert_eq!(get("search=workspace-api-test")["total"], 2);
        let path = f.root.join("ANew");
        std::fs::create_dir(&path).unwrap();
        let added = f.ws.add(path.to_str().unwrap(), "user").unwrap();
        assert_eq!(get("limit=1")["items"][0]["id"], added["id"]);
        assert_eq!(
            f.request("GET", "/dashboard", &next_query, json!({}))
                .unwrap_err()
                .0,
            409
        );
    }

    #[test]
    fn dashboard_orders_all_matches_and_binds_cursors_to_the_order() {
        let f = Fixture::new();
        let get = |query: &str| f.request("GET", "/dashboard", query, json!({}));
        let [one, two] = f.ids.as_slice() else {
            unreachable!()
        };
        let second = f.ws.lookup(two).unwrap();
        f.ws.lookup(one)
            .unwrap()
            .lock()
            .db
            .execute_batch(
                "UPDATE agents SET launched_at=20; UPDATE messages SET at=30;
             INSERT INTO activity(project,at,actor,what) VALUES(1,40,'user','Earlier');",
            )
            .unwrap();
        f.ws.global
            .lock()
            .db
            .execute(
                "UPDATE workspace_projects SET created_at=CASE id WHEN ?1 THEN 100 ELSE 50 END,
             imported_at=CASE id WHEN ?1 THEN NULL ELSE 200 END",
                [one],
            )
            .unwrap();
        second.lock().db.execute_batch(
            "UPDATE agents SET state='idle',launched_at=120;
             UPDATE agents SET state='paused';
             UPDATE agents SET state='working';
             UPDATE agents SET state='closed';
             UPDATE agents SET state='idle';
             INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
                VALUES(2,1,'Extra','','codex','gpt-6-sol','medium','working',0,90);
             INSERT INTO messages VALUES(2,1,1,'Second',150);
             INSERT INTO activity(project,at,actor,what) VALUES(1,4000000000,'user','Recent');",
        ).unwrap();
        for (sort, value) in [
            ("created", 100),
            ("added", 200),
            ("last_message", 150),
            ("last_activity", 4000000000_i64),
            ("launched", 120),
            ("agents", 2),
            ("idle", 1),
            ("working", 1),
            ("unread", 2),
        ] {
            let query = format!("search=WORKSPACE-api-test&sort={sort}&limit=1");
            let first = get(&query).unwrap();
            let (higher, lower) = if sort == "created" {
                (one, two)
            } else {
                (two, one)
            };
            assert_eq!(first["items"][0]["id"], *higher, "{sort}");
            assert_eq!(first["items"][0][sort], value, "{sort}");
            assert_eq!(first["total"], 2);
            assert_eq!(first["total_agents"], 3);
            assert_eq!(first["total_unread"], 3);
            let next = format!("{query}&cursor={}", first["next_cursor"].as_str().unwrap());
            assert_eq!(get(&next).unwrap()["items"][0]["id"], *lower);
            assert_eq!(
                get(&format!("{query}&direction=asc")).unwrap()["items"][0]["id"],
                *lower
            );
            assert_eq!(get(&format!("{next}&direction=asc")).unwrap_err().0, 409);
        }
        for sort in [
            "last_paused",
            "last_resumed",
            "last_closed",
            "last_reopened",
        ] {
            for direction in ["asc", "desc"] {
                let query = format!("sort={sort}&direction={direction}");
                let page = get(&query).unwrap();
                assert_eq!(page["items"][0]["id"], *two, "{sort}");
                assert!(page["items"][0][sort].is_number());
                assert_eq!(page["items"][1].get(sort), Some(&Value::Null));
                let poll = format!("{query}&since={}", page["revision"].as_str().unwrap());
                assert_eq!(get(&poll).unwrap()["unchanged"], true);
            }
        }
        for query in ["sort=crashed&direction=desc", "sort=paused&direction=asc"] {
            assert_eq!(get(query).unwrap()["items"][0]["id"], *one.min(two));
        }
        assert_eq!(get("direction=desc").unwrap()["items"][0]["id"], *two);
        let page = get("sort=unread&limit=1").unwrap();
        let cursor = page["next_cursor"].as_str().unwrap();
        assert_eq!(
            get(&format!("sort=agents&cursor={cursor}")).unwrap_err().0,
            409
        );
        second
            .lock()
            .db
            .execute("INSERT INTO user_reads VALUES(1,2)", [])
            .unwrap();
        assert_eq!(
            get(&format!("sort=unread&cursor={cursor}")).unwrap_err().0,
            409
        );
        let poll = format!(
            "sort=unread&limit=1&since={}",
            page["revision"].as_str().unwrap()
        );
        assert_eq!(get(&poll).unwrap()["items"][0]["id"], *one);
    }

    #[test]
    fn dashboard_reads_history_only_for_matching_lifecycle_sorts() {
        let f = Fixture::new();
        let one = f.ws.lookup(&f.ids[0]).unwrap();
        let two = f.ws.lookup(&f.ids[1]).unwrap();
        for engine in [&one, &two] {
            engine
                .lock()
                .db
                .execute_batch(
                    "INSERT INTO events(project,agent,at,actor,kind,details)
                 VALUES(1,1,100,'acom','agent.state','{\"from\":\"crashed\",\"to\":\"working\"}')",
                )
                .unwrap();
        }
        let get = |q: &str| f.request("GET", "/dashboard", q, json!({})).unwrap();
        for query in [
            "",
            "sort=agents",
            "sort=last_message",
            "sort=launched",
            "sort=disk",
        ] {
            get(query);
        }
        assert_eq!(one.lifecycle_steps(), 0);
        assert_eq!(two.lifecycle_steps(), 0);
        let page = get("sort=last_resumed&search=one");
        assert_eq!(page["items"][0]["last_resumed"], 100);
        assert!(one.lifecycle_steps() > 0);
        assert_eq!(two.lifecycle_steps(), 0);
        let poll = format!(
            "sort=last_resumed&search=one&since={}",
            page["revision"].as_str().unwrap()
        );
        assert_eq!(get(&poll)["unchanged"], true);
        get("sort=last_closed&search=one");
        assert_eq!(one.lifecycle_steps(), 0);
    }

    #[test]
    fn dashboard_warm_polls_seek_latest_activity_and_message_without_scans() {
        use rusqlite::StatementStatus;
        let f = Fixture::new();
        let engine = f.ws.lookup(&f.ids[0]).unwrap();
        engine.lock().db.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 2 UNION ALL SELECT i+1 FROM n WHERE i<2000)
             INSERT INTO messages SELECT i,1,1,'Example',i FROM n;
             INSERT INTO activity(project,at,actor,what) SELECT 1,at+1,'user','Example' FROM messages ORDER BY id;",
        ).unwrap();
        let get = |query: &str| f.request("GET", "/dashboard", query, json!({})).unwrap();
        for (sort, date) in [("last_message", 2000), ("last_activity", 2001)] {
            let query = format!("sort={sort}&search=one");
            let page = get(&query);
            assert_eq!(page["items"][0][sort], date);
            let poll = format!("{query}&since={}", page["revision"].as_str().unwrap());
            for _ in 0..5 {
                assert_eq!(get(&poll)["unchanged"], true);
            }
        }
        let st = engine.lock();
        let stats = st.db.prepare_cached(App::DASHBOARD_REVISIONS).unwrap();
        assert!(stats.get_status(StatementStatus::Run) >= 10);
        assert_eq!(stats.get_status(StatementStatus::FullscanStep), 0);
    }

    #[test]
    fn dashboard_disk_order_reuses_only_completed_project_rankings() {
        let f = Fixture::new();
        let dashboard = |query: &str| f.request("GET", "/dashboard", query, json!({})).unwrap();
        let scan = |query: &str| {
            f.request("GET", "/storage/details", query, json!({}))
                .unwrap()
        };
        let unknown = dashboard("sort=disk");
        assert!(
            unknown["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|p| p.get("disk") == Some(&Value::Null))
        );
        let path = f.ws.lookup(&f.ids[1]).unwrap().home.join("example");
        std::fs::write(&path, vec![0; 256 * 1024]).unwrap();
        let report = scan("view=projects&limit=1");
        assert_eq!(report["complete"], true);
        assert_eq!(report["has_more"], true);
        let first = dashboard(&format!(
            "sort=disk&since={}",
            unknown["revision"].as_str().unwrap()
        ));
        assert_eq!(first["items"][0]["id"], f.ids[1]);
        assert_eq!(first["items"][0]["disk"], report["items"][0]["bytes"]);
        assert_eq!(first["items"][0]["disk_as_of"], report["as_of"]);
        assert!(first["items"][1]["disk"].is_number());
        std::fs::remove_file(&path).unwrap();
        let poll = format!("sort=disk&since={}", first["revision"].as_str().unwrap());
        scan("view=agents");
        assert_eq!(dashboard(&poll)["unchanged"], true);
        let directory = &f.ws.lookup(&f.ids[0]).unwrap().home;
        let missing = f.root.join("unavailable");
        std::fs::rename(directory, &missing).unwrap();
        let partial = scan("view=projects");
        std::fs::rename(missing, directory).unwrap();
        assert_eq!(partial["complete"], false);
        assert_eq!(dashboard(&poll)["unchanged"], true);
        let update = scan(&format!("view=projects&project={}", f.ids[1]));
        scan(&format!(
            "view=projects&offset=1&version={}",
            report["version"].as_str().unwrap()
        ));
        let page = dashboard(&poll);
        let by_id = |id: &str| {
            page["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["id"] == id)
                .unwrap()
        };
        assert_eq!(by_id(&f.ids[1])["disk"], update["items"][0]["bytes"]);
        assert_eq!(by_id(&f.ids[0])["disk"], first["items"][1]["disk"]);
        let path = f.root.join("later");
        std::fs::create_dir(&path).unwrap();
        let added = f.ws.add(path.to_str().unwrap(), "user").unwrap();
        for direction in ["asc", "desc"] {
            let page = dashboard(&format!("sort=disk&direction={direction}"));
            assert_eq!(page["items"][2]["id"], added["id"]);
            assert!(page["items"][2]["disk"].is_null());
        }
    }

    #[test]
    fn dashboard_validates_cursors_filters_and_byte_budget() {
        let f = Fixture::new();
        let get = |query: &str| f.request("GET", "/dashboard", query, json!({}));
        for query in [
            "project=any",
            "limit=0",
            "max_bytes=511",
            "search=%ZZ",
            "search=a&search=b",
            "sort=other",
            "sort=",
            "sort=idle&sort=paused",
            "direction=",
            "direction=descending",
            "since=bad",
            "cursor=bad",
        ] {
            assert_eq!(get(query).unwrap_err().0, 400, "{query}");
        }
        assert!(get(&format!("search={}", "x".repeat(4097))).is_err());
        let old = get("limit=1").unwrap();
        let cursor = old["next_cursor"].as_str().unwrap();
        assert_eq!(
            get(&format!("cursor={cursor}&search=one")).unwrap_err().0,
            409
        );

        f.ws.global
            .lock()
            .db
            .execute(
                "UPDATE workspace_projects SET path=?1 WHERE id=?2",
                params!["long-path/".repeat(600), f.ids[0]],
            )
            .unwrap();
        let first = get("max_bytes=512").unwrap();
        assert!(first.to_string().len() <= 512);
        assert_eq!(first["items"][0]["id"], f.ids[0]);
        assert_eq!(first["items"][0]["truncated"], true);
        assert_eq!(first["items"][0]["agents"], 1);
        let second = get(&format!(
            "max_bytes=512&cursor={}",
            first["next_cursor"].as_str().unwrap()
        ))
        .unwrap();
        assert!(second.to_string().len() <= 512);
        assert_eq!(second["items"][0]["id"], f.ids[1]);
        assert_eq!(second["has_more"], false);
    }

    #[test]
    fn startup_hold_rejects_invalid_scopes_and_updates_overview_revisions() {
        let f = Fixture::new();
        f.ws.global
            .lock()
            .db
            .execute("INSERT INTO workspace_start_hold VALUES(1)", [])
            .unwrap();
        for (_, engine) in f.ws.engines() {
            engine.lock().starts_held = true;
        }
        let project = &f.ids[0];
        let other = &f.ids[1];
        let query = format!("project={project}");
        let before = f.request("GET", "/overview", &query, json!({})).unwrap();
        let poll = format!("{query}&since={}", before["revision"].as_str().unwrap());
        assert_eq!(
            before["startup_hold"],
            json!({"active":true,"project_held":true})
        );
        for body in [
            json!(null),
            json!({"agent":1}),
            json!({"via":1,"via_project":project}),
            json!({"project":null}),
            json!({"project":1}),
            json!({"project":"invalid"}),
            json!({"project":crate::harness::new_uuid()}),
        ] {
            assert!(f.request("POST", "/release-hold", "", body).is_err());
        }
        assert!(
            f.request("POST", "/release-hold", "project=bad", json!({}))
                .is_err()
        );
        assert!(
            f.request("POST", &format!("/p/{project}/release-hold"), "", json!({}))
                .is_err()
        );
        assert_eq!(
            f.request("GET", "/overview", &poll, json!({})).unwrap()["unchanged"],
            true
        );
        let allowed = f
            .request("POST", "/release-hold", "", json!({"project":project}))
            .unwrap();
        assert_eq!(allowed, json!({"active": true, "project_held": false}));
        assert_eq!(
            f.request("GET", "/overview", &poll, json!({})).unwrap()["startup_hold"],
            allowed
        );
        assert!(f.ws.lookup(other).unwrap().lock().starts_held);
        let released = f.request("POST", "/release-hold", "", json!({})).unwrap();
        assert_eq!(released, json!({"active":false,"project_held":false}));
        assert_eq!(
            f.request("POST", "/release-hold", "", json!({})).unwrap(),
            released
        );
    }

    #[test]
    fn lock_availability_across_projects_and_local_namespaces() {
        let f = Fixture::new();
        let [a, b] = f.ids.as_slice() else {
            unreachable!()
        };
        for id in [a, b] {
            f.ws.lookup(id)
                .unwrap()
                .lock()
                .db
                .execute("UPDATE agents SET state='working'", [])
                .unwrap();
        }
        let call = |project: &str, path: &str, body| {
            f.request("POST", &format!("/p/{project}/{path}"), "", body)
        };
        call(a,"locks",json!({"name":"device","about":"Shared device","global":true,"projects":[a,b],"max_ttl":120})).unwrap();
        let claim = json!({"agent":1,"name":"device","global":true,"ttl":30});
        call(a, "locks/acquire", claim.clone()).unwrap();
        assert!(call(b, "locks/acquire", claim.clone()).is_err());
        assert!(
            call(
                b,
                "locks/release",
                json!({"agent":1,"name":"device","global":true})
            )
            .is_err()
        );
        call(b, "locks", json!({"name":"device","about":"Local device"})).unwrap();
        call(b, "locks/acquire", json!({"agent":1,"name":"device"})).unwrap();
        for global in [false, true] {
            call(
                b,
                "subscriptions",
                json!({"agent":1,"lock":{"name":"device","global":global}}),
            )
            .unwrap();
        }
        call(
            a,
            "locks/release",
            json!({"agent":1,"name":"device","global":true}),
        )
        .unwrap();
        call(a, "locks/acquire", claim).unwrap();
        let engine = f.ws.lookup(b).unwrap();
        engine.sync_accounts().unwrap();
        for _ in 0..2 {
            engine.tick().unwrap();
        }
        let pending = || {
            engine
                .lock()
                .db
                .query_row("SELECT count(*) FROM subscription_updates", [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap()
        };
        assert_eq!(pending(), 1);
        call(b, "locks/release", json!({"agent":1,"name":"device"})).unwrap();
        engine.tick().unwrap();
        assert_eq!(pending(), 2);
    }

    #[test]
    fn restricted_global_lock_and_release_are_atomic() {
        let f = Fixture::new();
        let [a, b] = f.ids.as_slice() else {
            unreachable!()
        };
        let app = f.ws.lookup(a).unwrap();
        let call =
            |p: &str, route: &str, body| f.request("POST", &format!("/p/{p}/{route}"), "", body);
        let create = json!({"global":true,"projects":[a],"name":"device","about":"Test device"});
        call(a, "locks", create.clone()).unwrap();
        let foreign = f.ws.lookup(b).unwrap();
        assert_eq!(
            f.request("GET", &format!("/p/{b}/global-locks"), "", json!({}))
                .unwrap()["total"],
            0
        );
        for p in [a, b] {
            f.ws.lookup(p)
                .unwrap()
                .lock()
                .db
                .execute("UPDATE agents SET state='working'", [])
                .unwrap();
        }
        let claim = json!({"global":true,"agent":1,"name":"device"});
        assert!(call(b, "locks/acquire", claim.clone()).is_err());
        assert!(
            call(
                b,
                "subscriptions",
                json!({"agent":1,"lock":{"global":true,"name":"device"}})
            )
            .is_err()
        );
        assert!(call(b, "locks/free", json!({"name":"device","global":true})).is_err());
        for invalid in [
            json!({"projects":"all","agent":1}),
            json!({"projects":[]}),
            json!({"projects":[b]}),
            json!({"projects":["unknown"]}),
            json!({"max_ttl":0}),
        ] {
            let mut body = create.clone();
            body["name"] = json!("invalid");
            for (k, v) in invalid.as_object().unwrap() {
                body[k] = v.clone();
            }
            assert!(call(a, "locks", body).is_err());
        }
        call(a, "locks/acquire", claim.clone()).unwrap();
        app.lock().db.execute_batch("CREATE TEMP TRIGGER fail_release BEFORE INSERT ON global.account_events BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;").unwrap();
        assert!(call(a, "locks/release", claim.clone()).is_err());
        assert_eq!(app.shared_holder("device").unwrap().0, *a);
        app.lock()
            .db
            .execute_batch(
                "DROP TRIGGER fail_release; UPDATE global.shared_locks SET expires_at=0;",
            )
            .unwrap();
        app.lock().stopping_agents.insert(1);
        app.tick().unwrap();
        assert!(call(a, "locks/free", json!({"name":"device","global":true})).is_err());
        assert_eq!(app.shared_holder("device").unwrap().0, *a);
        app.lock().stopping_agents.remove(&1);
        app.tick().unwrap();
        assert!(app.shared_holder("device").is_err());
        foreign.sync_accounts().unwrap();
        assert_eq!(
            foreign
                .lock()
                .db
                .query_row(
                    "SELECT count(*) FROM events WHERE kind='shared-lock.available'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        assert_eq!(
            app.lock()
                .db
                .query_row("SELECT count(*) FROM global.shared_locks", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn simultaneous_claims_in_different_projects_have_one_winner() {
        let f = Fixture::new();
        let [a, b] = f.ids.as_slice() else {
            unreachable!()
        };
        f.ws.new_shared_lock(a, "device", "Device", None, 60)
            .unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let attempts = [a, b].map(|project| {
            let engine = f.ws.lookup(project).unwrap();
            let ready = barrier.clone();
            engine
                .lock()
                .db
                .execute("UPDATE agents SET state='working'", [])
                .unwrap();
            std::thread::spawn(move || {
                ready.wait();
                engine.acquire_shared(1, "device", 0, None)
            })
        });
        let outcomes = attempts.map(|handle| handle.join().unwrap());
        assert_eq!(outcomes.iter().filter(|r| r.is_ok()).count(), 1);
        assert_eq!(
            outcomes.iter().find_map(|r| r.as_ref().err()).unwrap().0,
            409
        );
    }

    #[test]
    fn queued_global_acquire_cannot_survive_a_turn_change() {
        let f = Fixture::new();
        let [a, b] = f.ids.as_slice() else {
            unreachable!()
        };
        let owner = f.ws.lookup(a).unwrap();
        let waiter = f.ws.lookup(b).unwrap();
        for app in [&owner, &waiter] {
            app.lock()
                .db
                .execute("UPDATE agents SET state='working'", [])
                .unwrap();
        }
        owner.new_shared_lock("device", "Shared", None, 60).unwrap();
        owner.acquire_shared(1, "device", 0, None).unwrap();
        let worker = waiter.clone();
        let queued = std::thread::spawn(move || worker.acquire_shared(1, "device", 10, None));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while owner
            .lock()
            .db
            .query_row("SELECT count(*) FROM global.shared_lock_queue", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
            == 0
        {
            assert!(std::time::Instant::now() < end);
            std::thread::yield_now();
        }
        waiter
            .lock()
            .db
            .execute("UPDATE agents SET turns=turns+1", [])
            .unwrap();
        owner.release_shared(1, "device", None).unwrap();
        waiter.cv.notify_all();
        assert!(queued.join().unwrap().is_err());
        assert_eq!(
            owner
                .lock()
                .db
                .query_row("SELECT count(*) FROM global.shared_lock_queue", [], |r| r
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            0
        );
        waiter.acquire_shared(1, "device", 0, None).unwrap();
    }

    #[test]
    fn config_name_only_update_preserves_settings_and_rejects_invalid_patches() {
        let f = Fixture::new();
        let settings = json!(Settings::default());
        let id = f
            .request(
                "POST",
                "/configs",
                "",
                json!({"name":"Example", "settings":settings}),
            )
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let path = format!("/configs/{id}");
        let mut changed = settings.clone();
        changed["auto_resume"] = json!(!settings["auto_resume"].as_bool().unwrap());
        f.request("PUT", &path, "", json!({"settings":changed}))
            .unwrap();
        f.request("PUT", &path, "", json!({"name":"Renamed"}))
            .unwrap();
        let saved = f.request("GET", &path, "", json!({})).unwrap();
        assert_eq!(saved["name"], "Renamed");
        assert_eq!(saved["settings"], changed);
        for body in [
            json!({}),
            json!({"name":null}),
            json!({"settings":null}),
            json!({"name":" "}),
            json!({"name":"Other", "settings":{}}),
            json!({"name":"Other", "unknown":true}),
        ] {
            let before = f.ws.global.lock().db.total_changes();
            assert_eq!(f.request("PUT", &path, "", body).unwrap_err().0, 400);
            assert_eq!(f.ws.global.lock().db.total_changes(), before);
            assert_eq!(f.request("GET", &path, "", json!({})).unwrap(), saved);
        }
        assert_eq!(
            f.request("PUT", "/configs/default", "", json!({"name":"Other"}))
                .unwrap_err()
                .0,
            409
        );
        let numeric_id = f.ws.global.config_rowid(&id).unwrap().to_string();
        route(
            &f.ws.global,
            "PUT",
            &["configs", &numeric_id],
            &Query(""),
            &json!({"name":"Internal rename"}),
        )
        .unwrap();
        let renamed = f.request("GET", &path, "", json!({})).unwrap();
        assert_eq!(renamed["name"], "Internal rename");
        assert_eq!(renamed["settings"], changed);
        assert_eq!(
            route(
                &f.ws.global,
                "PUT",
                &["configs", &numeric_id],
                &Query(""),
                &json!({})
            )
            .err()
            .unwrap()
            .0,
            400
        );
    }

    #[test]
    fn shell_links_accept_stale_project_and_validated_thread_message_hints() {
        let f = Fixture::new();
        let engine = f.ws.lookup(&f.ids[0]).unwrap();
        let before = engine.lock().db.total_changes();
        for query in [
            format!("project={}&thread=1&message=1", f.ids[0]),
            format!(
                "project={}&thread=999&message=999",
                crate::harness::new_uuid()
            ),
            "thread=1".into(),
        ] {
            assert!(matches!(
                route_workspace(&f.ws, "GET", &[], &Query(&query), &json!({})).unwrap(),
                Reply::Html(_)
            ));
        }
        for query in [
            "thread=0",
            "thread=-1",
            "thread=wrong",
            "message=0",
            "message=-1",
            "message=wrong",
            "thread=1&thread=2",
            "message=1&message=2",
            "project=invalid&thread=1",
            "thread=1&extra=1",
            "thread=%XX",
        ] {
            assert_eq!(
                route_workspace(&f.ws, "GET", &[], &Query(query), &json!({}))
                    .err()
                    .unwrap()
                    .0,
                400,
                "{query}"
            );
        }
        assert_eq!(engine.lock().db.total_changes(), before);
    }

    #[test]
    fn message_search_context_and_thread_filters_stay_in_scoped_project() {
        let f = Fixture::new();
        for (index, id) in f.ids.iter().enumerate() {
            let engine = f.ws.lookup(id).unwrap();
            engine
                .lock()
                .db
                .execute(
                    "UPDATE messages SET text=?1 WHERE id=1",
                    [format!("unique-{index} message")],
                )
                .unwrap();
            let before = engine.lock().db.total_changes();
            let search = f
                .request(
                    "GET",
                    &format!("/p/{id}/messages/search"),
                    "text=message&viewer=1",
                    json!({}),
                )
                .unwrap();
            assert_eq!(search["total"], 1);
            assert_eq!(
                search["items"][0]["snippet"],
                format!("unique-{index} message")
            );
            assert_eq!(
                f.request(
                    "GET",
                    &format!("/p/{id}/messages/search"),
                    &format!("text=unique-{}", 1 - index),
                    json!({})
                )
                .unwrap()["total"],
                0
            );
            let context = f
                .request(
                    "GET",
                    &format!("/p/{id}/threads/1/messages/context"),
                    "message=1&agent=1&limit=1&max_bytes=512",
                    json!({}),
                )
                .unwrap();
            assert_eq!(
                context["items"][0]["text"],
                format!("unique-{index} message")
            );
            assert_eq!(context["target"], 1);
            assert_eq!(context["has_older"], false);
            assert_eq!(context["has_newer"], false);
            let threads = f
                .request(
                    "GET",
                    &format!("/p/{id}/threads"),
                    "id=1&members=0&member_match=all&category=mine",
                    json!({}),
                )
                .unwrap();
            assert_eq!(threads["total"], 1);
            assert_eq!(threads["items"][0]["project"], *id);
            for (suffix, query) in [
                ("messages/search", "text=message&text=other"),
                ("messages/search", "text=%XX"),
                ("messages/search", "text=message&unknown=1"),
                ("messages/search", "text=message&id=1"),
                ("messages/search", "text="),
                ("messages/search", "text=message&from=bad"),
                ("messages/search", "text=message&threads=1,,2"),
                ("messages/search", "text=message&sender=-1"),
                ("messages/search", "text=message&agent=1"),
                ("messages/search", "text=message&thread=1&threads=1"),
                ("threads", "search=Notes&id=1"),
                ("threads", "members=0&agent=0"),
                ("threads", "member_match=any"),
                ("threads", "members=0&member_match=ALL"),
                ("threads", "category=idle"),
                ("threads/1/messages/context", "message=0"),
                ("threads/1/messages/context", "message=1&before=2"),
                ("threads/1/messages/context", "message=1&limit=0"),
                ("threads/1/messages/context", "message=1&max_bytes=511"),
            ] {
                assert_eq!(
                    f.request("GET", &format!("/p/{id}/{suffix}"), query, json!({}))
                        .unwrap_err()
                        .0,
                    400,
                    "{suffix}?{query}"
                );
            }
            assert_eq!(
                f.request(
                    "GET",
                    &format!("/p/{id}/messages/search"),
                    &format!("text=message&project={}", f.ids[1 - index]),
                    json!({})
                )
                .unwrap_err()
                .0,
                400
            );
            assert_eq!(engine.lock().db.total_changes(), before);
        }
        assert_eq!(
            f.request("GET", "/messages/search", "text=message", json!({}))
                .unwrap_err()
                .0,
            400
        );
    }

    #[test]
    fn scoped_routes_disambiguate_reused_ids_and_reject_mismatches_before_writes() {
        let f = Fixture::new();
        for id in &f.ids {
            let agent = f
                .request("GET", &format!("/p/{id}/agents/1"), "", json!({}))
                .unwrap();
            assert_eq!(agent["project"], *id);
            let draft = f
                .request(
                    "PUT",
                    &format!("/p/{id}/threads/1/draft"),
                    "",
                    json!({"text":id,"version":"empty"}),
                )
                .unwrap();
            assert_eq!(draft["saved"], true);
        }
        for id in &f.ids {
            assert_eq!(
                f.request("GET", &format!("/p/{id}/threads/1/draft"), "", json!({}))
                    .unwrap()["text"],
                *id
            );
        }
        assert_eq!(
            f.request("GET", "/agents/1", "", json!({})).unwrap_err().0,
            400
        );
        assert_eq!(
            f.request(
                "GET",
                &format!("/p/{}/agents", f.ids[0]),
                &format!("project={}", f.ids[1]),
                json!({})
            )
            .unwrap_err()
            .0,
            400
        );
        let before = f.ws.lookup(&f.ids[0]).unwrap().lock().db.total_changes();
        assert_eq!(
            f.request(
                "PUT",
                &format!("/p/{}/threads/1/draft", f.ids[0]),
                "",
                json!({"text":"rejected","version":"empty","unknown":true})
            )
            .unwrap_err()
            .0,
            400
        );
        assert_eq!(
            f.ws.lookup(&f.ids[0]).unwrap().lock().db.total_changes(),
            before
        );
    }

    #[test]
    fn collection_cursors_bind_store_scope_and_live_project_content() {
        let f = Fixture::new();
        let first = f.request("GET", "/projects", "limit=1", json!({})).unwrap();
        assert_eq!(first["has_more"], true);
        let cursor = first["next_cursor"].as_str().unwrap();
        let next = f
            .request(
                "GET",
                "/projects",
                &format!("cursor={cursor}&limit=1"),
                json!({}),
            )
            .unwrap();
        assert_ne!(first["items"][0]["id"], next["items"][0]["id"]);
        assert_eq!(next["has_more"], false);
        assert_eq!(
            f.request("GET", "/configs", &format!("cursor={cursor}"), json!({}))
                .unwrap_err()
                .0,
            409
        );
        let revision = first["revision"].as_str().unwrap();
        assert_eq!(
            f.request("GET", "/projects", &format!("since={revision}"), json!({}))
                .unwrap()["unchanged"],
            true
        );
        f.ws.lookup(&f.ids[0])
            .unwrap()
            .lock()
            .db
            .execute("UPDATE agents SET state='idle' WHERE id=1", [])
            .unwrap();
        assert_ne!(
            f.request("GET", "/projects", &format!("since={revision}"), json!({}))
                .unwrap()["revision"],
            revision
        );
        assert_eq!(
            f.request("GET", "/projects", &format!("cursor={cursor}"), json!({}))
                .unwrap_err()
                .0,
            409
        );
    }

    #[test]
    fn global_receipts_keep_nested_failure_counts_and_recoverable_scope() {
        let f = Fixture::new();
        let value = json!({"results":[{"project":f.ids[0],"ids":[1],"errors":["synthetic error"],"extra":"x".repeat(20000)}],"errors":[],"counts":{"ids":1,"errors":1,"warnings":0}});
        let compact = compact_global(&f.ws, value.clone(), false);
        assert_eq!(compact["counts"]["errors"], 1);
        let path = compact["receipt_path"].as_str().unwrap();
        assert!(path.starts_with("/global-receipts/"));
        let saved = f
            .request("GET", path, "max_bytes=65536", json!({}))
            .unwrap();
        assert_eq!(saved, value);
        assert_eq!(
            f.request("GET", &format!("/p/{}{}", f.ids[0], path), "", json!({}))
                .unwrap_err()
                .0,
            404
        );
    }

    #[test]
    fn repeated_large_inspection_receipts_reuse_the_saved_payload() {
        let f = Fixture::new();
        let inspection = json!({"project":f.ids[0],"version":"pinned","configuration":{"kind":"snapshot","settings":{"guidance":"x".repeat(20000)}}});
        let first = compact_global(&f.ws, inspection.clone(), true);
        let changes_after_first: i64 =
            f.ws.global
                .lock()
                .db
                .query_row("SELECT total_changes()", [], |r| r.get(0))
                .unwrap();
        let second = compact_global(&f.ws, inspection.clone(), true);
        let changes_after_second: i64 =
            f.ws.global
                .lock()
                .db
                .query_row("SELECT total_changes()", [], |r| r.get(0))
                .unwrap();
        assert_eq!(changes_after_second, changes_after_first);
        assert_eq!(first["receipt_path"], second["receipt_path"]);
        let count: i64 =
            f.ws.global
                .lock()
                .db
                .query_row("SELECT count(*) FROM global.command_receipts", [], |r| {
                    r.get(0)
                })
                .unwrap();
        assert_eq!(count, 1);
        let stored_bytes: i64 =
            f.ws.global
                .lock()
                .db
                .query_row(
                    "SELECT sum(length(response)) FROM global.command_receipts",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
        assert_eq!(stored_bytes, inspection.to_string().len() as i64);
        let saved = f
            .request(
                "GET",
                first["receipt_path"].as_str().unwrap(),
                "max_bytes=65536",
                json!({}),
            )
            .unwrap();
        assert_eq!(saved, inspection);
        let mutation = compact_global(&f.ws, inspection.clone(), false);
        assert_ne!(mutation["receipt_path"], first["receipt_path"]);
    }

    #[test]
    fn owner_prompt_guidance_is_project_local_and_preview_reads_are_side_effect_free() {
        let f = Fixture::new();
        let [first, second] = [&f.ids[0], &f.ids[1]];
        let path = format!("/p/{first}/prompt-rules");
        let read = f.request("GET", &path, "", json!({})).unwrap();
        let rules = json!([{"occasions":["wake"],"text":"Scoped text","audience":{"type":"agents","ids":[1]}}]);
        let put = |body| f.request("PUT", &path, "", body);
        assert_eq!(
            put(json!({"rules":rules,"version":read["version"]})).unwrap()["saved"],
            true
        );
        assert_eq!(
            put(json!({"rules":[],"version":read["version"]}))
                .unwrap_err()
                .0,
            409
        );
        let st = f.ws.lookup(first).unwrap();
        let before = st.lock().db.total_changes();
        let preview = format!("/p/{first}/prompt-preview");
        let value = f
            .request(
                "GET",
                &preview,
                "occasion=wake&id=1&max_bytes=65536",
                json!({}),
            )
            .unwrap();
        assert_eq!(value["additions"][0]["text"], "Scoped text");
        assert!(
            value["builtin"]
                .as_str()
                .unwrap()
                .contains("Pending updates")
        );
        assert!(
            f.request("GET", &preview, "occasion=invalid", json!({}))
                .is_err()
        );
        let other = f
            .request(
                "GET",
                &format!("/p/{second}/prompt-preview"),
                "occasion=wake&id=1&max_bytes=65536",
                json!({}),
            )
            .unwrap();
        assert_eq!(other["additions"], json!([]));
        let compact_preview = |id| {
            f.request(
                "GET",
                &preview,
                &format!("occasion=compact&id={id}&max_bytes=65536"),
                json!({}),
            )
            .unwrap()
        };
        let compact_hook = |id| {
            f.request(
                "GET",
                &format!("/p/{first}/hook/{id}/compact"),
                "",
                json!({}),
            )
            .unwrap()
        };
        assert_eq!(compact_hook(1)["text"], compact_preview(1)["builtin"]);
        let split = f
            .request(
                "GET",
                &preview,
                "occasion=launch&id=1&max_bytes=512",
                json!({}),
            )
            .unwrap();
        assert_eq!(split["truncated"], true);
        assert_eq!(st.lock().db.total_changes(), before);
        let latest = f.request("GET", &path, "", json!({})).unwrap();
        let compact = json!([{"occasions":["compact"],"text":"marker","audience":{"type":"agents","ids":[1]}}]);
        put(json!({"rules":compact,"version":latest["version"]})).unwrap();
        {
            let guard = st.lock();
            guard.db.execute_batch("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(700,1,'replacement','t','codex','m','e','idle',0,0); INSERT INTO control_lineage(agent,ancestor) VALUES(700,1)").unwrap();
        }
        let unchanged = st.lock().db.total_changes();
        for id in [1, 700] {
            let view = compact_preview(id);
            assert_eq!(view["additions"][0]["text"], "marker");
            assert_eq!(
                compact_hook(id)["text"],
                format!(
                    "{}\n\n## Guidance\n\nmarker",
                    view["builtin"].as_str().unwrap()
                )
            );
        }
        assert_eq!(st.lock().db.total_changes(), unchanged);
    }

    #[test]
    fn permissions_cas_and_cleanup_are_enforced_by_the_direct_api() {
        let f = Fixture::new();
        let id = &f.ids[0];
        let path = format!("/p/{id}/agents/1/permissions");
        let initial = f.request("GET", &path, "", json!({})).unwrap();
        let granted=f.request("PUT",&path,"",json!({"version":initial["version"],"grants":[{"action":"close","scope":"project","states":["idle"]}]})).unwrap();
        assert_eq!(granted["grants"].as_array().unwrap().len(), 1);
        assert_eq!(
            f.request(
                "PUT",
                &path,
                "",
                json!({"version":initial["version"],"grants":[]})
            )
            .unwrap_err()
            .0,
            409
        );
        let engine = f.ws.lookup(id).unwrap();
        std::fs::write(engine.home.join("logs/1.err"), b"Synthetic output").unwrap();
        let cleanup = format!("/projects/{id}/cleanup");
        let preview = f
            .request(
                "POST",
                &cleanup,
                "",
                json!({"category":"logs","confirm":false}),
            )
            .unwrap();
        assert_eq!(preview["files"], 1);
        assert!(engine.home.join("logs/1.err").exists());
        assert!(
            f.request(
                "POST",
                &cleanup,
                "",
                json!({"category":"core","confirm":true})
            )
            .is_err()
        );
        assert!(
            f.request(
                "POST",
                &cleanup,
                "",
                json!({"category":"logs","confirm":"yes"})
            )
            .is_err()
        );
        let removed = f
            .request(
                "POST",
                &cleanup,
                "",
                json!({"category":"logs","confirm":true,"permanent":true}),
            )
            .unwrap();
        assert_eq!(removed["deleted"], true);
        assert!(!engine.home.join("logs/1.err").exists());
        assert_eq!(engine.agent_view(1).unwrap()["state"], "closed");
        assert_eq!(
            engine
                .lock()
                .db
                .query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn retention_preview_scopes_receipts_trash_and_shared_native_history() {
        let f = Fixture::new();
        let id = &f.ids[0];
        let engine = f.ws.lookup(id).unwrap();
        let now = crate::app::now();
        let project_receipt = r#"{"response":{"word":"é"}}"#;
        engine.lock().db.execute("INSERT INTO events(project,at,kind,actor,details) VALUES(1,?1,'command.receipt','user',?2)",
            params![now, project_receipt]).unwrap();
        let global_receipt = r#"{"word":"é"}"#;
        f.ws.global
            .lock()
            .db
            .execute(
                "INSERT INTO global.command_receipts(at,response) VALUES(?1,?2)",
                params![now, global_receipt],
            )
            .unwrap();

        let native = engine.home.join("native/1.db");
        std::fs::create_dir(engine.home.join("native")).unwrap();
        let db = rusqlite::Connection::open(&native).unwrap();
        db.execute_batch("CREATE TABLE revisions(id INTEGER PRIMARY KEY,captured INTEGER,session INTEGER DEFAULT 1);
            CREATE TABLE chunks(hash BLOB,size INTEGER);
            INSERT INTO chunks VALUES(x'02',5);

            CREATE TABLE revision_files(revision INTEGER,path TEXT,size INTEGER);
            CREATE TABLE revision_chunks(revision INTEGER,path TEXT,seq INTEGER,size INTEGER,hash BLOB);
            CREATE TABLE history_blobs(hash BLOB,size INTEGER,data BLOB);").unwrap();
        db.execute("INSERT INTO revisions VALUES(1,?1,1)", [now - 40 * 86_400])
            .unwrap();
        db.execute(
            "INSERT INTO revisions VALUES(2,?1,1),(3,?1,1),(4,?1,2)",
            [now],
        )
        .unwrap();
        db.execute("INSERT INTO revision_chunks VALUES(1,'test',1,5,x'02')", [])
            .unwrap();
        for revision in [1, 2] {
            db.execute(
                "INSERT INTO revision_files VALUES(?1,'test',CASE WHEN ?1=1 THEN 15 ELSE 10 END)",
                [revision],
            )
            .unwrap();
            db.execute(
                "INSERT INTO revision_chunks VALUES(?1,'test',0,10,x'01')",
                [revision],
            )
            .unwrap();
        }
        db.execute("INSERT INTO history_blobs VALUES(x'01',10,x'01020304')", [])
            .unwrap();
        drop(db);
        let discarded =
            f.ws.home
                .join("trash")
                .join(format!("{id}-logs-{}", crate::harness::new_uuid()));
        std::fs::create_dir(&discarded).unwrap();
        std::fs::write(discarded.join("item"), b"x").unwrap();
        std::os::unix::fs::symlink(&f.root, discarded.join("link")).unwrap();

        let scoped = f
            .request(
                "GET",
                "/storage/retention",
                &format!("project={id}"),
                json!({}),
            )
            .unwrap();
        assert_eq!(scoped["scopes"][0]["scope"], "project_receipts");
        assert_eq!(scoped["scopes"][0]["count"], 1);
        assert_eq!(scoped["scopes"][0]["logical_bytes"], project_receipt.len());
        assert_eq!(scoped["scopes"][0]["allocated_bytes"], Value::Null);
        assert_eq!(scoped["scopes"][1]["status"], "out_of_scope");
        assert_eq!(scoped["scopes"][2]["status"], "complete");
        assert_eq!(scoped["scopes"][2]["count"], 3);
        assert_eq!(
            scoped["scopes"][2]["types"]["captured_logs"]["total"]["count"],
            3
        );
        assert_eq!(scoped["scopes"][3]["status"], "complete");
        assert_eq!(scoped["scopes"][3]["count"], 2);
        assert_eq!(scoped["scopes"][3]["logical_bytes"], 25);
        assert_eq!(scoped["scopes"][3]["unique_payload_bytes"], 4);
        assert_eq!(scoped["scopes"][3]["shared_payload_bytes"], 4);
        assert_eq!(
            scoped["scopes"][3]["buckets"]["lt_7d"]["shared_payload_bytes"],
            4
        );
        assert_eq!(
            scoped["scopes"][3]["buckets"]["d30_90"]["shared_payload_bytes"],
            4
        );
        assert!(native.is_file());
        assert_eq!(
            std::fs::read_dir(engine.home.join("native"))
                .unwrap()
                .count(),
            1
        );
        assert!(discarded.join("item").is_file());

        let all = f
            .request("GET", "/storage/retention", "", json!({}))
            .unwrap();
        assert_eq!(all["scopes"][1]["count"], 1);
        assert_eq!(all["scopes"][1]["logical_bytes"], global_receipt.len());
        assert!(
            f.request("GET", "/storage/retention", "project=invalid", json!({}))
                .is_err()
        );
        assert!(
            f.request(
                "GET",
                "/storage/retention",
                "project=invalid&unknown=1",
                json!({})
            )
            .is_err()
        );
        assert!(
            f.request(
                "GET",
                "/storage/retention",
                "project=invalid&project=invalid",
                json!({})
            )
            .is_err()
        );
        assert!(
            f.request("GET", "/storage/retention", "", json!({"agent":1}))
                .is_err()
        );
        let trash = f.ws.home.join("trash");
        let held = f.ws.home.join("held-trash");
        std::fs::rename(&trash, &held).unwrap();
        let partial = f
            .request(
                "GET",
                "/storage/retention",
                &format!("project={id}"),
                json!({}),
            )
            .unwrap();
        assert_eq!(partial["complete"], false);
        assert_eq!(partial["scopes"][2]["status"], "unavailable");
        assert!(!trash.exists());
        std::fs::rename(held, trash).unwrap();
    }
}
