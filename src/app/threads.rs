use super::*;

impl App {
    /// Agents named by IDs or selectors, all within one project.
    pub(super) fn resolve(st: &St, project: i64, sel: &[String]) -> R<Vec<i64>> {
        let mut ids = Vec::new();
        for s in sel.iter().flat_map(|s| s.split(',')).map(str::trim) {
            if s.is_empty() {
                return Err(bad("member selectors must not contain empty entries"));
            }
            let found: Vec<i64> = if s == "user" || s == "0" {
                vec![0]
            } else if let Ok(id) = s.parse::<i64>() {
                if id < 0 {
                    return Err(bad("member IDs must be positive, or 0 for the user"));
                }
                if st.agent(id)?.project != project {
                    return Err(bad(format!("agent {id} is in another project")));
                }
                vec![id]
            } else {
                let (cond, arg) = if let Some(g) = s.strip_prefix("group:") {
                    if g.trim().is_empty() {
                        return Err(bad("group selectors need a group name"));
                    }
                    ("grp=?1", g.to_string())
                } else if s == "active" {
                    ("state IN ('working','idle') AND ?1=?1", String::new())
                } else if STATES.contains(&s) {
                    ("state=?1", s.to_string())
                } else {
                    return Err(bad(format!(
                        "unknown member {s:?}: use agent IDs, active, {}, or group:<name>",
                        STATES.join(", ")
                    )));
                };
                let sql = format!("SELECT id FROM agents WHERE {cond} AND project=?2 ORDER BY id");
                rows(&st.db, &sql, params![arg, project])?
                    .iter()
                    .map(|r| r["id"].as_i64().unwrap())
                    .collect()
            };
            for id in found {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        Ok(ids)
    }

    #[cfg(test)]
    pub(super) fn new_thread(
        self: &Arc<Self>,
        by: i64,
        project: Option<i64>,
        title: &str,
        members: &[String],
        include_user: bool,
        watch: &[String],
    ) -> R<(i64, Vec<i64>)> {
        self.create_thread(
            by,
            project,
            ThreadReq {
                title: title.into(),
                members: members.to_vec(),
                include_user,
                watch: watch.to_vec(),
                private: false,
                joinable: true,
            },
        )
    }

    pub fn create_thread(
        self: &Arc<Self>,
        by: i64,
        project: Option<i64>,
        req: ThreadReq,
    ) -> R<(i64, Vec<i64>)> {
        let ThreadReq {
            title,
            members,
            include_user,
            watch,
            private,
            joinable,
        } = req;
        let joinable = joinable && !private;
        let mut st = self.lock();
        if by < 0 {
            return Err(bad("agent must be 0 (user) or a positive agent ID"));
        }
        if title.trim().is_empty() {
            return Err(bad("the thread needs a title"));
        }
        let project = if by > 0 {
            st.agent(by)?.project
        } else {
            let p = project.ok_or_else(|| bad("choose a project for the thread"))?;
            st.project(p)?;
            p
        };
        let (states, groups, watch) = Self::watch_filters(&watch)?;
        if !joinable && !watch.is_empty() {
            return Err(bad(
                "private and no-self-join threads need fixed members, not live filters",
            ));
        }
        if !watch.is_empty() && !members.is_empty() {
            return Err(bad("choose fixed members or live filters, not both"));
        }
        let mut ids = if watch.is_empty() {
            Self::resolve(&st, project, &members)?
        } else {
            rows(&st.db, "SELECT id FROM agents WHERE project=?1
                AND EXISTS(SELECT 1 FROM json_each(?2) WHERE value=agents.state)
                AND (json_array_length(?3)=0 OR EXISTS(SELECT 1 FROM json_each(?3) WHERE value=agents.grp)) ORDER BY id",
                params![project,json!(states).to_string(),json!(groups).to_string()])?
                .iter().map(|r|r["id"].as_i64().unwrap()).collect()
        };
        if watch.is_empty() && by > 0 && !ids.contains(&by) {
            ids.insert(0, by);
        }
        if include_user && !ids.contains(&0) {
            ids.insert(0, 0);
        }
        if ids.is_empty() && watch.is_empty() {
            return Err(bad("the thread has no members"));
        }
        let tid = st.atomic(|st| {
            st.db.execute(
                "INSERT INTO threads(id,project,title,created_by,created_at) VALUES((SELECT max((SELECT id FROM view_ids WHERE name='threads'),coalesce(max(id),0))+1 FROM threads),?1,?2,?3,?4)",
                params![project, title.trim(), by, now()],
            )?;
            let tid = st.db.last_insert_rowid();
            st.db.execute("INSERT INTO thread_access(thread_id,private,joinable) VALUES(?1,?2,?3)", params![tid,private,joinable])?;
            if !watch.is_empty() {
                st.db.execute(
                    "INSERT INTO thread_filters(thread_id,states,groups,watch) VALUES(?1,?2,?3,?4)",
                    params![
                        tid,
                        json!(states).to_string(),
                        json!(groups).to_string(),
                        json!(watch).to_string()
                    ],
                )?;
            }
            st.event(
                project,
                Some(by),
                Some(tid),
                "thread.created",
                &who(by),
                json!({"title":title.trim(),"watch":watch,"private":private,"joinable":joinable}),
            )?;
            for id in &ids {
                Self::join_member(st, tid, *id, if watch.is_empty() || *id==0 {Some((by, "at creation"))} else {None})?;
            }
            Ok(tid)
        })?;
        Ok((tid, ids))
    }

    fn watch_filters(watch: &[String]) -> R<(Vec<String>, Vec<String>, Vec<String>)> {
        let mut states = Vec::new();
        let mut groups = Vec::new();
        for s in watch.iter().flat_map(|s| s.split(',')).map(str::trim) {
            if s == "active" {
                for s in ["working", "idle"] {
                    if !states.iter().any(|x| x == s) {
                        states.push(s.to_string());
                    }
                }
            } else if STATES.contains(&s) {
                if !states.iter().any(|x| x == s) {
                    states.push(s.to_string());
                }
            } else if let Some(g) = s.strip_prefix("group:").filter(|g| !g.trim().is_empty()) {
                if !groups.iter().any(|x| x == g.trim()) {
                    groups.push(g.trim().to_string());
                }
            } else {
                return Err(bad(format!(
                    "invalid live filter {s:?}; use states, active, or group:<name> (not IDs or user)"
                )));
            }
        }
        if !groups.is_empty() && states.is_empty() {
            states.extend(["working".into(), "idle".into()]);
        }
        let mut normalized = states.clone();
        normalized.extend(groups.iter().map(|g| format!("group:{g}")));
        Ok((states, groups, normalized))
    }

    fn is_live(st: &St, tid: i64) -> R<bool> {
        Ok(st.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM thread_filters WHERE thread_id=?1)",
            [tid],
            |r| r.get(0),
        )?)
    }

    fn join_member(st: &St, tid: i64, agent: i64, attribution: Option<(i64, &str)>) -> R<()> {
        // Historical messages remain catch-up, never a new notification on join.
        let changed = st.db.execute(
            "INSERT OR IGNORE INTO members(thread_id,agent_id,last_notified)
            VALUES(?1,?2,(SELECT coalesce(max(id),0) FROM messages WHERE thread_id=?1))",
            params![tid, agent],
        )?;
        if changed != 0
            && let Some((by, reason)) = attribution
        {
            Self::attribute_membership(st, tid, agent, "thread.joined", by, reason)?;
        }
        Ok(())
    }

    fn attribute_membership(
        st: &St,
        tid: i64,
        agent: i64,
        kind: &str,
        by: i64,
        reason: &str,
    ) -> R<()> {
        st.db.execute(
            "UPDATE events SET actor=?4,details=json_object('reason',?5) WHERE id=(
                SELECT id FROM events WHERE thread=?1 AND agent=?2 AND kind=?3 ORDER BY id DESC LIMIT 1)",
            params![tid, agent, kind, who(by), reason],
        )?;
        Ok(())
    }

    pub fn add_members(self: &Arc<Self>, tid: i64, members: &[String], by: i64) -> R<Vec<i64>> {
        let mut st = self.lock();
        let project = Self::thread_scope(&st, tid, by)?;
        let owner = Self::thread_owner(&st, tid)?;
        if by != owner {
            Self::require_thread_read(&st, tid, by)?;
        }
        let ids = Self::resolve(&st, project, members)?;
        let (_, joinable) = Self::thread_access(&st, tid)?;
        let live = Self::is_live(&st, tid)?;
        if by > 0 && by != owner && (!joinable || live) {
            return Err(Fail(
                403,
                "only the user or thread owner can add members to this thread".into(),
            ));
        }
        if live {
            for id in ids.iter().copied().filter(|id| *id > 0) {
                if !Self::matches_thread_filters(&st, tid, id)? {
                    return Err(conflict(format!(
                        "agent {id} does not match this thread's live filters"
                    )));
                }
            }
        }
        st.atomic(|st| {
            for id in &ids {
                st.db.execute(
                    "DELETE FROM thread_exclusions WHERE thread_id=?1 AND agent_id=?2",
                    params![tid, id],
                )?;
                Self::join_member(
                    st,
                    tid,
                    *id,
                    Some((
                        by,
                        if live {
                            "restored to live filters"
                        } else {
                            "member added"
                        },
                    )),
                )?;
            }
            Ok(())
        })?;
        Ok(ids)
    }

    pub fn transfer_thread_owner(&self, tid: i64, owner: i64, by: i64) -> R<()> {
        let mut st = self.lock();
        let project = Self::thread_scope(&st, tid, by)?;
        if by > 0 && by != Self::thread_owner(&st, tid)? {
            return Err(Fail(
                403,
                "only the user or current thread owner can transfer ownership".into(),
            ));
        }
        if owner <= 0 {
            return Err(bad("owner must be a positive agent ID, not the user"));
        }
        let target = st.agent(owner)?;
        if target.project != project {
            return Err(bad("owner is in another project"));
        }
        if target.state == "replaced" {
            return Err(conflict(
                "a replaced agent is read-only; choose its replacement",
            ));
        }
        st.atomic(|st| Self::set_thread_owner(st, tid, owner, &who(by)))
    }

    pub(super) fn set_thread_owner(st: &St, tid: i64, owner: i64, actor: &str) -> R<()> {
        let old = Self::thread_owner(st, tid)?;
        if old == owner {
            return Ok(());
        }
        st.db.execute(
            "INSERT INTO thread_owners(thread_id,agent_id) VALUES(?1,?2) ON CONFLICT(thread_id) DO UPDATE SET agent_id=excluded.agent_id",
            params![tid, owner],
        )?;
        st.event(
            Self::thread_project(st, tid)?,
            Some(owner),
            Some(tid),
            "thread.owner-changed",
            actor,
            json!({"from":old,"to":owner}),
        )?;
        st.notice(owner, &format!("You now own thread #{tid}. Membership is unchanged; rejoin if needed with `acom thread add {tid} {owner}`."))?;
        if old > 0 {
            st.notice(old, &format!("Thread #{tid} ownership transferred to agent {owner}; your owner permissions ended. Membership is unchanged."))?;
        }
        Ok(())
    }

    pub fn remove_members(&self, tid: i64, members: &[String], by: i64) -> R<Vec<i64>> {
        let mut st = self.lock();
        let project = Self::thread_scope(&st, tid, by)?;
        let owner = Self::thread_owner(&st, tid)?;
        if by != owner {
            Self::require_thread_read(&st, tid, by)?;
        }
        if members
            .iter()
            .flat_map(|s| s.split(','))
            .any(|s| s.trim() != "user" && s.trim().parse::<i64>().is_err())
        {
            return Err(bad("remove members by ID or user, not selectors"));
        }
        let ids = Self::resolve(&st, project, members)?;
        if by > 0 && (ids.contains(&0) || by != owner && ids.iter().any(|id| *id != by)) {
            return Err(Fail(
                403,
                "agents may leave themselves; only the user or thread owner may remove other agents, and only the user may remove the user".into(),
            ));
        }
        let live = Self::is_live(&st, tid)?;
        st.atomic(|st| {
            for id in &ids {
                if live && *id > 0 {
                    st.db.execute(
                        "INSERT OR IGNORE INTO thread_exclusions(thread_id,agent_id) VALUES(?1,?2)",
                        params![tid, id],
                    )?;
                }
                let changed = st.db.execute(
                    "DELETE FROM members WHERE thread_id=?1 AND agent_id=?2",
                    params![tid, id],
                )?;
                if changed != 0 {
                    Self::attribute_membership(
                        st,
                        tid,
                        *id,
                        "thread.left",
                        by,
                        if live {
                            "removed; excluded from live filters"
                        } else {
                            "member removed"
                        },
                    )?;
                }
            }
            Ok(())
        })?;
        Ok(ids)
    }

    pub fn user_membership(&self, tid: i64, joined: bool) -> R<()> {
        self.lock().atomic(|st| {
            Self::thread_project(st, tid)?;
            if joined {
                Self::join_member(st, tid, 0, Some((0, "member added")))?;
            } else if st.db.execute(
                "DELETE FROM members WHERE thread_id=?1 AND agent_id=0",
                [tid],
            )? != 0
            {
                Self::attribute_membership(st, tid, 0, "thread.left", 0, "member removed")?;
            }
            Ok(())
        })
    }

    pub(super) fn thread_project(st: &St, tid: i64) -> R<i64> {
        st.db
            .query_row("SELECT project FROM threads WHERE id=?1", [tid], |r| {
                r.get(0)
            })
            .optional()?
            .ok_or_else(|| not_found(format!("no thread {tid}")))
    }

    fn thread_owner(st: &St, tid: i64) -> R<i64> {
        st.db.query_row(
            "SELECT coalesce(o.agent_id,t.created_by) FROM threads t LEFT JOIN thread_owners o ON o.thread_id=t.id WHERE t.id=?1",
            [tid],
            |r| r.get(0),
        ).optional()?.ok_or_else(|| not_found(format!("no thread {tid}")))
    }

    fn require_thread_manager(st: &St, tid: i64, by: i64) -> R<i64> {
        let project = Self::thread_scope(st, tid, by)?;
        if by != 0 && by != Self::thread_owner(st, tid)? {
            Self::require_thread_read(st, tid, by)?;
            return Err(Fail(
                403,
                "only the user or thread owner can manage this thread".into(),
            ));
        }
        Ok(project)
    }

    pub fn set_thread_access(
        &self,
        tid: i64,
        by: i64,
        access: &str,
        if_access: Option<&str>,
    ) -> R<()> {
        self.lock().atomic(|st| {
            let project = Self::require_thread_manager(st, tid, by)?;
            let (private, joinable) = match access {
                "public-open" => (false, true),
                "public-no-join" => (false, false),
                "private" => (true, false),
                _ => return Err(bad("access must be public-open, public-no-join or private")),
            };
            let (was_private, was_joinable) = Self::thread_access(st, tid)?;
            let previous = if was_private { "private" } else if was_joinable { "public-open" } else { "public-no-join" };
            if let Some(observed) = if_access {
                if !matches!(observed, "public-open" | "public-no-join" | "private") { return Err(bad("invalid if_access")); }
                if observed != previous { return Err(conflict("thread access changed; refresh before applying changes")); }
            }
            if (was_private, was_joinable) == (private, joinable) { return Ok(()); }
            if was_private && by != 0 {
                return Err(Fail(403, "only the user can make a private thread public".into()));
            }
            if Self::is_live(st, tid)? {
                return Err(conflict("live threads must stay public and use their live filters"));
            }
            st.db.execute("INSERT INTO thread_access(thread_id,private,joinable) VALUES(?1,?2,?3)
                ON CONFLICT(thread_id) DO UPDATE SET private=excluded.private,joinable=excluded.joinable",
                params![tid,private,joinable])?;
            st.event(project, Some(by), Some(tid), "thread.access-changed", &who(by), json!({"from":previous,"to":access}))?;
            Ok(())
        })
    }

    fn thread_closed(st: &St, tid: i64) -> R<bool> {
        Ok(st.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM closed_threads WHERE thread_id=?1)",
            [tid],
            |r| r.get(0),
        )?)
    }

    pub fn set_thread_closed(&self, tid: i64, by: i64, closed: bool) -> R<()> {
        self.lock().atomic(|st| {
            let project = Self::require_thread_manager(st, tid, by)?;
            let changed = st.db.execute(
                if closed {
                    "INSERT OR IGNORE INTO closed_threads(thread_id) VALUES(?1)"
                } else {
                    "DELETE FROM closed_threads WHERE thread_id=?1"
                },
                [tid],
            )?;
            if changed != 0 {
                st.event(
                    project,
                    Some(by),
                    Some(tid),
                    if closed {
                        "thread.closed"
                    } else {
                        "thread.reopened"
                    },
                    &who(by),
                    json!({}),
                )?;
            }
            Ok(())
        })
    }

    pub(super) fn thread_access(st: &St, tid: i64) -> R<(bool, bool)> {
        Ok(st
            .db
            .query_row(
                "SELECT private,joinable FROM thread_access WHERE thread_id=?1",
                [tid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or((false, true)))
    }

    pub(super) fn thread_visible_sql(thread: &str, viewer: &str) -> String {
        format!(
            "({viewer}=0 OR (EXISTS(SELECT 1 FROM threads readable WHERE readable.id={thread} AND readable.project=(SELECT project FROM agents WHERE id={viewer})) AND (NOT EXISTS(SELECT 1 FROM thread_access policy WHERE policy.thread_id={thread} AND policy.private=1) OR EXISTS(SELECT 1 FROM members allowed WHERE allowed.thread_id={thread} AND allowed.agent_id={viewer}))))"
        )
    }

    pub(super) fn viewer_project(
        st: &St,
        project: Option<i64>,
        viewer: Option<i64>,
    ) -> R<Option<i64>> {
        let viewer = viewer.unwrap_or(0);
        if viewer < 0 {
            return Err(bad("viewer must be 0 (user) or a positive agent ID"));
        }
        if viewer == 0 {
            return Ok(project);
        }
        let own = st.agent(viewer)?.project;
        if project.is_some_and(|p| p != own) {
            return Err(bad("viewer is in another project"));
        }
        Ok(Some(own))
    }

    pub(super) fn attach_thread_access(st: &St, thread: &mut Value) -> R<()> {
        let tid = thread["id"].as_i64().unwrap();
        let (private, joinable, owner, closed): (bool, bool, i64, bool) = st.db.query_row(
            "SELECT coalesce(a.private,0),coalesce(a.joinable,1),coalesce(o.agent_id,t.created_by),c.thread_id IS NOT NULL
             FROM threads t LEFT JOIN thread_access a ON a.thread_id=t.id
             LEFT JOIN thread_owners o ON o.thread_id=t.id LEFT JOIN closed_threads c ON c.thread_id=t.id WHERE t.id=?1",
            [tid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        thread["private"] = json!(private);
        thread["joinable"] = json!(joinable);
        thread["owner"] = json!(owner);
        thread["closed"] = json!(closed);
        Ok(())
    }

    fn thread_scope(st: &St, tid: i64, by: i64) -> R<i64> {
        let project = Self::thread_project(st, tid)?;
        if by < 0 {
            return Err(bad("agent must be 0 (user) or a positive agent ID"));
        }
        if by > 0 && st.agent(by)?.project != project {
            return Err(bad("thread is in another project"));
        }
        Ok(project)
    }

    pub(super) fn require_thread_read(st: &St, tid: i64, by: i64) -> R<i64> {
        let project = Self::thread_scope(st, tid, by)?;
        let visible: bool = st.db.query_row(
            &format!("SELECT {}", Self::thread_visible_sql("?1", "?2")),
            params![tid, by],
            |r| r.get(0),
        )?;
        if !visible {
            return Err(not_found(format!("no accessible thread {tid}")));
        }
        Ok(project)
    }

    fn matches_thread_filters(st: &St, tid: i64, agent: i64) -> R<bool> {
        Ok(st.db.query_row("SELECT EXISTS(SELECT 1 FROM agents a JOIN thread_filters f ON f.thread_id=?1 WHERE a.id=?2 AND EXISTS(SELECT 1 FROM json_each(f.states) WHERE value=a.state) AND (json_array_length(f.groups)=0 OR EXISTS(SELECT 1 FROM json_each(f.groups) WHERE value=a.grp)))",params![tid,agent],|r|r.get(0))?)
    }

    /// Post a message. Returns its ID and the members it couldn't wake (and why).
    #[cfg(test)]
    pub fn post(
        self: &Arc<Self>,
        sender: i64,
        tid: i64,
        text: &str,
    ) -> R<(i64, Vec<(i64, String)>)> {
        self.post_message(sender, tid, text, &[], None)
    }

    fn request_reopen(st: &mut St, sender: i64, target: i64, thread: i64, message: i64) -> R<()> {
        if target <= 0
            || !st.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM members WHERE thread_id=?1 AND agent_id=?2)",
                params![thread, target],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(bad("reopen requires a current agent member of this thread"));
        }
        if sender != 0 && st.agent(sender)?.state != "working" {
            return Err(Fail(403, "the sender must be working".into()));
        }
        controls::authorize(st, sender, target, "reopen", "closed")?;
        let agent = st.agent(target)?;
        match agent.state.as_str() {
            "closed" => {
                st.require_starts_allowed()?;
                if st.procs.contains_key(&target) || st.stopping_agents.contains(&target) {
                    return Err(conflict("agent is still stopping"));
                }
                if sender != 0 {
                    safeguards::delegated_recovery(st, target)?;
                }
                accounts::catch_up(st)?;
                st.set_state(
                    target,
                    if Self::has_start(st, target)? {
                        "done"
                    } else {
                        "idle"
                    },
                )?;
                st.db
                    .execute("UPDATE agents SET problem=NULL WHERE id=?1", [target])?;
                st.log_for(
                    target,
                    &who(sender),
                    &format!("reopened agent {target} for message #{message}"),
                )?;
            }
            "working" => {
                st.db.execute(
                    "INSERT INTO reopen_requests(agent,message) VALUES(?1,?2)",
                    params![target, message],
                )?;
            }
            "idle" | "done" => {}
            _ => return Err(conflict(format!("cannot reopen a {} agent", agent.state))),
        }
        st.event(
            agent.project,
            Some(target),
            Some(thread),
            "message.reopen",
            &who(sender),
            json!({"message":message,"before":agent.state}),
        )?;
        Ok(())
    }

    pub(super) fn finish_reopen(st: &St, agent: &Agent) -> R<bool> {
        let mut requests=st.db.prepare("SELECT m.id,m.sender,m.thread_id FROM reopen_requests q
            JOIN messages m ON m.id=q.message JOIN members b ON b.agent_id=q.agent AND b.thread_id=m.thread_id
            LEFT JOIN message_receipts r ON r.message_id=q.message AND r.agent_id=q.agent
            LEFT JOIN marks k ON k.message_id=q.message AND k.agent_id=q.agent
            WHERE q.agent=?1 AND r.fetched_at IS NULL AND coalesce(k.mark,'new')='new' ORDER BY m.id")?;
        let mut list = requests.query([agent.id])?;
        while let Some(row) = list.next()? {
            let (mid, sender, thread): (i64, i64, i64) = (row.get(0)?, row.get(1)?, row.get(2)?);
            match controls::authorize(st, sender, agent.id, "reopen", "closed") {
                Err(Fail(403, _)) => continue,
                Err(e) => return Err(e),
                Ok(()) => {}
            }
            st.notify_change(agent.id,&format!("Follow-up #{mid} in thread #{thread} arrived before you finished. Read acom inbox."),"followup")?;
            st.event(
                agent.project,
                Some(agent.id),
                Some(thread),
                "message.followup",
                &who(sender),
                json!({"message":mid}),
            )?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn post_message(
        self: &Arc<Self>,
        sender: i64,
        tid: i64,
        text: &str,
        tags: &[String],
        reopen: Option<i64>,
    ) -> R<(i64, Vec<(i64, String)>)> {
        message_search::validate_tags(tags)?;
        let mut st = self.lock();
        let (mid, members, mut wake_errors) = st.atomic(|st| {
            let project = Self::require_thread_read(st, tid, sender)?;
            if text.trim().is_empty() { return Err(bad("the message is empty")); }
            if Self::thread_closed(st, tid)? { return Err(conflict("this thread is closed to new messages")); }
            if sender == 0 {
                Self::join_member(st, tid, 0, Some((0, "posted")))?;
            } else {
                let member: bool = st.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM members WHERE thread_id=?1 AND agent_id=?2)",
                    params![tid,sender], |r| r.get(0))?;
                if !member {
                    let can_add = !Self::is_live(st, tid)? && (Self::thread_access(st, tid)?.1 || Self::thread_owner(st, tid)? == sender);
                    let message = if can_add {
                        format!("join before posting: acom thread add {tid} {sender}")
                    } else { "only current members can post; ask the user or thread owner about membership".into() };
                    return Err(Fail(403, message));
                }
            }
            st.db.execute("INSERT INTO messages(id,thread_id,sender,text,at) VALUES((SELECT max((SELECT id FROM view_ids WHERE name='messages'),coalesce(max(id),0))+1 FROM messages),?1,?2,?3,?4)", params![tid, sender, text, now()])?;
            let mid=st.db.last_insert_rowid();
            preferences::route(st,tid,mid,sender,tags,reopen)?;
            if let Some(target)=reopen {
                Self::request_reopen(st,sender,target,tid,mid)?;
            }
            for tag in tags {
                st.db.execute("INSERT INTO message_tags(message_id,tag) VALUES(?1,?2)",params![mid,tag])?;
            }
            if st.starts_held {
                st.db.execute(
                    "UPDATE agents SET wake_queued_at=?1 WHERE wake_queued_at IS NULL AND state IN ('idle','done')
                     AND id IN (SELECT agent_id FROM members WHERE thread_id=?2 AND agent_id<>?3)
                     AND id NOT IN (SELECT agent FROM quiet_messages WHERE message=?4)",
                    params![now(),tid,sender,mid],
                )?;
            }
            if sender>0 { st.db.execute("INSERT OR REPLACE INTO marks(agent_id,message_id,mark) VALUES(?1,?2,'handled')",params![sender,mid])?; }
            st.event(project,Some(sender),Some(tid),"message.sent",&who(sender),json!({"message":mid}))?;
            // Resolve the audience and quiet routing before committing the send.
            // A later read error must not turn a durable message into a failed POST.
            let members: Vec<i64> = rows(
                &st.db,
                "SELECT agent_id a FROM members WHERE thread_id=?1 AND agent_id!=?2 AND agent_id>0 ORDER BY agent_id",
                params![tid, sender],
            )?
            .iter()
            .map(|r| r["a"].as_i64().unwrap())
            .collect();
            let mut wake_errors = HashMap::new();
            for muted in rows(
                &st.db,
                "SELECT agent,source FROM quiet_messages WHERE message=?1",
                [mid],
            )? {
                wake_errors.insert(
                    muted["agent"].as_i64().unwrap(),
                    format!(
                        "quiet by {} preference. Available in inbox",
                        muted["source"].as_str().unwrap()
                    ),
                );
            }
            Ok((mid, members, wake_errors))
        })?;
        for &m in &members {
            if wake_errors.contains_key(&m) {
                continue;
            }
            if let Err(e) = self.maybe_wake(&mut st, m) {
                wake_errors.insert(
                    m,
                    format!("message saved; couldn't start its turn: {}", e.1),
                );
                let _ = st.log_for(
                    m,
                    "acom",
                    &format!(
                        "message {mid} saved, but agent {m} could not start: {}",
                        e.1
                    ),
                );
            }
        }
        // Tell the sender who won't see it yet, and why.
        let mut not_woken = Vec::new();
        for m in members {
            if let Some(error) = wake_errors.remove(&m) {
                not_woken.push((m, error));
                continue;
            }
            let state = match st.agent(m) {
                Ok(agent) => agent.state,
                Err(error) => {
                    not_woken.push((
                        m,
                        format!("message saved; recipient status unavailable: {}", error.1),
                    ));
                    continue;
                }
            };
            let why: Option<String> =
                match st
                    .db
                    .query_row("SELECT wake_why FROM agents WHERE id=?1", [m], |r| r.get(0))
                {
                    Ok(why) => why,
                    Err(error) => {
                        not_woken.push((
                            m,
                            format!("message saved; recipient status unavailable: {error}"),
                        ));
                        continue;
                    }
                };
            let reason = match state.as_str() {
                "closed" => Some("closed. Messages wait until it is reopened".into()),
                "paused" => Some("paused. Messages wait until it resumes".into()),
                "crashed" => Some("crashed. Messages wait for recovery".into()),
                "replaced" => Some(
                    "it's replaced and won't resume; its replacement continues the work".into(),
                ),
                "idle" | "done" if st.starts_held => {
                    Some("automatic starts are held for this project".into())
                }
                _ => why.map(|w| format!("{w}; it will be woken when there's room")),
            };
            if let Some(reason) = reason {
                not_woken.push((m, reason));
            }
        }
        self.cv.notify_all();
        Ok((mid, not_woken))
    }

    #[cfg(test)]
    pub fn inbox(&self, agent: i64, mark: &str) -> R<Vec<Value>> {
        let st = self.lock();
        st.agent(agent)?;
        let mark = parse_mark(mark)?;
        let mut v = rows(
            &st.db,
            "SELECT m.id, m.thread_id thread, t.title, m.sender, m.text, m.at, coalesce(k.mark,'new') mark
             FROM messages m
             JOIN threads t ON t.id=m.thread_id
             LEFT JOIN marks k ON k.agent_id=?1 AND k.message_id=m.id
             WHERE EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=m.thread_id AND i.agent_id=?1)
               AND (NOT EXISTS(SELECT 1 FROM thread_access p WHERE p.thread_id=t.id AND p.private=1) OR EXISTS(SELECT 1 FROM members b WHERE b.thread_id=t.id AND b.agent_id=?1))
               AND m.sender != ?1 AND coalesce(k.mark,'new')=?2 ORDER BY m.id",
            params![agent, mark],
        )?;
        for m in &mut v {
            Self::message_context(&st, m, Some(agent))?;
        }
        if mark == "new" {
            st.mark_notified(agent)?;
        }
        Ok(v)
    }

    pub fn set_marks(&self, agent: i64, ids: &[i64], mark: &str) -> R<Value> {
        let mark = parse_mark(mark)?;
        let ids: BTreeSet<_> = ids.iter().copied().collect();
        let mut st = self.lock();
        st.agent(agent)?;
        st.atomic(|st| {
            let mut changed = 0;
            let mut own = 0;
            let mut lookup = st.db.prepare_cached(
                "SELECT m.thread_id, m.sender, coalesce(k.mark,'new') FROM messages m
                 JOIN threads t ON t.id=m.thread_id JOIN agents a ON a.project=t.project
                 LEFT JOIN marks k ON k.agent_id=a.id AND k.message_id=m.id
                 WHERE m.id=?1 AND a.id=?2",
            )?;
            let mut write = st.db.prepare_cached(
                "INSERT OR REPLACE INTO marks(agent_id,message_id,mark) VALUES(?1,?2,?3)",
            )?;
            for id in &ids {
                let (tid, sender, previous): (i64, i64, String) = lookup
                    .query_row(params![id, agent], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })
                    .optional()?
                    .ok_or_else(|| not_found(format!("no message {id} in your project")))?;
                Self::require_thread_read(st, tid, agent)?;
                own += usize::from(sender == agent);
                if previous != mark {
                    changed += write.execute(params![agent, id, mark])?;
                }
            }
            Ok(json!({"count": ids.len(), "mark": mark, "changed": changed, "own": own}))
        })
    }
}
