use super::*;

pub(super) const SCHEMA:&str="
CREATE TABLE IF NOT EXISTS preferences (
 agent INTEGER NOT NULL REFERENCES agents(id),kind TEXT NOT NULL,author INTEGER NOT NULL,body TEXT NOT NULL,
 PRIMARY KEY(agent,kind));
CREATE TABLE IF NOT EXISTS wake_rules (
 project INTEGER NOT NULL, audience TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(project,audience));
CREATE TABLE IF NOT EXISTS quiet_messages (
 agent INTEGER NOT NULL,message INTEGER NOT NULL,source TEXT NOT NULL, PRIMARY KEY(agent,message));
CREATE INDEX IF NOT EXISTS quiet_message ON quiet_messages(message,agent);";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Guidance {
    occasions: Vec<Occasion>,
    text: String,
}

#[derive(Deserialize, Serialize)]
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
    fn accepts(&self, thread: i64, sender: i64, tags: &[String]) -> bool {
        (self.senders.is_empty() || self.senders.contains(&sender))
            && (self.threads.is_empty() || self.threads.contains(&thread))
            && if tags.is_empty() {
                self.untagged.unwrap_or(self.tags.is_empty())
            } else {
                self.tags.is_empty() || tags.iter().any(|tag| self.tags.contains(tag))
            }
    }
}

fn decode<T: serde::de::DeserializeOwned>(value: &Value) -> R<T> {
    serde_json::from_value(value.clone()).map_err(|e| bad(format!("invalid preferences: {e}")))
}

fn validate(db: &Connection, project: i64, kind: &str, value: &Value) -> R<()> {
    match kind {
        "guidance" => {
            let g: Guidance = decode(value)?;
            guidance::validate_occasions(&g.occasions)?;
            if g.text.trim().is_empty()
                || g.text.len() > 2000
                || (g.occasions.contains(&Occasion::Compact) && g.text.len() > 1000)
            {
                return Err(bad(
                    "additional instructions need 1–2000 UTF-8 bytes, up to 1000 after compaction",
                ));
            }
        }
        "wake" => {
            let f: Filter = decode(value)?;
            message_search::validate_tags(&f.tags)?;
            for (table, ids) in [("agents", f.senders), ("threads", f.threads)] {
                let mut lookup =
                    db.prepare(&format!("SELECT 1 FROM {table} WHERE project=?1 AND id=?2"))?;
                if ids.len() > 100 {
                    return Err(bad(
                        "a wake filter supports up to 100 senders and 100 threads",
                    ));
                }
                for (i, id) in ids.iter().enumerate() {
                    if ids[..i].contains(id) || !lookup.exists(params![project, id])? {
                        return Err(bad(format!("invalid or duplicate {table} ID {id}")));
                    }
                }
            }
        }
        _ => return Err(bad("only guidance and wake preferences are supported")),
    }
    Ok(())
}

pub(super) fn validate_archive(db: &Connection) -> R<()> {
    let mut s = db.prepare(
        "SELECT a.project,p.kind,p.body FROM preferences p JOIN agents a ON a.id=p.agent
        UNION ALL SELECT project,'wake',body FROM wake_rules",
    )?;
    let mut records = s.query([])?;
    while let Some(row) = records.next()? {
        let value: Value = serde_json::from_str(&row.get::<_, String>(2)?)
            .map_err(|_| bad("invalid archived preferences"))?;
        validate(db, row.get(0)?, &row.get::<_, String>(1)?, &value)?;
    }
    if db.query_row("SELECT EXISTS(SELECT 1 FROM preferences p LEFT JOIN agents a ON p.agent=a.id LEFT JOIN agents b ON b.id=p.author
        WHERE a.id IS NULL OR a.state='replaced' OR (p.author<>0 AND b.project IS NOT a.project)) OR EXISTS(SELECT 1 FROM reopen_requests)",[],|r|r.get::<_,bool>(0))?{
        return Err(bad("invalid archived preference owner or active follow-up"));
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

fn can_edit(st: &St, a: &Agent, actor: i64, kind: &str, initial: bool) -> R<()> {
    if a.state == "replaced" {
        return Err(conflict("a replaced agent cannot receive preferences"));
    }
    if actor == 0 {
        return Ok(());
    }
    let controller = st.agent(actor)?;
    // Only the scheduler can execute an initial request from an idle launcher.
    let valid = if initial {
        actor == a.launched_by && matches!(controller.state.as_str(), "idle" | "working")
    } else {
        controller.state == "working"
    };
    if !valid {
        return Err(Fail(
            403,
            "the controller cannot set this preference in its current state".into(),
        ));
    }
    let action = if initial { "initial" } else { "edit" };
    controls::authorize(st, actor, a.id, &format!("{action}-{kind}"), &a.state)?;
    if matches!(stored(st, a.id, kind)?, Some((0, _)))
        || kind == "wake"
            && st.db.query_row("SELECT EXISTS(SELECT 1 FROM wake_rules WHERE project=?1 AND (audience='' OR audience=?2))",params![a.project,a.grp],|r|r.get::<_,bool>(0))?
    {
        return Err(Fail(
            403,
            "this preference is controlled by the owner".into(),
        ));
    }
    Ok(())
}

fn snapshot(st: &St, a: &Agent, actor: i64) -> R<Value> {
    let mut data = json!({"agent":a.id});
    let mut rights = vec![];
    for kind in ["wake", "guidance"] {
        if actor != 0 && actor != a.id {
            match can_edit(st, a, actor, kind, false) {
                Err(Fail(403, _)) => continue,
                other => other?,
            }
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
        can_edit(st, &a, by, kind, initial)?;
        let previous = stored(st, id, kind)?;
        if body.is_null() {
            if initial {
                return Err(bad("cannot clear a preference at launch"));
            }
            if previous.is_none() {
                continue;
            }
            st.db.execute(
                "DELETE FROM preferences WHERE agent=?1 AND kind=?2",
                params![id, kind],
            )?;
        } else {
            validate(&st.db, a.project, kind, body)?;
            if by != 0 && kind == "wake" {
                for tid in decode::<Filter>(body)?.threads {
                    App::require_thread_read(st, tid, by)?;
                    App::require_thread_read(st, tid, id)?;
                }
            }
            if previous
                .as_ref()
                .is_some_and(|(author, value)| *author == by && value == body)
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
    if changed && !initial {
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
                if current["value"] == *body {
                    return Ok(current);
                }
                if body.is_null() {
                    st.db.execute(
                        "DELETE FROM wake_rules WHERE project=?1 AND audience=?2",
                        params![project, group],
                    )?;
                } else {
                    validate(&st.db, project, "wake", body)?;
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
