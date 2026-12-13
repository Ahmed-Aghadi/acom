use super::*;

mod limits;
pub(super) use limits::{covers_limits, validate_limits};

pub(super) const MAX_GUIDANCE_POLICY_BYTES: u32 = 10 * 1024 * 1024;
// The CLI and compact hook use ureq's 10 MiB JSON response limit. Reserve
// room for both wake filters in a preference receipt, or up to 9,500 raw
// bytes of other compact guidance (six bytes per byte when JSON-escaped),
// plus the built-in reminder, attribution and response envelope.
const MAX_ENCODED_GUIDANCE_BYTES: usize = MAX_GUIDANCE_POLICY_BYTES as usize - 64 * 1024;

pub(super) const SCHEMA:&str="
CREATE TABLE IF NOT EXISTS preferences (
 agent INTEGER NOT NULL REFERENCES agents(id),kind TEXT NOT NULL,author INTEGER NOT NULL,body TEXT NOT NULL,
 PRIMARY KEY(agent,kind));
CREATE TABLE IF NOT EXISTS wake_rules (
 project INTEGER NOT NULL, audience TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(project,audience));
CREATE TABLE IF NOT EXISTS quiet_messages (
 agent INTEGER NOT NULL,message INTEGER NOT NULL,source TEXT NOT NULL, PRIMARY KEY(agent,message));
CREATE INDEX IF NOT EXISTS quiet_message ON quiet_messages(message,agent);";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Guidance {
    occasions: Vec<Occasion>,
    text: String,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    #[serde(default)]
    senders: Vec<i64>,
    #[serde(default)]
    threads: Vec<i64>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    untagged: Option<bool>,
}

impl Filter {
    fn accepts_untagged(&self) -> bool {
        self.untagged.unwrap_or(self.tags.is_empty())
    }

    fn accepts(&self, thread: i64, sender: i64, tags: &[String]) -> bool {
        (self.senders.is_empty() || self.senders.contains(&sender))
            && (self.threads.is_empty() || self.threads.contains(&thread))
            && if tags.is_empty() {
                self.accepts_untagged()
            } else {
                self.tags.is_empty() || tags.iter().any(|tag| self.tags.contains(tag))
            }
    }
}

fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

fn decode<T: serde::de::DeserializeOwned>(value: &Value) -> R<T> {
    if !value.is_object() {
        return Err(bad("preferences and preference limits must be objects"));
    }
    T::deserialize(value).map_err(|e| bad(format!("invalid preferences: {e}")))
}

enum Preference {
    Guidance(Guidance),
    Wake(Filter),
}

impl Preference {
    fn decode(kind: &str, value: &Value) -> R<Self> {
        match kind {
            "guidance" => Ok(Self::Guidance(decode(value)?)),
            "wake" => Ok(Self::Wake(decode(value)?)),
            _ => Err(bad("unknown preference")),
        }
    }

    fn proposed(db: &Connection, project: i64, kind: &str, value: &Value) -> R<Self> {
        let proposed = Self::decode(kind, value)?;
        // Older stored filters used null as the default. New rules can omit the
        // key or set an explicit boolean.
        if matches!(proposed, Self::Wake(_)) && value.get("untagged").is_some_and(Value::is_null) {
            return Err(bad("untagged must be a boolean when supplied"));
        }
        proposed.validate(db, project)?;
        Ok(proposed)
    }

    fn validate(&self, db: &Connection, project: i64) -> R<()> {
        match self {
            Self::Guidance(g) => {
                guidance::validate_occasions(&g.occasions)?;
                if g.text.trim().is_empty() {
                    return Err(bad("additional instructions need nonblank text"));
                }
                if encoded_text_bytes(&g.text) > MAX_ENCODED_GUIDANCE_BYTES {
                    return Err(bad(format!(
                        "additional instructions exceed the JSON transport budget of {MAX_ENCODED_GUIDANCE_BYTES} bytes"
                    )));
                }
            }
            Self::Wake(f) => {
                message_search::validate_tags(&f.tags)?;
                validate_ids(db, project, "agents", &f.senders)?;
                validate_ids(db, project, "threads", &f.threads)?;
            }
        }
        Ok(())
    }

    fn equivalent(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Guidance(a), Self::Guidance(b)) => {
                a.text == b.text && limits::same_members(&a.occasions, &b.occasions)
            }
            (Self::Wake(a), Self::Wake(b)) => {
                a.untagged == b.untagged
                    && limits::same_members(&a.senders, &b.senders)
                    && limits::same_members(&a.threads, &b.threads)
                    && limits::same_members(&a.tags, &b.tags)
            }
            _ => false,
        }
    }
}

fn encoded_text_bytes(text: &str) -> usize {
    // Count the JSON string without allocating an escaped copy.
    2 + text
        .bytes()
        .map(|byte| match byte {
            b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 8 | 12 => 2,
            0..=31 => 6,
            _ => 1,
        })
        .sum::<usize>()
}

fn validate_ids(db: &Connection, project: i64, table: &str, ids: &[i64]) -> R<()> {
    if ids.is_empty() {
        return Ok(());
    }
    if ids.len() > 100 {
        return Err(bad(
            "a wake filter supports up to 100 senders and 100 threads",
        ));
    }
    let mut lookup = db.prepare(&format!("SELECT 1 FROM {table} WHERE project=?1 AND id=?2"))?;
    for (index, id) in ids.iter().enumerate() {
        if *id <= 0 || ids[..index].contains(id) || !lookup.exists(params![project, id])? {
            return Err(bad(format!("invalid or duplicate {table} ID {id}")));
        }
    }
    Ok(())
}

fn validate_policy(st: &St, project: i64, guidance: &Guidance) -> R<()> {
    let limits = st.settings_for(Some(project)).preference_limits;
    for (cap, applies, occasion) in [
        (limits.guidance_bytes, true, "additional instructions"),
        (
            limits.compact_bytes,
            guidance.occasions.contains(&Occasion::Compact),
            "after-compaction instructions",
        ),
    ] {
        if let Some(cap) = cap
            && applies
            && guidance.text.len() > cap as usize
        {
            return Err(bad(format!("{occasion} must be at most {cap} UTF-8 bytes")));
        }
    }
    Ok(())
}

pub(super) fn validate_archive(db: &Connection) -> R<()> {
    let mut s = db.prepare(
        "SELECT a.project,p.kind,CASE WHEN length(CAST(p.body AS BLOB))<=?1 THEN p.body END
           FROM preferences p JOIN agents a ON a.id=p.agent
         UNION ALL SELECT project,'wake',CASE WHEN length(CAST(body AS BLOB))<=?1 THEN body END
           FROM wake_rules",
    )?;
    let mut records = s.query([MAX_GUIDANCE_POLICY_BYTES])?;
    while let Some(row) = records.next()? {
        let body: Option<String> = row.get(2)?;
        let value = crate::server::parse_json(
            &body.ok_or_else(|| bad("archived preference exceeds the transport budget"))?,
        )?;
        Preference::decode(&row.get::<_, String>(1)?, &value)?.validate(db, row.get(0)?)?;
    }
    if db.query_row("SELECT EXISTS(SELECT 1 FROM preferences p LEFT JOIN agents a ON p.agent=a.id LEFT JOIN agents b ON b.id=p.author
        WHERE a.id IS NULL OR a.state='replaced' OR (p.author<>0 AND b.project IS NOT a.project))",[],|r|r.get::<_,bool>(0))?{
        return Err(bad("invalid archived preference owner"));
    }
    Ok(())
}

pub(super) fn addition(
    st: &St,
    agent: i64,
    occasion: Occasion,
    alongside_launch: bool,
) -> R<Option<(String, String)>> {
    let Some((author, body)) = stored(st, agent, "guidance")? else {
        return Ok(None);
    };
    let g: Guidance = decode(&body)?;
    if !g.occasions.contains(&occasion)
        || (alongside_launch && g.occasions.contains(&Occasion::Launch))
    {
        return Ok(None);
    }
    Ok(Some((
        if author == 0 {
            "Owner".into()
        } else {
            format!("Agent #{author} (owner instructions take precedence)")
        },
        g.text,
    )))
}

fn stored(st: &St, agent: i64, kind: &str) -> R<Option<(i64, Value)>> {
    let row: Option<(i64, String)> = st
        .db
        .query_row(
            "SELECT author,body FROM preferences WHERE agent=?1 AND kind=?2",
            params![agent, kind],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    row.map(|(by, s)| {
        serde_json::from_str(&s)
            .map(|v| (by, v))
            .map_err(|_| bad("invalid stored preference"))
    })
    .transpose()
}

fn effective(st: &St, a: &Agent) -> R<Option<(String, Value)>> {
    let local = stored(st, a.id, "wake")?;
    if let Some((0, body)) = local {
        return Ok(Some(("Owner · this agent".into(), body)));
    }
    if let Some((audience,body))=st.db.query_row("SELECT audience,body FROM wake_rules WHERE project=?1 AND (audience='' OR audience=?2) ORDER BY length(audience) DESC LIMIT 1",
        params![a.project,a.grp],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?{
        let source=if audience.is_empty(){"Project".into()}else{format!("Group {audience}")};
        return Ok(Some((source,serde_json::from_str(&body).map_err(|_|bad("invalid stored wake rule"))?)))
    }
    Ok(local.map(|(id, body)| (format!("Agent #{id}"), body)))
}

pub(super) fn route(
    st: &St,
    thread: i64,
    mid: i64,
    sender: i64,
    tags: &[String],
    reopen: Option<i64>,
) -> R<()> {
    if sender==0 || !st.db.query_row("SELECT EXISTS(SELECT 1 FROM wake_rules) OR EXISTS(SELECT 1 FROM preferences WHERE kind='wake')",[],|r|r.get::<_,bool>(0))? {return Ok(())}
    let mut members = st.db.prepare(
        "SELECT agent_id FROM members WHERE thread_id=?1 AND agent_id>0 AND agent_id<>?2",
    )?;
    for id in members.query_map(params![thread, sender], |r| r.get::<_, i64>(0))? {
        let id = id?;
        if reopen != Some(id)
            && let Some((source, body)) = effective(st, &st.agent(id)?)?
            && !decode::<Filter>(&body)?.accepts(thread, sender, tags)
        {
            st.db.execute(
                "INSERT INTO quiet_messages VALUES(?1,?2,?3)",
                params![id, mid, source],
            )?;
        }
    }
    Ok(())
}

fn editor_limits(
    st: &St,
    a: &Agent,
    actor: i64,
    kind: &str,
    initial: bool,
) -> R<Vec<Option<Value>>> {
    if a.state == "replaced" {
        return Err(conflict("a replaced agent cannot receive preferences"));
    }
    if actor == 0 {
        return Ok(vec![None]);
    }
    let controller = st.agent(actor)?;
    // Only the scheduler can execute an initial request from an idle launcher.
    let valid = if initial {
        actor == a.launched_by && matches!(controller.state.as_str(), "idle" | "working")
    } else {
        controller.state == "working"
            && (actor != a.id
                || (!controller.done_req
                    && !st.shutting_down
                    && !st.stopping_agents.contains(&actor)
                    && !st.procs.get(&actor).is_some_and(|p| p.stopping)))
    };
    if !valid {
        return Err(Fail(
            403,
            "the controller cannot set this preference in its current state".into(),
        ));
    }
    let action = if initial {
        "initial"
    } else if actor == a.id {
        "self"
    } else {
        "edit"
    };
    let limits =
        controls::matching_preferences(st, actor, a.id, &format!("{action}-{kind}"), &a.state)?;
    let owner_controlled: bool = st.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM preferences WHERE agent=?1 AND kind=?2 AND author=0)
             OR (?2='wake' AND EXISTS(SELECT 1 FROM wake_rules WHERE project=?3 AND (audience='' OR audience=?4)))",
        params![a.id, kind, a.project, a.grp],
        |row| row.get(0),
    )?;
    if owner_controlled {
        return Err(Fail(
            403,
            "this preference is controlled by the owner".into(),
        ));
    }
    Ok(limits)
}

fn snapshot(st: &St, a: &Agent, actor: i64) -> R<Value> {
    let mut data = json!({"agent":a.id});
    let mut rights = vec![];
    for kind in ["wake", "guidance"] {
        if actor != 0 && actor != a.id {
            match editor_limits(st, a, actor, kind, false) {
                Err(Fail(403, _)) => continue,
                other => other?,
            };
        }
        rights.push(kind);
        if let Some((author, body)) = stored(st, a.id, kind)? {
            data[kind] = json!({"author":author,"value":body});
        }
    }
    if rights.is_empty() {
        return Err(Fail(403, "no access to these preferences".into()));
    }
    if rights.contains(&"wake")
        && let Some((source, body)) = effective(st, a)?
    {
        data["effective_wake"] = json!({"source":source,"value":body});
    }
    if rights.contains(&"guidance") {
        data["preference_limits"] = json!(st.settings_for(Some(a.project)).preference_limits);
    }
    data["visible"] = json!(rights);
    data["version"] = json!(fingerprint(format!(
        "{}:{actor}:{data}",
        st.db.path().unwrap_or_default()
    )));
    Ok(data)
}

pub(super) fn apply(
    st: &St,
    id: i64,
    by: i64,
    patch: &Value,
    initial: bool,
    notify: bool,
) -> R<()> {
    let a = st.agent(id)?;
    let fields = patch
        .as_object()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| bad("provide at least one preference"))?;
    let mut changed = false;
    for (kind, body) in fields {
        if !matches!(kind.as_str(), "guidance" | "wake") {
            return Err(bad("unknown preference"));
        }
        let grants = editor_limits(st, &a, by, kind, initial)?;
        let previous = stored(st, id, kind)?;
        let old = previous
            .as_ref()
            .map(|(_, body)| Preference::decode(kind, body))
            .transpose()?;
        if initial && body.is_null() {
            return Err(bad("cannot clear a preference at launch"));
        }
        let new = (!body.is_null())
            .then(|| Preference::proposed(&st.db, a.project, kind, body))
            .transpose()?;
        if let Some(proposed) = &new {
            match proposed {
                Preference::Guidance(g) => validate_policy(st, a.project, g)?,
                Preference::Wake(f) if by != 0 => {
                    for tid in &f.threads {
                        App::require_thread_read(st, *tid, by)?;
                        App::require_thread_read(st, *tid, id)?;
                    }
                }
                _ => {}
            }
        }
        limits::check_change(&grants, old.as_ref(), new.as_ref())?;
        if body.is_null() {
            if previous.is_none() {
                continue;
            }
            st.db.execute(
                "DELETE FROM preferences WHERE agent=?1 AND kind=?2",
                params![id, kind],
            )?;
        } else {
            if previous
                .as_ref()
                .is_some_and(|(author, value)| *author == by && value == body)
                || (by != 0
                    && old
                        .as_ref()
                        .zip(new.as_ref())
                        .is_some_and(|(old, new)| old.equivalent(new)))
            {
                continue;
            }
            st.db.execute(
                "INSERT OR REPLACE INTO preferences VALUES(?1,?2,?3,?4)",
                params![id, kind, by, body.to_string()],
            )?;
        }
        changed = true;
        st.event(a.project,Some(id),None,"agent.preference",&who(by),json!({"kind":kind,"cleared":body.is_null(),"initial":initial,"revision":fingerprint(body.to_string())}))?;
    }
    if changed && !initial && by != id {
        st.notify_change(
            id,
            &format!(
                "{} changed your preferences. See acom preferences.",
                who(by)
            ),
            if notify { "wake" } else { "next" },
        )?;
    }
    Ok(())
}

impl App {
    pub fn preferences(&self, id: i64, actor: i64) -> R<Value> {
        let st = self.lock();
        snapshot(&st, &st.agent(id)?, actor)
    }
    pub fn set_preferences(
        &self,
        id: i64,
        actor: i64,
        version: &str,
        patch: &Value,
        notify: bool,
    ) -> R<Value> {
        if actor != 0 && notify {
            return Err(Fail(
                403,
                "only the owner can request an immediate wake".into(),
            ));
        }
        let mut st = self.lock();
        let result = st.atomic(|st| {
            let a = st.agent(id)?;
            if snapshot(st, &a, actor)?["version"] != version {
                return Err(conflict("preferences changed; reload before editing"));
            }
            apply(st, id, actor, patch, false, notify)?;
            snapshot(st, &a, actor)
        })?;
        self.cv.notify_all();
        Ok(result)
    }
    pub fn wake_rule(&self, project: i64, group: &str, edit: Option<(&str, &Value)>) -> R<Value> {
        let mut st = self.lock();
        st.project(project)?;
        if !group.is_empty() && (group.trim().is_empty() || group.len() > 256) {
            return Err(bad("invalid wake group name"));
        }
        let read = |st: &St| -> R<Value> {
            let body: Option<String> = st
                .db
                .query_row(
                    "SELECT body FROM wake_rules WHERE project=?1 AND audience=?2",
                    params![project, group],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(
                json!({"group":group,"value":serde_json::from_str::<Value>(body.as_deref().unwrap_or("null")).map_err(|_|bad("invalid wake rule"))?,"version":fingerprint(format!("{}:{project}:{group:?}:{body:?}",self.home.display()))}),
            )
        };
        st.atomic(|st| {
            let current = read(st)?;
            if let Some((version, body)) = edit {
                if current["version"] != version {
                    return Err(conflict("wake rule changed; reload first"));
                }
                if !body.is_null() {
                    Preference::proposed(&st.db, project, "wake", body)?;
                }
                if current["value"] == *body {
                    return Ok(current);
                }
                if body.is_null() {
                    st.db.execute(
                        "DELETE FROM wake_rules WHERE project=?1 AND audience=?2",
                        params![project, group],
                    )?;
                } else {
                    st.db.execute(
                        "INSERT OR REPLACE INTO wake_rules VALUES(?1,?2,?3)",
                        params![project, group, body.to_string()],
                    )?;
                }
                st.event(
                    project,
                    None,
                    None,
                    "project.wake-rule",
                    "user",
                    json!({"group":group,"rule":body}),
                )?;
                read(st)
            } else {
                Ok(current)
            }
        })
    }
}

#[cfg(test)]
mod tests;
