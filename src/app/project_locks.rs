use super::*;

impl St {
    pub(super) fn set_local_lock_enabled(
        &mut self,
        project: i64,
        name: &str,
        enabled: bool,
        caller: Option<i64>,
    ) -> R<bool> {
        let changed = self.atomic(|st| {
            if let Some(id) = caller {
                controls::check_lock(st, id, project, name, enabled)?;
            }
            let by = who(caller.unwrap_or(0));
            let lease = App::lock_row(st, project, name)?;
            let disabled = !enabled;
            if lease.disabled == disabled {
                return Ok(false);
            }
            let action = if enabled { "enabled" } else { "disabled" };
            st.db.execute(
                "INSERT INTO events(project,at,kind,actor,agent,lock,details) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![project,now(),format!("lock.{action}"),by,lease.holder,name,json!({"global":false,"available":enabled && lease.holder.is_none()}).to_string()],
            )?;
            // The toggle event ID both invalidates older queue tickets and identifies the actor.
            st.db.execute(
                "INSERT INTO lock_controls(project,name,disabled,generation) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(project,name) DO UPDATE SET disabled=excluded.disabled,generation=excluded.generation",
                params![project,name,disabled,st.db.last_insert_rowid()],
            )?;
            if !enabled && let Some(holder) = lease.holder {
                st.notice(holder, &format!("Lock `{name}` was disabled. Finish using it and release it. Your current lease still expires and cannot be renewed while disabled."))?;
            }
            st.log(Some(project), &by, &format!("{action} lock {name}"))?;
            Ok(true)
        })?;
        if changed && !enabled {
            self.queues.remove(&(project, name.to_owned()));
        }
        Ok(changed)
    }

    pub(super) fn release_lock(&mut self, project: i64, name: &str, why: Option<&str>) -> R<()> {
        self.atomic(|st| {
            let lease = App::lock_row(st, project, name)?;
            st.db.execute(
                "UPDATE locks SET run_id=NULL,holder=NULL, acquired_at=NULL, expires_at=NULL
                 WHERE project=?1 AND name=?2",
                params![project, name],
            )?;
            if let (Some(h), Some(why)) = (lease.holder, why) {
                let next = if lease.disabled {
                    "It remains disabled."
                } else {
                    "Acquire it again if you still need it."
                };
                st.notice(
                    h,
                    &format!("You no longer hold lock `{name}`: {why}. {next}"),
                )?;
            }
            Ok(())
        })
    }

    pub(super) fn local_held_by(&self, agent: i64) -> R<Vec<String>> {
        let mut s = self
            .db
            .prepare("SELECT name FROM locks WHERE holder=?1 ORDER BY name")?;
        let v = s
            .query_map([agent], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    pub fn release_all(&mut self, agent: i64, why: &str) -> R<()> {
        let project = self.agent(agent)?.project;
        self.release_shared_by(agent, why)?;
        for name in self.local_held_by(agent)? {
            self.release_lock(project, &name, Some(why))?;
        }
        Ok(())
    }

    /// A stopping paused worker must not overlap the next holder, even if its
    /// lease expires during cleanup. Completed pauses release all their locks.
    pub fn expire_locks(&mut self) -> R<bool> {
        let mut s = self.db.prepare(
            "SELECT project, name, holder FROM locks WHERE holder IS NOT NULL AND expires_at <= ?1
             AND NOT EXISTS(SELECT 1 FROM agents a WHERE a.id=locks.holder AND a.state='paused')",
        )?;
        let expired: Vec<(i64, String, i64)> = s
            .query_map([now()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        drop(s);
        let expired: Vec<_> = expired
            .into_iter()
            .filter(|(_, _, holder)| !self.stopping_agents.contains(holder))
            .collect();
        for (project, name, _) in &expired {
            self.release_lock(*project, name, Some("its TTL ran out"))?;
        }
        Ok(self.expire_shared()? || !expired.is_empty())
    }

    /// Shorten oversized or untimed leases without extending valid leases.
    pub(super) fn cap_lock_ttls(&mut self, project: i64, max: u32) -> R<bool> {
        self.atomic(|st| st.cap_lock_ttls_inner(project, max))
    }

    pub(super) fn cap_lock_ttls_inner(&self, project: i64, max: u32) -> R<bool> {
        let st = self;
        let deadline = now() + i64::from(max);
        let affected = rows(
            &st.db,
            "SELECT name,holder FROM locks WHERE project=?1 AND holder IS NOT NULL AND run_id IS NULL AND
                 (expires_at IS NULL OR expires_at>?2)",
            params![project, deadline],
        )?;
        for l in &affected {
            let name = l["name"].as_str().unwrap();
            st.db.execute(
                "UPDATE locks SET expires_at=?3 WHERE project=?1 AND name=?2",
                params![project, name, deadline],
            )?;
            st.notice(
                l["holder"].as_i64().unwrap(),
                &format!(
                    "Lock `{name}` was shortened to the project's maximum TTL: {max}s remaining."
                ),
            )?;
        }
        Ok(st.cap_shared(max)? || !affected.is_empty())
    }
}

impl App {
    pub fn new_lock(&self, project: i64, name: &str, about: &str) -> R<()> {
        let st = self.lock();
        st.project(project)?;
        if name.trim().is_empty() || name.contains('\n') {
            return Err(bad("a lock name is non-empty text on one line"));
        }
        let n = st.db.execute(
            "INSERT OR IGNORE INTO locks(rowid,project,name,about,created_at) VALUES((SELECT max((SELECT id FROM view_ids WHERE name='locks'),coalesce(max(rowid),0))+1 FROM locks),?1,?2,?3,?4)",
            params![project, name, about, now()],
        )?;
        if n == 0 {
            return Err(conflict(format!("lock {name} already exists")));
        }
        Ok(())
    }

    pub(super) fn lock_row(st: &St, project: i64, name: &str) -> R<LocalLock> {
        st.db
            .query_row(
                "SELECT l.holder,coalesce(l.acquired_at,0),coalesce(c.disabled,0),coalesce(c.generation,0),l.run_id
                 FROM locks l LEFT JOIN lock_controls c USING(project,name) WHERE l.project=?1 AND l.name=?2",
                params![project, name],
                |r| Ok(LocalLock {holder:r.get(0)?, acquired_at:r.get(1)?, disabled:r.get(2)?, generation:r.get(3)?,run_id:r.get(4)?}),
            )
            .optional()?
            .ok_or_else(|| {
                not_found(format!(
                    "no lock {name}; create it first with `acom lock new`"
                ))
            })
    }

    pub fn set_lock_enabled(
        &self,
        project: i64,
        name: &str,
        enabled: bool,
        caller: Option<i64>,
    ) -> R<bool> {
        let changed = self
            .lock()
            .set_local_lock_enabled(project, name, enabled, caller)?;
        if changed {
            self.cv.notify_all();
        }
        Ok(changed)
    }

    /// Take a lock in the agent's project, waiting in a first-come-first-served queue
    /// for up to `wait` seconds.
    #[cfg(test)]
    pub fn acquire(&self, agent: i64, name: &str, wait: u64, ttl: Option<u64>) -> R<String> {
        self.acquire_lease(agent, name, wait, ttl, &LeaseRequest::default())
            .map(|v| v.0)
    }
    pub fn acquire_lease(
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
        let project = st.agent(agent)?.project;
        let turn: (i64, Option<i64>) =
            st.db
                .query_row("SELECT turns,pid FROM agents WHERE id=?1", [agent], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
        let key = (project, name.to_string());
        let leave = |st: &mut St| {
            if let Some(q) = st.queues.get_mut(&key) {
                q.retain(|&a| a != agent);
            }
        };
        let mut queued_generation = None;
        loop {
            let ready = (|| -> R<Option<(String, i64)>> {
                let mut lease = Self::lock_row(&st, project, name)?;
                if queued_generation.is_some_and(|generation| generation != lease.generation) {
                    // Disable removed this queue. A later request by the same agent can
                    // already be in a new queue, so do not remove its entry on return.
                    queued_generation = None;
                    return Err(conflict(format!(
                        "lock {name} was disabled while you were waiting"
                    )));
                }
                if lease.disabled {
                    return Err(conflict(format!("lock {name} is disabled")));
                }
                if st.shutting_down || st.stopping_agents.contains(&agent) {
                    return Err(conflict(
                        "the server or your worker is stopping, so you left the queue",
                    ));
                }
                let current: (String, i64, Option<i64>) = st.db.query_row(
                    "SELECT state,turns,pid FROM agents WHERE id=?1",
                    [agent],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?;
                if current.0 != "working" || (current.1, current.2) != turn {
                    return Err(conflict(
                        "your working turn changed or stopped, so you left the queue",
                    ));
                }
                // Recheck after each wait: the user may lower the ceiling while queued.
                let max = st.settings_for(Some(project)).max_lock_ttl_secs;
                let ttl = request.ttl(ttl, max.into())?;
                if queued_generation.is_some() && Instant::now() >= deadline {
                    return Err(conflict(format!("the wait for lock {name} timed out")));
                }
                if st.expire_locks()? {
                    lease = Self::lock_row(&st, project, name)?;
                }
                let holder = lease.holder;
                request.check(holder == Some(agent), lease.run_id.as_deref())?;
                let expiry = now() + ttl as i64;
                let expires = Some(expiry);
                let until = |e: Option<i64>| {
                    e.map(|e| format!(", expires {}", hhmm(e)))
                        .unwrap_or_default()
                };
                if holder == Some(agent) {
                    st.db.execute(
                        "UPDATE locks SET expires_at=?3 WHERE project=?1 AND name=?2",
                        params![project, name, expires],
                    )?;
                    return Ok(Some((format!("renewed {name}{}", until(expires)), expiry)));
                }
                let first = st.queues.get(&key).and_then(|q| q.first().copied());
                if holder.is_none() && (first.is_none() || first == Some(agent)) {
                    st.db.execute(
                        "UPDATE locks SET holder=?3, acquired_at=?4, expires_at=?5, run_id=?6
                         WHERE project=?1 AND name=?2",
                        params![project, name, agent, now(), expires, request.run_id],
                    )?;
                    return Ok(Some((format!("acquired {name}{}", until(expires)), expiry)));
                }
                if deadline.saturating_duration_since(Instant::now()).is_zero() {
                    let by = match holder {
                        Some(h) => {
                            let n = st.agent(h).map(|a| a.name).unwrap_or_default();
                            format!(
                                "held by agent {h} \"{n}\" since {}",
                                hhmm(lease.acquired_at)
                            )
                        }
                        None => format!(
                            "free, but agent {} is ahead of you in the queue",
                            first.unwrap_or(0)
                        ),
                    };
                    return Err(conflict(format!("{name} is {by}")));
                }
                queued_generation = Some(lease.generation);
                Ok(None)
            })();
            match ready {
                Ok(None) => {}
                Ok(Some(text)) => {
                    if queued_generation.is_some() {
                        leave(&mut st);
                    }
                    self.cv.notify_all();
                    return Ok(text);
                }
                Err(error) => {
                    if queued_generation.is_some() {
                        leave(&mut st);
                    }
                    self.cv.notify_all();
                    return Err(error);
                }
            }
            let q = st.queues.entry(key.clone()).or_default();
            if !q.contains(&agent) {
                q.push(agent);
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

    #[cfg(test)]
    pub fn release(&self, agent: i64, name: &str) -> R<()> {
        self.release_lease(agent, name, None)
    }
    pub fn release_lease(&self, agent: i64, name: &str, run_id: Option<&str>) -> R<()> {
        let mut st = self.lock();
        if st.stopping_agents.contains(&agent) {
            return Err(conflict(
                "the old worker is still stopping; its locks release after cleanup",
            ));
        }
        st.expire_locks()?;
        let project = st.agent(agent)?.project;
        let lock = Self::lock_row(&st, project, name)?;
        if lock.run_id.as_deref() != run_id {
            return Err(conflict("cannot release a different command's lease"));
        }
        if lock.holder != Some(agent) {
            return Err(conflict(format!("you don't hold {name}")));
        }
        st.release_lock(project, name, None)?;
        self.cv.notify_all();
        Ok(())
    }

    pub fn free(&self, project: i64, name: &str, by: &str) -> R<()> {
        let mut st = self.lock();
        let lease = Self::lock_row(&st, project, name)?;
        if lease.run_id.is_some() {
            return Err(conflict(
                "lock run is active; pause the holder before freeing its resource",
            ));
        }
        let Some(holder) = lease.holder else {
            return Err(conflict(format!("{name} isn't held")));
        };
        if st.stopping_agents.contains(&holder) {
            return Err(conflict(
                "the old worker is still stopping; its locks release after cleanup",
            ));
        }
        st.atomic(|st| {
            st.release_lock(project, name, Some("the user freed it"))?;
            st.log(
                Some(project),
                by,
                &format!("freed lock {name} (held by agent {holder})"),
            )
        })?;
        self.cv.notify_all();
        Ok(())
    }

    #[cfg(test)]
    pub fn locks(&self, project: Option<i64>) -> R<Vec<Value>> {
        let st = self.lock();
        let mut v = rows(
            &st.db,
            &format!(
                "{} WHERE ?1 IS NULL OR l.project=?1 ORDER BY l.project,l.name",
                Self::lock_sql()
            ),
            [project],
        )?;
        for l in &mut v {
            Self::attach_queue(&st, l);
        }
        Ok(v)
    }
}
