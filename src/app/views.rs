use super::*;

const AGENT_TABLES: &[&str] = &[
    "agents",
    "agent_token_usage",
    "context_observations",
    "locks",
    "agent_handoffs",
    "agent_starts",
    "agent_failures",
    "events",
];

const OVERVIEW_COLLECTIONS: &[(&str, &[&str])] = &[
    (
        "projects",
        &[
            "projects",
            "configs",
            "agents",
            "threads",
            "messages",
            "members",
            "member_intervals",
            "user_reads",
        ],
    ),
    ("configs", &["configs", "projects"]),
    ("settings", &["configs", "projects"]),
    ("global_settings", &["global_settings"]),
    ("agents", AGENT_TABLES),
    (
        "threads",
        &[
            "threads",
            "messages",
            "members",
            "thread_filters",
            "thread_access",
            "closed_threads",
            "thread_owners",
            "thread_exclusions",
            "user_reads",
            "member_intervals",
        ],
    ),
    ("locks", &["locks", "lock_controls", "agents"]),
    ("activity", &["activity"]),
];

// A page and its collection cursors must describe the same database generations.
// Load both sets of counters in one SQLite read, including the attached account store.
struct Revisions(HashMap<String, i64>);

impl Revisions {
    fn read(st: &St) -> R<Self> {
        let mut statement = st.db.prepare_cached(
            "SELECT name,value,0 FROM main.view_revisions
             UNION ALL SELECT name,value,1 FROM global.view_revisions",
        )?;
        let mut counters = HashMap::new();
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            if accounts::TABLES.contains(&name.as_str()) == row.get::<_, bool>(2)? {
                counters.insert(name, row.get(1)?);
            }
        }
        Ok(Self(counters))
    }

    fn get(&self, name: &str) -> R<i64> {
        self.0
            .get(name)
            .copied()
            .ok_or_else(|| Fail(500, format!("missing revision for {name}")))
    }
}

impl App {
    fn revision_for(
        &self,
        tables: &[&str],
        scope: &str,
        mut get: impl FnMut(&str) -> R<i64>,
    ) -> R<String> {
        let mut parts = vec![self.home.to_string_lossy().into_owned(), scope.to_string()];
        for name in std::iter::once(&"epoch").chain(tables.iter()) {
            parts.push(format!("{name}:{}", get(name)?));
        }
        Ok(fingerprint(parts))
    }

    pub(super) fn view_revision(&self, st: &St, tables: &[&str], scope: &str) -> R<String> {
        self.revision_for(tables, scope, |name| {
            let sql = if accounts::TABLES.contains(&name) {
                "SELECT value FROM global.view_revisions WHERE name=?1"
            } else {
                "SELECT value FROM main.view_revisions WHERE name=?1"
            };
            Ok(st.db.prepare_cached(sql)?.query_row([name], |r| r.get(0))?)
        })
    }

    #[allow(clippy::too_many_arguments)] // SQL bindings and snapshot scope stay explicit.
    pub(super) fn select_page(
        &self,
        st: &St,
        q: &PageQuery,
        tables: &[&str],
        scope: &str,
        sql: &str,
        args: &[rusqlite::types::Value],
        snapshot: bool,
    ) -> R<SelectedPage> {
        q.validate()?;
        let revision = self.view_revision(st, tables, scope)?;
        let unchanged = if snapshot {
            q.snapshot(&revision)?
        } else {
            q.since
                .as_deref()
                .filter(|v| *v == revision)
                .map(|_| json!({"unchanged":true,"revision":revision}))
        };
        if let Some(value) = unchanged {
            return Ok(SelectedPage {
                project_key: self.project_key().map(str::to_owned),
                unchanged: Some(value),
                items: vec![],
                through: 0,
                total: 0,
                revision,
            });
        }
        let ceiling = q
            .through
            .map(|id| format!("WHERE id<={id}"))
            .unwrap_or_default();
        let (latest, total): (i64, i64) = st.db.query_row(
            &format!("SELECT coalesce(max(id),0),count(*) FROM ({sql}) {ceiling}"),
            rusqlite::params_from_iter(args),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let through = q.through.unwrap_or(latest);
        let before = q
            .before
            .map(|id| format!(" AND id<{id}"))
            .unwrap_or_default();
        let after = q
            .after
            .map(|id| format!(" AND id>{id}"))
            .unwrap_or_default();
        let order = if q.ascending() { "ASC" } else { "DESC" };
        let items = rows(
            &st.db,
            &format!(
                "SELECT * FROM ({sql}) WHERE id<={through}{before}{after} ORDER BY id {order} LIMIT {}",
                q.limit + 1
            ),
            rusqlite::params_from_iter(args),
        )?;
        Ok(SelectedPage {
            project_key: self.project_key().map(str::to_owned),
            unchanged: None,
            items,
            through,
            total,
            revision,
        })
    }

    const OWNER_RECEIVED_MESSAGES: &str =
        "SELECT t.project,m.thread_id,m.id FROM threads t JOIN members b ON b.thread_id=t.id AND b.agent_id=0
         JOIN messages m ON m.thread_id=t.id WHERE m.sender<>0
         AND EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=t.id AND i.agent_id=0
           AND m.id>i.start_after AND (i.end_after IS NULL OR m.id<=i.end_after))";

    const CONFIG_NAME_SQL: &str = "CASE WHEN p.custom IS NOT NULL THEN 'Custom' WHEN p.config=1 THEN 'Default' ELSE c.name END";

    pub(super) fn project_sql() -> String {
        format!("SELECT p.id,p.name,p.path,CASE WHEN p.custom IS NULL THEN p.config END config,
          {} config_name,
          (SELECT count(*) FROM agents a WHERE a.project=p.id) agents,
          (SELECT count(*) FROM agents a WHERE a.project=p.id AND a.state IN ('working','idle')) active,
          (SELECT count(*) FROM ({}) m LEFT JOIN user_reads r ON r.thread_id=m.thread_id
           WHERE m.project=p.id AND m.id>coalesce(r.message_id,0)) unread
         FROM projects p LEFT JOIN global.configs c ON c.id=p.config", Self::CONFIG_NAME_SQL, Self::OWNER_RECEIVED_MESSAGES)
    }

    pub(crate) fn workspace_config(st: &St) -> R<(Option<String>, Option<String>)> {
        let sql = format!(
            "SELECT CASE WHEN p.custom IS NOT NULL THEN NULL
                         WHEN p.config=1 THEN 'default' ELSE c.uuid END, {}
             FROM projects p LEFT JOIN global.configs c ON c.id=p.config
             WHERE p.id=1 AND (p.custom IS NOT NULL OR p.config IS NULL OR p.config=1 OR c.id IS NOT NULL)",
            Self::CONFIG_NAME_SQL
        );
        st.db
            .prepare_cached(&sql)?
            .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?
            .ok_or_else(|| not_found("no saved configuration"))
    }

    /// Each workspace engine contains one project. Polls read revision counters;
    /// a message never forces a rescan of agents, or vice versa.
    pub(crate) fn dashboard_counts(&self) -> R<(Value, i64, bool)> {
        self.dashboard_counts_for("agents")
    }

    pub(crate) fn dashboard_counts_for(&self, sort: &str) -> R<(Value, i64, bool)> {
        let history = matches!(
            sort,
            "last_paused" | "last_resumed" | "last_closed" | "last_reopened"
        );
        match self.directory().as_ref() {
            Some(snapshot) => Ok(snapshot.counts.clone()),
            None => self.dashboard_counts_locked(&self.lock(), history),
        }
    }

    // Read the newest message and activity by primary key. Aggregating either
    // history here would scan every project on each poll.
    pub(crate) const DASHBOARD_REVISIONS: &str =
        "SELECT (SELECT value FROM view_revisions WHERE name='agents'), sum(value),
         (SELECT CASE WHEN at>0 THEN at END FROM messages ORDER BY id DESC LIMIT 1),
         (SELECT CASE WHEN at>0 THEN at END FROM activity ORDER BY id DESC LIMIT 1)
         FROM view_revisions WHERE name IN ('threads','messages','members','member_intervals','user_reads')";

    pub(super) fn dashboard_counts_locked(&self, st: &St, history: bool) -> R<(Value, i64, bool)> {
        let (agents_version, unread_version, last_message, last_activity) = st
            .db
            .prepare_cached(Self::DASHBOARD_REVISIONS)?
            .query_row([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            })?;
        let mut cache = self
            .dashboard_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if cache.agents.as_ref().map(|(version, _)| *version) != Some(agents_version) {
            let counts = rows(&st.db, &format!(
                "SELECT count(*) agents, max(launched_at) FILTER (WHERE launched_at>0) launched,
                 count(*) FILTER (WHERE state='working') working,
                 count(*) FILTER (WHERE state='idle') idle, count(*) FILTER (WHERE state='paused') paused,
                 count(*) FILTER (WHERE state='crashed') crashed,
                 count(*) FILTER (WHERE {PAUSE_ELIGIBLE}) pause_eligible,
                 count(*) FILTER (WHERE {RESUME_ELIGIBLE}) resume_eligible,
                 count(*) FILTER (WHERE {RESTART_PAUSED}) restart_paused FROM agents"
            ), [])?.pop().unwrap();
            cache.agents = Some((agents_version, counts));
        }
        if cache.unread.map(|(version, _)| version) != Some(unread_version) {
            let unread = st.db.query_row(
                &format!("SELECT unread FROM ({}) WHERE id=1", Self::project_sql()),
                [],
                |r| r.get(0),
            )?;
            cache.unread = Some((unread_version, unread));
        }
        let mut counts = cache.agents.as_ref().unwrap().1.clone();
        counts["last_message"] = json!(last_message);
        counts["last_activity"] = json!(last_activity);
        if history {
            // First use walks the event history. Ordinary directory and
            // overview polls need only the counters and newest row IDs.
            let dates = cache.lifecycle.latest(st)?;
            counts["last_paused"] = json!(dates.last_paused);
            counts["last_resumed"] = json!(dates.last_resumed);
            counts["last_closed"] = json!(dates.last_closed);
            counts["last_reopened"] = json!(dates.last_reopened);
        }
        Ok((counts, cache.unread.unwrap().1, st.starts_held))
    }

    pub fn project_view(&self, id: i64) -> R<Value> {
        rows(
            &self.lock().db,
            &format!("{} WHERE p.id=?1", Self::project_sql()),
            [id],
        )?
        .pop()
        .ok_or_else(|| not_found(format!("no project {id}")))
    }

    pub(crate) fn project_revision(&self) -> R<String> {
        match self.directory().as_ref() {
            Some(snapshot) => Ok(snapshot.revision.clone()),
            None => self.project_revision_locked(&self.lock()),
        }
    }

    pub(super) fn project_revision_locked(&self, st: &St) -> R<String> {
        let counters = Revisions::read(st)?;
        self.revision_for(
            &[
                "projects",
                "configs",
                "project_counts",
                "threads",
                "messages",
                "members",
                "member_intervals",
                "user_reads",
            ],
            "project-summary",
            |name| counters.get(name),
        )
    }

    pub fn projects_page(&self, q: PageQuery) -> R<Value> {
        let st = self.lock();
        self.select_page(
            &st,
            &q,
            &[
                "projects",
                "configs",
                "agents",
                "threads",
                "messages",
                "members",
                "member_intervals",
                "user_reads",
            ],
            "projects",
            &Self::project_sql(),
            &[],
            true,
        )?
        .finish(&q)
    }

    #[cfg(test)]
    pub fn agents_page(&self, project: Option<i64>, group: Option<&str>, q: PageQuery) -> R<Value> {
        self.filtered_agents_page(
            project,
            AgentFilter {
                group,
                ..AgentFilter::default()
            },
            q,
        )
    }

    fn agent_runtime_revision(st: &St) -> String {
        let mut stopping: Vec<i64> = st
            .stopping_agents
            .iter()
            .copied()
            .chain(
                st.procs
                    .iter()
                    .filter(|(_, p)| p.stopping)
                    .map(|(id, _)| *id),
            )
            .collect();
        stopping.sort_unstable();
        stopping.dedup();
        let mut waiting: Vec<_> = st
            .waiting_updates
            .iter()
            .map(|(id, wait)| (*id, format!("{wait:?}")))
            .collect();
        waiting.sort_unstable();
        fingerprint(format!("{stopping:?}:{waiting:?}"))
    }

    fn agent_scope(
        st: &St,
        project: Option<i64>,
        category: &str,
        query: &ParsedAgentQuery,
    ) -> String {
        format!(
            "agents:{project:?}:{category}:{}:{}",
            query.scope(),
            Self::agent_runtime_revision(st)
        )
    }

    fn agent_source(st: &St, predicate: &str) -> String {
        let mut stopping: Vec<i64> = st
            .stopping_agents
            .iter()
            .copied()
            .chain(
                st.procs
                    .iter()
                    .filter(|(_, p)| p.stopping)
                    .map(|(id, _)| *id),
            )
            .collect();
        stopping.sort_unstable();
        stopping.dedup();
        let stopping = if stopping.is_empty() {
            "0".into()
        } else {
            format!(
                "a.id IN ({})",
                stopping
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            )
        };
        format!("SELECT a.*,{stopping} stopping,
          a.state IN ('working','idle') is_active,
          (a.state IN ('paused','crashed') OR {stopping} OR a.wake_queued_at IS NOT NULL OR EXISTS(SELECT 1 FROM agent_starts s WHERE s.agent_id=a.id)) needs_attention,
          a.state IN ('done','closed','replaced') is_finished
          FROM agents a WHERE (?1 IS NULL OR a.project=?1) AND ({predicate})")
    }

    pub(super) fn agent_counts(
        st: &St,
        project: Option<i64>,
        query: &ParsedAgentQuery,
    ) -> R<Value> {
        let (predicate, params) = query.compile(project);
        let states = STATES
            .iter()
            .map(|state| format!("coalesce(sum(state='{state}'),0) \"{state}\""))
            .collect::<Vec<_>>()
            .join(",");
        Ok(rows(&st.db, &format!("SELECT count(*) \"all\",coalesce(sum(is_active),0) active,coalesce(sum(needs_attention),0) attention,coalesce(sum(is_finished),0) finished,{states} FROM ({})", Self::agent_source(st, &predicate)), rusqlite::params_from_iter(params))?.remove(0))
    }

    pub fn filtered_agents_page(
        &self,
        project: Option<i64>,
        filters: AgentFilter<'_>,
        q: PageQuery,
    ) -> R<Value> {
        let query = filters.normalized()?;
        let order = agent_sort::Order::parse(filters, &q)?;
        let predicate = match filters.category {
            "all" => "1",
            "active" => "is_active",
            "attention" => "needs_attention",
            "finished" => "is_finished",
            "working" => "state='working'",
            "idle" => "state='idle'",
            "paused" => "state='paused'",
            "crashed" => "state='crashed'",
            "done" => "state='done'",
            "closed" => "state='closed'",
            "replaced" => "state='replaced'",
            _ => unreachable!(),
        };
        let mut st = self.lock();
        st.atomic(|st| {
        let (condition, args) = query.compile(project);
        let sql=format!("SELECT id,project,name,grp \"group\",harness,model,effort,state,status_text status,substr(task,1,400) task_preview,
          substr(problem,1,400) problem_preview,problem IS NOT NULL has_problem,
          (state='crashed' AND EXISTS(SELECT 1 FROM agent_failures f WHERE f.agent_id=id AND json_extract(f.details,'$.kind')='model_unavailable')) model_unavailable,launched_by,launched_at,
          pause_reason,paused_by,paused_at,done_req,turns,ended_at,wake_queued_at,wake_why wake_reason
          FROM ({}) WHERE {predicate}", Self::agent_source(st, &condition));
        let scope = Self::agent_scope(st, project, filters.category, &query);
        let mut page = if let Some(order) = &order {
            let revision = self.view_revision(st, AGENT_TABLES, &order.scope(&scope))?;
            if let Some(unchanged) = q.snapshot(&revision)? {
                return Ok(unchanged);
            }
            order.select(self, st, q.limit, revision, &sql, args)?
        } else {
            self.select_page(st, &q, AGENT_TABLES, &scope, &sql, &args, true)?
        };
        for item in &mut page.items {
            tokens::attach(st, item)?;
            item["locks"] = json!(st.held_by(item["id"].as_i64().unwrap())?);
            Self::replacement_fields(st, item)?;
            let waiting = st.waiting_updates.get(&item["id"].as_i64().unwrap());
            item["is_waiting"] = json!(waiting.is_some());
            item["waiting"] = waiting.map(Waiting::view).unwrap_or(Value::Null);
        }
        let counts = Self::agent_counts(st, project, &query)?;
        let project_total: i64 = st.db.query_row("SELECT count(*) FROM agents WHERE ?1 IS NULL OR project=?1", [project], |r| r.get(0))?;
        let event_cursor: i64 = st.db.query_row("SELECT coalesce(max(id),0) FROM events", [], |r| r.get(0))?;
        let extra = json!({"counts":counts,"project_total":project_total,"event_cursor":event_cursor});
        match order {
            Some(order) => order.finish(page, &q, extra),
            None => page.finish_with(&q, &extra),
        }
        })
    }

    #[cfg(test)]
    pub fn threads_page(
        &self,
        project: Option<i64>,
        agent: Option<i64>,
        viewer: Option<i64>,
        q: PageQuery,
    ) -> R<Value> {
        let st = self.lock();
        let project = Self::viewer_project(&st, project, viewer)?;
        if agent.is_some_and(|id| id < 0) {
            return Err(bad("agent must be 0 (user) or a positive agent ID"));
        }
        if let Some(id) = agent.filter(|id| *id > 0) {
            let member_project = st.agent(id)?.project;
            if project.is_some_and(|project| project != member_project) {
                return Err(bad("agent is in another project"));
            }
        }
        let sql=format!("SELECT t.id,t.project,t.title,t.created_by,t.created_at,
          (SELECT count(*) FROM messages m WHERE m.thread_id=t.id) messages,
          (SELECT max(at) FROM messages m WHERE m.thread_id=t.id) last_at
          FROM threads t WHERE (?1 IS NULL OR t.project=?1) AND (?2 IS NULL OR EXISTS(SELECT 1 FROM members b WHERE b.thread_id=t.id AND b.agent_id=?2)) AND {}",Self::thread_visible_sql("t.id","?3"));
        let mut page = self.select_page(
            &st,
            &q,
            &[
                "threads",
                "messages",
                "members",
                "thread_filters",
                "thread_access",
                "closed_threads",
                "thread_owners",
                "thread_exclusions",
                "user_reads",
                "member_intervals",
            ],
            &format!("threads:{project:?}:{agent:?}:{}", viewer.unwrap_or(0)),
            &sql,
            &[project.into(), agent.into(), viewer.unwrap_or(0).into()],
            true,
        )?;
        for item in &mut page.items {
            let tid = item["id"].as_i64().unwrap();
            item["unread"] = json!(Self::user_unread(&st, tid)?);
            let ids = rows(
                &st.db,
                "SELECT agent_id id FROM members WHERE thread_id=?1 ORDER BY agent_id",
                [tid],
            )?;
            item["members"] = json!(ids.iter().map(|v| v["id"].clone()).collect::<Vec<_>>());
            item["user_member"] = json!(ids.iter().any(|v| v["id"] == 0));
            item["watch"] = Self::thread_watch(&st, tid)?;
            Self::attach_thread_access(&st, item)?;
        }
        page.finish(&q)
    }

    pub(super) fn lock_sql() -> &'static str {
        "SELECT l.rowid id,l.project,l.name,l.about,l.holder,a.name holder_name,a.state holder_state,
         l.acquired_at,l.expires_at,coalesce(c.disabled,0) disabled,d.actor disabled_by,d.at disabled_at
         FROM locks l LEFT JOIN agents a ON a.id=l.holder LEFT JOIN lock_controls c ON c.project=l.project AND c.name=l.name
         LEFT JOIN events d ON c.disabled=1 AND d.id=c.generation AND d.project=l.project AND d.lock=l.name
            AND d.kind='lock.disabled' AND json_extract(d.details,'$.global')=0"
    }

    pub(super) fn attach_queue(st: &St, item: &mut Value) {
        item["disabled"] = json!(item["disabled"] == 1);
        let key = (
            item["project"].as_i64().unwrap(),
            item["name"].as_str().unwrap().to_string(),
        );
        item["queue"] = json!(st.queues.get(&key).cloned().unwrap_or_default());
        item["holder_stopping"] = json!(
            item["holder"]
                .as_i64()
                .is_some_and(|id| st.stopping_agents.contains(&id)
                    || st.procs.get(&id).is_some_and(|p| p.stopping))
        );
    }

    pub fn lock_view(&self, lookup: LockLookup, project: Option<i64>) -> R<Value> {
        let st = self.lock();
        let (column, key) = lookup.sql_key();
        let mut item = rows(
            &st.db,
            &format!(
                "{} WHERE {column}=?1 AND (?2 IS NULL OR l.project=?2)",
                Self::lock_sql()
            ),
            params![key, project],
        )?
        .pop()
        .ok_or_else(|| not_found("no such lock in this project"))?;
        Self::attach_queue(&st, &mut item);
        Ok(item)
    }

    pub fn locks_page(&self, project: Option<i64>, q: PageQuery) -> R<Value> {
        let st = self.lock();
        let mut page = self.select_page(
            &st,
            &q,
            &["locks", "lock_controls", "agents"],
            &format!(
                "locks:{project:?}:{}",
                fingerprint(format!("{:?}", st.queues))
            ),
            &format!("{} WHERE ?1 IS NULL OR l.project=?1", Self::lock_sql()),
            &[project.into()],
            true,
        )?;
        for item in &mut page.items {
            Self::attach_queue(&st, item);
        }
        page.finish(&q)
    }

    fn config_locked(st: &St, id: i64) -> R<Value> {
        let mut c = if id == 1 {
            json!({"id":1,"name":"Default","settings":Settings::default()})
        } else {
            let mut c = rows(
                &st.db,
                "SELECT id,name,settings FROM global.configs WHERE id=?1",
                [id],
            )?
            .pop()
            .ok_or_else(|| not_found(format!("no config {id}")))?;
            c["settings"] = serde_json::from_str(c["settings"].as_str().unwrap())
                .map_err(|_| bad("invalid saved settings"))?;
            c
        };
        c["projects"] = json!(
            rows(
                &st.db,
                "SELECT id FROM projects WHERE config=?1 AND custom IS NULL ORDER BY id",
                [id]
            )?
            .iter()
            .map(|r| r["id"].clone())
            .collect::<Vec<_>>()
        );
        Ok(c)
    }

    pub fn config_view(&self, id: i64) -> R<Value> {
        Self::config_locked(&self.lock(), id)
    }

    pub fn configs_page(&self, q: PageQuery) -> R<Value> {
        let st = self.lock();
        let sql = "SELECT 1 id,'Default' name UNION ALL SELECT id,name FROM global.configs";
        let mut page =
            self.select_page(&st, &q, &["configs", "projects"], "configs", sql, &[], true)?;
        for item in &mut page.items {
            *item = Self::config_locked(&st, item["id"].as_i64().unwrap())?;
        }
        page.finish(&q)
    }

    pub fn activity_page(
        &self,
        project: Option<i64>,
        q: PageQuery,
        viewer: Option<i64>,
    ) -> R<Value> {
        let st = self.lock();
        let project = Self::viewer_project(&st, project, viewer)?;
        let mut page = self.select_page(
            &st,
            &q,
            &["activity"],
            &format!("activity:{project:?}"),
            "SELECT id,project,at,actor,CASE WHEN length(CAST(what AS BLOB))>?2 THEN NULL ELSE what END what,
             length(CAST(what AS BLOB))>?2 truncated FROM activity WHERE ?1 IS NULL OR project IS NULL OR project=?1",
            &[project.into(), q.max_bytes.into()],
            false,
        )?;
        for item in &mut page.items {
            if item["truncated"] == 0 {
                item.as_object_mut().unwrap().remove("truncated");
            } else {
                item["truncated"] = json!(true);
            }
        }
        page.finish(&q)
    }

    pub fn activity_view(&self, id: i64, project: Option<i64>, viewer: Option<i64>) -> R<Value> {
        let st = self.lock();
        let project = Self::viewer_project(&st, project, viewer)?;
        rows(&st.db,"SELECT id,project,at,actor,what FROM activity WHERE id=?1 AND (?2 IS NULL OR project IS NULL OR project=?2)",params![id,project])?.pop().ok_or_else(||not_found(format!("no activity {id}")))
    }

    pub fn notices_page(&self, agent: i64, q: PageQuery) -> R<Value> {
        let st = self.lock();
        st.agent(agent)?;
        let mut page = self.select_page(
            &st,
            &q,
            &["notices"],
            &format!("notices:{agent}"),
            "SELECT id,CASE WHEN length(CAST(text AS BLOB))>?2 THEN NULL ELSE text END text,
             shown,length(CAST(text AS BLOB))>?2 truncated FROM notices WHERE agent_id=?1",
            &[agent.into(), q.max_bytes.into()],
            false,
        )?;
        for item in &mut page.items {
            if item["truncated"] == 0 {
                item.as_object_mut().unwrap().remove("truncated");
            } else {
                item["truncated"] = json!(true);
            }
        }
        page.finish(&q)
    }

    pub fn notice_view(&self, agent: i64, id: i64) -> R<Value> {
        let st = self.lock();
        st.agent(agent)?;
        rows(
            &st.db,
            "SELECT id,text,shown FROM notices WHERE agent_id=?1 AND id=?2",
            params![agent, id],
        )?
        .pop()
        .ok_or_else(|| not_found(format!("no notice {id} for agent {agent}")))
    }

    pub fn receipt_view(&self, id: i64, agent: Option<i64>) -> R<Value> {
        let st = self.lock();
        let project = agent
            .filter(|a| *a > 0)
            .map(|a| st.agent(a).map(|a| a.project))
            .transpose()?;
        Self::event_rows(&st,&format!("SELECT * FROM events WHERE id=?1 AND kind='command.receipt' AND (?2 IS NULL OR project=?2) AND (thread IS NULL OR {})",Self::thread_visible_sql("events.thread","?3")),params![id,project,agent.unwrap_or(0)])?.pop().ok_or_else(||not_found(format!("no receipt {id}")))
    }

    /// A large mutation result is retained, not truncated into a receipt that
    /// encourages replaying a successful command. Only reads retrieve details.
    pub fn compact_receipt(
        &self,
        value: Value,
        agent: Option<i64>,
        project: Option<i64>,
        thread: Option<i64>,
    ) -> Value {
        if value.to_string().len() <= 16000 {
            return value;
        }
        let st = self.lock();
        let project = project
            .or_else(|| {
                agent
                    .filter(|a| *a > 0)
                    .and_then(|a| st.agent(a).ok().map(|a| a.project))
            })
            .or_else(|| thread.and_then(|t| Self::thread_project(&st, t).ok()));
        let mut result = json!({"result_truncated":true,"counts":{}});
        for (key, item) in value.as_object().into_iter().flatten() {
            if let Some(items) = item.as_array() {
                result["counts"][key] = json!(items.len());
                // Samples are explicit; complete warnings and recipient results
                // remain in the immutable event, even if one item alone is huge.
                let mut sample = Vec::new();
                for item in items.iter().take(10) {
                    sample.push(item.clone());
                    if json!(sample).to_string().len() > 1024 {
                        sample.pop();
                        break;
                    }
                }
                result[key] = json!(sample);
            } else if item.to_string().len() < 1024 {
                result[key] = item.clone();
            }
        }
        let global = project.is_none();
        let project = project.or_else(|| {
            st.db
                .query_row("SELECT id FROM projects ORDER BY id LIMIT 1", [], |r| {
                    r.get(0)
                })
                .ok()
        });
        let stored = project
            .ok_or_else(|| bad("receipt project unavailable"))
            .and_then(|p| {
                st.event(
                    p,
                    agent,
                    thread,
                    "command.receipt",
                    &who(agent.unwrap_or(0)),
                    json!({"response":value,"global":global}),
                )?;
                Ok(st.db.last_insert_rowid())
            });
        match stored {
            Ok(id) => {
                result["receipt_event"] = json!(id);
                if let Some(project) = self.project_key() {
                    result["receipt_path"] = json!(format!("/p/{project}/receipts/{id}"));
                }
            }
            Err(error) => {
                result["receipt_error"] = json!(format!(
                    "Action completed, but its full receipt could not be saved: {}. Inspect current state before any retry.",
                    error.1.chars().take(300).collect::<String>()
                ))
            }
        }
        result
    }

    fn project_resource_counts(st: &St, project: i64) -> R<Value> {
        let (held, locks): (i64, i64) = st.db.query_row(
            "SELECT count(holder), count(*) FROM locks WHERE project=?1",
            [project],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(json!({"locks":{"held":held,"total":locks}}))
    }

    pub fn overview(&self, project: Option<i64>, since: Option<&str>) -> R<Value> {
        self.overview_since(project, since, std::convert::identity)
    }

    pub(crate) fn overview_since(
        &self,
        project: Option<i64>,
        since: Option<&str>,
        combine: impl FnOnce(String) -> String,
    ) -> R<Value> {
        let st = self.lock();
        let counters = Revisions::read(&st)?;
        let mut dependencies = vec!["epoch", "usage", "usage_checks"];
        for (_, tables) in OVERVIEW_COLLECTIONS {
            dependencies.extend_from_slice(tables);
        }
        let versions = dependencies
            .into_iter()
            .map(|name| Ok((name, counters.get(name)?)))
            .collect::<R<Vec<_>>>()?;
        let queues = fingerprint(format!("{:?}", st.queues));
        let revision = combine(fingerprint((
            &self.home,
            project,
            st.starts_held,
            queues.as_str(),
            Self::agent_runtime_revision(&st),
            versions,
        )));
        if since == Some(revision.as_str()) {
            return Ok(json!({"unchanged":true,"revision":revision}));
        }
        let current = if let Some(id) = project {
            rows(
                &st.db,
                &format!("{} WHERE p.id=?1", Self::project_sql()),
                [id],
            )?
            .pop()
        } else {
            None
        };
        let current = match current {
            Some(p) => Some(p),
            None => rows(
                &st.db,
                &format!("{} ORDER BY p.name,p.id LIMIT 1", Self::project_sql()),
                [],
            )?
            .pop(),
        };
        let pid = current.as_ref().and_then(|p| p["id"].as_i64());
        let mut revisions = serde_json::Map::new();
        for &(name, tables) in OVERVIEW_COLLECTIONS {
            let scope = match name {
                "projects" | "configs" => name.to_string(),
                "agents" => Self::agent_scope(&st, pid, "all", &ParsedAgentQuery::default()),
                "threads" => format!("threads:{pid:?}:None:0"),
                "locks" => format!("locks:{pid:?}:{queues}"),
                "activity" => format!("activity:{pid:?}"),
                _ => format!("{name}:{pid:?}"),
            };
            revisions.insert(
                name.into(),
                json!(self.revision_for(tables, &scope, |key| counters.get(key))?),
            );
        }
        let unread_total: i64 = st.db.query_row(
            &format!("SELECT count(*) FROM ({}) m LEFT JOIN user_reads r ON r.thread_id=m.thread_id WHERE m.id>coalesce(r.message_id,0)", Self::OWNER_RECEIVED_MESSAGES),
            [], |r| r.get(0),
        )?;
        let s = st.settings_for(pid);
        let global_actions = Self::action_counts(&st, None)?;
        let project_actions = match pid {
            Some(pid) => Self::action_counts(&st, Some(pid))?,
            None => json!({"pause_eligible":0,"resume_eligible":0,"restart_paused":0}),
        };
        let agent_counts = Self::agent_counts(&st, pid, &ParsedAgentQuery::default())?;
        let resources = pid
            .map(|id| Self::project_resource_counts(&st, id))
            .transpose()?;
        let (total, per) = st.active_counts(pid)?;
        let mut limits = Self::account_readings(&st)?;
        limits["limits"] = json!(s.limits);
        limits["active"] = json!({"total":total,"per_harness":per});
        limits["text"] = json!(st.limits_text(pid)?);
        Ok(
            json!({"url":self.url,"project":current,"unread_total":unread_total,"restart_paused":global_actions["restart_paused"],"resume_eligible":global_actions["resume_eligible"],"pause_eligible":global_actions["pause_eligible"],"project_actions":project_actions,"agent_counts":agent_counts,"resource_counts":resources,"limits":limits,"revisions":revisions,"revision":revision}),
        )
    }

    pub fn thread_page(&self, tid: i64, agent: Option<i64>, mut q: PageQuery) -> R<Value> {
        q.validate()?;
        let st = self.lock();
        let actor = agent.unwrap_or(0);
        Self::require_thread_read(&st, tid, actor)?;
        let mut t = rows(
            &st.db,
            "SELECT id,project,title,created_by,created_at FROM threads WHERE id=?1",
            [tid],
        )?
        .remove(0);
        Self::attach_thread_access(&st, &mut t)?;
        t["members"] = json!(
            rows(
                &st.db,
                "SELECT agent_id id FROM members WHERE thread_id=?1 ORDER BY agent_id",
                [tid]
            )?
            .iter()
            .map(|v| v["id"].clone())
            .collect::<Vec<_>>()
        );
        t["watch"] = Self::thread_watch(&st, tid)?;
        let read = Self::user_read_cursor(&st, tid)?;
        let latest: i64 = st.db.query_row(
            "SELECT coalesce(max(id),0) FROM messages WHERE thread_id=?1",
            [tid],
            |r| r.get(0),
        )?;
        t["latest_message"] = json!(latest);
        t["last_read"] = json!(read);
        t["unread"] = json!(Self::user_unread(&st, tid)?);
        let first_unread: Option<i64> = if actor == 0 {
            st.db.query_row("SELECT min(m.id) FROM messages m JOIN members b ON b.thread_id=m.thread_id AND b.agent_id=0 WHERE m.thread_id=?1 AND m.sender<>0 AND m.id>?2 AND EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=m.thread_id AND i.agent_id=0 AND m.id>i.start_after AND (i.end_after IS NULL OR m.id<=i.end_after))",params![tid,read],|r|r.get(0))?
        } else {
            None
        };
        let catchup = q.before.is_none() && q.after.is_none() && first_unread.is_some();
        let since = q.since.take();
        if catchup {
            q.after = Some(first_unread.unwrap() - 1);
        }
        let sql = format!(
            "SELECT id,thread_id thread,sender,at,CASE WHEN length(CAST(text AS BLOB))>{} THEN NULL ELSE text END text,length(CAST(text AS BLOB))>{} truncated FROM messages WHERE thread_id=?1",
            q.max_bytes, q.max_bytes
        );
        let mut page = self.select_page(
            &st,
            &q,
            Self::message_page_tables(actor),
            &format!("messages:{tid}:{actor}"),
            &sql,
            &[tid.into()],
            false,
        )?;
        if since.as_deref() == Some(page.revision.as_str()) {
            page.unchanged = Some(json!({"unchanged":true,"revision":page.revision}));
            page.items.clear();
        }
        for item in &mut page.items {
            if item["truncated"] == 0 {
                item.as_object_mut().unwrap().remove("truncated");
            } else {
                item["truncated"] = json!(true);
            }
            Self::message_context(&st, item, Some(actor))?;
        }
        t["catchup"] = json!(catchup);
        Self::attach_thread_history(&st, tid, &mut t)?;
        t = self.public_value(t);
        // Reserve the serialized outer fields. Trim optional history before
        // allowing it to crowd the first message off a normal page.
        let overhead = |v: &Value| v.to_string().len() + r#","messages":"#.len();
        let first_size = page.items.first().map_or(0, |v| v.to_string().len());
        let mut available = (q.max_bytes as usize).saturating_sub(overhead(&t));
        if available < first_size + 256 && t["events"].as_array().is_some_and(|v| !v.is_empty()) {
            t["events"] = json!([]);
            t["events_more"] = json!(true);
            available = (q.max_bytes as usize).saturating_sub(overhead(&t));
        }
        // If metadata alone overflows, retain versioned chunk access.
        if available >= 512 {
            q.max_bytes = available as i64;
        }
        t["messages"] = page.finish(&q)?;
        Ok(t)
    }

    pub fn messages_page(&self, tid: i64, agent: Option<i64>, q: PageQuery) -> R<Value> {
        q.validate()?;
        let st = self.lock();
        let actor = agent.unwrap_or(0);
        Self::require_thread_read(&st, tid, actor)?;
        let sql = format!(
            "SELECT id,thread_id thread,sender,at,CASE WHEN length(CAST(text AS BLOB))>{} THEN NULL ELSE text END text,length(CAST(text AS BLOB))>{} truncated FROM messages WHERE thread_id=?1",
            q.max_bytes, q.max_bytes
        );
        let mut page = self.select_page(
            &st,
            &q,
            Self::message_page_tables(actor),
            &format!("messages:{tid}:{actor}"),
            &sql,
            &[tid.into()],
            false,
        )?;
        for item in &mut page.items {
            if item["truncated"] == 0 {
                item.as_object_mut().unwrap().remove("truncated");
            } else {
                item["truncated"] = json!(true);
            }
            Self::message_context(&st, item, Some(actor))?;
        }
        page.finish(&q)
    }

    pub fn thread_metadata(&self, tid: i64, agent: Option<i64>) -> R<Value> {
        let st = self.lock();
        Self::require_thread_read(&st, tid, agent.unwrap_or(0))?;
        let mut t = rows(
            &st.db,
            "SELECT id,project,title,created_by,created_at FROM threads WHERE id=?1",
            [tid],
        )?
        .remove(0);
        Self::attach_thread_access(&st, &mut t)?;
        t["members"] = json!(
            rows(
                &st.db,
                "SELECT agent_id id FROM members WHERE thread_id=?1 ORDER BY agent_id",
                [tid]
            )?
            .iter()
            .map(|v| v["id"].clone())
            .collect::<Vec<_>>()
        );
        t["watch"] = Self::thread_watch(&st, tid)?;
        t["excluded_members"] = json!(
            rows(
                &st.db,
                "SELECT agent_id id FROM thread_exclusions WHERE thread_id=?1 ORDER BY agent_id",
                [tid]
            )?
            .iter()
            .map(|v| v["id"].clone())
            .collect::<Vec<_>>()
        );
        Self::attach_thread_history(&st, tid, &mut t)?;
        let read = Self::user_read_cursor(&st, tid)?;
        t["last_read"] = json!(read);
        t["unread"] = json!(Self::user_unread(&st, tid)?);
        t["latest_message"] = json!(st.db.query_row(
            "SELECT coalesce(max(id),0) FROM messages WHERE thread_id=?1",
            [tid],
            |r| r.get::<_, i64>(0)
        )?);
        t["first_unread"]=json!(st.db.query_row("SELECT min(m.id) FROM messages m JOIN members b ON b.thread_id=m.thread_id AND b.agent_id=0 WHERE m.thread_id=?1 AND m.sender<>0 AND m.id>?2 AND EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=m.thread_id AND i.agent_id=0 AND m.id>i.start_after AND (i.end_after IS NULL OR m.id<=i.end_after))",params![tid,read],|r|r.get::<_,Option<i64>>(0))?);
        Ok(t)
    }

    pub fn inbox_page(&self, agent: i64, mark: &str, mut q: PageQuery) -> R<Value> {
        q.validate()?;
        let st = self.lock();
        st.agent(agent)?;
        let mark = parse_mark(mark)?;
        let revision = self.view_revision(
            &st,
            &["messages", "marks", "member_intervals", "thread_access"],
            &format!("inbox:{agent}:{mark}"),
        )?;
        if let Some(unchanged) = q.snapshot(&revision)? {
            return Ok(unchanged);
        }
        q.since = None;
        // Inbox starts at the oldest item so a bounded default cannot hide an
        // earlier outstanding task. Zero is an internal initial cursor only.
        if q.before.is_none() && q.after.is_none() {
            q.after = Some(0);
        }
        let sql=format!("SELECT m.id,m.thread_id thread,t.title,m.sender,m.at,coalesce(k.mark,'new') mark,
            CASE WHEN length(CAST(m.text AS BLOB))>{} THEN NULL ELSE m.text END text,length(CAST(m.text AS BLOB))>{} truncated
            FROM messages m JOIN threads t ON t.id=m.thread_id LEFT JOIN marks k ON k.agent_id=?1 AND k.message_id=m.id
            WHERE EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=m.thread_id AND i.agent_id=?1)
              AND (NOT EXISTS(SELECT 1 FROM thread_access p WHERE p.thread_id=t.id AND p.private=1) OR EXISTS(SELECT 1 FROM members b WHERE b.thread_id=t.id AND b.agent_id=?1))
              AND m.sender<>?1 AND coalesce(k.mark,'new')=?2",q.max_bytes,q.max_bytes);
        let mut page = self.select_page(
            &st,
            &q,
            &["messages", "marks", "member_intervals", "thread_access"],
            &format!("inbox:{agent}:{mark}"),
            &sql,
            &[agent.into(), mark.to_string().into()],
            true,
        )?;
        for item in &mut page.items {
            if item["truncated"] == 0 {
                item.as_object_mut().unwrap().remove("truncated");
            } else {
                item["truncated"] = json!(true);
            }
            Self::message_context(&st, item, Some(agent))?;
        }
        page.finish(&q)
    }

    /// Confirm only complete inbox bodies after the HTTP response was written.
    pub(crate) fn confirm_inbox_read(&self, agent: i64, delivered: &[(i64, i64)]) -> R<()> {
        if delivered.is_empty() {
            return Ok(());
        }
        let mut st = self.lock();
        st.atomic(|st| {
            let ids = delivered.iter().map(|(_,mid)|mid.to_string()).collect::<Vec<_>>().join(",");
            let mut throughs = BTreeMap::new();
            for &(tid, mid) in delivered {
                throughs.entry(tid).and_modify(|v: &mut i64| *v=(*v).max(mid)).or_insert(mid);
            }
            for (tid, through) in throughs {
                let gap: Option<i64> = st.db.query_row(&format!("SELECT min(m.id) FROM messages m JOIN members b ON b.thread_id=m.thread_id AND b.agent_id=?1 WHERE m.thread_id=?2 AND m.sender<>?1 AND m.id>b.last_notified AND m.id<=?3 AND m.id NOT IN ({ids}) AND EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=m.thread_id AND i.agent_id=?1 AND m.id>i.start_after AND (i.end_after IS NULL OR m.id<=i.end_after))"),params![agent,tid,through],|r|r.get(0))?;
                st.db.execute("UPDATE members SET last_notified=max(last_notified,?3) WHERE agent_id=?1 AND thread_id=?2",params![agent,tid,gap.map_or(through,|id|id-1)])?;
            }
            Ok(())
        })
    }

    // ---------- views ----------

    #[cfg(test)]
    pub fn agents(&self, project: Option<i64>, group: Option<&str>) -> R<Vec<Value>> {
        let st = self.lock();
        Self::agents_locked(&st, project, group)
    }

    #[cfg(test)]
    fn agents_locked(st: &St, project: Option<i64>, group: Option<&str>) -> R<Vec<Value>> {
        let mut v = rows(
            &st.db,
            "SELECT id, project, name, grp \"group\", task, harness, model, effort, state, status_text status,
                    session_id session, launched_by, launched_at, pause_reason, paused_by, paused_at, done_req,
                    turns, ended_at, wake_queued_at,
                    wake_why wake_reason, problem
             FROM agents WHERE (?1 IS NULL OR project=?1) AND (?2 IS NULL OR grp=?2) ORDER BY id",
            params![project, group],
        )?;
        for a in &mut v {
            let id = a["id"].as_i64().unwrap();
            tokens::attach(st, a)?;
            a["locks"] = json!(st.held_by(id)?);
        }
        Ok(v)
    }

    #[cfg(test)]
    pub fn agent_view(&self, id: i64) -> R<Value> {
        self.agent_view_for(id, None)
    }

    pub fn agent_view_for(&self, id: i64, agent: Option<i64>) -> R<Value> {
        let st = self.lock();
        let project = st.agent(id)?.project;
        if let Some(a) = agent.filter(|a| *a > 0)
            && st.agent(a)?.project != project
        {
            return Err(bad("agent is in another project"));
        }
        let mut a = rows(&st.db,"SELECT id,project,name,grp \"group\",task,harness,model,effort,state,status_text status,
            session_id session,launched_by,launched_at,pause_reason,paused_by,paused_at,done_req,
            turns,ended_at,wake_queued_at,wake_why wake_reason,problem FROM agents WHERE id=?1",[id])?.remove(0);
        let (launch_count, predecessor): (i64, Option<i64>) = st.db.query_row(
            "SELECT (SELECT count(*) FROM agents WHERE launched_by=?1),
                    (SELECT json_extract(details,'$.predecessor') FROM events
                     WHERE agent=?1 AND kind='agent.replacement' ORDER BY id DESC LIMIT 1)",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        a["launch_count"] = json!(launch_count);
        a["predecessor"] = json!(predecessor);
        tokens::attach(&st, &mut a)?;
        a["failure"] = if a["state"] == "crashed" || a["state"] == "replaced" {
            st.failure_details(id)?
        } else {
            Value::Null
        };
        a["last_output_at"] = json!(
            st.db
                .query_row(
                    "SELECT last_output_at FROM agent_log_state WHERE agent_id=?1",
                    [id],
                    |r| r.get::<_, i64>(0)
                )
                .optional()?
        );
        a["locks"] = json!(st.held_by(id)?);
        let (name, path) = st.project(project)?;
        a["project_name"] = json!(name);
        a["project_path"] = json!(path);
        a["running_configuration"] = json!(
            st.procs
                .get(&id)
                .map(|p| json!({"model":p.model,"effort":p.effort}))
        );
        a["waiting"] = st
            .waiting_updates
            .get(&id)
            .filter(|_| a["state"] == "working")
            .map(Waiting::detail_view)
            .unwrap_or(Value::Null);
        a["subscriptions"] = subscriptions::summaries(&st, id, agent.unwrap_or(0))?;
        let diagnostic_items = Self::event_rows(
            &st,
            "SELECT id,at,kind,details FROM events WHERE agent=?1 AND kind='coordination.suspected-loop' ORDER BY id DESC LIMIT 3",
            [id],
        )?;
        a["diagnostics"] =
            json!({"suspected_loop":!diagnostic_items.is_empty(),"items":diagnostic_items});
        a["subscription_start_error"]=json!(st.db.query_row("SELECT coalesce(error,'Subscription wake startup did not commit') FROM subscription_starts WHERE agent=?1",[id],|r|r.get::<_,String>(0)).optional()?);
        if let Some(max) = st
            .settings_for(Some(project))
            .limits
            .delegated_crash_retries
            && let Some(used) = safeguards::attempts(&st, id)?
        {
            a["delegated_crash_retries"] = json!({"used":used,"limit":max});
        }
        a["retry"] = json!(
            rows(
                &st.db,
                "SELECT source,effort,same_model_attempts,eligible_at,handled,replacement,blocked FROM agent_retries WHERE agent_id=?1",
                [id]
            )?
            .pop()
        );
        a["continuation"] = json!(
            rows(
                &st.db,
                "SELECT text,CASE WHEN attempted=1 THEN 'Start attempt interrupted; waiting to save cancellation' ELSE blocked END blocked FROM agent_continuations WHERE agent_id=?1",
                [id]
            )?
            .pop()
        );
        Self::replacement_fields(&st, &mut a)?;
        a["limits"] = json!(st.limits_text(Some(project))?);
        a["threads"] = json!(rows(
            &st.db,
            &format!(
                "SELECT t.id,t.title FROM threads t JOIN members b ON b.thread_id=t.id WHERE b.agent_id=?1 AND {} ORDER BY t.id",
                Self::thread_visible_sql("t.id", "?2")
            ),
            params![id, agent.unwrap_or(0)]
        )?);
        a["lost_locks"] = json!(rows(
            &st.db,
            "SELECT at, text FROM notices WHERE agent_id=?1 AND text LIKE 'You no longer hold lock %' ORDER BY id DESC LIMIT 20",
            [id],
        )?);
        drop(st);
        // Provider directories can be large. Resolve private paths only for their readers,
        // after releasing the project lock needed by workers and other requests.
        let private = agent.is_none_or(|viewer| viewer == 0 || viewer == id);
        a["activity_command"] = json!(private.then(|| format!("acom log {id}")));
        a["conversation_history"] = if private {
            json!(a["session"].as_str().and_then(|session| {
                crate::harness::history_file(a["harness"].as_str().unwrap(), session)
            }))
        } else {
            Value::Null
        };
        Ok(a)
    }

    fn replacement_fields(st: &St, a: &mut Value) -> R<()> {
        let id = a["id"].as_i64().unwrap();
        a["has_diagnostics"]=json!(st.db.query_row("SELECT EXISTS(SELECT 1 FROM events WHERE agent=?1 AND kind='coordination.suspected-loop')",[id],|r|r.get::<_,bool>(0))?);
        a["stopping"] = json!(
            st.stopping_agents.contains(&id) || st.procs.get(&id).is_some_and(|p| p.stopping)
        );
        a["replacement_request"]=json!(rows(&st.db,"SELECT json_extract(request,'$.harness') harness,json_extract(request,'$.model') model,blocked FROM agent_handoffs WHERE agent_id=?1",[id])?.pop());
        let start = rows(&st.db, "SELECT predecessor,attempted,
            CASE WHEN attempted=1 THEN coalesce(blocked,'Startup attempt interrupted. Waiting to record failure')
            ELSE blocked END blocked FROM agent_starts WHERE agent_id=?1", [id])?.pop();
        a["replacement_start"] = Value::Null;
        if let Some(mut start) = start {
            if start["predecessor"].as_i64().is_some_and(|id| id > 0) {
                a["replacement_start"] = start;
            } else {
                start.as_object_mut().unwrap().remove("predecessor");
                a["initial_start"] = start;
                a["initial_start_pending"] = json!(true);
            }
        }
        a["replacement"]=json!(rows(&st.db,"SELECT json_extract(details,'$.replacement') id FROM events WHERE agent=?1 AND kind='agent.replaced' ORDER BY id DESC LIMIT 1",[id])?.pop().map(|v|v["id"].clone()));
        a["replacement_pending"] = json!(!a["replacement_request"].is_null());
        a["replacement_start_pending"] = json!(!a["replacement_start"].is_null());
        Ok(())
    }

    #[cfg(test)]
    pub fn threads(&self, project: Option<i64>, agent: Option<i64>) -> R<Vec<Value>> {
        let st = self.lock();
        let mut v = rows(
            &st.db,
            "SELECT t.id, t.project, t.title, t.created_by, t.created_at,
                    (SELECT count(*) FROM messages m WHERE m.thread_id=t.id) messages,
                    (SELECT max(at) FROM messages m WHERE m.thread_id=t.id) last_at
             FROM threads t
             WHERE (?1 IS NULL OR t.project=?1)
               AND (?2 IS NULL OR EXISTS (SELECT 1 FROM members b WHERE b.thread_id=t.id AND b.agent_id=?2))
             ORDER BY coalesce(last_at, t.created_at) DESC",
            params![project, agent],
        )?;
        for t in &mut v {
            Self::attach_thread_access(&st, t)?;
            t["unread"] = json!(Self::user_unread(&st, t["id"].as_i64().unwrap())?);
            let ids = rows(
                &st.db,
                "SELECT agent_id a FROM members WHERE thread_id=?1 ORDER BY agent_id",
                [t["id"].as_i64()],
            )?;
            t["members"] = json!(ids.iter().map(|r| r["a"].clone()).collect::<Vec<_>>());
            t["watch"] = Self::thread_watch(&st, t["id"].as_i64().unwrap())?;
        }
        Ok(v)
    }

    #[cfg(test)]
    pub fn thread(&self, tid: i64) -> R<Value> {
        self.thread_for(tid, Some(0))
    }

    #[cfg(test)]
    pub fn thread_for(&self, tid: i64, agent: Option<i64>) -> R<Value> {
        let st = self.lock();
        let project = Self::thread_project(&st, tid)?;
        if let Some(a) = agent.filter(|a| *a > 0)
            && st.agent(a)?.project != project
        {
            return Err(bad("thread is in another project"));
        }
        let mut t = rows(
            &st.db,
            "SELECT id, project, title, created_by, created_at FROM threads WHERE id=?1",
            [tid],
        )?
        .remove(0);
        Self::attach_thread_access(&st, &mut t)?;
        let ids = rows(
            &st.db,
            "SELECT agent_id a FROM members WHERE thread_id=?1 ORDER BY agent_id",
            [tid],
        )?;
        t["members"] = json!(ids.iter().map(|r| r["a"].clone()).collect::<Vec<_>>());
        let mut messages = rows(
            &st.db,
            "SELECT id,thread_id thread, sender, text, at FROM messages WHERE thread_id=?1 ORDER BY id",
            [tid],
        )?;
        for m in &mut messages {
            Self::message_context(&st, m, agent)?;
        }
        t["messages"] = json!(messages);
        t["watch"] = Self::thread_watch(&st, tid)?;
        Self::attach_thread_history(&st, tid, &mut t)?;
        t["last_read"] = json!(Self::user_read_cursor(&st, tid)?);
        t["unread"] = json!(Self::user_unread(&st, tid)?);
        Ok(t)
    }

    fn user_read_cursor(st: &St, tid: i64) -> R<i64> {
        Ok(st.db.query_row(
            "SELECT coalesce((SELECT message_id FROM user_reads WHERE thread_id=?1),0)",
            [tid],
            |r| r.get(0),
        )?)
    }

    pub(super) fn user_unread(st: &St, tid: i64) -> R<i64> {
        Ok(st.db.query_row(
            "SELECT count(*) FROM messages m JOIN members b ON b.thread_id=m.thread_id AND b.agent_id=0
             LEFT JOIN user_reads r ON r.thread_id=m.thread_id
             WHERE m.thread_id=?1 AND m.sender<>0 AND m.id>coalesce(r.message_id,0)
               AND EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=m.thread_id AND i.agent_id=0
                 AND m.id>i.start_after AND (i.end_after IS NULL OR m.id<=i.end_after))",
            [tid],
            |r| r.get(0),
        )?)
    }

    /// Acknowledge only the messages actually shown, never a later arrival.
    pub fn read_thread(&self, tid: i64, through: i64) -> R<Value> {
        let st = self.lock();
        Self::thread_project(&st, tid)?;
        let valid: bool = st.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE thread_id=?1 AND id=?2)",
            params![tid, through],
            |r| r.get(0),
        )?;
        if through < 0 || (through != 0 && !valid) {
            return Err(bad("message must be 0 or a message in this thread"));
        }
        st.db.execute(
            "INSERT INTO user_reads(thread_id,message_id) VALUES(?1,?2)
             ON CONFLICT(thread_id) DO UPDATE SET message_id=max(message_id,excluded.message_id)",
            params![tid, through],
        )?;
        Ok(
            json!({ "last_read": Self::user_read_cursor(&st, tid)?, "unread": Self::user_unread(&st, tid)? }),
        )
    }

    #[cfg(test)]
    pub fn message_for(&self, id: i64, agent: Option<i64>) -> R<Value> {
        self.message_for_thread(id, agent, None)
    }

    pub fn message_for_thread(&self, id: i64, agent: Option<i64>, thread: Option<i64>) -> R<Value> {
        let st = self.lock();
        if let Some(thread) = thread {
            if thread <= 0 {
                return Err(bad("thread must be a positive thread ID"));
            }
            Self::require_thread_read(&st, thread, agent.unwrap_or(0))?;
        }
        let mut m=rows(
            &st.db,
            "SELECT m.id, m.thread_id thread, t.title, m.sender, m.text, m.at FROM messages m JOIN threads t ON t.id=m.thread_id WHERE m.id=?1",
            [id],
        )?
        .pop()
        .ok_or_else(|| not_found(format!("no message {id}")))?;
        Self::require_thread_read(&st, m["thread"].as_i64().unwrap(), agent.unwrap_or(0))?;
        if thread.is_some_and(|thread| m["thread"].as_i64() != Some(thread)) {
            return Err(not_found(format!(
                "message {id} is not in thread {}",
                thread.unwrap()
            )));
        }
        Self::message_context(&st, &mut m, Some(agent.unwrap_or(0)))?;
        Ok(m)
    }

    pub(super) fn thread_watch(st: &St, tid: i64) -> R<Value> {
        let watch: Option<String> = st
            .db
            .query_row(
                "SELECT watch FROM thread_filters WHERE thread_id=?1",
                [tid],
                |r| r.get(0),
            )
            .optional()?;
        Ok(watch
            .map(|s| serde_json::from_str(&s).unwrap_or(json!([])))
            .unwrap_or(json!([])))
    }

    pub(super) fn message_context(st: &St, m: &mut Value, agent: Option<i64>) -> R<()> {
        let tags = st
            .db
            .prepare_cached("SELECT tag FROM message_tags WHERE message_id=?1 ORDER BY tag")?
            .query_map([m["id"].as_i64().unwrap()], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        if !tags.is_empty() {
            m["tags"] = json!(tags);
        }
        if let Some(a) = agent {
            let mid = m["id"].as_i64().unwrap();
            let tid = m["thread"].as_i64().unwrap();
            let inside: bool = st.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM member_intervals WHERE thread_id=?1 AND agent_id=?2
                AND ?3>start_after AND (end_after IS NULL OR ?3<=end_after))",
                params![tid, a, mid],
                |r| r.get(0),
            )?;
            m["outside_membership"] = json!(!inside);
            if a == 0 && m.get("text").is_some() {
                m["receipts"] = st.receipt_summary(mid, tid, m["sender"].as_i64().unwrap())?;
            }
            if a > 0 {
                let mark: Option<String> = st
                    .db
                    .query_row(
                        "SELECT mark FROM marks WHERE agent_id=?1 AND message_id=?2",
                        params![a, mid],
                        |r| r.get(0),
                    )
                    .optional()?;
                m["mark"] = json!(mark.unwrap_or_else(|| "new".into()));
            }
        }
        Ok(())
    }

    pub(super) fn event_rows(st: &St, sql: &str, p: impl rusqlite::Params) -> R<Vec<Value>> {
        let mut events = rows(&st.db, sql, p)?;
        for e in &mut events {
            if let Some(s) = e["details"].as_str() {
                e["details"] =
                    serde_json::from_str(s).map_err(|_| bad("invalid saved history details"))?;
            }
        }
        Ok(events)
    }

    pub fn history_event(&self, project: Option<i64>, id: i64, viewer: Option<i64>) -> R<Value> {
        let st = self.lock();
        let project = Self::viewer_project(&st, project, viewer)?;
        Self::event_rows(
            &st,
            &format!("SELECT * FROM events WHERE id=?1 AND (?2 IS NULL OR project=?2) AND (thread IS NULL OR {})",Self::thread_visible_sql("events.thread","?3")),
            params![id, project,viewer.unwrap_or(0)],
        )?
        .pop()
        .ok_or_else(|| not_found(format!("no history event {id}")))
    }

    pub fn history(&self, project: Option<i64>, viewer: Option<i64>, q: HistoryQuery) -> R<Value> {
        if !(1..=200).contains(&q.limit) || !(512..=65536).contains(&q.max_bytes) {
            return Err(bad("history limit must be 1–200 and max_bytes 512–65536"));
        }
        if q.before.is_some() && q.after.is_some()
            || q.before.is_some_and(|x| x <= 0)
            || q.after.is_some_and(|x| x <= 0)
        {
            return Err(bad("use one positive before or after event ID"));
        }
        if q.agent.is_some_and(|id| id < 0) {
            return Err(bad("agent must be 0 (user) or a positive agent ID"));
        }
        let st = self.lock();
        let project = Self::viewer_project(&st, project, viewer)?;
        if let Some(a) = q.agent.filter(|a| *a > 0) {
            let p = st.agent(a)?.project;
            if project.is_some_and(|project| project != p) {
                return Err(bad("agent is in another project"));
            }
        }
        if let Some(t) = q.thread {
            let p = Self::require_thread_read(&st, t, viewer.unwrap_or(0))?;
            if project.is_some_and(|project| project != p) {
                return Err(bad("thread is in another project"));
            }
        }
        let order = if q.after.is_some() { "ASC" } else { "DESC" };
        let sql = format!(
            "SELECT * FROM events WHERE (?1 IS NULL OR project=?1) AND (?2 IS NULL OR agent=?2)
            AND (?3 IS NULL OR thread=?3) AND (?4 IS NULL OR lock=?4) AND (?5 IS NULL OR kind=?5)
            AND (?6 IS NULL OR id<?6) AND (?7 IS NULL OR id>?7)
            AND (thread IS NULL OR {}) ORDER BY id {order} LIMIT ?8",
            Self::thread_visible_sql("events.thread", "?9")
        );
        let candidates = Self::event_rows(
            &st,
            &sql,
            params![
                project,
                q.agent,
                q.thread,
                q.lock,
                q.kind,
                q.before,
                q.after,
                q.limit + 1,
                viewer.unwrap_or(0)
            ],
        )?;
        let envelope = |events: &Vec<Value>, has_more: bool| {
            let last = events.last().and_then(|e| e["id"].as_i64());
            json!({"events":events,"has_more":has_more,"next_before":if q.after.is_none(){last}else{None},"next_after":if q.after.is_some(){last}else{None}})
        };
        let total = candidates.len();
        let mut events = Vec::new();
        for mut e in candidates.into_iter().take(q.limit as usize) {
            e = self.public_value(e);
            events.push(e.clone());
            if envelope(&events, true).to_string().len() > q.max_bytes as usize {
                events.pop();
                if !events.is_empty() {
                    break;
                }
                // A compact stub always advances the cursor; its full record is
                // available by ID rather than silently skipped or endlessly retried.
                e = json!({"id":e["id"],"at":e["at"],"kind":e["kind"],"agent":e["agent"],"thread":e["thread"],"truncated":true});
                events.push(e);
                break;
            }
        }
        let response = envelope(&events, events.len() < total);
        if response.to_string().len() > q.max_bytes as usize {
            return Err(bad("max_bytes too small for history metadata"));
        }
        Ok(response)
    }

    fn account_readings(st: &St) -> R<Value> {
        Ok(json!({
            "usage": rows(&st.db,"SELECT provider,win,used_pct,resets_at,at FROM global.usage ORDER BY provider,win",[])?,
            "checks": rows(&st.db,"SELECT provider,checked_at,attempted_at,next_check,error FROM global.usage_checks ORDER BY provider",[])?,
        }))
    }

    pub fn dashboard_usage(&self, since: Option<&str>) -> R<Value> {
        let st = self.lock();
        let snapshot = st.db.unchecked_transaction()?;
        let revision = self.view_revision(&st, &["usage", "usage_checks"], "account-usage")?;
        let mut result = if since == Some(&revision) {
            json!({"unchanged":true})
        } else {
            Self::account_readings(&st)?
        };
        result["revision"] = json!(revision);
        snapshot.commit()?;
        Ok(result)
    }

    /// A project's limits (the Default config's without one), active counts and usage.
    pub fn limits(&self, project: Option<i64>) -> R<Value> {
        let st = self.lock();
        let s = st.settings_for(project);
        let (total, per) = st.active_counts(project)?;
        let usage_windows: BTreeMap<&str, Vec<String>> = crate::harness::KNOWN
            .iter()
            .map(|provider| Ok((*provider, subscriptions::known_windows(&st, provider)?)))
            .collect::<R<_>>()?;
        let mut result = Self::account_readings(&st)?;
        result["limits"] = json!(s.limits);
        result["auto_resume"] = json!(s.auto_resume);
        result["crash_retries"] = json!(s.crash_retries);
        result["active"] = json!({"total":total,"per_harness":per});
        result["usage_windows"] = json!(usage_windows);
        let safeguards = safeguards::summary(&st, project, &s.limits)?;
        result["text"] = json!(st.limits_text_with(project, &s, &safeguards)?);
        result["safeguards"] = json!(safeguards);
        Ok(result)
    }

    pub fn settings(&self, project: Option<i64>) -> Settings {
        self.lock().settings_for(project)
    }
}
