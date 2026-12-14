use super::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageWatch {
    pub provider: String,
    pub window: String,
    pub condition: String,
    pub percent: Option<f64>,
}

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS subscriptions (
 id INTEGER PRIMARY KEY AUTOINCREMENT, agent INTEGER NOT NULL, project INTEGER NOT NULL,
 mode TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'active', watch TEXT NOT NULL,
 created_at INTEGER NOT NULL, deadline INTEGER, cursor INTEGER NOT NULL,
 completed_at INTEGER, completion TEXT);
CREATE INDEX IF NOT EXISTS context_watch ON subscriptions(json_extract(watch,'$.context_above')) WHERE state='active' AND json_valid(watch) AND json_extract(watch,'$.context_above') IS NOT NULL;
CREATE INDEX IF NOT EXISTS subscriptions_owner ON subscriptions(agent,state,id);
CREATE TABLE IF NOT EXISTS subscription_updates (
 id INTEGER PRIMARY KEY AUTOINCREMENT, subscription INTEGER NOT NULL, agent INTEGER NOT NULL,
 at INTEGER NOT NULL, event_key TEXT NOT NULL, cause TEXT NOT NULL,
 delivered INTEGER NOT NULL DEFAULT 0, delivery_id INTEGER,
 UNIQUE(subscription,event_key));
CREATE INDEX IF NOT EXISTS subscription_pending ON subscription_updates(agent,delivered,id);
CREATE TABLE IF NOT EXISTS subscription_update_claims (
 update_id INTEGER PRIMARY KEY, agent INTEGER NOT NULL, token TEXT NOT NULL, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS subscription_claims_token ON subscription_update_claims(agent,token);
CREATE INDEX IF NOT EXISTS subscription_claims_age ON subscription_update_claims(at);
CREATE TABLE IF NOT EXISTS subscription_starts (agent INTEGER PRIMARY KEY, at INTEGER NOT NULL, error TEXT);
CREATE TABLE IF NOT EXISTS usage_reset_notices (
 provider TEXT NOT NULL, win TEXT NOT NULL, resets_at INTEGER NOT NULL,
 PRIMARY KEY(provider,win,resets_at));
";

fn standard_windows(provider: &str) -> &'static [&'static str] {
    match provider {
        "claude" => &["five_hour", "seven_day", "seven_day_fable"],
        "codex" => &[
            "codex primary",
            "codex secondary",
            "codex account limit",
            "account limit",
        ],
        _ => &[],
    }
}

pub(super) fn known_windows(st: &St, provider: &str) -> R<Vec<String>> {
    let mut names: BTreeSet<String> = standard_windows(provider)
        .iter()
        .map(|name| (*name).into())
        .collect();
    for row in rows(
        &st.db,
        "SELECT win FROM global.usage WHERE provider=?1 UNION SELECT win FROM global.usage_observations WHERE provider=?1",
        [provider],
    )? {
        names.insert(row["win"].as_str().unwrap().into());
    }
    Ok(names.into_iter().collect())
}

fn usage_shape(watch: &UsageWatch) -> R<UsageWatch> {
    if !crate::harness::KNOWN.contains(&watch.provider.as_str()) {
        return Err(bad("usage provider must be claude or codex"));
    }
    if watch.window.trim().is_empty() || watch.window.len() > 256 {
        return Err(bad("usage window must contain 1–256 bytes"));
    }
    match watch.condition.as_str() {
        "above" | "below"
            if watch
                .percent
                .is_some_and(|n| n.is_finite() && (0.0..=100.0).contains(&n)) => {}
        "reset-due" if watch.percent.is_none() => {}
        _ => {
            return Err(bad(
                "usage condition is above/below with percent 0–100, or reset-due without percent",
            ));
        }
    }
    let mut watch = watch.clone();
    if watch.provider == "claude" {
        watch.window = match watch.window.as_str() {
            "five-hour" => "five_hour",
            "weekly" => "seven_day",
            "weekly Fable" => "seven_day_fable",
            window => window,
        }
        .into();
    }
    Ok(watch)
}

pub(super) fn normalize_usage(st: &St, watch: &UsageWatch) -> R<UsageWatch> {
    let watch = usage_shape(watch)?;
    let builtins = standard_windows(&watch.provider);
    let known = builtins.contains(&watch.window.as_str())
        || st.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM global.usage WHERE provider=?1 AND win=?2 UNION ALL SELECT 1 FROM global.usage_observations WHERE provider=?1 AND win=?2)",
            params![watch.provider, watch.window],
            |row| row.get::<_, bool>(0),
        )?;
    if !known {
        let mut choices: BTreeSet<String> = builtins.iter().map(|s| (*s).into()).collect();
        for row in rows(
            &st.db,
            "SELECT win FROM global.usage WHERE provider=?1 UNION SELECT win FROM global.usage_observations WHERE provider=?1 ORDER BY win LIMIT 13",
            [&watch.provider],
        )? {
            choices.insert(row["win"].as_str().unwrap().into());
        }
        let more = choices.len() > 12;
        let choices = choices
            .into_iter()
            .take(12)
            .map(|name| {
                let short: String = name.chars().take(64).collect();
                json!(if short.len() < name.len() {
                    format!("{short}…")
                } else {
                    short
                })
                .to_string()
            })
            .collect::<Vec<_>>()
            .join(", ");
        return Err(bad(format!(
            "unknown usage window {:?} for {}; recognized IDs: {choices}{}. Use acom limits for current window IDs",
            watch.window,
            watch.provider,
            if more { ", …" } else { "" }
        )));
    }
    Ok(watch)
}

pub(super) fn normalize_watch(db: &Connection, owner: i64, mut watch: AgentWatch) -> R<AgentWatch> {
    if let Some(limit) = watch.context_above
        && (limit <= 0
            || watch.agents.is_none()
            || !watch.states.is_empty()
            || watch.status_text
            || watch.usage.is_some()
            || watch.lock.is_some()
            || watch.message_tag.is_some())
    {
        return Err(bad(
            "use a positive token threshold and peer IDs alone for context watches",
        ));
    }
    if let Some(tag) = &watch.message_tag {
        message_search::validate_tags(std::slice::from_ref(tag))?;
    }
    if let Some(lock) = &watch.lock {
        lock.validate()?;
    }
    watch.usage = watch.usage.as_ref().map(usage_shape).transpose()?;
    let Some(agents) = &mut watch.agents else {
        if !watch.states.is_empty() || watch.status_text {
            return Err(bad("states and status_text require watched agents"));
        }
        return Ok(watch);
    };
    match agents {
        WaitAgents::All(value) if value == "all" => {}
        WaitAgents::All(_) => return Err(bad("agents must be all or an array of agent IDs")),
        WaitAgents::Selected(ids) => {
            ids.sort_unstable();
            ids.dedup();
            if ids.is_empty() || ids.len() > 200 {
                return Err(bad("watch 1–200 agent IDs, or all"));
            }
            let project: i64 =
                db.query_row("SELECT project FROM agents WHERE id=?1", [owner], |row| {
                    row.get(0)
                })?;
            for agent in ids {
                if *agent <= 0 || *agent == owner {
                    return Err(bad("watch positive peer agent IDs, not yourself"));
                }
                let peer: Option<i64> = db
                    .query_row("SELECT project FROM agents WHERE id=?1", [*agent], |row| {
                        row.get(0)
                    })
                    .optional()?;
                let peer = peer.ok_or_else(|| not_found(format!("no agent {agent}")))?;
                if peer != project {
                    return Err(bad(format!("agent {agent} is in another project")));
                }
            }
        }
    }
    watch.states.sort();
    watch.states.dedup();
    if watch.context_above.is_some() {
        return Ok(watch);
    }
    if watch.states.is_empty()
        || watch
            .states
            .iter()
            .any(|state| !STATES.contains(&state.as_str()))
    {
        return Err(bad(format!(
            "states must contain lifecycle states: {}",
            STATES.join(", ")
        )));
    }
    Ok(watch)
}

fn archive_watch(db: &Connection, owner: i64, value: Option<String>) -> R<AgentWatch> {
    let value = value.ok_or_else(|| bad("archive watch exceeds 64 KiB"))?;
    let watch: AgentWatch = serde_json::from_str(&value)
        .map_err(|error| bad(format!("invalid archive watch: {error}")))?;
    let normalized = normalize_watch(db, owner, watch.clone())?;
    if watch.usage.as_ref().map(|usage| &usage.window)
        != normalized.usage.as_ref().map(|usage| &usage.window)
    {
        return Err(bad("archive watch uses a noncanonical usage window"));
    }
    Ok(normalized)
}

fn archive_cause(value: &str) -> R<Value> {
    let cause: Value = serde_json::from_str(value)
        .map_err(|error| bad(format!("invalid archive subscription cause: {error}")))?;
    let invalid = || bad("invalid archive subscription cause");
    let object = cause.as_object().ok_or_else(invalid)?;
    let kind = cause["kind"].as_str().ok_or_else(invalid)?;
    let fields: &[&str] = match kind {
        "event" => &["event", "agent", "event_kind"],
        "lock" => &["name", "global"],
        "usage" => &["provider", "window", "used", "observed_at", "stale"],
        "message" => &["message", "thread", "agent"],
        "notice" => &["notice"],
        "coordination" => &["event", "thread"],
        "delivery" => &["delivery"],
        "subscription" => &["subscription"],
        "foreground-wait" => &["at"],
        "timeout" | "canceled" => &[],
        _ => return Err(invalid()),
    };
    if cause["summary"]
        .as_str()
        .is_none_or(|summary| summary.len() > 4096)
        || object
            .keys()
            .any(|key| key != "kind" && key != "summary" && !fields.contains(&key.as_str()))
        || fields.iter().any(|field| !object.contains_key(*field))
    {
        return Err(invalid());
    }
    for field in [
        "event",
        "message",
        "thread",
        "notice",
        "delivery",
        "subscription",
    ] {
        if let Some(value) = object.get(field)
            && !(field == "thread" && kind == "coordination" && value.is_null())
            && value.as_i64().is_none_or(|id| id <= 0)
        {
            return Err(invalid());
        }
    }
    if let Some(agent) = object.get("agent")
        && !(kind == "event" && agent.is_null())
        && agent.as_i64().is_none_or(|id| id < 0)
    {
        return Err(invalid());
    }
    if kind == "event"
        && cause["event_kind"]
            .as_str()
            .is_none_or(|kind| kind.is_empty() || kind.len() > 256)
    {
        return Err(invalid());
    }
    if kind == "foreground-wait" && cause["at"].as_i64().is_none_or(|at| at < 0) {
        return Err(invalid());
    }
    if kind == "lock"
        && (cause["name"].as_str().is_none_or(|s| s.trim().is_empty())
            || !cause["global"].is_boolean())
    {
        return Err(invalid());
    }
    if kind == "usage" {
        let watch = UsageWatch {
            provider: cause["provider"].as_str().ok_or_else(invalid)?.into(),
            window: cause["window"].as_str().ok_or_else(invalid)?.into(),
            condition: "above".into(),
            percent: cause["used"].as_f64(),
        };
        usage_shape(&watch)?;
        if cause["observed_at"].as_i64().is_none_or(|at| at < 0) || !cause["stale"].is_boolean() {
            return Err(invalid());
        }
    }
    Ok(cause)
}

pub(super) fn validate_archive(db: &Connection) -> R<()> {
    let mut statement = db.prepare(
        "SELECT s.agent,s.project,a.project,s.mode,s.state,s.created_at,s.deadline,
          s.completed_at,s.cursor,
          CASE WHEN length(CAST(s.watch AS BLOB))<=65536 THEN s.watch END,
          CASE WHEN length(CAST(s.completion AS BLOB))<=16384 THEN s.completion END,
          s.completion IS NOT NULL
         FROM subscriptions s LEFT JOIN agents a ON a.id=s.agent",
    )?;
    let mut saved = statement.query([])?;
    while let Some(row) = saved.next()? {
        let owner: i64 = row.get(0)?;
        let project: i64 = row.get(1)?;
        let owner_project: Option<i64> = row.get(2)?;
        let mode: String = row.get(3)?;
        let state: String = row.get(4)?;
        let created: i64 = row.get(5)?;
        let deadline: Option<i64> = row.get(6)?;
        let completed: Option<i64> = row.get(7)?;
        let cursor: i64 = row.get(8)?;
        let watch = archive_watch(db, owner, row.get(9)?)?;
        let completion: Option<String> = row.get(10)?;
        let has_completion: bool = row.get(11)?;
        if owner <= 0
            || owner_project != Some(project)
            || created < 0
            || cursor < 0
            || completed.is_some_and(|at| at < 0)
            || !matches!(mode.as_str(), "once" | "persistent")
            || !matches!(state.as_str(), "active" | "resolved" | "canceled")
            || (mode == "persistent"
                && (watch.message_tag.is_some()
                    || deadline.is_some()
                    || state == "resolved"
                    || (watch.agents.is_none() && watch.usage.is_none() && watch.lock.is_none())))
            || (mode == "once" && watch.context_above.is_some())
            || (mode == "once"
                && !deadline.is_some_and(|at| {
                    at.checked_sub(created)
                        .is_some_and(|seconds| (1..=MAX_IDLE_WAIT_SECS as i64).contains(&seconds))
                }))
            || ((state == "active") != (completed.is_none() && !has_completion))
            || ((state != "active") && (completed.is_none() || !has_completion))
        {
            return Err(bad("archive contains invalid subscription registration"));
        }
        if has_completion {
            let cause = archive_cause(
                &completion.ok_or_else(|| bad("archive completion exceeds 16 KiB"))?,
            )?;
            if (state == "canceled") != (cause["kind"] == "canceled") {
                return Err(bad(
                    "archive subscription completion does not match its state",
                ));
            }
        }
    }
    let mut statement = db.prepare(
        "SELECT agent_id,CASE WHEN length(CAST(filter AS BLOB))<=65536 THEN filter END,event_id
         FROM wait_watch_cursors",
    )?;
    let mut saved = statement.query([])?;
    while let Some(row) = saved.next()? {
        let watch = archive_watch(db, row.get(0)?, row.get(1)?)?;
        if row.get::<_, i64>(2)? < 0
            || (watch.agents.is_none()
                && watch.usage.is_none()
                && watch.lock.is_none()
                && watch.message_tag.is_none())
        {
            return Err(bad("archive contains an invalid wait filter cursor"));
        }
    }
    let mut statement = db.prepare(
        "SELECT u.agent,s.agent,u.delivered,u.event_key,
          CASE WHEN length(CAST(u.cause AS BLOB))<=16384 THEN u.cause END
         FROM subscription_updates u LEFT JOIN subscriptions s ON s.id=u.subscription",
    )?;
    let mut saved = statement.query([])?;
    while let Some(row) = saved.next()? {
        let owner: i64 = row.get(0)?;
        let subscription_owner: Option<i64> = row.get(1)?;
        let delivered: i64 = row.get(2)?;
        let key: String = row.get(3)?;
        let cause: Option<String> = row.get(4)?;
        if subscription_owner != Some(owner)
            || !matches!(delivered, 0..=2)
            || key.is_empty()
            || key.len() > 256
        {
            return Err(bad("archive contains an invalid subscription update"));
        }
        archive_cause(&cause.ok_or_else(|| bad("archive subscription cause exceeds 16 KiB"))?)?;
    }
    Ok(())
}

pub(super) fn ceiling(st: &St) -> R<i64> {
    Ok(st
        .db
        .query_row("SELECT coalesce(max(id),0) FROM events", [], |r| r.get(0))?)
}

// Release events predating lock disabling always made a local lock available.
pub(super) const LOCAL_LOCK_AVAILABLE_EVENT: &str =
    "coalesce(json_extract(details,'$.global'),0)=0 AND
     kind IN ('lock.released','lock.expired','lock.enabled') AND
     coalesce(json_extract(details,'$.available'),kind<>'lock.enabled')=1";

pub(super) fn events(
    st: &St,
    owner: i64,
    watch: &AgentWatch,
    after: i64,
    through: i64,
    limit: i64,
    deadline: Option<i64>,
) -> R<Vec<Value>> {
    let (all, ids) = match &watch.agents {
        Some(WaitAgents::All(_)) => (true, None),
        Some(WaitAgents::Selected(ids)) => (false, Some(ids)),
        None => (false, None),
    };
    // A single peer gives an ordered (project,agent,id) range. Otherwise seek
    // by rowid: a project-only index scan revisits history before the cursor.
    // Combined filters also match lock/usage events with unrelated or null agents.
    let source =
        if ids.is_some_and(|ids| ids.len() == 1) && watch.lock.is_none() && watch.usage.is_none() {
            "events INDEXED BY events_agent WHERE agent=json_extract(?5,'$[0]') AND"
        } else {
            "events NOT INDEXED WHERE"
        };
    let u = watch.usage.as_ref();
    // With bundled SQLite, binding the indexed project or LIMIT directly
    // recompiles the statement on each execution. Resolve the owner in SQL
    // and keep the internal page size in the cached query text.
    let sql = format!("SELECT id,at,kind,agent,thread,lock,
      CASE WHEN length(CAST(details AS BLOB))>4096 THEN json_object('summary','Details shortened; read this event with acom history') ELSE details END details
      FROM {source} project=(SELECT project FROM agents WHERE id=?1) AND id>?2 AND id<=?3 AND (?12 IS NULL OR at<?12) AND (
       (((?4 AND agent<>?1) OR agent IN (SELECT value FROM json_each(?5))) AND (
         (kind='agent.state' AND json_extract(details,'$.to') IN (SELECT value FROM json_each(?6)))
         OR (kind='agent.created' AND json_extract(details,'$.state') IN (SELECT value FROM json_each(?6)))
         OR (kind='agent.failed' AND 'crashed' IN (SELECT value FROM json_each(?6)))
         OR (kind='agent.replaced' AND 'replaced' IN (SELECT value FROM json_each(?6)))
         OR (kind='agent.status' AND ?7)))
       OR (lock=?13 AND ((?14 AND kind='shared-lock.available') OR (NOT ?14 AND {LOCAL_LOCK_AVAILABLE_EVENT})))
       OR (?8 IS NOT NULL AND json_extract(details,'$.provider')=?8 AND json_extract(details,'$.window')=?9 AND (
         (kind='usage.reset-due' AND ?10='reset-due') OR (kind='usage.observed' AND (
          (?10='above' AND json_extract(details,'$.used')>?11 AND (json_extract(details,'$.before_used') IS NULL OR json_extract(details,'$.before_used')<=?11))
          OR (?10='below' AND json_extract(details,'$.used')<?11 AND (json_extract(details,'$.before_used') IS NULL OR json_extract(details,'$.before_used')>=?11)))))))
      ORDER BY id LIMIT {limit}");
    let mut statement = st.db.prepare_cached(&sql)?;
    let mut rows = statement.query(params![
        owner,
        after,
        through,
        all,
        ids.map(|ids| json!(ids).to_string()),
        json!(watch.states).to_string(),
        watch.status_text,
        u.map(|u| u.provider.as_str()),
        u.map(|u| u.window.as_str()),
        u.map(|u| u.condition.as_str()),
        u.and_then(|u| u.percent),
        deadline,
        watch.lock.as_ref().map(|l| &l.name),
        watch.lock.as_ref().is_some_and(|l| l.global),
    ])?;
    let mut matches = Vec::new();
    while let Some(row) = rows.next()? {
        let details: Value = serde_json::from_str(&row.get::<_, String>(6)?)
            .map_err(|_| bad("invalid saved history details"))?;
        matches.push(json!({
            "id": row.get::<_, i64>(0)?, "at": row.get::<_, i64>(1)?,
            "kind": row.get::<_, String>(2)?, "agent": row.get::<_, Option<i64>>(3)?,
            "thread": row.get::<_, Option<i64>>(4)?, "lock": row.get::<_, Option<String>>(5)?,
            "details": details
        }));
    }
    Ok(matches)
}

pub(super) fn event_cause(event: &Value) -> Value {
    let details = event["lock"]
        .as_str()
        .map(|name| format!("lock {name} became available; acquire before use"))
        .unwrap_or_else(|| event["details"].to_string());
    let excerpt: String = details.chars().take(300).collect();
    let actor = event["agent"]
        .as_i64()
        .map(|id| format!("agent {id} "))
        .unwrap_or_default();
    json!({"kind":"event","event":event["id"],"agent":event["agent"],"event_kind":event["kind"],
      "summary":format!("Event #{}: {}{} {}{}",event["id"],actor,event["kind"].as_str().unwrap_or(""),excerpt,if details.chars().count()>300 {"…; read acom history"}else{""})})
}

pub(super) fn initial_usage(st: &St, watch: &UsageWatch) -> R<Option<Value>> {
    let current = rows(
        &st.db,
        "SELECT used_pct used,resets_at,at FROM global.usage WHERE provider=?1 AND win=?2",
        params![watch.provider, watch.window],
    )?
    .pop();
    let missing = current.is_none();
    let current = match current {
        Some(value) => Some(value),
        None => rows(&st.db,"SELECT used_pct used,resets_at,at FROM global.usage_observations WHERE provider=?1 AND win=?2",params![watch.provider,watch.window])?.pop(),
    };
    let Some(current) = current else {
        return Ok(None);
    };
    let used = current["used"].as_f64().unwrap_or(0.0);
    let matches = match watch.condition.as_str() {
        "above" => used > watch.percent.unwrap(),
        "below" => used < watch.percent.unwrap(),
        "reset-due" => current["resets_at"].as_i64().is_some_and(|at| at <= now()),
        _ => false,
    };
    Ok(matches.then(||json!({"kind":"usage","provider":watch.provider,"window":watch.window,"used":used,"observed_at":current["at"],"stale":missing,
        "summary":format!("{} {}: last observed usage {}%{}{}",watch.provider,watch.window,used,if missing {"; window absent from latest status"}else{""},if watch.condition=="reset-due" {"; estimated reset is due, recovery is not confirmed"}else{""})})))
}

fn initial_context(
    st: &St,
    subscription: i64,
    owner: i64,
    watch: &AgentWatch,
    limit: i64,
) -> R<()> {
    let peers = serde_json::to_string(&watch.agents).map_err(|_| bad("invalid peers"))?;
    let matches=rows(&st.db,"SELECT a.id,c.value FROM context_observations c JOIN agents a ON a.id=c.agent_id
        WHERE a.id<>?1 AND a.state IN ('working','idle','paused') AND CAST(c.value AS INTEGER)>?2
          AND (json_type(?3)='text' OR a.id IN (SELECT value FROM json_each(?3))) ORDER BY a.id LIMIT 11",params![owner,limit,peers])?;
    if !matches.is_empty() {
        let examples = matches
            .iter()
            .take(10)
            .map(|r| format!("#{} ({})", r["id"], r["value"].as_str().unwrap_or("?")))
            .collect::<Vec<_>>()
            .join(", ");
        let rest = if matches.len() > 10 { " and more" } else { "" };
        enqueue(
            st,
            &row(st, subscription)?,
            "initial-context",
            json!({"kind":"context","summary":format!("Last reported context above {limit} tokens: {examples}{rest}")}),
        )?;
    }
    Ok(())
}

pub(super) fn context_crossing(st: &St, peer: i64, tokens: u64) -> R<()> {
    let Some(high) = i64::try_from(tokens).ok() else {
        return Err(bad("context count out of range"));
    };
    let before = metric_history::context_value(st, peer)?.unwrap_or(0);
    if tokens <= before {
        return Ok(());
    }
    let matches=rows(&st.db,"SELECT id,agent,project,mode,json_extract(watch,'$.context_above') AS threshold
        FROM subscriptions WHERE state='active' AND agent<>?1 AND json_valid(watch) AND json_extract(watch,'$.context_above') IS NOT NULL
        AND json_extract(watch,'$.context_above')>=?2 AND json_extract(watch,'$.context_above')<?3
        AND (json_type(watch,'$.agents')='text' OR ?1 IN (SELECT value FROM json_each(watch,'$.agents')))",params![peer,before,high])?;
    for sub in matches {
        let limit = &sub["threshold"];
        let key = format!("context:{peer}:{}", ceiling(st)?);
        enqueue(
            st,
            &sub,
            &key,
            json!({"kind":"context","agent":peer,"tokens":tokens,"threshold":limit,"summary":format!("Agent #{peer} context crossed above {limit} tokens ({tokens})")}),
        )?;
    }
    Ok(())
}

fn enqueue(st: &St, sub: &Value, key: &str, cause: Value) -> R<()> {
    let id = sub["id"].as_i64().unwrap();
    let agent = sub["agent"].as_i64().unwrap();
    if sub["mode"] == "once" {
        let changed = st.db.execute("UPDATE subscriptions SET state='resolved',completed_at=?2,completion=?3 WHERE id=?1 AND state='active'",params![id,now(),cause.to_string()])?;
        if changed == 0 {
            return Ok(());
        }
    }
    let inserted = st.db.prepare_cached("INSERT OR IGNORE INTO subscription_updates(subscription,agent,at,event_key,cause) VALUES(?1,?2,?3,?4,?5)")?.execute(params![id,agent,now(),key,cause.to_string()])?;
    if inserted > 0 {
        st.event(sub["project"].as_i64().unwrap(),Some(agent),cause["thread"].as_i64(),
            if sub["mode"]=="once" {"subscription.resolved"}else{"subscription.matched"},"acom",
            json!({"subscription":id,"cause":cause,"timeout_canceled":sub["mode"]=="once" && cause["kind"]!="timeout"}))?;
    }
    Ok(())
}

fn row(st: &St, id: i64) -> R<Value> {
    let mut row = rows(&st.db, "SELECT * FROM subscriptions WHERE id=?1", [id])?
        .pop()
        .ok_or_else(|| not_found(format!("no subscription {id}")))?;
    row["watch"] = serde_json::from_str(row["watch"].as_str().unwrap())
        .map_err(|_| bad("invalid saved subscription"))?;
    if let Some(value) = row["completion"].as_str() {
        row["completion"] =
            serde_json::from_str(value).map_err(|_| bad("invalid saved completion"))?;
    }
    Ok(row)
}

pub(super) fn pending(st: &St, agent: i64) -> R<bool> {
    Ok(st.db.query_row("SELECT EXISTS(SELECT 1 FROM subscription_updates u LEFT JOIN update_deliveries d ON d.id=u.delivery_id WHERE u.agent=?1 AND (u.delivered=0 OR d.text IS NOT NULL))",[agent],|r|r.get(0))?)
}

pub(super) fn finish_claims(st: &St, agent: i64, token: Option<&str>, written: bool) -> R<()> {
    let Some(token) = token else { return Ok(()) };
    if written {
        st.db.execute(
            "DELETE FROM subscription_updates WHERE delivered=2 AND id IN
            (SELECT update_id FROM subscription_update_claims WHERE agent=?1 AND token=?2)",
            params![agent, token],
        )?;
    } else {
        st.db.execute("UPDATE subscription_updates SET delivered=CASE WHEN EXISTS(
            SELECT 1 FROM subscriptions s WHERE s.id=subscription_updates.subscription AND s.state='canceled'
        ) THEN 1 ELSE 0 END WHERE delivered=2 AND id IN
            (SELECT update_id FROM subscription_update_claims WHERE agent=?1 AND token=?2)",params![agent,token])?;
    }
    st.db.execute(
        "DELETE FROM subscription_update_claims WHERE agent=?1 AND token=?2",
        params![agent, token],
    )?;
    Ok(())
}

pub(super) fn claim_wait_receipt(st: &St, agent: i64, token: Option<&str>, delivery: i64) -> R<()> {
    let Some(token) = token else { return Ok(()) };
    st.db.execute(
        "UPDATE subscription_updates SET delivered=1,delivery_id=?3 WHERE delivered=2 AND id IN
        (SELECT update_id FROM subscription_update_claims WHERE agent=?1 AND token=?2)",
        params![agent, token, delivery],
    )?;
    st.db.execute(
        "DELETE FROM subscription_update_claims WHERE agent=?1 AND token=?2",
        params![agent, token],
    )?;
    Ok(())
}

pub(super) fn reset_abandoned_claims(st: &St) -> R<()> {
    st.db.execute("UPDATE subscription_updates SET delivered=CASE WHEN EXISTS(
        SELECT 1 FROM subscriptions s WHERE s.id=subscription_updates.subscription AND s.state='canceled'
    ) THEN 1 ELSE 0 END WHERE delivered=2",[])?;
    st.db
        .execute("DELETE FROM subscription_update_claims", [])?;
    Ok(())
}

fn reset_stale_claims(st: &St) -> R<()> {
    for claim in rows(
        &st.db,
        "SELECT agent,token FROM subscription_update_claims WHERE at<=?1
        GROUP BY agent,token ORDER BY min(at) LIMIT 16",
        [now() - 300],
    )? {
        finish_claims(
            st,
            claim["agent"].as_i64().unwrap(),
            claim["token"].as_str(),
            false,
        )?;
    }
    Ok(())
}

/// Called while replaying a project-specific access change, before moving its journal cursor.
pub(super) fn revoke_shared_lock(st: &St, project: i64, name: &str) -> R<()> {
    let cause = json!({"kind":"canceled","summary":format!("your project lost access to global lock {name}")});
    let cause = cause.to_string();
    for sub in rows(
        &st.db,
        "SELECT id,agent,state FROM subscriptions WHERE project=?1 AND state<>'canceled'
         AND json_extract(watch,'$.lock.global')=1 AND json_extract(watch,'$.lock.name')=?2",
        params![project, name],
    )? {
        let id = sub["id"].as_i64().unwrap();
        let owner = sub["agent"].as_i64().unwrap();
        // Keep issued receipts and unrelated matches from a combined watch.
        let stale = st.db.execute(
            "UPDATE subscription_updates SET delivered=1 WHERE subscription=?1 AND delivered IN (0,2)
             AND (json_extract(cause,'$.kind')='lock' OR json_extract(cause,'$.event_kind')='shared-lock.available')",
            [id])?;
        if sub["state"] == "resolved" && stale == 0 {
            continue;
        }
        st.db.execute(
            "UPDATE subscriptions SET state='canceled',completed_at=?2,completion=?3 WHERE id=?1",
            params![id, now(), cause],
        )?;
        st.db.execute("INSERT INTO subscription_updates(subscription,agent,at,event_key,cause) VALUES(?1,?2,?3,'access-revoked',?4)",params![id,owner,now(),cause])?;
        st.event(project,Some(owner),None,"subscription.canceled","acom",
            json!({"subscription":id,"reason":"global lock access removed","lock":name,"canceled_pending":stale}))?;
    }
    st.db.execute(
        "DELETE FROM wait_watch_cursors WHERE agent_id IN (SELECT id FROM agents WHERE project=?1)
        AND json_extract(filter,'$.lock.global')=1 AND json_extract(filter,'$.lock.name')=?2",
        params![project, name],
    )?;
    Ok(())
}

pub(super) fn shared_lock_revocation(
    st: &St,
    project: i64,
    name: &str,
    after: i64,
) -> R<Option<i64>> {
    Ok(st
        .db
        .query_row(
            "SELECT id FROM events NOT INDEXED WHERE id>?1 AND
        project=?2 AND lock=?3 AND kind='shared-lock.access-revoked' ORDER BY id LIMIT 1",
            params![after, project, name],
            |row| row.get(0),
        )
        .optional()?)
}

pub(super) fn process(st: &St) -> R<()> {
    reset_stale_claims(st)?;
    if st.db.query_row("SELECT CASE WHEN EXISTS(SELECT 1 FROM global.account_events WHERE id>(SELECT event_id FROM account_cursor WHERE id=1))
        THEN EXISTS(SELECT 1 FROM subscriptions s WHERE (state='active' OR (state='resolved' AND EXISTS(SELECT 1 FROM subscription_updates u WHERE u.subscription=s.id AND u.delivered=0)))
        AND json_extract(watch,'$.lock.global')=1) ELSE 0 END",[],|r|r.get::<_,bool>(0))? {
        accounts::catch_up(st)?;
    }
    reset_due(st)?;
    super::diagnostics::check(st)?;
    let through = ceiling(st)?;
    for sub in rows(
        &st.db,
        "SELECT s.*,a.state AS owner_state FROM subscriptions s LEFT JOIN agents a ON a.id=s.agent
         WHERE s.state='active' AND (s.mode='once' OR s.cursor<>?1) ORDER BY s.id",
        [through],
    )? {
        let id = sub["id"].as_i64().unwrap();
        let owner = sub["agent"].as_i64().unwrap();
        if sub["owner_state"].is_null() {
            return Err(not_found(format!("no agent {owner}")));
        }
        if sub["owner_state"] == "replaced" {
            continue;
        }
        let watch: AgentWatch = serde_json::from_str(sub["watch"].as_str().unwrap())
            .map_err(|_| bad("invalid saved subscription"))?;
        if watch.context_above.is_some() {
            continue;
        }
        let deadline = sub["deadline"].as_i64();
        if sub["mode"] == "once" {
            let message = st.next_message(owner, deadline, watch.message_tag.as_deref())?;
            let cause=if let Some(message)=message {
                Some(json!({"kind":"message","message":message["id"],"thread":message["thread_id"],"agent":message["sender"],"summary":format!("message #{} in thread #{}",message["id"],message["thread_id"])}))
            } else if let Some(notice)=rows(&st.db,"SELECT id FROM notices WHERE agent_id=?1 AND shown=0 AND delivery<>'next' AND (?2 IS NULL OR at<?2) ORDER BY id LIMIT 1",params![owner,deadline])?.pop() {
                Some(json!({"kind":"notice","notice":notice["id"],"summary":format!("notice #{}",notice["id"])}))
            } else if let Some(change)=rows(&st.db,"SELECT id,kind,thread FROM events WHERE agent=?1 AND id>coalesce((SELECT event_id FROM summary_cursors WHERE agent_id=?1),0) AND kind LIKE 'lock.%' AND (?2 IS NULL OR at<?2) ORDER BY id LIMIT 1",params![owner,deadline])?.pop() {
                Some(json!({"kind":"coordination","event":change["id"],"thread":change["thread"],"summary":format!("your {} update (event #{})",change["kind"].as_str().unwrap_or("coordination"),change["id"])}))
            } else {
                rows(&st.db,"SELECT id FROM update_deliveries WHERE agent_id=?1 AND text IS NOT NULL ORDER BY id LIMIT 1",[owner])?.pop().filter(|_| deadline.is_none_or(|at| now()<at)).map(|receipt|
                    json!({"kind":"delivery","delivery":receipt["id"],"summary":format!("pending notification delivery #{}",receipt["id"])}))
            };
            if let Some(cause) = cause {
                enqueue(st, &sub, "resolved", cause)?;
                continue;
            }
        }
        let candidates = if sub["cursor"].as_i64() == Some(through) {
            Vec::new()
        } else {
            events(
                st,
                owner,
                &watch,
                sub["cursor"].as_i64().unwrap(),
                through,
                51,
                deadline,
            )?
        };
        let mut cursor = through;
        for event in candidates.iter().take(50) {
            enqueue(
                st,
                &sub,
                &format!("event:{}", event["id"]),
                event_cause(event),
            )?;
            if sub["mode"] == "once" {
                break;
            }
        }
        if candidates.len() > 50 {
            cursor = candidates[49]["id"].as_i64().unwrap();
        }
        st.db
            .prepare_cached("UPDATE subscriptions SET cursor=?2 WHERE id=?1 AND cursor<>?2")?
            .execute(params![id, cursor])?;
        if sub["mode"] == "once" && candidates.is_empty() {
            let other=rows(&st.db,"SELECT subscription,cause FROM subscription_updates WHERE agent=?1 AND subscription<>?2 AND delivered=0 AND (?3 IS NULL OR at<?3) ORDER BY id LIMIT 1",params![owner,id,deadline])?.pop();
            if let Some(other) = other {
                let cause: Value = serde_json::from_str(other["cause"].as_str().unwrap())
                    .map_err(|_| bad("invalid saved update"))?;
                let cause = if cause["kind"] == "canceled" {
                    json!({"kind":"subscription","subscription":other["subscription"],
                        "summary":format!("cancellation of subscription #{}",other["subscription"])})
                } else {
                    cause
                };
                enqueue(st, &sub, "resolved", cause)?;
            } else if deadline.is_some_and(|at| at <= now()) {
                enqueue(
                    st,
                    &sub,
                    "resolved",
                    json!({"kind":"timeout","summary":"its timeout"}),
                )?;
            }
        }
    }
    Ok(())
}

pub(super) fn foreground_updates(st: &St, agent: i64, issued_at: i64) -> R<()> {
    for sub in rows(
        &st.db,
        "SELECT * FROM subscriptions WHERE agent=?1 AND mode='once' AND state='active' ORDER BY id",
        [agent],
    )? {
        let cause = if sub["deadline"].as_i64().is_some_and(|at| issued_at >= at) {
            json!({"kind":"timeout","summary":"its timeout"})
        } else {
            json!({"kind":"foreground-wait","at":issued_at,"summary":"updates returned by acom wait"})
        };
        enqueue(st, &sub, "resolved", cause)?;
    }
    Ok(())
}

pub(super) fn take(st: &St, agent: i64, budget: usize) -> R<(String, Vec<i64>, Option<String>)> {
    if budget < 256 {
        return Ok((String::new(), Vec::new(), None));
    }
    let mut lines = Vec::new();
    let mut ids = Vec::new();
    let mut token = None;
    for update in rows(
        &st.db,
        "SELECT u.*,s.mode FROM subscription_updates u JOIN subscriptions s ON s.id=u.subscription WHERE u.agent=?1 AND u.delivered=0 ORDER BY u.id LIMIT 26",
        [agent],
    )? {
        let cause: Value = serde_json::from_str(update["cause"].as_str().unwrap())
            .map_err(|_| bad("invalid saved update"))?;
        let cause = visible_cause(st, cause, agent);
        let summary = cause["summary"].as_str().unwrap_or("an update");
        let text = if cause["kind"] == "canceled" {
            let label = if update["mode"] == "once" {
                "Deferred wait"
            } else {
                "Subscription"
            };
            format!(
                "[acom] {label} #{} canceled: {summary}.",
                update["subscription"]
            )
        } else if update["mode"] == "once" {
            format!(
                "[acom] Deferred wait #{} resolved {}by {}; {}.",
                update["subscription"],
                if cause["kind"] == "timeout" {
                    ""
                } else {
                    "early "
                },
                summary,
                if cause["kind"] == "timeout" {
                    "deadline reached"
                } else {
                    "timeout canceled"
                }
            )
        } else {
            format!(
                "[acom] Subscription #{}: {}.",
                update["subscription"], summary
            )
        };
        lines.push(text);
        if ids.len() >= 25 || json!({"text":lines.join("\n")}).to_string().len() > budget - 220 {
            lines.pop();
            break;
        }
        let id = update["id"].as_i64().unwrap();
        if token.is_none() {
            token = Some(crate::harness::try_new_uuid().map_err(|error| bad(error.to_string()))?);
        }
        st.db.execute(
            "UPDATE subscription_updates SET delivered=2 WHERE id=?1",
            [id],
        )?;
        st.db.execute(
            "INSERT INTO subscription_update_claims(update_id,agent,token,at) VALUES(?1,?2,?3,?4)",
            params![id, agent, token, now()],
        )?;
        ids.push(id);
    }
    let remaining: i64 = st.db.query_row(
        "SELECT count(*) FROM subscription_updates WHERE agent=?1 AND delivered=0",
        [agent],
        |r| r.get(0),
    )?;
    if remaining > 0 {
        lines.push(format!("[acom] {remaining} subscription updates remain; subsequent hooks or turns deliver them. Inspect `acom subscriptions` and `acom history`."));
    }
    Ok((lines.join("\n"), ids, token))
}

pub(super) fn record_wake(st: &St, agent: i64, ids: &[i64]) -> R<()> {
    st.db
        .execute("DELETE FROM subscription_starts WHERE agent=?1", [agent])?;
    if ids.is_empty() {
        return Ok(());
    }
    let mut subscriptions = Vec::new();
    let mut events = Vec::new();
    let mut sources = Vec::new();
    for update in rows(
        &st.db,
        "SELECT subscription,cause FROM subscription_updates WHERE agent=?1 AND EXISTS(SELECT 1 FROM json_each(?2) WHERE value=subscription_updates.id)",
        params![agent, json!(ids).to_string()],
    )? {
        subscriptions.push(update["subscription"].clone());
        let cause: Value = serde_json::from_str(update["cause"].as_str().unwrap())
            .map_err(|_| bad("invalid saved update"))?;
        if cause["kind"] == "event" {
            events.extend(cause["event"].as_i64());
            if cause["event_kind"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("agent."))
            {
                sources.extend(cause["agent"].as_i64().filter(|id| *id > 0 && *id != agent));
            }
        }
    }
    subscriptions.sort_by_key(|v| v.as_i64());
    subscriptions.dedup();
    events.sort();
    events.dedup();
    sources.sort();
    sources.dedup();
    st.event(
        st.agent(agent)?.project,
        Some(agent),
        None,
        "subscription.wake",
        "acom",
        json!({"subscriptions":subscriptions,"events":events,"sources":sources}),
    )
}

pub(super) fn observe_usage(
    st: &St,
    provider: &str,
    win: &str,
    used: f64,
    resets_at: Option<i64>,
) -> R<()> {
    if !(0.0..=100.0).contains(&used) || resets_at.is_some_and(|at| at < 0) {
        return Err(bad(
            "usage percentage must be 0–100 and reset time must be nonnegative",
        ));
    }
    let previous = rows(
        &st.db,
        "SELECT used_pct used,resets_at FROM global.usage_observations WHERE provider=?1 AND win=?2",
        params![provider, win],
    )?
    .pop();
    let previous = match previous {
        Some(value) => Some(value),
        None => rows(
            &st.db,
            "SELECT used_pct used,resets_at FROM global.usage WHERE provider=?1 AND win=?2",
            params![provider, win],
        )?
        .pop(),
    };
    let observed_at = now();
    for table in ["usage", "usage_observations"] {
        st.db.execute(&format!("INSERT OR REPLACE INTO global.{table}(provider,win,used_pct,resets_at,at) VALUES(?1,?2,?3,?4,?5)"),params![provider,win,used,resets_at,observed_at])?;
    }
    if previous
        .as_ref()
        .is_some_and(|p| p["used"].as_f64() == Some(used) && p["resets_at"].as_i64() == resets_at)
    {
        return Ok(());
    }
    let before = previous.as_ref().and_then(|p| p["used"].as_f64());
    let before_reset = previous.as_ref().and_then(|p| p["resets_at"].as_i64());
    accounts::record(
        st,
        "usage.observed",
        json!({"provider":provider,"window":win,"before_used":before,"used":used,"before_reset":before_reset,"resets_at":resets_at}),
    )
}

fn reset_due(st: &St) -> R<()> {
    for usage in rows(&st.db,"SELECT provider,win,resets_at,used_pct,at,stale FROM (
      SELECT provider,win,resets_at,used_pct,at,0 stale FROM global.usage
      UNION ALL SELECT provider,win,resets_at,used_pct,at,1 stale FROM global.usage_observations o
        WHERE NOT EXISTS(SELECT 1 FROM global.usage u WHERE u.provider=o.provider AND u.win=o.win)
      ) known WHERE resets_at<=?1 AND resets_at IS NOT NULL
        AND NOT EXISTS(SELECT 1 FROM usage_reset_notices n WHERE n.provider=known.provider AND n.win=known.win AND n.resets_at=known.resets_at)",[now()])? {
        st.db.execute("INSERT INTO usage_reset_notices(provider,win,resets_at) VALUES(?1,?2,?3)",params![usage["provider"].as_str(),usage["win"].as_str(),usage["resets_at"].as_i64()])?;
        for project in rows(&st.db,"SELECT id FROM projects",[])? {
            st.event(project["id"].as_i64().unwrap(),None,None,"usage.reset-due","acom",json!({"provider":usage["provider"],"window":usage["win"],"resets_at":usage["resets_at"],"used":usage["used_pct"],"observed_at":usage["at"],"stale":usage["stale"]==1,"confirmed":false}))?;
        }
    }
    Ok(())
}

fn visible_cause(st: &St, cause: Value, viewer: i64) -> Value {
    if let Some(thread) = cause["thread"].as_i64()
        && App::require_thread_read(st, thread, viewer).is_err()
    {
        return json!({"kind":cause["kind"],"summary":"a private notification"});
    }
    cause
}

fn visible(st: &St, mut value: Value, viewer: i64) -> R<Value> {
    if viewer < 0 {
        return Err(bad("viewer must be 0 (user) or a positive agent ID"));
    }
    if viewer > 0 && st.agent(viewer)?.project != value["project"] {
        return Err(not_found("no subscription in your project"));
    }
    value["completion"] = visible_cause(st, value["completion"].take(), viewer);
    Ok(value)
}

pub(super) fn summaries(st: &St, agent: i64, viewer: i64) -> R<Value> {
    let active: i64 = st.db.query_row(
        "SELECT count(*) FROM subscriptions WHERE agent=?1 AND state='active'",
        [agent],
        |r| r.get(0),
    )?;
    let pending:i64=st.db.query_row("SELECT count(*) FROM subscription_updates u LEFT JOIN update_deliveries d ON d.id=u.delivery_id WHERE u.agent=?1 AND (u.delivered=0 OR d.text IS NOT NULL)",[agent],|r|r.get(0))?;
    let ids = rows(
        &st.db,
        "SELECT id FROM subscriptions WHERE agent=?1 ORDER BY id DESC LIMIT 5",
        [agent],
    )?;
    let mut items = Vec::new();
    for id in ids {
        let item = visible(st, row(st, id["id"].as_i64().unwrap())?, viewer)?;
        items.push(if item.to_string().len()>1500 {json!({"id":item["id"],"mode":item["mode"],"state":item["state"],"deadline":item["deadline"],"truncated":true})}else{item});
    }
    let total: i64 = st.db.query_row(
        "SELECT count(*) FROM subscriptions WHERE agent=?1",
        [agent],
        |r| r.get(0),
    )?;
    Ok(json!({"active":active,"pending":pending,"items":items,"has_more":total>items.len() as i64}))
}

impl App {
    pub fn subscribe(&self, id: i64, timeout: Option<u64>, options: WaitOptions) -> R<Value> {
        if let Some(seconds) = timeout {
            validate_wait_timeout(seconds, true)?;
        }
        let mut st = self.lock();
        if st.shutting_down || st.agent(id)?.state != "working" {
            return Err(conflict(
                "subscribe requires a working turn and a running server",
            ));
        }
        let watch = Self::normalize_watch(&st, id, &options)?;
        if watch.is_none() && timeout.is_none() {
            return Err(bad(
                "persistent subscriptions need an agent, usage or lock filter",
            ));
        }
        if options.message_tag.is_some() && timeout.is_none() {
            return Err(bad("message_tag requires a one-shot wait"));
        }
        if options.context_above.is_some() && timeout.is_some() {
            return Err(bad("context watches require persistent subscribe"));
        }
        let watch = watch.unwrap_or(AgentWatch {
            context_above: None,
            message_tag: None,
            agents: None,
            states: Vec::new(),
            status_text: false,
            usage: None,
            lock: None,
        });
        let project = st.agent(id)?.project;
        let created = now();
        let mode = if timeout.is_some() {
            "once"
        } else {
            "persistent"
        };
        let result=st.atomic(|st| {
            accounts::catch_up(st)?;
            reset_due(st)?;
            let through=ceiling(st)?;
            if options.after.is_some_and(|after|after<0 || after>through) {return Err(bad("after must be between 0 and the latest event ID"));}
            st.db.execute("INSERT INTO subscriptions(agent,project,mode,watch,created_at,deadline,cursor) VALUES(?1,?2,?3,?4,?5,?6,?7)",params![id,project,mode,json!(watch).to_string(),created,timeout.map(|s|created+s as i64),options.after.unwrap_or(through)])?;
            let subscription=st.db.last_insert_rowid();
            st.event(project,Some(id),None,"subscription.created",&who(id),json!({"subscription":subscription,"mode":mode,"deadline":timeout.map(|s|created+s as i64)}))?;
            if let Some(limit)=watch.context_above{
                initial_context(st,subscription,id,&watch,limit)?;
            }
            if let Some(lock)=&watch.lock && let Some(cause)=st.initial_lock(project,lock)? {
                enqueue(st,&row(st,subscription)?,"initial-lock",cause)?;
            }
            if let Some(usage)=&watch.usage
                && let Some(cause)=initial_usage(st,usage)? {
                enqueue(st,&row(st,subscription)?,"initial",cause)?;
            }
            process(st)?;
            row(st,subscription)
        })?;
        self.cv.notify_all();
        Ok(result)
    }

    pub fn subscriptions_page(&self, agent: i64, viewer: Option<i64>, q: PageQuery) -> R<Value> {
        let st = self.lock();
        let viewer = viewer.unwrap_or(0);
        if viewer < 0 {
            return Err(bad("viewer must be 0 (user) or a positive agent ID"));
        }
        if viewer > 0 && st.agent(viewer)?.project != st.agent(agent)?.project {
            return Err(not_found("no agent in your project"));
        }
        st.agent(agent)?;
        let mut page = self.select_page(
            &st,
            &q,
            &[
                "subscriptions",
                "subscription_updates",
                "thread_access",
                "members",
            ],
            &format!("subscriptions:{agent}:{viewer}"),
            "SELECT * FROM subscriptions WHERE agent=?1",
            &[agent.into()],
            true,
        )?;
        for item in &mut page.items {
            *item = visible(&st, row(&st, item["id"].as_i64().unwrap())?, viewer)?;
        }
        page.finish(&q)
    }

    pub fn subscription_view(&self, id: i64, viewer: Option<i64>) -> R<Value> {
        let st = self.lock();
        visible(&st, row(&st, id)?, viewer.unwrap_or(0))
    }

    pub fn cancel_subscription(&self, id: i64, actor: i64) -> R<Value> {
        let mut st = self.lock();
        let sub = row(&st, id)?;
        if actor > 0 && (sub["agent"] != actor || st.agent(actor)?.state == "replaced") {
            return Err(not_found("only your own subscriptions can be canceled"));
        }
        let result=st.atomic(|st| {
            let canceled=st.db.execute("UPDATE subscription_updates SET delivered=1 WHERE subscription=?1 AND delivered IN (0,2)",[id])?;
            if sub["state"]=="active" {
                st.db.execute("UPDATE subscriptions SET state='canceled',completed_at=?2,completion=?3 WHERE id=?1",params![id,now(),json!({"kind":"canceled","summary":format!("canceled by {}",who(actor))}).to_string()])?;
            }
            if sub["state"]=="active" || canceled>0 {
                st.event(sub["project"].as_i64().unwrap(),sub["agent"].as_i64(),None,"subscription.canceled",&who(actor),json!({"subscription":id,"canceled_pending":canceled}))?;
            }
            let mut result=row(st,id)?;
            result["canceled_pending"]=json!(canceled);
            visible(st,result,actor)
        })?;
        self.cv.notify_all();
        Ok(result)
    }
}

#[cfg(test)]
mod usage_tests {
    use super::*;

    fn app() -> Arc<App> {
        let home = std::env::temp_dir().join(format!(
            "acom-usage-watch-test-{}",
            crate::harness::new_uuid()
        ));
        let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
        app.lock().db.execute_batch("INSERT INTO projects(id,path,name,created_at) VALUES(1,'/usage-test','usage-test',0);
            INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
              VALUES(1,1,'watcher','usage watch fixture','codex','gpt-6-sol','medium','working',0,0);").unwrap();
        app
    }

    fn watch(condition: &str, percent: Option<f64>) -> UsageWatch {
        UsageWatch {
            provider: "codex".into(),
            window: "codex primary".into(),
            condition: condition.into(),
            percent,
        }
    }

    fn usage_options(provider: &str, window: &str) -> WaitOptions {
        WaitOptions {
            usage: Some(UsageWatch {
                provider: provider.into(),
                window: window.into(),
                condition: "above".into(),
                percent: Some(80.0),
            }),
            ..WaitOptions::default()
        }
    }

    #[test]
    fn archive_validation_keeps_dynamic_windows_without_destination_observations() {
        let app = app();
        app.lock()
            .db
            .execute_batch(
                "INSERT INTO global.usage_observations(provider,win,used_pct,at)
               VALUES('codex','custom dynamic window',85,1);",
            )
            .unwrap();
        app.subscribe(1, None, usage_options("codex", "custom dynamic window"))
            .unwrap();
        app.subscribe(1, Some(60), WaitOptions::default()).unwrap();
        let st = app.lock();
        st.db
            .execute_batch("DELETE FROM global.usage; DELETE FROM global.usage_observations;")
            .unwrap();
        let before = st.db.total_changes();
        validate_archive(&st.db).unwrap();
        assert_eq!(st.db.total_changes(), before);
    }

    #[test]
    fn archive_validation_keeps_active_deferred_waits_and_transferred_filters() {
        let app = app();
        let deferred = app
            .subscribe(1, Some(604800), WaitOptions::default())
            .unwrap();
        assert_eq!(deferred["state"], "active");
        app.lock().db.execute_batch(
            "INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
             VALUES(2,1,'Peer','Review','codex','gpt-6-sol','medium','idle',1,0),
                   (3,1,'Successor','Continue','codex','gpt-6-sol','medium','idle',1,0);",
        ).unwrap();
        app.subscribe(
            1,
            None,
            WaitOptions {
                agents: Some(WaitAgents::Selected(vec![2])),
                states: Some(vec!["crashed".into()]),
                ..Default::default()
            },
        )
        .unwrap();
        let st = app.lock();
        let filter = json!({"agents":[2],"states":["crashed"],"status_text":false,"usage":null});
        st.db
            .execute(
                "INSERT INTO wait_watch_cursors(agent_id,filter,event_id) VALUES(1,?1,0)",
                [filter.to_string()],
            )
            .unwrap();
        App::inherit_memberships(&st, 1, 3).unwrap();
        st.db
            .execute("UPDATE agents SET state='replaced' WHERE id=1", [])
            .unwrap();
        validate_archive(&st.db).unwrap();
        controls::validate_archive(&st.db).unwrap();
        assert_eq!(
            row(&st, deferred["id"].as_i64().unwrap()).unwrap()["agent"],
            3
        );
    }

    #[test]
    fn archive_completion_shapes_cover_generated_causes_and_expired_delivery_ids() {
        for cause in [
            json!({"kind":"event","event":1,"agent":null,"event_kind":"usage.observed","summary":"event"}),
            json!({"kind":"message","message":1,"thread":1,"agent":0,"summary":"message"}),
            json!({"kind":"notice","notice":1,"summary":"notice"}),
            json!({"kind":"coordination","event":1,"thread":null,"summary":"lock update"}),
            json!({"kind":"delivery","delivery":1,"summary":"previous receipt"}),
            json!({"kind":"foreground-wait","at":0,"summary":"foreground wait"}),
            json!({"kind":"timeout","summary":"its timeout"}),
            json!({"kind":"canceled","summary":"canceled by user"}),
        ] {
            assert_eq!(archive_cause(&cause.to_string()).unwrap(), cause);
        }
    }

    #[test]
    fn archive_validation_rejects_bad_watches_and_completions_without_writes() {
        let app = app();
        let id = app
            .subscribe(1, None, usage_options("codex", "codex primary"))
            .unwrap()["id"]
            .as_i64()
            .unwrap();
        for value in [
            json!({"agents":null,"states":[],"status_text":false,
                "usage":{"provider":"codex","window":"codex primary","condition":"above","percent":101}}),
            json!({"agents":null,"states":[],"status_text":false,
                "usage":{"provider":"codex","window":"codex primary","condition":"reset","percent":null}}),
            json!({"agents":[1],"states":["idle"],"status_text":false,"usage":null}),
            json!({"agents":[999],"states":["idle"],"status_text":false,"usage":null}),
            json!({"agents":"all","states":["imaginary"],"status_text":false,"usage":null}),
            json!({"agents":null,"states":[],"status_text":false,"usage":null,"ignored":true}),
        ] {
            let st = app.lock();
            st.db
                .execute(
                    "UPDATE subscriptions SET watch=?2 WHERE id=?1",
                    params![id, value.to_string()],
                )
                .unwrap();
            let before = st.db.total_changes();
            assert!(validate_archive(&st.db).is_err(), "{value}");
            assert_eq!(st.db.total_changes(), before);
        }
        let st = app.lock();
        let valid = json!({"agents":null,"states":[],"status_text":false,
            "usage":{"provider":"codex","window":"codex primary","condition":"above","percent":80}});
        st.db
            .execute(
                "UPDATE subscriptions SET watch=?2 WHERE id=?1",
                params![id, valid.to_string()],
            )
            .unwrap();
        for completion in ["{", "null", r#"{"kind":"unknown","summary":"invalid"}"#] {
            st.db.execute("UPDATE subscriptions SET state='canceled',completed_at=1,completion=?2 WHERE id=?1",params![id,completion]).unwrap();
            assert!(validate_archive(&st.db).is_err());
        }
        st.db.execute("UPDATE subscriptions SET state='active',completed_at=NULL,completion=NULL,watch=?2 WHERE id=?1",params![id,"x".repeat(65537)]).unwrap();
        assert!(validate_archive(&st.db).unwrap_err().1.contains("64 KiB"));
    }

    #[test]
    fn archive_validation_checks_saved_wait_filters_and_update_owners() {
        let app = app();
        app.subscribe(1, None, usage_options("codex", "codex primary"))
            .unwrap();
        let st = app.lock();
        let filter = json!({"agents":"all","states":["idle"],"status_text":false,"usage":null});
        st.db
            .execute(
                "INSERT INTO wait_watch_cursors(agent_id,filter,event_id) VALUES(1,?1,0)",
                [filter.to_string()],
            )
            .unwrap();
        validate_archive(&st.db).unwrap();
        st.db
            .execute("UPDATE wait_watch_cursors SET filter='{}'", [])
            .unwrap();
        assert!(validate_archive(&st.db).is_err());
        st.db.execute("DELETE FROM wait_watch_cursors", []).unwrap();
        st.db.execute("INSERT INTO subscription_updates(subscription,agent,at,event_key,cause) VALUES(1,999,1,'event:1',?1)",[json!({"kind":"timeout","summary":"its timeout"}).to_string()]).unwrap();
        assert!(validate_archive(&st.db).is_err());
    }

    #[test]
    fn inferred_reset_watches_reject_without_creating_state() {
        let app = app();
        let before = app.lock().db.total_changes();
        for timeout in [None, Some(60)] {
            let error = app
                .subscribe(
                    1,
                    timeout,
                    WaitOptions {
                        usage: Some(watch("reset", None)),
                        ..Default::default()
                    },
                )
                .unwrap_err();
            assert_eq!(error.0, 400);
            assert!(error.1.contains("reset-due"));
            assert_eq!(app.lock().db.total_changes(), before);
        }
        let accepted = app
            .subscribe(
                1,
                None,
                WaitOptions {
                    usage: Some(watch("reset-due", None)),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(accepted["watch"]["usage"]["condition"], "reset-due");
    }

    #[test]
    fn registration_catches_up_shared_events_before_choosing_its_baseline() {
        let app = app();
        let event = json!({"kind":"usage.observed","details":{"provider":"codex","window":"codex primary","before_used":null,"used":80,"resets_at":null}});
        app.lock()
            .db
            .execute(
                "WITH RECURSIVE seq(id) AS (SELECT 1 UNION ALL SELECT id+1 FROM seq WHERE id<257)
             INSERT INTO global.account_events(at,details) SELECT 0,?1 FROM seq",
                [event.to_string()],
            )
            .unwrap();
        let count = app
            .lock()
            .db
            .query_row("SELECT count(*) FROM events", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap();
        let error = app
            .subscribe(1, None, usage_options("codex", "codex primary"))
            .unwrap_err();
        assert_eq!(error.0, 503);
        assert_eq!(
            app.lock()
                .db
                .query_row(
                    "SELECT event_id FROM account_cursor WHERE id=1",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        assert_eq!(
            app.lock()
                .db
                .query_row("SELECT count(*) FROM subscriptions", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            app.lock()
                .db
                .query_row("SELECT count(*) FROM events", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            count
        );
        app.sync_accounts().unwrap();
        let registered = app
            .subscribe(1, None, usage_options("codex", "codex primary"))
            .unwrap();
        assert_eq!(
            app.lock()
                .db
                .query_row(
                    "SELECT event_id FROM account_cursor WHERE id=1",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            257
        );
        assert_eq!(
            app.lock()
                .db
                .query_row(
                    "SELECT count(*) FROM events WHERE kind='usage.observed'",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            257
        );
        assert_eq!(
            app.lock()
                .db
                .query_row(
                    "SELECT count(*) FROM subscription_updates WHERE subscription=?1",
                    [registered["id"].as_i64().unwrap()],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
    }

    #[test]
    fn claude_display_aliases_match_registered_and_foreground_usage_events() {
        for (alias, canonical) in [
            ("five-hour", "five_hour"),
            ("weekly", "seven_day"),
            ("weekly Fable", "seven_day_fable"),
        ] {
            for timeout in [None, Some(60)] {
                let app = app();
                app.record_usage("claude", canonical, 70.0, None).unwrap();
                let sub = app
                    .subscribe(1, timeout, usage_options("claude", alias))
                    .unwrap();
                assert_eq!(sub["watch"]["usage"]["window"], canonical);
                app.record_usage("claude", canonical, 90.0, None).unwrap();
                let text = app.hook(1).unwrap();
                assert!(text.contains(&format!("#{}", sub["id"])));
                assert!(text.contains(canonical));
                assert!(app.hook(1).unwrap().is_empty());
                assert_eq!(
                    app.subscription_view(sub["id"].as_i64().unwrap(), None)
                        .unwrap()["state"],
                    if timeout.is_some() {
                        "resolved"
                    } else {
                        "active"
                    }
                );
            }

            let app = app();
            app.record_usage("claude", canonical, 70.0, None).unwrap();
            let options = usage_options("claude", alias);
            let normalized = App::normalize_watch(&app.lock(), 1, &options)
                .unwrap()
                .unwrap();
            assert_eq!(normalized.usage.as_ref().unwrap().window, canonical);
            assert_eq!(
                json!(normalized),
                json!(
                    App::normalize_watch(&app.lock(), 1, &usage_options("claude", canonical))
                        .unwrap()
                        .unwrap()
                )
            );
            let foreground = app.clone();
            let worker = std::thread::spawn(move || foreground.wait_for(1, 5, options));
            let deadline = Instant::now() + Duration::from_secs(3);
            while !app.lock().waiting_updates.contains_key(&1) {
                assert!(
                    Instant::now() < deadline,
                    "foreground wait did not register"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            app.record_usage("claude", canonical, 90.0, None).unwrap();
            let batch = worker.join().unwrap().unwrap();
            assert_eq!(batch["timed_out"], false);
            assert!(batch["text"].as_str().unwrap().contains(canonical));
            app.ack_updates(1, batch["delivery_id"].as_i64().unwrap())
                .unwrap();
            let st = app.lock();
            let filters = rows(&st.db, "SELECT filter FROM wait_watch_cursors", []).unwrap();
            assert_eq!(filters.len(), 1);
            let filter: Value =
                serde_json::from_str(filters[0]["filter"].as_str().unwrap()).unwrap();
            assert_eq!(filter["usage"]["window"], canonical);
        }
    }

    #[test]
    fn known_absent_windows_and_exact_provider_scoped_observations_remain_valid() {
        let app = app();
        for (provider, window) in [
            ("claude", "five_hour"),
            ("claude", "seven_day"),
            ("claude", "seven_day_fable"),
            ("codex", "codex primary"),
            ("codex", "codex secondary"),
            ("codex", "codex account limit"),
            ("codex", "account limit"),
        ] {
            let sub = app
                .subscribe(1, None, usage_options(provider, window))
                .unwrap();
            assert_eq!(sub["watch"]["usage"]["window"], window);
            assert_eq!(sub["state"], "active");
        }
        for window in ["custom_Bucket primary", "unusual-window", "limit"] {
            app.record_usage("codex", window, 70.0, None).unwrap();
            app.lock()
                .db
                .execute("DELETE FROM global.usage", [])
                .unwrap();
            let sub = app
                .subscribe(1, None, usage_options("codex", window))
                .unwrap();
            assert_eq!(sub["watch"]["usage"]["window"], window);
            assert!(
                app.subscribe(1, None, usage_options("claude", window))
                    .is_err()
            );
        }
        app.record_usage("codex", "only-current primary", 70.0, None)
            .unwrap();
        app.lock()
            .db
            .execute("DELETE FROM global.usage_observations", [])
            .unwrap();
        assert!(
            app.subscribe(1, None, usage_options("codex", "only-current primary"))
                .is_ok()
        );
        for window in [
            "custom_bucket primary",
            "custom-Bucket primary",
            "five-hour",
            "weekly",
            " codex primary",
            "primary",
            "limit",
        ] {
            assert!(
                app.subscribe(1, None, usage_options("codex", window))
                    .is_err(),
                "unexpected window: {window}"
            );
        }
    }

    #[test]
    fn rejected_window_choices_are_bounded_even_with_many_long_observed_ids() {
        let app = app();
        for index in 0..30 {
            let name = format!("dynamic-{index:02}-{}", "x".repeat(200));
            app.record_usage("codex", &name, 70.0, None).unwrap();
        }
        let error = app
            .subscribe(1, None, usage_options("codex", "unknown"))
            .unwrap_err();
        assert_eq!(error.0, 400);
        assert!(error.1.contains("acom limits"));
        assert!(error.1.contains('…'));
        assert!(error.1.len() < 2000);
    }

    #[test]
    fn unknown_usage_windows_reject_before_registrations_cursors_or_delivery_changes() {
        let app = app();
        app.lock().notice(1, "pending notification").unwrap();
        let batch = app.wait_for(1, 1, WaitOptions::default()).unwrap();
        let snapshot = || {
            let st = app.lock();
            (
                rows(&st.db, "SELECT * FROM subscriptions", []).unwrap(),
                rows(&st.db, "SELECT * FROM events", []).unwrap(),
                rows(&st.db, "SELECT * FROM wait_watch_cursors", []).unwrap(),
                st.pending_delivery(1).unwrap(),
            )
        };
        let before = snapshot();
        for window in ["five_horu", "", " five_hour", "FIVE_HOUR", "five-hour "] {
            for timeout in [None, Some(60)] {
                let error = app
                    .subscribe(1, timeout, usage_options("claude", window))
                    .unwrap_err();
                assert_eq!(error.0, 400);
                assert!(error.1.contains("window"));
                assert_eq!(snapshot(), before);
            }
            let error = app
                .wait_for(1, 1, usage_options("claude", window))
                .unwrap_err();
            assert_eq!(error.0, 400);
            assert_eq!(snapshot(), before);
            assert!(app.lock().waiting_updates.is_empty());
        }
        assert_eq!(app.wait_for(1, 1, WaitOptions::default()).unwrap(), batch);
    }

    #[test]
    fn limits_show_canonical_window_ids_beside_display_labels() {
        let app = app();
        let text = app.lock().limits_text(Some(1)).unwrap();
        for label in [
            "five-hour [five_hour]",
            "weekly [seven_day]",
            "weekly Fable [seven_day_fable]",
        ] {
            assert!(text.contains(label), "missing {label}");
        }
    }

    #[test]
    fn limits_discover_missing_and_observed_windows_without_mixing_providers() {
        let app = app();
        app.record_usage("codex", "custom-bucket primary", 95.0, None)
            .unwrap();
        app.lock()
            .db
            .execute("DELETE FROM global.usage", [])
            .unwrap();
        let limits = app.limits(Some(1)).unwrap();
        let windows = &limits["usage_windows"];
        assert!(
            windows["claude"]
                .as_array()
                .unwrap()
                .contains(&json!("five_hour"))
        );
        assert!(
            windows["claude"]
                .as_array()
                .unwrap()
                .contains(&json!("seven_day_fable"))
        );
        assert!(
            windows["codex"]
                .as_array()
                .unwrap()
                .contains(&json!("codex primary"))
        );
        assert!(
            windows["codex"]
                .as_array()
                .unwrap()
                .contains(&json!("custom-bucket primary"))
        );
        assert!(
            !windows["claude"]
                .as_array()
                .unwrap()
                .contains(&json!("custom-bucket primary"))
        );
        assert!(limits["usage"].as_array().unwrap().is_empty());
        let bounded = bounded_record(limits, None, 512, None).unwrap();
        assert!(bounded["truncated"].as_bool().unwrap_or(false));
        assert!(bounded["next_offset"].as_u64().is_some());
    }

    #[test]
    fn omitted_usage_window_does_not_rearm_a_threshold_crossing() {
        let app = app();
        let reset = Some(now() + 3600);
        app.record_usage("codex", "codex primary", 95.0, reset)
            .unwrap();
        let sub = app
            .subscribe(
                1,
                None,
                WaitOptions {
                    usage: Some(watch("above", Some(80.0))),
                    ..WaitOptions::default()
                },
            )
            .unwrap();
        assert!(
            app.hook(1)
                .unwrap()
                .contains(&format!("Subscription #{}", sub["id"]))
        );
        app.lock()
            .db
            .execute("DELETE FROM global.usage WHERE provider='codex'", [])
            .unwrap();
        assert!(app.hook(1).unwrap().is_empty());
        app.record_usage("codex", "codex primary", 95.0, reset)
            .unwrap();
        assert!(app.hook(1).unwrap().is_empty());
        app.record_usage("codex", "codex primary", 70.0, reset)
            .unwrap();
        assert!(app.hook(1).unwrap().is_empty());
        app.record_usage("codex", "codex primary", 90.0, reset)
            .unwrap();
        assert!(
            app.hook(1)
                .unwrap()
                .contains(&format!("Subscription #{}", sub["id"]))
        );
        assert!(app.hook(1).unwrap().is_empty());
    }

    #[test]
    fn initial_missing_window_reports_last_known_usage_not_zero_or_reset() {
        let app = app();
        app.record_usage("codex", "codex primary", 95.0, Some(now() + 3600))
            .unwrap();
        let st = app.lock();
        st.db.execute("DELETE FROM global.usage", []).unwrap();
        let initial = initial_usage(&st, &watch("above", Some(80.0)))
            .unwrap()
            .unwrap();
        assert_eq!(initial["used"], 95.0);
        assert_eq!(initial["stale"], true);
        assert!(
            initial["summary"]
                .as_str()
                .unwrap()
                .contains("window absent from latest status")
        );
        assert!(
            initial_usage(&st, &watch("below", Some(20.0)))
                .unwrap()
                .is_none()
        );
        assert!(initial_usage(&st, &watch("reset", None)).unwrap().is_none());
    }

    #[test]
    fn missing_window_keeps_only_an_estimated_reset_deadline() {
        let app = app();
        app.record_usage("codex", "codex primary", 95.0, Some(now() - 1))
            .unwrap();
        let st = app.lock();
        st.db.execute("DELETE FROM global.usage", []).unwrap();
        reset_due(&st).unwrap();
        reset_due(&st).unwrap();
        let due =
            App::event_rows(&st, "SELECT * FROM events WHERE kind='usage.reset-due'", []).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0]["details"]["confirmed"], false);
        assert_eq!(due[0]["details"]["stale"], true);
        assert!(initial_usage(&st, &watch("reset", None)).unwrap().is_none());
        assert!(
            initial_usage(&st, &watch("reset-due", None))
                .unwrap()
                .unwrap()["summary"]
                .as_str()
                .unwrap()
                .contains("recovery is not confirmed")
        );
    }

    #[test]
    fn observation_baseline_survives_restart_and_omission_is_not_confirmed_recovery() {
        let app = app();
        let home = app.home.clone();
        app.record_usage("codex", "codex primary", 100.0, None)
            .unwrap();
        app.lock()
            .db
            .execute("DELETE FROM global.usage", [])
            .unwrap();
        drop(app);
        let app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
        let mut st = app.lock();
        st.atomic(|st| observe_usage(st, "codex", "codex primary", 100.0, None))
            .unwrap();
        let observed = App::event_rows(
            &st,
            "SELECT * FROM events WHERE kind='usage.observed' ORDER BY id",
            [],
        )
        .unwrap();
        assert_eq!(observed.len(), 1);
        assert!(observed[0]["details"].get("reset").is_none());
        st.atomic(|st| observe_usage(st, "codex", "codex primary", 0.0, None))
            .unwrap();
        let recovered = App::event_rows(
            &st,
            "SELECT * FROM events WHERE kind='usage.observed' ORDER BY id DESC LIMIT 1",
            [],
        )
        .unwrap();
        assert_eq!(recovered[0]["details"]["before_used"], 100.0);
        assert_eq!(recovered[0]["details"]["used"], 0.0);
        assert!(recovered[0]["details"].get("reset").is_none());
    }
}

#[cfg(test)]
mod subscription_delivery_tests {
    use super::*;

    #[test]
    fn stable_watch_cursor_skips_hot_ticks_but_delivers_later_transition() {
        let app = app(false);
        let sub = app
            .subscribe(
                1,
                None,
                WaitOptions {
                    agents: Some(WaitAgents::Selected(vec![2])),
                    states: Some(vec!["done".into()]),
                    ..Default::default()
                },
            )
            .unwrap();
        let id = sub["id"].as_i64().unwrap();
        let mut st = app.lock();
        let initial = ceiling(&st).unwrap();
        for _ in 0..3 {
            st.atomic(|st| process(st)).unwrap();
        }
        assert_eq!(
            st.db
                .query_row(
                    "SELECT count(*) FROM subscription_updates WHERE subscription=?1",
                    [id],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        st.event(
            1,
            Some(2),
            None,
            "agent.state",
            "acom",
            json!({"to":"done"}),
        )
        .unwrap();
        let event = ceiling(&st).unwrap();
        assert!(event > initial);
        st.atomic(|st| process(st)).unwrap();
        assert_eq!(
            st.db
                .query_row(
                    "SELECT count(*) FROM subscription_updates WHERE subscription=?1",
                    [id],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        st.atomic(|st| process(st)).unwrap();
        assert_eq!(
            st.db
                .query_row(
                    "SELECT count(*) FROM subscription_updates WHERE subscription=?1",
                    [id],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
    }

    #[test]
    fn burst_rolls_back_earlier_deliveries_then_resumes_after_the_fiftieth_match() {
        let app = app(false);
        let options = WaitOptions {
            agents: Some(WaitAgents::Selected(vec![2])),
            status_text: true,
            ..Default::default()
        };
        let persistent = app.subscribe(1, None, options.clone()).unwrap()["id"]
            .as_i64()
            .unwrap();
        let once = app.subscribe(3, Some(600), options).unwrap()["id"]
            .as_i64()
            .unwrap();
        let mut st = app.lock();
        let baseline = ceiling(&st).unwrap();
        st.atomic(|st| {
            for i in 0..51 {
                st.db.execute(
                    "UPDATE agents SET status_text=?1 WHERE id IN (1,2)",
                    [format!("status-{i}")],
                )?;
            }
            Ok(())
        })
        .unwrap();
        let last = ceiling(&st).unwrap();
        let expected = rows(
            &st.db,
            "SELECT id FROM events WHERE agent=2 AND id>?1 ORDER BY id",
            [baseline],
        )
        .unwrap();
        assert_eq!(expected.len(), 51);
        st.db
            .execute_batch(&format!(
                "CREATE TRIGGER fail_late_delivery BEFORE INSERT ON subscription_updates
             WHEN NEW.subscription={once} BEGIN SELECT raise(ABORT,'late delivery failure'); END;"
            ))
            .unwrap();
        let error = st.atomic(|st| process(st)).unwrap_err();
        assert!(error.1.contains("late delivery failure"));
        assert_eq!(ceiling(&st).unwrap(), last);
        for id in [persistent, once] {
            let sub = row(&st, id).unwrap();
            assert_eq!(sub["state"], "active");
            assert_eq!(sub["cursor"], baseline);
        }
        assert!(!pending(&st, 1).unwrap());
        assert!(!pending(&st, 3).unwrap());
        st.db
            .execute_batch("DROP TRIGGER fail_late_delivery")
            .unwrap();
        st.atomic(|st| process(st)).unwrap();
        assert_eq!(row(&st, persistent).unwrap()["cursor"], expected[49]["id"]);
        let resolved = row(&st, once).unwrap();
        assert_eq!(resolved["state"], "resolved");
        assert_eq!(resolved["completion"]["event"], expected[0]["id"]);
        let through = ceiling(&st).unwrap();
        st.atomic(|st| process(st)).unwrap();
        assert_eq!(row(&st, persistent).unwrap()["cursor"], through);
        let delivered = rows(&st.db,
            "SELECT json_extract(cause,'$.event') id FROM subscription_updates WHERE subscription=?1 ORDER BY id",
            [persistent]).unwrap();
        assert_eq!(delivered, expected);
    }

    #[test]
    fn event_ranges_keep_combined_filters_project_scope_and_strict_deadlines() {
        let app = app(false);
        let st = app.lock();
        let start = ceiling(&st).unwrap();
        st.db.execute_batch(r#"INSERT INTO events(project,at,kind,actor,agent,lock,details) VALUES
            (1,8,'agent.created','acom',2,NULL,'{"state":"idle"}'),
            (1,8,'agent.status','acom',1,NULL,'{}'),
            (2,8,'agent.status','acom',2,NULL,'{}'),
            (1,8,'agent.failed','acom',3,NULL,'{}'),
            (1,8,'lock.released','acom',3,'work','{"available":true}'),
            (1,9,'usage.observed','acom',NULL,NULL,'{"provider":"codex","window":"primary","used":80,"before_used":70}'),
            (1,9,'usage.observed','acom',NULL,NULL,'{"provider":"codex","window":"primary","used":81,"before_used":80}'),
            (1,10,'agent.replaced','acom',2,NULL,'{}'),
            (1,11,'agent.status','acom',2,NULL,'{}');"#).unwrap();
        let mut watch = AgentWatch {
            agents: Some(WaitAgents::Selected(vec![2])),
            states: vec!["idle".into(), "crashed".into(), "replaced".into()],
            status_text: true,
            context_above: None,
            message_tag: None,
            usage: None,
            lock: None,
        };
        let offsets = |watch: &AgentWatch, deadline| {
            events(&st, 1, watch, start, start + 8, 51, deadline)
                .unwrap()
                .into_iter()
                .map(|e| e["id"].as_i64().unwrap() - start)
                .collect::<Vec<_>>()
        };
        assert_eq!(offsets(&watch, None), [1, 8]);
        assert_eq!(offsets(&watch, Some(10)), [1]);
        watch.usage = Some(UsageWatch {
            provider: "codex".into(),
            window: "primary".into(),
            condition: "above".into(),
            percent: Some(80.0),
        });
        assert_eq!(offsets(&watch, Some(10)), [1, 7]);
        watch.lock = Some(LockWatch {
            name: "work".into(),
            global: false,
        });
        assert_eq!(offsets(&watch, None), [1, 5, 7, 8]);
        watch.usage = None;
        assert_eq!(offsets(&watch, None), [1, 5, 8]);
        watch.lock = None;
        watch.agents = Some(WaitAgents::Selected(vec![2, 3]));
        assert_eq!(offsets(&watch, None), [1, 4, 8]);
        watch.agents = Some(WaitAgents::All("all".into()));
        assert_eq!(offsets(&watch, None), [1, 4, 8]);
    }

    #[test]
    fn one_shot_deadline_resolves_without_new_events() {
        let app = app(false);
        let sub = app.subscribe(1, Some(60), WaitOptions::default()).unwrap();
        let id = sub["id"].as_i64().unwrap();
        let mut st = app.lock();
        st.db
            .execute(
                "UPDATE subscriptions SET deadline=?2 WHERE id=?1",
                params![id, now() - 1],
            )
            .unwrap();
        st.atomic(|st| process(st)).unwrap();
        let saved = row(&st, id).unwrap();
        assert_eq!(saved["state"], "resolved");
        assert_eq!(saved["completion"]["kind"], "timeout");
    }

    #[test]
    #[ignore = "opt-in synthetic subscription tick benchmark"]
    fn bench_subscription_ticks() {
        use std::time::Instant;

        let app = app(false);
        let watch = json!(AgentWatch {
            context_above: None,
            message_tag: None,
            agents: Some(WaitAgents::Selected(vec![2])),
            states: vec!["done".into()],
            status_text: false,
            usage: None,
            lock: None,
        })
        .to_string();
        let mut st = app.lock();
        let cursor = ceiling(&st).unwrap();
        for _ in 0..500 {
            st.db.execute(
                "INSERT INTO subscriptions(agent,project,mode,watch,created_at,cursor) VALUES(1,1,'persistent',?1,0,?2)",
                params![watch, cursor],
            ).unwrap();
        }

        st.event(
            1,
            Some(2),
            None,
            "agent.status",
            "acom",
            json!({"text":"preexisting"}),
        )
        .unwrap();
        let start = Instant::now();
        st.atomic(|st| process(st)).unwrap();
        eprintln!(
            "subscription benchmark cold initial scan: {:?} / 500 watches",
            start.elapsed()
        );

        let start = Instant::now();
        for _ in 0..20 {
            st.atomic(|st| process(st)).unwrap();
        }
        eprintln!(
            "subscription benchmark hot ticks: {:?} / 20",
            start.elapsed()
        );

        st.event(
            1,
            Some(2),
            None,
            "agent.status",
            "acom",
            json!({"text":"change"}),
        )
        .unwrap();
        let start = Instant::now();
        st.atomic(|st| process(st)).unwrap();
        eprintln!(
            "subscription benchmark cold unmatched event: {:?} / 500 watches",
            start.elapsed()
        );

        let start = Instant::now();
        for i in 0..5 {
            st.event(
                1,
                Some(2),
                None,
                "agent.status",
                "acom",
                json!({"text":format!("churn-{i}")}),
            )
            .unwrap();
            st.atomic(|st| process(st)).unwrap();
        }
        eprintln!(
            "subscription benchmark event churn: {:?} / 5 events x 500 watches",
            start.elapsed()
        );

        st.event(
            1,
            Some(2),
            None,
            "agent.state",
            "acom",
            json!({"to":"done"}),
        )
        .unwrap();
        let start = Instant::now();
        st.atomic(|st| process(st)).unwrap();
        let updates: i64 = st
            .db
            .query_row("SELECT count(*) FROM subscription_updates", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(updates, 500);
        eprintln!(
            "subscription benchmark matching event: {:?} / {updates} updates",
            start.elapsed()
        );
    }

    #[test]
    #[ignore = "opt-in synthetic subscription burst benchmark"]
    fn bench_subscription_ticks_burst() {
        let app = app(false);
        let mut st = app.lock();
        st.atomic(|st| {
            st.db.execute_batch(
                "WITH RECURSIVE peers(id) AS (VALUES(4) UNION ALL SELECT id+1 FROM peers WHERE id<501)
                 INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
                 SELECT id,1,'peer-'||id,'fixture','codex','gpt-6-sol','medium','working',0,0 FROM peers;",
            )?;
            let cursor = ceiling(st)?;
            for peer in 2..=501 {
                let watch = json!(AgentWatch {
                    agents: Some(WaitAgents::Selected(vec![peer])),
                    states: vec!["done".into()],
                    status_text: false,
                    context_above: None,
                    message_tag: None,
                    usage: None,
                    lock: None,
                });
                st.db.execute(
                    "INSERT INTO subscriptions(agent,project,mode,watch,created_at,cursor) VALUES(1,1,'persistent',?1,0,?2)",
                    params![watch.to_string(), cursor],
                )?;
            }
            for i in 0..4 {
                st.db.execute("UPDATE agents SET status_text=?1 WHERE id<>1", [format!("churn-{i}")])?;
            }
            Ok(())
        }).unwrap();
        let tick = |st: &mut St, phase: &str, expected: i64| {
            let start = Instant::now();
            st.atomic(|st| process(st)).unwrap();
            eprintln!(
                "subscription benchmark {phase}: {:?} / 500 distinct watches",
                start.elapsed()
            );
            let count: i64 = st
                .db
                .query_row("SELECT count(*) FROM subscription_updates", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(count, expected);
        };
        tick(&mut st, "2000 unmatched statuses", 0);
        st.db
            .execute("UPDATE agents SET state='done' WHERE id<>1", [])
            .unwrap();
        tick(&mut st, "500 matching transitions", 500);
        tick(&mut st, "500 delivery records", 500);
    }

    fn status_subscription(app: &Arc<App>) {
        app.subscribe(
            1,
            None,
            WaitOptions {
                agents: Some(WaitAgents::Selected(vec![2])),
                status_text: true,
                ..Default::default()
            },
        )
        .unwrap();
        app.lock()
            .db
            .execute("UPDATE agents SET status_text='changed' WHERE id=2", [])
            .unwrap();
    }

    fn update_counts(app: &Arc<App>) -> (i64, i64, i64) {
        app.lock()
            .db
            .query_row(
                "SELECT
            (SELECT count(*) FROM subscription_updates WHERE agent=1 AND delivered=0),
            (SELECT count(*) FROM subscription_updates WHERE agent=1 AND delivered=2),
            (SELECT count(*) FROM subscription_update_claims WHERE agent=1)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
    }

    #[test]
    fn failed_hook_response_replays_the_update_and_success_prunes_it() {
        let app = app(false);
        status_subscription(&app);
        let (text, ranges, delivery) = app.hook_delivery(1).unwrap();
        assert!(text.contains("changed"));
        assert_eq!(update_counts(&app), (0, 1, 1));
        app.finish_delivery(1, &ranges, &delivery, false).unwrap();
        assert_eq!(update_counts(&app), (1, 0, 0));
        assert!(app.hook(1).unwrap().contains("changed"));
        assert_eq!(update_counts(&app), (0, 0, 0));
        assert_eq!(
            app.lock()
                .db
                .query_row(
                    "SELECT count(*) FROM subscription_updates WHERE agent=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
    }

    #[test]
    fn restart_restores_an_unconfirmed_hook_update() {
        let app = app(false);
        status_subscription(&app);
        let (text, _, _delivery) = app.hook_delivery(1).unwrap();
        assert!(text.contains("changed"));
        assert_eq!(update_counts(&app), (0, 1, 1));
        let home = app.home.clone();
        let url = app.url.clone();
        drop(app);
        let restarted = App::open(home, url).unwrap();
        assert_eq!(update_counts(&restarted), (1, 0, 0));
    }

    #[test]
    fn foreground_wait_receipt_replays_until_ack_then_prunes_update() {
        let app = app(false);
        status_subscription(&app);
        let first = app.wait_for(1, 1, WaitOptions::default()).unwrap();
        let id = first["delivery_id"].as_i64().unwrap();
        assert!(first["text"].as_str().unwrap().contains("changed"));
        assert_eq!(update_counts(&app), (0, 0, 0));
        let retained: i64 = app.lock().db.query_row(
            "SELECT count(*) FROM subscription_updates WHERE agent=1 AND delivery_id=?1 AND delivered=1",
            [id], |r| r.get(0)).unwrap();
        assert_eq!(retained, 1);
        let replay = app.wait_for(1, 1, WaitOptions::default()).unwrap();
        assert_eq!(replay["delivery_id"], first["delivery_id"]);
        assert_eq!(replay["text"], first["text"]);
        app.ack_updates(1, id).unwrap();
        app.ack_updates(1, id).unwrap();
        let retained: i64 = app
            .lock()
            .db
            .query_row(
                "SELECT count(*) FROM subscription_updates WHERE agent=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(retained, 0);
    }

    #[test]
    fn canceled_claim_is_not_requeued_after_failed_response() {
        let app = app(false);
        status_subscription(&app);
        let id: i64 = app
            .lock()
            .db
            .query_row("SELECT id FROM subscriptions WHERE agent=1", [], |r| {
                r.get(0)
            })
            .unwrap();
        let (_, ranges, delivery) = app.hook_delivery(1).unwrap();
        assert_eq!(update_counts(&app), (0, 1, 1));
        app.cancel_subscription(id, 1).unwrap();
        app.finish_delivery(1, &ranges, &delivery, false).unwrap();
        assert_eq!(update_counts(&app), (0, 0, 0));
        assert!(app.hook(1).unwrap().is_empty());
    }

    #[test]
    fn failed_prompt_keeps_wait_receipt_and_fresh_update_until_confirmation() {
        let app = app(false);
        status_subscription(&app);
        let receipt = app.wait_for(1, 1, WaitOptions::default()).unwrap();
        let id = receipt["delivery_id"].as_i64().unwrap();
        app.lock()
            .db
            .execute("UPDATE agents SET status_text='fresh' WHERE id=2", [])
            .unwrap();
        let (text, ranges, delivery) = app.lock().atomic(|st| st.take_turn_updates(1)).unwrap();
        assert!(text.contains("changed") && text.contains("fresh"));
        assert_eq!(delivery.receipt, Some(id));
        assert_eq!(update_counts(&app), (0, 1, 1));
        app.finish_delivery(1, &ranges, &delivery, false).unwrap();
        assert_eq!(update_counts(&app), (1, 0, 0));
        assert!(app.lock().pending_delivery(1).unwrap().is_some());
        let (retry, ranges, delivery) = app.lock().atomic(|st| st.take_turn_updates(1)).unwrap();
        assert!(retry.contains("changed") && retry.contains("fresh"));
        app.finish_delivery(1, &ranges, &delivery, true).unwrap();
        assert!(app.lock().pending_delivery(1).unwrap().is_none());
        assert_eq!(update_counts(&app), (0, 0, 0));
        assert_eq!(
            app.lock()
                .db
                .query_row(
                    "SELECT count(*) FROM subscription_updates WHERE agent=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
    }

    #[test]
    fn stale_claim_recovers_after_failed_completion_write() {
        let app = app(false);
        status_subscription(&app);
        let (_, ranges, delivery) = app.hook_delivery(1).unwrap();
        app.lock().db.execute_batch("CREATE TRIGGER block_claim_finish BEFORE DELETE ON subscription_update_claims BEGIN SELECT RAISE(ABORT,'blocked claim finish'); END;").unwrap();
        assert!(app.finish_delivery(1, &ranges, &delivery, true).is_err());
        assert_eq!(update_counts(&app), (0, 1, 1));
        app.lock()
            .db
            .execute_batch("DROP TRIGGER block_claim_finish")
            .unwrap();
        app.lock()
            .db
            .execute("UPDATE subscription_update_claims SET at=?1", [now() - 301])
            .unwrap();
        app.lock().atomic(|st| process(st)).unwrap();
        assert_eq!(update_counts(&app), (1, 0, 0));
        assert!(app.hook(1).unwrap().contains("changed"));
        assert_eq!(update_counts(&app), (0, 0, 0));
    }

    fn app(fake_client: bool) -> Arc<App> {
        use std::os::unix::fs::PermissionsExt;
        let home = std::env::temp_dir().join(format!(
            "acom-subscription-delivery-test-{}",
            crate::harness::new_uuid()
        ));
        let mut app = App::open(home, "http://127.0.0.1:0".into()).unwrap();
        let bin = app.home.join("bin");
        std::fs::create_dir(&bin).unwrap();
        if fake_client {
            let client = bin.join("codex");
            std::fs::write(
                &client,
                format!(
                    "#!/bin/sh\nIFS= read -r first || exit 0\n{{ printf '%s\\n' \"$first\"; /bin/cat; }} > '{}/prompt-delivered'\n",
                    app.home.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&client, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Arc::get_mut(&mut app).unwrap().exe = bin.join("acom");
        {
            let st = app.lock();
            st.db
                .execute(
                    "INSERT INTO projects(id,path,name,created_at) VALUES(1,?1,'delivery-test',0)",
                    [app.home.to_string_lossy()],
                )
                .unwrap();
            st.db.execute_batch("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
              VALUES(1,1,'watcher','subscription delivery fixture','codex','gpt-6-sol','medium','working',0,0),
                    (2,1,'peer','peer fixture','codex','gpt-6-sol','medium','working',0,0),
                    (3,1,'successor','successor fixture','codex','gpt-6-sol','medium','working',0,0);").unwrap();
        }
        app
    }

    fn pending_transition(app: &Arc<App>) -> i64 {
        let sub = app
            .subscribe(
                1,
                None,
                WaitOptions {
                    agents: Some(WaitAgents::Selected(vec![2])),
                    states: Some(vec!["done".into()]),
                    ..WaitOptions::default()
                },
            )
            .unwrap();
        app.lock()
            .db
            .execute("UPDATE agents SET state='done' WHERE id=2", [])
            .unwrap();
        sub["id"].as_i64().unwrap()
    }

    fn private_completion(app: &Arc<App>) -> (i64, i64, i64) {
        let (thread, _) = app
            .create_thread(
                0,
                Some(1),
                ThreadReq {
                    title: "private completion".into(),
                    members: vec!["1".into()],
                    include_user: false,
                    watch: Vec::new(),
                    private: true,
                    joinable: false,
                },
            )
            .unwrap();
        app.hook(1).unwrap();
        let sub = app.subscribe(1, Some(60), WaitOptions::default()).unwrap();
        let id = sub["id"].as_i64().unwrap();
        let message = app.post(0, thread, "private body").unwrap().0;
        assert_eq!(
            app.subscription_view(id, Some(1)).unwrap()["completion"]["message"],
            message
        );
        (id, thread, message)
    }

    #[test]
    fn revoked_shared_lock_cancels_watches_and_wakes_an_idle_subscriber_once() {
        let app = app(true);
        let options = || WaitOptions {
            lock: Some(LockWatch {
                name: "device".into(),
                global: true,
            }),
            ..WaitOptions::default()
        };
        app.lock()
            .db
            .execute(
                "INSERT INTO global.shared_locks(name,about,max_ttl) VALUES('device','device',60)",
                [],
            )
            .unwrap();
        let persistent = app.subscribe(1, None, options()).unwrap()["id"]
            .as_i64()
            .unwrap();
        let deferred = app.subscribe(2, Some(60), options()).unwrap()["id"]
            .as_i64()
            .unwrap();
        {
            let mut st = app.lock();
            st.atomic(|st| revoke_shared_lock(st, 1, "device")).unwrap();
            st.atomic(|st| revoke_shared_lock(st, 1, "device")).unwrap();
            assert_eq!(row(&st, persistent).unwrap()["state"], "canceled");
            assert_eq!(row(&st, deferred).unwrap()["state"], "canceled");
            assert_eq!(
                st.db
                    .query_row(
                        "SELECT count(*) FROM subscription_updates WHERE delivered=0",
                        [],
                        |r| r.get::<_, i64>(0)
                    )
                    .unwrap(),
                2
            );
            st.db
                .execute("UPDATE agents SET state='idle' WHERE id=1", [])
                .unwrap();
        }
        let other = app.subscribe(2, Some(60), WaitOptions::default()).unwrap();
        assert_eq!(other["state"], "resolved");
        assert_eq!(other["completion"]["subscription"], deferred);
        validate_archive(&app.lock().db).unwrap();
        let text = app.wait_updates(2, 1).unwrap()["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            text.contains(&format!("Deferred wait #{deferred} canceled")),
            "{text}"
        );
        assert!(!text.contains("is free"), "{text}");
        app.tick().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Ok(text) = std::fs::read_to_string(app.home.join("prompt-delivered"))
                && text.contains(&format!("Subscription #{persistent} canceled"))
            {
                assert!(text.contains("project lost access to global lock device"));
                break;
            }
            assert!(
                Instant::now() < deadline,
                "idle subscriber never received cancellation"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn foreground_watch_reports_revocation_across_a_fast_regrant() {
        let app = app(false);
        let lock = || LockWatch {
            name: "device".into(),
            global: true,
        };
        let watch = |after| OwnerWatch {
            lock: Some(lock()),
            after,
            agents: None,
            states: None,
            lifecycle: false,
            status_text: false,
            messages: false,
            thread: None,
            limit: 20,
            max_bytes: 4000,
        };
        app.lock().db.execute("INSERT INTO global.shared_locks(name,about,max_ttl,holder) VALUES('device','device',60,2)",[]).unwrap();
        let baseline = app.owner_watch(1, watch(None)).unwrap()["cursor"]
            .as_i64()
            .unwrap();
        let engine = app.clone();
        let wait = std::thread::spawn(move || {
            engine.wait_for(
                1,
                5,
                WaitOptions {
                    lock: Some(lock()),
                    ..Default::default()
                },
            )
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let mut st = app.lock();
            if st.waiting_updates.contains_key(&1) {
                st.atomic(|st| {
                    st.db.execute("INSERT INTO events(project,at,kind,actor,lock,details) VALUES(1,1,'shared-lock.access-revoked','user','device','{}')",[])?;
                    revoke_shared_lock(st,1,"device")?;
                    st.db.execute("UPDATE global.shared_locks SET holder=NULL WHERE name='device'",[])?;
                    st.db.execute("INSERT INTO events(project,at,kind,actor,lock,details) VALUES(1,1,'shared-lock.available','acom','device','{}')",[])?;
                    Ok(())
                }).unwrap();
                break;
            }
            drop(st);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        app.cv.notify_all();
        let batch = wait.join().unwrap().unwrap();
        assert!(
            batch["text"]
                .as_str()
                .unwrap()
                .contains("Wait canceled: your project lost access")
        );
        app.ack_updates(1, batch["delivery_id"].as_i64().unwrap())
            .unwrap();
        let owner = app.owner_watch(1, watch(Some(baseline))).unwrap();
        assert_eq!(owner["events"][0]["kind"], "shared-lock.access-revoked");
        let next = app.owner_watch(1, watch(owner["cursor"].as_i64())).unwrap();
        assert_eq!(next["events"][0]["kind"], "shared-lock.available");
        let fresh = app
            .wait_for(
                1,
                1,
                WaitOptions {
                    lock: Some(lock()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(
            fresh["text"]
                .as_str()
                .unwrap()
                .contains("global lock device is free")
        );
    }

    #[test]
    fn startup_hold_queues_message_for_limit_paused_recipient_until_recovery() {
        let app = app(true);
        let (thread, _) = app
            .new_thread(0, Some(1), "updates", &["1".into()], true, &[])
            .unwrap();
        {
            let mut st = app.lock();
            st.starts_held = true;
            st.db.execute("UPDATE agents SET state='paused',pause_from='idle',pause_reason='limit',paused_at=unixepoch() WHERE id=1",[]).unwrap();
        }
        app.record_usage("codex", "primary", 1.0, None).unwrap();
        let (message, _) = app.post(0, thread, "work after recovery").unwrap();
        app.tick().unwrap();
        {
            let mut st = app.lock();
            assert_eq!(st.agent(1).unwrap().state, "paused");
            assert_eq!(st.pending(1).unwrap(), vec![(message, 0)]);
            st.starts_held = false;
        }
        app.tick().unwrap();
        app.tick().unwrap();
        let st = app.lock();
        assert!(st.pending(1).unwrap().is_empty());
        assert_eq!(
            st.db
                .query_row(
                    "SELECT count(*) FROM events WHERE agent=1 AND kind='agent.turn-started'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
    }

    #[test]
    fn startup_hold_delivers_deferred_deadline_and_pending_message_in_one_turn() {
        let app = app(true);
        let (thread, _) = app
            .new_thread(0, Some(1), "work", &["1".into()], true, &[])
            .unwrap();
        app.hook(1).unwrap();
        let wait = app.subscribe(1, Some(60), WaitOptions::default()).unwrap();
        {
            let mut st = app.lock();
            st.starts_held = true;
            st.db
                .execute_batch(
                    "UPDATE agents SET state='idle' WHERE id=1;
                UPDATE subscriptions SET created_at=unixepoch()-61,deadline=unixepoch()-1;",
                )
                .unwrap();
        }
        app.tick().unwrap();
        assert_eq!(
            app.subscription_view(wait["id"].as_i64().unwrap(), Some(1))
                .unwrap()["state"],
            "resolved"
        );
        app.post(0, thread, "queued work").unwrap();
        for _ in 0..2 {
            app.tick().unwrap();
        }
        {
            let mut st = app.lock();
            assert!(pending(&st, 1).unwrap());
            assert_eq!(st.agent(1).unwrap().state, "idle");
            assert_eq!(st.pending(1).unwrap().len(), 1);
            assert!(st.procs.is_empty());
            st.starts_held = false;
        }
        app.tick().unwrap();
        app.tick().unwrap();
        let st = app.lock();
        assert_eq!(
            st.db
                .query_row("SELECT turns FROM agents WHERE id=1", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert!(st.pending(1).unwrap().is_empty());
        assert!(!pending(&st, 1).unwrap());
    }

    #[test]
    fn subscription_wake_start_failure_preserves_update_and_does_not_spin() {
        let app = app(false);
        pending_transition(&app);
        app.lock()
            .db
            .execute("UPDATE agents SET state='idle' WHERE id=1", [])
            .unwrap();
        assert!(app.tick().unwrap_err().1.contains("can't start codex"));
        for _ in 0..3 {
            app.tick().unwrap();
        }
        let issue = app.issues.read(1).unwrap();
        assert_eq!(issue["code"], "agent.start");
        assert_eq!(issue["agent"], 1);
        assert_eq!(issue["occurrences"], 1);
        assert_eq!(issue["details"]["phase"], "subscription-wake");
        let st = app.lock();
        assert_eq!(st.agent(1).unwrap().state, "crashed");
        assert!(st.procs.is_empty());
        assert!(pending(&st, 1).unwrap());
        assert_eq!(
            st.db
                .query_row(
                    "SELECT count(*) FROM subscription_updates WHERE agent=1 AND delivered=0",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        assert_eq!(
            st.db
                .query_row(
                    "SELECT count(*) FROM events WHERE kind='agent.failed' AND agent=1",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        assert_eq!(
            st.db
                .query_row(
                    "SELECT count(*) FROM events WHERE kind='subscription.wake'",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        assert!(
            st.db
                .query_row(
                    "SELECT error FROM subscription_starts WHERE agent=1",
                    [],
                    |row| row.get::<_, String>(0)
                )
                .unwrap()
                .contains("can't start codex")
        );
    }

    #[test]
    fn post_spawn_database_failure_reaps_child_and_restores_subscription_receipt() {
        let app = app(true);
        pending_transition(&app);
        let batch = app.wait_for(1, 1, WaitOptions::default()).unwrap();
        let delivery = batch["delivery_id"].as_i64().unwrap();
        {
            let st = app.lock();
            st.db.execute_batch("UPDATE agents SET state='idle' WHERE id=1;
                CREATE TRIGGER reject_subscription_start BEFORE UPDATE OF turns ON agents WHEN NEW.id=1
                BEGIN SELECT RAISE(ABORT,'subscription post-spawn failure'); END;").unwrap();
        }
        assert!(
            app.tick()
                .unwrap_err()
                .1
                .contains("subscription post-spawn failure")
        );
        let st = app.lock();
        assert_eq!(st.agent(1).unwrap().state, "crashed");
        assert!(st.procs.is_empty());
        assert_eq!(
            st.pending_delivery(1).unwrap(),
            Some((delivery, batch["text"].as_str().unwrap().into()))
        );
        assert!(pending(&st, 1).unwrap());
        assert_eq!(
            st.db
                .query_row("SELECT turns FROM agents WHERE id=1", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            st.db
                .query_row(
                    "SELECT count(*) FROM events WHERE kind='subscription.wake'",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        assert!(
            !app.home.join("prompt-delivered").exists(),
            "an uncommitted child must not receive its task"
        );
    }

    #[test]
    fn replacement_transfers_pending_subscription_receipt_and_rolls_back_consumption() {
        let app = app(false);
        let subscription = pending_transition(&app);
        let batch = app.wait_for(1, 1, WaitOptions::default()).unwrap();
        let delivery = batch["delivery_id"].as_i64().unwrap();
        {
            let mut st = app.lock();
            st.atomic(|st| {
                App::inherit_memberships(st, 1, 3)?;
                st.set_state(1, "replaced")
            })
            .unwrap();
            assert!(!pending(&st, 1).unwrap());
            assert!(pending(&st, 3).unwrap());
            assert_eq!(row(&st, subscription).unwrap()["agent"], 3);
            let failed: R<()> = st.atomic(|st| {
                let (text, _, _) = st.take_turn_updates(3)?;
                assert!(text.contains(&format!("Recovered delivery #{delivery}")));
                assert!(text.contains(&format!("Subscription #{subscription}")));
                Err(bad("subscription startup rollback fixture"))
            });
            assert!(failed.is_err());
            assert_eq!(
                st.pending_delivery(3).unwrap(),
                Some((delivery, batch["text"].as_str().unwrap().into()))
            );
            assert!(pending(&st, 3).unwrap());
            assert_eq!(
                st.db
                    .query_row(
                        "SELECT count(*) FROM events WHERE kind='subscription.wake'",
                        [],
                        |row| row.get::<_, i64>(0)
                    )
                    .unwrap(),
                0
            );
            let (text, ranges, claimed) = st.atomic(|st| st.take_turn_updates(3)).unwrap();
            assert!(text.contains(&format!("Recovered delivery #{delivery}")));
            st.atomic(|st| st.finish_delivery_inner(3, &ranges, &claimed, true))
                .unwrap();
            assert!(!pending(&st, 3).unwrap());
            assert_eq!(
                st.db
                    .query_row(
                        "SELECT count(*) FROM events WHERE kind='subscription.wake' AND agent=3",
                        [],
                        |row| row.get::<_, i64>(0)
                    )
                    .unwrap(),
                1
            );
        }
        assert!(app.hook(3).unwrap().is_empty());
    }

    #[test]
    fn cancellation_does_not_reveal_an_inaccessible_private_completion() {
        let app = app(false);
        let (id, thread, message) = private_completion(&app);
        app.remove_members(thread, &["1".into()], 0).unwrap();
        let view = app.subscription_view(id, Some(1)).unwrap();
        assert!(view["completion"].get("thread").is_none());
        let canceled = app.cancel_subscription(id, 1).unwrap();
        assert!(canceled["completion"].get("thread").is_none());
        assert!(canceled["completion"].get("message").is_none());
        assert_eq!(
            app.subscription_view(id, None).unwrap()["completion"]["message"],
            message,
            "the user retains full visibility"
        );
    }

    #[test]
    fn queued_private_completion_is_redacted_if_access_changes_before_delivery() {
        let app = app(false);
        let (id, thread, message) = private_completion(&app);
        app.remove_members(thread, &["1".into()], 0).unwrap();
        let text = app.hook(1).unwrap();
        assert!(text.contains(&format!("Deferred wait #{id}")));
        assert!(text.contains("a private notification"));
        assert!(!text.contains(&format!("message #{message}")));
        assert!(!text.contains(&format!("thread #{thread}")));
        assert!(text.contains("timeout canceled"));
        assert!(app.hook(1).unwrap().is_empty());
    }

    #[test]
    fn already_issued_private_receipt_remains_immutable_after_access_changes() {
        let app = app(false);
        let (_, thread, message) = private_completion(&app);
        let batch = app.wait_for(1, 1, WaitOptions::default()).unwrap();
        assert!(
            batch["text"]
                .as_str()
                .unwrap()
                .contains(&format!("message #{message}"))
        );
        app.remove_members(thread, &["1".into()], 0).unwrap();
        assert_eq!(app.wait_for(1, 1, WaitOptions::default()).unwrap(), batch);
        app.ack_updates(1, batch["delivery_id"].as_i64().unwrap())
            .unwrap();
    }

    #[test]
    fn a_different_foreground_watch_resolves_deferred_wait_in_the_same_receipt() {
        let app = app(false);
        let sub = app
            .subscribe(
                1,
                Some(60),
                WaitOptions {
                    agents: Some(WaitAgents::Selected(vec![2])),
                    states: Some(vec!["done".into()]),
                    ..WaitOptions::default()
                },
            )
            .unwrap();
        let id = sub["id"].as_i64().unwrap();
        app.lock()
            .db
            .execute("UPDATE agents SET state='done' WHERE id=3", [])
            .unwrap();
        let batch = app
            .wait_for(
                1,
                1,
                WaitOptions {
                    agents: Some(WaitAgents::Selected(vec![3])),
                    states: Some(vec!["done".into()]),
                    after: Some(0),
                    ..WaitOptions::default()
                },
            )
            .unwrap();
        let text = batch["text"].as_str().unwrap();
        assert!(text.contains(&format!(
            "Deferred wait #{id} resolved early by updates returned by acom wait"
        )));
        assert!(text.contains("timeout canceled"));
        assert!(text.contains("agent 3 agent.state"));
        assert_eq!(
            app.subscription_view(id, Some(1)).unwrap()["state"],
            "resolved"
        );
        app.ack_updates(1, batch["delivery_id"].as_i64().unwrap())
            .unwrap();
        assert!(
            app.hook(1).unwrap().is_empty(),
            "the same completion must not require another hook or turn"
        );
    }

    #[test]
    fn foreground_completion_and_watch_cursor_roll_back_if_receipt_storage_fails() {
        let app = app(false);
        let sub = app
            .subscribe(
                1,
                Some(60),
                WaitOptions {
                    agents: Some(WaitAgents::Selected(vec![2])),
                    states: Some(vec!["done".into()]),
                    ..WaitOptions::default()
                },
            )
            .unwrap();
        let id = sub["id"].as_i64().unwrap();
        app.lock()
            .db
            .execute_batch(
                "UPDATE agents SET state='done' WHERE id=3;
            CREATE TRIGGER reject_foreground_receipt BEFORE INSERT ON update_deliveries
              BEGIN SELECT RAISE(ABORT,'foreground receipt failure'); END;",
            )
            .unwrap();
        let options = WaitOptions {
            agents: Some(WaitAgents::Selected(vec![3])),
            states: Some(vec!["done".into()]),
            after: Some(0),
            ..WaitOptions::default()
        };
        assert!(
            app.wait_for(1, 1, options.clone())
                .unwrap_err()
                .1
                .contains("foreground receipt failure")
        );
        {
            let st = app.lock();
            assert_eq!(row(&st, id).unwrap()["state"], "active");
            assert!(!pending(&st, 1).unwrap());
            assert_eq!(
                st.db
                    .query_row(
                        "SELECT count(*) FROM wait_watch_cursors WHERE agent_id=1",
                        [],
                        |row| row.get::<_, i64>(0)
                    )
                    .unwrap(),
                0
            );
            assert_eq!(
                st.db
                    .query_row(
                        "SELECT count(*) FROM events WHERE kind='subscription.resolved'",
                        [],
                        |row| row.get::<_, i64>(0)
                    )
                    .unwrap(),
                0
            );
            st.db
                .execute_batch("DROP TRIGGER reject_foreground_receipt")
                .unwrap();
        }
        let batch = app.wait_for(1, 1, options).unwrap();
        assert!(
            batch["text"]
                .as_str()
                .unwrap()
                .contains(&format!("Deferred wait #{id}"))
        );
        app.ack_updates(1, batch["delivery_id"].as_i64().unwrap())
            .unwrap();
        assert!(app.hook(1).unwrap().is_empty());
    }

    #[test]
    fn foreground_updates_at_the_deadline_and_old_untimed_receipts_are_timeouts() {
        let app = app(false);
        let sub = app.subscribe(1, Some(60), WaitOptions::default()).unwrap();
        let id = sub["id"].as_i64().unwrap();
        {
            let mut st = app.lock();
            let deadline = now();
            st.db
                .execute(
                    "UPDATE subscriptions SET deadline=?2 WHERE id=?1",
                    params![id, deadline],
                )
                .unwrap();
            st.atomic(|st| foreground_updates(st, 1, deadline)).unwrap();
            assert_eq!(row(&st, id).unwrap()["completion"]["kind"], "timeout");
        }
        app.hook(1).unwrap();
        let sub = app.subscribe(1, Some(60), WaitOptions::default()).unwrap();
        let id = sub["id"].as_i64().unwrap();
        {
            let mut st = app.lock();
            st.db
                .execute(
                    "UPDATE subscriptions SET deadline=?2 WHERE id=?1",
                    params![id, now() - 1],
                )
                .unwrap();
            st.db.execute("INSERT INTO update_deliveries(agent_id,text) VALUES(1,'already issued receipt without timestamp')",[]).unwrap();
            st.atomic(|st| process(st)).unwrap();
            assert_eq!(row(&st, id).unwrap()["completion"]["kind"], "timeout");
            assert_eq!(
                st.pending_delivery(1).unwrap().unwrap().1,
                "already issued receipt without timestamp"
            );
        }
    }
}
