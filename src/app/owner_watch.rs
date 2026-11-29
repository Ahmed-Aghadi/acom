use super::*;

pub struct OwnerWatch {
    pub lock: Option<LockWatch>,
    pub after: Option<i64>,
    pub agents: Option<String>,
    pub states: Option<String>,
    pub lifecycle: bool,
    pub status_text: bool,
    pub messages: bool,
    pub thread: Option<i64>,
    pub limit: i64,
    pub max_bytes: i64,
}

impl App {
    /// Owner watches read retained history. They never create or acknowledge agent deliveries.
    pub fn owner_watch(&self, project: i64, q: OwnerWatch) -> R<Value> {
        if !(1..=200).contains(&q.limit) || !(512..=65536).contains(&q.max_bytes) {
            return Err(bad("watch limit must be 1–200 and max_bytes 512–65536"));
        }
        if q.after.is_some_and(|id| id < 0) {
            return Err(bad("after must be a nonnegative event ID"));
        }
        if !q.lifecycle && !q.messages && q.lock.is_none() {
            return Err(bad("watch requires lifecycle, messages or a lock"));
        }
        if !q.lifecycle && (q.agents.is_some() || q.states.is_some() || q.status_text) {
            return Err(bad(
                "agents, states and status_text require lifecycle watching",
            ));
        }
        if !q.messages && q.thread.is_some() {
            return Err(bad("thread requires message watching"));
        }
        let agents = q
            .agents
            .as_deref()
            .filter(|s| *s != "all")
            .map(|value| {
                let ids = value
                    .split(',')
                    .map(|value| value.parse::<i64>())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| bad("agents must be all or comma-separated positive IDs"))?;
                if ids.is_empty() || ids.len() > 200 || ids.iter().any(|id| *id <= 0) {
                    return Err(bad("agents must contain 1–200 positive IDs"));
                }
                Ok(ids)
            })
            .transpose()?;
        let states = q
            .states
            .as_deref()
            .map(|value| {
                let states = value.split(',').collect::<Vec<_>>();
                if states.is_empty()
                    || states.len() > STATES.len()
                    || states.iter().any(|s| !STATES.contains(s))
                {
                    return Err(bad("states must contain known lifecycle states"));
                }
                Ok(states)
            })
            .transpose()?;
        let mut st = self.lock();
        let read = |st: &St| -> R<Value> {
            let revoked = match (q.lock.as_ref(), q.after) {
                (Some(lock), Some(after)) if lock.global => {
                    subscriptions::shared_lock_revocation(st, project, &lock.name, after)?
                }
                _ => None,
            };
            let available = if revoked.is_some() {
                None
            } else {
                q.lock
                    .as_ref()
                    .map(|l| st.lock_available(project, l))
                    .transpose()?
            };
            st.project(project)?;
            if let Some(agents) = &agents {
                for id in agents {
                    if st.agent(*id)?.project != project {
                        return Err(bad("watched agents must belong to this project"));
                    }
                }
            }
            if let Some(thread) = q.thread
                && Self::require_thread_read(st, thread, 0)? != project
            {
                return Err(bad("watched thread must belong to this project"));
            }
            // Each store has one project. Rowid ranges avoid scanning/sorting the
            // existing (project, agent/thread, id) indexes on every poll.
            let through: i64 = st.db.query_row(
                "SELECT coalesce(max(id),0) FROM events NOT INDEXED WHERE project=?1",
                [project],
                |r| r.get(0),
            )?;
            // Stop this watch at revocation. A continuation can see a later regrant.
            let through = revoked.unwrap_or(through);
            let after = q.after.unwrap_or(through);
            if after > through {
                return Err(conflict(
                    "watch cursor is ahead of this project's history; check the project or take a new baseline",
                ));
            }
            let candidates = Self::event_rows(st,
            &format!("SELECT id,project,at,kind,actor,agent,thread,lock,
                CASE WHEN length(CAST(details AS BLOB))<=?11 THEN details END AS details,
                length(CAST(details AS BLOB))>?11 AS oversized
             FROM events NOT INDEXED WHERE project=?1 AND id>?2 AND id<=?3 AND (
              (?4 AND (?5 IS NULL OR agent IN (SELECT value FROM json_each(?5))) AND (
                (kind IN ('agent.state','agent.created') AND (?6 IS NULL OR coalesce(json_extract(details,'$.to'),json_extract(details,'$.state')) IN (SELECT value FROM json_each(?6))))
                OR (?7 AND kind='agent.status')))
              OR (?8 AND kind='message.sent' AND (?9 IS NULL OR thread=?9))
              OR (lock=?12 AND ((?13 AND kind IN ('shared-lock.access-revoked','shared-lock.available')) OR (NOT ?13 AND {local_available}))))
             ORDER BY id LIMIT ?10", local_available=subscriptions::LOCAL_LOCK_AVAILABLE_EVENT),
            params![project, after, through, q.lifecycle,
                agents.as_ref().map(|ids| json!(ids).to_string()),
                states.as_ref().map(|states| json!(states).to_string()),
                q.status_text, q.messages, q.thread, q.limit + 1, q.max_bytes,q.lock.as_ref().map(|l|&l.name),q.lock.as_ref().is_some_and(|l|l.global)])?;
            let envelope = |events: &[Value], has_more: bool| {
                let cursor = if has_more {
                    events
                        .last()
                        .and_then(|e| e["id"].as_i64())
                        .unwrap_or(after)
                } else {
                    through
                };
                let mut value=self.public_value(json!({"project":project,"events":events,"cursor":cursor,"has_more":has_more,"timed_out":false}));
                if q.after.is_none()
                    && let Some(current) = available
                {
                    value["lock_available"] = json!(current);
                }
                value
            };
            let total = candidates.len();
            let mut events = Vec::new();
            for candidate in candidates.into_iter().take(q.limit as usize) {
                let mut e = self.public_value(candidate);
                if e["oversized"] == 1 {
                    e = json!({"id":e["id"],"at":e["at"],"kind":e["kind"],"agent":e["agent"],"thread":e["thread"],"truncated":true});
                } else {
                    e.as_object_mut().unwrap().remove("oversized");
                }
                events.push(e.clone());
                // The exhausted-page cursor can have more digits than the last match.
                if envelope(&events, false).to_string().len() > q.max_bytes as usize {
                    events.pop();
                    if events.is_empty() {
                        events.push(json!({"id":e["id"],"at":e["at"],"kind":e["kind"],"agent":e["agent"],"thread":e["thread"],"truncated":true}));
                    }
                    break;
                }
            }
            let result = envelope(&events, events.len() < total);
            if result.to_string().len() > q.max_bytes as usize {
                return Err(bad("max_bytes too small for watch metadata"));
            }
            Ok(result)
        };
        if q.lock.as_ref().is_some_and(|l| l.global) {
            st.atomic(|st| {
                accounts::catch_up(st)?;
                read(st)
            })
        } else {
            read(&st)
        }
    }
}
