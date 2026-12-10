use super::*;

// Raw coordination history keeps the recorded actor and details. Thread views also
// carry one description so the command line and the browser attribute actions alike.
impl App {
    pub(super) fn attach_thread_history(st: &St, tid: i64, thread: &mut Value) -> R<()> {
        let mut events = Self::thread_changes(st, tid, None, None, 51)?;
        thread["events_more"] = json!(events.len() > 50);
        events.truncate(50);
        events.reverse();
        for event in &mut events {
            event["summary"] = thread_event_summary(event).into();
        }
        thread["events"] = json!(events);
        Ok(())
    }

    fn thread_changes(
        st: &St,
        tid: i64,
        before: Option<i64>,
        after: Option<i64>,
        limit: usize,
    ) -> R<Vec<Value>> {
        let (range, order) = match (before, after) {
            (Some(_), _) => ("id<?2", "DESC"),
            (_, Some(_)) => ("id>?2", "ASC"),
            _ => ("?2 IS NULL", "DESC"),
        };
        Self::event_rows(
            st,
            &format!("SELECT * FROM events WHERE thread=?1 AND kind GLOB 'thread.*' AND kind IN
                ('thread.joined','thread.left','thread.owner-changed','thread.access-changed','thread.closed','thread.reopened')
                AND {range} ORDER BY id {order} LIMIT ?3"),
            params![tid, before.or(after), limit as i64],
        )
    }

    pub fn thread_changes_page(
        &self,
        tid: i64,
        viewer: i64,
        before: Option<i64>,
        after: Option<i64>,
        limit: usize,
        max_bytes: usize,
    ) -> R<Value> {
        if before.is_some() && after.is_some() || before.or(after).is_some_and(|id| id <= 0) {
            return Err(bad("use one positive before or after event ID"));
        }
        let st = self.lock();
        Self::require_thread_read(&st, tid, viewer)?;
        let changes = Self::thread_changes(&st, tid, before, after, limit + 1)?;
        let mut page = Vec::new();
        let mut bytes = 64;
        let total = changes.len();
        for event in changes.into_iter().take(limit) {
            let row = json!({"id":event["id"],"at":event["at"],"kind":event["kind"],"summary":thread_event_summary(&event)});
            bytes += row.to_string().len() + 1;
            if bytes > max_bytes {
                if page.is_empty() {
                    return Err(bad("max_bytes is too small for this thread event"));
                }
                break;
            }
            page.push(row);
        }
        if after.is_none() {
            page.reverse();
        }
        Ok(json!({"items":page, "has_more":page.len()<total}))
    }
}

fn identity(id: i64) -> String {
    if id == 0 {
        "User".into()
    } else {
        format!("Agent #{id}")
    }
}

fn thread_event_summary(event: &Value) -> String {
    let actor = event["actor"].as_str().unwrap_or("acom");
    let subject = match actor {
        "user" => "User".into(),
        other => other
            .strip_prefix("agent ")
            .and_then(|id| id.parse().ok())
            .map(identity)
            .unwrap_or_else(|| other.to_owned()),
    };
    let detail = &event["details"];
    let kind = event["kind"].as_str().unwrap_or("");
    match kind {
        "thread.joined" | "thread.left" => {
            let Some(id) = event["agent"].as_i64() else {
                return kind.to_owned();
            };
            let member = identity(id);
            let (verb, action) = if kind == "thread.joined" {
                ("joined", "added")
            } else {
                ("left", "removed")
            };
            let reason = detail["reason"].as_str().unwrap_or("");
            let cause = match reason {
                "matched live filters" | "no longer matched live filters" => " · filter",
                "removed; excluded from live filters" if actor == who(id) => " · opted out",
                "removed; excluded from live filters" => " · excluded",
                "at creation" => " · at creation",
                "replacement" => " · replacement",
                "restored to live filters" => " · restored",
                _ if actor == "acom" => " · automatic",
                _ => "",
            };
            if actor == "acom" || actor == who(id) {
                format!("{member} {verb}{cause}")
            } else {
                format!("{subject} {action} {}{cause}", member.to_lowercase())
            }
        }
        "thread.closed" => format!("{subject} closed the thread"),
        "thread.reopened" => format!("{subject} reopened the thread"),
        "thread.owner-changed" => match (detail["from"].as_i64(), detail["to"].as_i64()) {
            (Some(from), Some(to)) => {
                format!("Owner {} → {} · {subject}", identity(from), identity(to))
            }
            _ => kind.to_owned(),
        },
        "thread.access-changed" => format!(
            "{subject} changed access to {}",
            match detail["to"].as_str().unwrap_or("") {
                "public-open" => "public, open",
                "public-no-join" => "public, no self-join",
                other => other,
            }
        ),
        _ => kind.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn membership_history_identifies_voluntary_filtered_and_moderated_changes() {
        for (kind, actor, reason, summary) in [
            (
                "thread.joined",
                "agent 3",
                "member added",
                "Agent #3 joined",
            ),
            (
                "thread.joined",
                "agent 1",
                "member added",
                "Agent #1 added agent #3",
            ),
            (
                "thread.joined",
                "acom",
                "member added",
                "Agent #3 joined · automatic",
            ),
            (
                "thread.left",
                "acom",
                "no longer matched live filters",
                "Agent #3 left · filter",
            ),
            (
                "thread.left",
                "user",
                "member removed",
                "User removed agent #3",
            ),
        ] {
            let event = json!({"kind":kind,"actor":actor,"agent":3,"details":{"reason":reason}});
            assert_eq!(thread_event_summary(&event), summary);
        }
    }
}
