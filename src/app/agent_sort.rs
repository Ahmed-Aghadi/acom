use super::*;
use rusqlite::types::Value as SqlValue;
use std::cmp::Reverse;

#[derive(Clone, Copy, Default)]
pub(super) struct LifecycleDates {
    pub(super) last_turn: Option<i64>,
    pub(super) last_paused: Option<i64>,
    pub(super) last_resumed: Option<i64>,
    pub(super) last_closed: Option<i64>,
    pub(super) last_reopened: Option<i64>,
}

#[derive(Default)]
pub(super) struct LifecycleCache {
    version: i64,
    through: i64,
    latest: LifecycleDates,
    agents: HashMap<i64, LifecycleDates>,
}

const LIFECYCLE_EVENTS: &str =
    "SELECT agent,at,kind,json_extract(details,'$.from'),json_extract(details,'$.to')
     FROM events WHERE id>?1 AND id<=?2 AND agent IS NOT NULL AND at>0
     AND kind IN ('agent.state','agent.turn-started')";

impl LifecycleCache {
    // Shared by the project dashboard and Overview. An ordinary append only needs
    // the tail of the event log. A correction or deletion invalidates older maxima.
    pub(super) fn latest(&mut self, st: &St) -> R<LifecycleDates> {
        let (version, through): (i64, i64) = st.db.prepare_cached(
            "SELECT value,(SELECT coalesce(max(id),0) FROM events) FROM view_revisions WHERE name='events'",
        )?.query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if (version, through) == (self.version, self.through) {
            return Ok(self.latest);
        }
        if through < self.through || version - self.version != through - self.through {
            *self = Self::default();
        }
        let mut stmt = st.db.prepare_cached(LIFECYCLE_EVENTS)?;
        let mut events = stmt.query([self.through, through])?;
        while let Some(row) = events.next()? {
            let kind: String = row.get(2)?;
            let from: Option<String> = row.get(3)?;
            let to: Option<String> = row.get(4)?;
            let field: fn(&mut LifecycleDates) -> &mut Option<i64> =
                match (kind.as_str(), from.as_deref(), to.as_deref()) {
                    ("agent.turn-started", _, _) => |d| &mut d.last_turn,
                    (_, _, Some("paused")) => |d| &mut d.last_paused,
                    (_, _, Some("closed")) => |d| &mut d.last_closed,
                    (_, Some("paused"), Some("idle" | "done" | "working"))
                    | (_, Some("crashed"), Some("working")) => |d| &mut d.last_resumed,
                    (_, Some("closed"), Some("idle" | "done" | "working")) => {
                        |d| &mut d.last_reopened
                    }
                    _ => continue,
                };
            let at = Some(row.get(1)?);
            let agent = field(self.agents.entry(row.get(0)?).or_default());
            *agent = (*agent).max(at);
            let latest = field(&mut self.latest);
            *latest = (*latest).max(at);
        }
        self.version = version;
        self.through = through;
        Ok(self.latest)
    }
}

enum Source {
    Column(&'static str),
    History(fn(&LifecycleDates) -> Option<i64>),
    Tokens,
}

pub(super) struct Order<'a> {
    field: &'a str,
    direction: &'a str,
    source: Source,
    offset: usize,
    expected: Option<&'a str>,
}

impl<'a> Order<'a> {
    pub(super) fn parse(filters: AgentFilter<'a>, q: &PageQuery) -> R<Option<Self>> {
        let Some(field) = filters.sort else {
            if filters.direction.is_some() || filters.cursor.is_some() {
                return Err(bad("direction and cursor require sort"));
            }
            return Ok(None);
        };
        q.validate()?;
        if q.before.is_some() || q.after.is_some() || q.through.is_some() {
            return Err(bad(
                "sorted agents use cursor, not before, after or through",
            ));
        }
        if filters.cursor.is_some() && q.since.is_some() {
            return Err(bad("since is only for a fresh page without a cursor"));
        }
        let source = match field {
            "id" => Source::Column("id"),
            "name" => Source::Column("acom_lower(name)"),
            "group" => Source::Column("CASE WHEN \"group\"<>'' THEN acom_lower(\"group\") END"),
            "provider" => Source::Column("acom_lower(harness)"),
            "model" => Source::Column("acom_lower(model)"),
            "state" => Source::Column("state"),
            "launched" => Source::Column("CASE WHEN launched_at>0 THEN launched_at END"),
            "last_turn" => Source::History(|d| d.last_turn),
            "last_paused" => Source::History(|d| d.last_paused),
            "last_resumed" => Source::History(|d| d.last_resumed),
            "last_closed" => Source::History(|d| d.last_closed),
            "last_reopened" => Source::History(|d| d.last_reopened),
            "turns" => Source::Column("turns"),
            "tokens" => Source::Tokens,
            "launched_by" => Source::Column("launched_by"),
            _ => {
                return Err(bad(
                    "sort must be id, name, group, provider, model, state, launched, last_turn, last_paused, last_resumed, last_closed, last_reopened, turns, tokens or launched_by",
                ));
            }
        };
        let text = matches!(field, "name" | "group" | "provider" | "model" | "state");
        let direction = filters
            .direction
            .unwrap_or(if text { "asc" } else { "desc" });
        if !matches!(direction, "asc" | "desc") {
            return Err(bad("direction must be asc or desc"));
        }
        let (expected, offset) = if let Some(raw) = filters.cursor {
            let invalid = || bad("invalid agent cursor");
            let (revision, position) = raw.split_once('.').ok_or_else(invalid)?;
            if revision.len() != 16
                || !revision.bytes().all(|b| b.is_ascii_hexdigit())
                || !position.bytes().all(|b| b.is_ascii_digit())
                || position.starts_with('0')
            {
                return Err(invalid());
            }
            (Some(revision), position.parse().map_err(|_| invalid())?)
        } else {
            (None, 0)
        };
        Ok(Some(Self {
            field,
            direction,
            source,
            offset,
            expected,
        }))
    }

    pub(super) fn scope(&self, filters: &str) -> String {
        format!("{filters}:sort:{}:{}", self.field, self.direction)
    }

    fn ordered_ids(
        &self,
        st: &St,
        lifecycle: &mut LifecycleCache,
        sql: &str,
        args: &[SqlValue],
    ) -> R<Vec<i64>> {
        let parameters = rusqlite::params_from_iter(args);
        if let Source::Column(column) = self.source {
            let mut stmt = st.db.prepare(&format!(
                "SELECT id FROM ({sql}) ORDER BY {column} {} NULLS LAST,id ASC",
                self.direction
            ))?;
            return Ok(stmt
                .query_map(parameters, |r| r.get(0))?
                .collect::<Result<_, _>>()?);
        }

        // Project only the keys. Preview text and per-agent detail queries are
        // bounded by the requested page even for a large match set.
        let mut keys = Vec::new();
        if let Source::History(date) = self.source {
            lifecycle.latest(st)?;
            let mut stmt = st.db.prepare(&format!("SELECT id FROM ({sql})"))?;
            let mut rows = stmt.query(parameters)?;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                keys.push((
                    id,
                    lifecycle.agents.get(&id).and_then(date).map(|at| at as u64),
                ));
            }
        } else {
            let mut stmt = st.db.prepare(&format!(
                "SELECT id,harness,ledger FROM ({sql}) LEFT JOIN agent_token_usage ON agent_id=id"
            ))?;
            let mut rows = stmt.query(parameters)?;
            while let Some(row) = rows.next()? {
                let value = match row.get::<_, Option<String>>(2)? {
                    Some(ledger) => tokens::displayed_total(&ledger, &row.get::<_, String>(1)?)?,
                    None => None,
                };
                keys.push((row.get(0)?, value));
            }
        }
        if self.direction == "desc" {
            keys.sort_unstable_by_key(|&(id, key)| (Reverse(key), id));
        } else {
            keys.sort_unstable_by_key(|&(id, key)| (key.is_none(), key, id));
        }
        Ok(keys.into_iter().map(|(id, _)| id).collect())
    }

    pub(super) fn select(
        &self,
        app: &App,
        st: &St,
        limit: i64,
        revision: String,
        sql: &str,
        mut args: Vec<SqlValue>,
    ) -> R<SelectedPage> {
        if self.expected.is_some_and(|expected| expected != revision) {
            return Err(conflict(
                "collection changed; restart paging without a cursor",
            ));
        }
        // Retain just the most recent ordering per engine. A cursor remains
        // usable after eviction because it is pinned to the complete revision.
        let mut cache = app
            .dashboard_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if cache
            .agent_order
            .as_ref()
            .is_none_or(|(r, _)| r != &revision)
        {
            let ids = self.ordered_ids(st, &mut cache.lifecycle, sql, &args)?;
            cache.agent_order = Some((revision.clone(), ids));
        }
        let ids = &cache.agent_order.as_ref().unwrap().1;
        if self.offset > 0 && self.offset >= ids.len() {
            return Err(bad("agent cursor is past the end of this collection"));
        }
        let selected = &ids[self.offset..ids.len().min(self.offset + limit as usize + 1)];
        args.push(json!(selected).to_string().into());
        let mut items = rows(
            &st.db,
            &format!(
                "SELECT a.* FROM json_each(?{}) pos JOIN ({sql}) a ON a.id=pos.value ORDER BY pos.key",
                args.len()
            ),
            rusqlite::params_from_iter(args),
        )?;
        if let Source::History(date) = self.source {
            for item in &mut items {
                let id = item["id"].as_i64().unwrap();
                item[self.field] = json!(cache.lifecycle.agents.get(&id).and_then(date));
            }
        }
        Ok(SelectedPage {
            project_key: app.project_key().map(str::to_owned),
            unchanged: None,
            items,
            through: 0,
            total: ids.len() as i64,
            revision,
        })
    }

    pub(super) fn finish(&self, mut page: SelectedPage, q: &PageQuery, extra: Value) -> R<Value> {
        if let Some(project) = &page.project_key {
            for item in &mut page.items {
                public_project(item, project);
            }
        }
        q.finish_items(page.items, |items, more| {
            let mut value = json!({
                "items":items, "has_more":more, "revision":page.revision, "total":page.total,
                "sort":self.field, "direction":self.direction,
                "next_cursor":more.then(||format!("{}.{}",page.revision,self.offset + items.len()))
            });
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            value
        })
    }
}

#[cfg(test)]
mod tests;
