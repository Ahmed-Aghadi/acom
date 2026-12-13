use super::*;

enum Claim {
    Held(String, i64),
    Queued(i64),
}

const VISIBLE: &str =
    "(l.projects IS NULL OR EXISTS(SELECT 1 FROM json_each(l.projects) WHERE value=?1))";
const FIELDS: &str = "l.id,l.name,l.about,l.holder_project,l.holder,l.acquired_at,l.expires_at,l.max_ttl,l.generation,json_array_length(l.projects) project_count,
 EXISTS(SELECT 1 FROM global.disabled_shared_locks d WHERE d.lock_id=l.id) disabled";

pub enum LockLookup {
    Id(i64),
    Name(String),
}

impl LockLookup {
    pub(super) fn sql_key(self) -> (&'static str, rusqlite::types::Value) {
        match self {
            Self::Id(id) => ("l.rowid", id.into()),
            Self::Name(name) => ("l.name", name.into()),
        }
    }
}

// Shared by the engines of one workspace. Only published projects contribute names.
#[derive(Default)]
pub struct ProjectNames {
    names: HashMap<String, String>,
    groups: HashMap<String, BTreeSet<String>>,
    revision: u64,
}

impl ProjectNames {
    pub(crate) fn add(&mut self, id: &str, name: &str) {
        self.names.insert(id.to_owned(), name.to_owned());
        self.groups
            .entry(name.to_owned())
            .or_default()
            .insert(id.to_owned());
        self.revision += 1;
    }

    pub(crate) fn remove(&mut self, id: &str) {
        if let Some(name) = self.names.remove(id) {
            let group = self.groups.get_mut(&name).unwrap();
            group.remove(id);
            if group.is_empty() {
                self.groups.remove(&name);
            }
            self.revision += 1;
        }
    }

    fn label(&self, id: &str) -> String {
        let Some(name) = self.names.get(id) else {
            return id.to_owned();
        };
        let group = &self.groups[name];
        if group.len() == 1 {
            return name.clone();
        }
        // In sorted order only the adjacent UUIDs can share the longest prefix.
        use std::ops::Bound::{Excluded, Unbounded};
        let before = group.range::<str, _>((Unbounded, Excluded(id))).next_back();
        let after = group.range::<str, _>((Excluded(id), Unbounded)).next();
        let length = before
            .into_iter()
            .chain(after)
            .map(|other| {
                other
                    .bytes()
                    .zip(id.bytes())
                    .take_while(|(a, b)| a == b)
                    .count()
                    + 1
            })
            .max()
            .unwrap_or(0)
            .max(4);
        format!("{name} · {}", &id[..length])
    }

    fn format_lock(&self, lock: &mut Value) {
        lock["disabled"] = json!(lock["disabled"] == 1);
        if let Some(id) = lock["holder_project"].as_str() {
            lock["holder_project_label"] = json!(self.label(id));
        }
    }
}

impl LockWatch {
    pub(super) fn validate(&self) -> R<()> {
        if self.name.trim().is_empty() || self.name.contains('\n') || self.name.len() > 1024 {
            return Err(bad(
                "watched lock names must be nonempty, on one line and at most 1024 bytes",
            ));
        }
        Ok(())
    }
}

impl St {
    fn shared_row(&self, name: &str) -> R<Value> {
        rows(
            &self.db,
            &format!(
                "SELECT {FIELDS},l.run_id FROM global.shared_locks l WHERE {VISIBLE} AND l.name=?2"
            ),
            params![self.project_key, name],
        )?
        .pop()
        .ok_or_else(|| not_found("no global lock with that name in this project"))
    }

    fn cancel_shared_claims(
        &self,
        lock: i64,
        name: &str,
        keep_projects: Option<&str>,
        reason: &str,
        by: &str,
    ) -> R<()> {
        // Snapshot the affected tickets before removing them in the owner's transaction.
        // Each waiter and its project history can then recover the same reason.
        let affected = "lock_id=?1 AND project NOT IN (SELECT value FROM json_each(?2))";
        self.db.execute(&format!(
            "INSERT INTO global.account_events(at,details)
             SELECT ?3,json_object('kind','shared-lock.acquire-canceled','details',
                json_object('name',?4,'project',project,'agent',agent,'ticket',id,'reason',?5,'by',?6))
             FROM global.shared_lock_queue WHERE {affected} AND deadline>?3 ORDER BY id"),
             params![lock,keep_projects,now(),name,reason,by])?;
        self.db.execute(
            &format!("DELETE FROM global.shared_lock_queue WHERE {affected}"),
            params![lock, keep_projects],
        )?;
        Ok(())
    }

    // Journal replay can lag behind an access edit. The next edit's previous
    // scope tells us who could see the lock when this particular event happened.
    pub(super) fn shared_visible_at(&self, name: &str, event: i64) -> R<bool> {
        let current: Option<Option<String>> = self
            .db
            .query_row(
                "SELECT projects FROM global.shared_locks WHERE name=?1",
                [name],
                |r| r.get(0),
            )
            .optional()?;
        let Some(current) = current else {
            return Ok(false);
        };
        let previous: Option<Option<String>> = self
            .db
            .query_row(
                "SELECT json_extract(details,'$.details.previous') FROM global.account_events
             WHERE json_extract(details,'$.kind')='shared-lock.projects-changed'
               AND json_extract(details,'$.details.name')=?1 AND id>?2 ORDER BY id LIMIT 1",
                params![name, event],
                |r| r.get(0),
            )
            .optional()?;
        let scope = previous.unwrap_or(current);
        let Some(scope) = scope else { return Ok(true) };
        let projects: Vec<String> = serde_json::from_str(&scope)
            .map_err(|_| Fail(500, "invalid saved global lock scope".into()))?;
        Ok(self
            .project_key
            .as_ref()
            .is_some_and(|id| projects.contains(id)))
    }

    pub(super) fn lock_available(&self, project: i64, lock: &LockWatch) -> R<bool> {
        lock.validate()?;
        if lock.global {
            let row = self.shared_row(&lock.name)?;
            Ok(row["disabled"] == 0 && row["holder"].is_null())
        } else {
            let lease = App::lock_row(self, project, &lock.name)?;
            Ok(lease.holder.is_none() && !lease.disabled)
        }
    }

    pub(super) fn initial_lock(&self, project: i64, lock: &LockWatch) -> R<Option<Value>> {
        if !self.lock_available(project, lock)? {
            return Ok(None);
        }
        let scope = if lock.global { "global lock" } else { "lock" };
        Ok(Some(json!({
            "kind":"lock", "name":lock.name, "global":lock.global,
            "summary":format!("{scope} {} is free; acquire before use",lock.name),
        })))
    }

    pub(super) fn held_by(&self, agent: i64) -> R<Vec<String>> {
        let mut names = self.local_held_by(agent)?;
        if self.project_key.is_some() {
            for row in rows(
                &self.db,
                "SELECT name FROM global.shared_locks WHERE holder_project=?1 AND holder=?2 ORDER BY name",
                params![self.project_key, agent],
            )? {
                names.push(format!("{} (global)", row["name"].as_str().unwrap()));
            }
        }
        Ok(names)
    }

    fn shared_event(&self, agent: i64, name: &str, kind: &str, details: Value) -> R<()> {
        self.db.execute("INSERT INTO events(project,at,kind,actor,agent,lock,details) VALUES(1,?1,?2,'acom',?3,?4,?5)",params![now(),kind,agent,name,details.to_string()])?;
        Ok(())
    }

    fn release_shared(&mut self, agent: i64, name: &str, why: Option<&str>) -> R<()> {
        self.atomic(|st| {
            let lease = st.shared_row(name)?;
            if lease["holder_project"].as_str() != st.project_key.as_deref() || lease["holder"] != agent {
                return Err(conflict("this agent does not hold that global lock"));
            }
            st.db.execute(
                "UPDATE global.shared_locks SET run_id=NULL,holder_project=NULL,holder=NULL,acquired_at=NULL,expires_at=NULL
                 WHERE id=?1",
                [lease["id"].as_i64()],
            )?;
            let kind = if lease["expires_at"].as_i64().is_some_and(|t|t<=now()) { "lock.expired" } else { "lock.released" };
            st.shared_event(agent, name, kind, json!({"global":true,"reason":why,
                "acquired_at":lease["acquired_at"],"expires_at":lease["expires_at"]}))?;
            if let Some(reason) = why {
                st.notice(agent, &format!("You no longer hold global lock {name}: {reason}."))?;
            }
            if lease["disabled"] == 0 {
                accounts::record(st, "shared-lock.available", json!({"name":name}))?;
            }
            Ok(())
        })
    }

    pub(super) fn release_shared_by(&mut self, agent: i64, why: &str) -> R<()> {
        if self.project_key.is_some() {
            for row in rows(
                &self.db,
                "SELECT name FROM global.shared_locks WHERE holder_project=?1 AND holder=?2",
                params![self.project_key, agent],
            )? {
                self.release_shared(agent, row["name"].as_str().unwrap(), Some(why))?;
            }
        }
        Ok(())
    }

    pub(super) fn expire_shared(&mut self) -> R<bool> {
        if self.project_key.is_none() {
            return Ok(false);
        }
        let mut changed = false;
        // Only the holder's engine may expire a lease. It owns the worker cleanup barrier.
        for row in rows(
            &self.db,
            "SELECT l.name,l.holder FROM global.shared_locks l JOIN agents a ON a.id=l.holder WHERE l.holder_project=?1 AND l.expires_at<=?2 AND a.state<>'paused'",
            params![self.project_key, now()],
        )? {
            let id = row["holder"].as_i64().unwrap();
            if !self.stopping_agents.contains(&id) {
                self.release_shared(id, row["name"].as_str().unwrap(), Some("its TTL ran out"))?;
                changed = true;
            }
        }
        Ok(changed)
    }

    pub(super) fn cap_shared(&self, max: u32) -> R<bool> {
        if self.project_key.is_none() {
            return Ok(false);
        }
        let deadline = now() + i64::from(max);
        let affected = rows(
            &self.db,
            "SELECT name,holder FROM global.shared_locks WHERE holder_project=?1 AND run_id IS NULL AND expires_at>?2",
            params![self.project_key, deadline],
        )?;
        for row in &affected {
            let name = row["name"].as_str().unwrap();
            let agent = row["holder"].as_i64().unwrap();
            self.db.execute(
                "UPDATE global.shared_locks SET expires_at=?2 WHERE name=?1",
                params![name, deadline],
            )?;
            self.shared_event(
                agent,
                name,
                "lock.shortened",
                json!({"global":true,"expires_at":deadline}),
            )?;
            self.notice(agent,&format!("Global lock {name} was shortened to the project's maximum TTL: {max}s remaining."))?;
        }
        Ok(!affected.is_empty())
    }
}

impl App {
    pub fn new_shared_lock(
        &self,
        name: &str,
        about: &str,
        projects: Option<Vec<String>>,
        max: u32,
    ) -> R<()> {
        if self.project_key().is_none()
            || name.trim().is_empty()
            || name.len() > 256
            || name.contains(char::is_control)
            || about.trim().is_empty()
            || about.len() > 2048
            || max == 0
        {
            return Err(bad(
                "a global lock needs a one-line name (up to 256 bytes), a purpose (up to 2048 bytes), and a positive maximum TTL",
            ));
        }
        self.lock().atomic(|st| {
            let count = st.db.execute(
                "INSERT OR IGNORE INTO global.shared_locks(name,about,projects,max_ttl) VALUES(?,?,?,?)",
                params![name,about,projects.as_ref().map(|ids|json!(ids).to_string()),max],
            )?;
            if count == 0 {
                return Err(conflict("global lock already exists"));
            }
            accounts::record(st, "shared-lock.created", json!({
                "name":name,"about":about,"max_ttl":max,"projects":projects,"created_from":st.project_key
            }))
        })
    }

    pub fn shared_locks_page(&self, q: PageQuery) -> R<Value> {
        let st = self.lock();
        let transaction = st.db.unchecked_transaction()?;
        let names = self.project_names.read().unwrap_or_else(|e| e.into_inner());
        let mut page = self.select_page(
            &st,
            &q,
            &["shared_locks", "disabled_shared_locks"],
            &format!("global-locks:{}", names.revision),
            &format!("SELECT {FIELDS} FROM global.shared_locks l WHERE (?1 IS NULL OR {VISIBLE})"),
            &[self.project_key().map(String::from).into()],
            true,
        )?;
        for lock in &mut page.items {
            names.format_lock(lock);
        }
        transaction.commit()?;
        page.finish(&q)
    }

    pub fn shared_lock_view(&self, lookup: LockLookup) -> R<Value> {
        let st = self.lock();
        let (column, key) = lookup.sql_key();
        let mut row = rows(
            &st.db,
            &format!(
                "SELECT {FIELDS},l.projects FROM global.shared_locks l WHERE (?1 IS NULL OR {VISIBLE}) AND {column}=?2"
            ),
            params![st.project_key, key],
        )?
        .pop()
        .ok_or_else(|| not_found("no such global lock"))?;
        self.project_names
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .format_lock(&mut row);
        row["projects"] = match row["projects"].as_str() {
            Some(ids) => serde_json::from_str(ids)
                .map_err(|_| Fail(500, "invalid saved global lock scope".into()))?,
            None => json!("all"),
        };
        Ok(row)
    }

    pub(crate) fn set_shared_lock_projects(
        &self,
        name: &str,
        projects: Option<Vec<String>>,
        expected: Option<Option<Vec<String>>>,
    ) -> R<bool> {
        let sorted = |scope: Option<Vec<String>>| {
            scope.map(|mut ids| {
                ids.sort_unstable();
                ids.dedup();
                ids
            })
        };
        let projects = sorted(projects);
        self.lock().atomic(|st| {
            let row = st.shared_row(name)?;
            let id = row["id"].as_i64().unwrap();
            let saved_scope: Option<String> = st.db.query_row(
                "SELECT projects FROM global.shared_locks WHERE id=?1",
                [id],
                |r| r.get(0),
            )?;
            let previous = sorted(
                saved_scope
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()
                    .map_err(|_| Fail(500, "invalid saved global lock scope".into()))?,
            );
            if expected.is_some_and(|old| sorted(old) != previous) {
                return Err(conflict(
                    "lock project access has changed; reload before saving",
                ));
            }
            if previous == projects {
                return Ok(false);
            }
            if let Some(ids) = &projects
                && let Some(holder) = row["holder_project"].as_str()
                && !ids.iter().any(|id| id == holder)
            {
                let names = self.project_names.read().unwrap_or_else(|e| e.into_inner());
                return Err(conflict(format!(
                    "cannot remove {} while its agent #{} holds global lock {name}",
                    names.label(holder),
                    row["holder"]
                )));
            }
            let saved = projects.as_ref().map(|ids| json!(ids).to_string());
            st.db.execute(
                "UPDATE global.shared_locks SET projects=?2 WHERE id=?1",
                params![id, saved],
            )?;
            if let Some(scope) = saved.as_deref() {
                st.cancel_shared_claims(
                    id,
                    name,
                    Some(scope),
                    "your project's access was removed",
                    "user",
                )?;
            }
            accounts::record(
                st,
                "shared-lock.projects-changed",
                json!({"name":name,"previous":previous,"projects":projects}),
            )?;
            Ok(true)
        })
    }

    pub(crate) fn set_shared_lock_enabled(&self, name: &str, enabled: bool, by: &str) -> R<bool> {
        let mut st = self.lock();
        st.atomic(|st| {
            let row = st.shared_row(name)?;
            if (row["disabled"] == 0) == enabled {
                return Ok(false);
            }
            // The workspace selected the holder's engine so its notice and the
            // shared switch commit together. A concurrent handoff needs a fresh owner lookup.
            if row["holder_project"].as_str().is_some_and(|owner| Some(owner) != st.project_key.as_deref()) {
                return Err(conflict("global lock holder changed; retry the update"));
            }
            let id = row["id"].as_i64().unwrap();
            if enabled {
                st.db.execute("DELETE FROM global.disabled_shared_locks WHERE lock_id=?1",[id])?;
            } else {
                st.db.execute("INSERT INTO global.disabled_shared_locks(lock_id) VALUES(?1)",[id])?;
                st.cancel_shared_claims(id,name,None,"the lock was disabled",by)?;
                if let Some(holder) = row["holder"].as_i64() {
                    st.notice(holder, &format!("Global lock {name} was disabled. Finish using the resource and release it. You cannot renew while it is disabled."))?;
                }
            }
            let kind = if enabled { "lock.enabled" } else { "lock.disabled" };
            accounts::record(st, kind, json!({"global":true,"name":name,"by":by,
                "holder_project":row["holder_project"],"holder":row["holder"]}))?;
            if enabled && row["holder"].is_null() {
                accounts::record(st, "shared-lock.available", json!({"name":name}))?;
            }
            Ok(true)
        })
    }

    pub(crate) fn shared_lease(&self, name: &str) -> R<Option<(String, i64)>> {
        let row = self.lock().shared_row(name)?;
        Ok(row["holder_project"]
            .as_str()
            .map(|project| (project.to_owned(), row["generation"].as_i64().unwrap())))
    }

    pub fn shared_holder(&self, name: &str) -> R<(String, i64)> {
        self.shared_lease(name)?
            .ok_or_else(|| conflict("global lock is free"))
    }

    pub fn free_shared(&self, name: &str, generation: i64, by: &str) -> R<()> {
        let mut st = self.lock();
        st.atomic(|st| {
            let row = st.shared_row(name)?;
            if row["holder_project"].as_str() != st.project_key.as_deref()
                || row["generation"] != generation
            {
                return Err(conflict("global lock holder changed"));
            }
            let agent = row["holder"]
                .as_i64()
                .ok_or_else(|| conflict("global lock is free"))?;
            if st.stopping_agents.contains(&agent) {
                return Err(conflict("the holder is still stopping"));
            }
            if row["run_id"].is_string() {
                return Err(conflict(
                    "lock run is active; pause the holder before freeing its resource",
                ));
            }
            st.release_shared(agent, name, Some("the user freed it"))?;
            st.log(Some(1), by, &format!("freed global lock {name}"))
        })?;
        self.cv.notify_all();
        Ok(())
    }

    pub fn release_shared(&self, agent: i64, name: &str, run_id: Option<&str>) -> R<()> {
        let mut st = self.lock();
        if st.stopping_agents.contains(&agent) {
            return Err(conflict("the holder is still stopping"));
        }
        st.agent(agent)?;
        st.expire_shared()?;
        if st.shared_row(name)?["run_id"].as_str() != run_id {
            return Err(conflict("cannot release a different command's lease"));
        }
        st.release_shared(agent, name, None)?;
        self.cv.notify_all();
        Ok(())
    }

    #[cfg(test)]
    pub fn acquire_shared(&self, agent: i64, name: &str, wait: u64, ttl: Option<u64>) -> R<String> {
        self.acquire_shared_lease(agent, name, wait, ttl, &LeaseRequest::default())
            .map(|v| v.0)
    }
    pub fn acquire_shared_lease(
        &self,
        agent: i64,
        name: &str,
        wait: u64,
        ttl: Option<u64>,
        request: &LeaseRequest,
    ) -> R<(String, i64)> {
        let deadline = Instant::now()
            .checked_add(Duration::from_secs(wait))
            .ok_or_else(|| bad("lock wait is too long"))?;
        let mut st = self.lock();
        let turn = |st: &St| -> R<(String, i64, Option<i64>)> {
            st.db
                .query_row(
                    "SELECT state,turns,pid FROM agents WHERE id=?1",
                    [agent],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?
                .ok_or_else(|| not_found("no such agent"))
        };
        let start = turn(&st)?;
        let mut ticket = None;
        let queue_until = now()
            .saturating_add(i64::try_from(wait).unwrap_or(i64::MAX))
            .saturating_add(1);
        loop {
            let outcome = st.atomic(|st| {
                if st.shutting_down || st.stopping_agents.contains(&agent) || start.0 != "working" || turn(st)? != start {
                    return Err(conflict("your working turn changed or stopped"));
                }
                // Deleted tickets never regain their queue position, even if the
                // same project was allowed back before this waiter ran again.
                if let Some(ticket) = ticket {
                    let queued: bool = st.db.query_row("SELECT EXISTS(SELECT 1 FROM global.shared_lock_queue WHERE id=?1)",[ticket],|r|r.get(0))?;
                    if !queued {
                        let cancellation: Option<String> = st.db.query_row(
                            "SELECT json_extract(details,'$.details.reason') FROM global.account_events
                             WHERE json_extract(details,'$.kind')='shared-lock.acquire-canceled'
                               AND json_extract(details,'$.details.ticket')=?1", [ticket], |r|r.get(0)).optional()?;
                        let reason = cancellation.as_deref().unwrap_or(if Instant::now() >= deadline { "the wait timed out" } else { "the request left the queue" });
                        return Err(conflict(format!("stopped waiting for global lock {name}: {reason}")));
                    }
                }
                let row = st.shared_row(name)?;
                if row["disabled"] == 1 { return Err(conflict(format!("global lock {name} is disabled"))); }
                let max = u64::from(st.settings_for(Some(1)).max_lock_ttl_secs).min(row["max_ttl"].as_u64().unwrap());
                let ttl=request.ttl(ttl,max)?;
                if ticket.is_some() && Instant::now()>=deadline{return Err(conflict(format!("the wait for global lock {name} timed out")));}
                let row = if st.expire_shared()? { st.shared_row(name)? } else { row };
                let lock = row["id"].as_i64().unwrap();
                let mine = row["holder_project"].as_str() == st.project_key.as_deref() && row["holder"] == agent;
                st.db.execute("DELETE FROM global.shared_lock_queue WHERE lock_id=?1 AND deadline<=?2",params![lock,now()])?;
                let first: Option<i64> = st.db.query_row("SELECT min(id) FROM global.shared_lock_queue WHERE lock_id=?",[lock],|r|r.get(0))?;
                request.check(mine,row["run_id"].as_str())?;
                if mine || (row["holder"].is_null() && (first.is_none() || first == ticket)) {
                    let expires = now() + ttl as i64;
                    st.db.execute("UPDATE global.shared_locks SET holder_project=?2,holder=?3,acquired_at=coalesce(acquired_at,?4),
                        expires_at=?5,generation=generation+?6,run_id=?7 WHERE id=?1",params![lock,st.project_key,agent,now(),expires,!mine,request.run_id])?;
                    let (kind,outcome) = if mine { ("lock.renewed","renewed") } else { ("lock.acquired","acquired") };
                    st.shared_event(agent,name,kind,json!({"global":true,"expires_at":expires}))?;
                    if let Some(id) = ticket { st.db.execute("DELETE FROM global.shared_lock_queue WHERE id=?", [id])?; }
                    return Ok(Claim::Held(format!("{outcome} global lock {name}, expires {}",hhmm(expires)),expires));
                }
                if Instant::now() >= deadline {
                    let reason = match (row["holder"].as_i64(),row["holder_project"].as_str()) {
                        (Some(id),Some(project)) => {
                            let names=self.project_names.read().unwrap_or_else(|e|e.into_inner());
                            format!("held by {} / agent #{id}", names.label(project))
                        },
                        _ => "reserved for an earlier waiter".to_owned(),
                    };
                    return Err(conflict(format!("global lock {name} is {reason}")));
                }
                if let Some(id) = ticket {return Ok(Claim::Queued(id));}
                st.db.execute("INSERT INTO global.shared_lock_queue(lock_id,project,agent,deadline) VALUES(?,?,?,?)",
                    params![lock,st.project_key,agent,queue_until])?;
                Ok(Claim::Queued(st.db.last_insert_rowid()))
            });
            match outcome {
                Ok(Claim::Queued(id)) => ticket = Some(id),
                Ok(Claim::Held(result, expiry)) => {
                    self.cv.notify_all();
                    return Ok((result, expiry));
                }
                Err(error) => {
                    if let Some(id) = ticket {
                        st.db
                            .execute("DELETE FROM global.shared_lock_queue WHERE id=?", [id])?;
                    }
                    self.cv.notify_all();
                    return Err(error);
                }
            }
            st = self
                .cv
                .wait_timeout(
                    st,
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_secs(1)),
                )
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_name_uuids_extend_through_the_first_differing_digit() {
        let ids = [
            "eeee1000-0000-4000-8000-000000000001",
            "eeee1000-0000-4000-8000-000000000002",
            "eeee2000-0000-4000-8000-000000000001",
        ];
        let mut names = ProjectNames::default();
        for id in ids {
            names.add(id, "mobile");
        }
        names.add("eeee1000-0000-4000-8000-000000000003", "tools");
        assert_eq!(names.label(ids[0]), format!("mobile · {}", ids[0]));
        assert_eq!(names.label(ids[1]), format!("mobile · {}", ids[1]));
        assert_eq!(names.label(ids[2]), "mobile · eeee2");
        names.remove(ids[1]);
        assert_eq!(names.label(ids[0]), "mobile · eeee1");
        names.remove(ids[2]);
        assert_eq!(names.label(ids[0]), "mobile");
    }
}
