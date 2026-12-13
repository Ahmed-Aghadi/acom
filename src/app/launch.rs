use super::*;

impl App {
    /// Validate and commit identity before spawning. A refused launch records
    /// nothing; a failed spawn leaves a visible crashed row and restores handoff state.
    #[cfg(test)]
    pub fn launch(
        self: &Arc<Self>,
        by: i64,
        via: Option<i64>,
        project: Option<i64>,
        req: LaunchReq,
    ) -> R<(i64, Vec<String>)> {
        self.launch_with_grants(by, via, project, req, None)
    }

    #[cfg(test)]
    pub fn launch_with_grants(
        self: &Arc<Self>,
        by: i64,
        via: Option<i64>,
        project: Option<i64>,
        req: LaunchReq,
        grants: Option<Vec<PermissionGrant>>,
    ) -> R<(i64, Vec<String>)> {
        self.launch_with_guidance(
            by,
            via,
            project,
            req,
            LaunchOptions {
                grants,
                ..Default::default()
            },
        )
    }
    pub fn launch_with_guidance(
        self: &Arc<Self>,
        by: i64,
        via: Option<i64>,
        project: Option<i64>,
        req: LaunchReq,
        options: LaunchOptions,
    ) -> R<(i64, Vec<String>)> {
        let mut st = self.lock();
        options.authorize(by, via)?;
        let handoff = req.done;
        let was_done = if by > 0 {
            st.agent(by)?.done_req
        } else {
            false
        };
        let (id, warnings) = st.atomic(|st| {
            let result = self.prepare_launch(st, by, via, project, req, LaunchMode::Now)?;
            options.install(st, result.0, by, via)?;
            if handoff {
                // The launch preview excluded this caller from the active count.
                // Save its finishing request only with a committed child start.
                st.db.execute(
                    "UPDATE agents SET done_req=?2 WHERE id=?1",
                    params![by, was_done],
                )?;
            }
            Ok(result)
        })?;
        self.start_launch(&mut st, id, handoff.then_some(by))?;
        Ok((id, warnings))
    }

    pub(super) fn start_launch(
        self: &Arc<Self>,
        st: &mut St,
        id: i64,
        handoff: Option<i64>,
    ) -> R<()> {
        let started = self.briefing(st, id).and_then(|prompt| {
            st.atomic(|st| {
                let turn = run::prepare_turn(self, st, id, &prompt, None)?;
                if let Some(by) = handoff {
                    Self::cancel_followups(st, by, "work was handed off with done")?;
                    st.db
                        .execute("UPDATE agents SET done_req=1 WHERE id=?1", [by])?;
                }
                Ok(turn)
            })
        });
        let turn = match started {
            Ok(turn) => turn,
            Err(e) => {
                st.atomic(|st| {
                let a=st.agent(id)?;
                st.save_failure(id, &crate::harness::Failure {
                    message: e.1.clone(), kind: crate::harness::FailureKind::Startup,
                    code: None, source: Some("launch".into()),
                })?;
                st.remember_crash(id,&a)?;
                st.set_state(id, "crashed")?;
                st.db.execute("DELETE FROM agent_starts WHERE agent_id=?1 AND predecessor<=0",[id])?;
                st.db.execute("UPDATE agents SET problem=?2 WHERE id=?1",params![id,e.1])?;
                st.event(a.project,Some(id),None,"agent.failed","acom",json!({"reason":e.1,"harness":a.harness,"model":a.model,"effort":a.effort,"phase":"launch"}))?;
                Ok(())
            })?;
                self.issue(crate::issues::START, Some(id))
                    .record(json!({"phase":"launch","status":e.0}));
                return Err(e);
            }
        };
        run::activate_turn(self, st, id, turn);
        Ok(())
    }

    pub(super) fn prepare_launch(
        self: &Arc<Self>,
        st: &mut St,
        by: i64,
        via: Option<i64>,
        project: Option<i64>,
        req: LaunchReq,
        mode: LaunchMode,
    ) -> R<(i64, Vec<String>)> {
        st.require_starts_allowed()?;
        // An agent's helpers join its project; the user picks one.
        let project = if by > 0 {
            let a = st.agent(by)?;
            if a.state != "working" && !(mode == LaunchMode::Scheduled && a.state == "idle") {
                return Err(conflict("only a working agent can launch others"));
            }
            a.project
        } else {
            if req.done {
                return Err(bad("only an agent can mark itself done"));
            }
            let p = project.ok_or_else(|| bad("choose a project to launch the agent in"))?;
            st.project(p)?;
            p
        };
        let s = st.settings_for(Some(project));
        let harness = req.harness.unwrap_or_else(|| {
            s.harnesses
                .iter()
                .find(|(_, h)| h.enabled)
                .map(|(k, _)| k.clone())
                .unwrap_or_default()
        });
        let h = s
            .harnesses
            .get(&harness)
            .filter(|h| h.enabled)
            .ok_or_else(|| {
                let ok: Vec<&String> = s
                    .harnesses
                    .iter()
                    .filter(|(_, h)| h.enabled)
                    .map(|(k, _)| k)
                    .collect();
                bad(format!(
                    "harness {harness:?} isn't enabled (enabled: {ok:?})"
                ))
            })?;
        // The allowed lists restrict agents; the user can launch any model.
        let model = req.model.unwrap_or_else(|| h.model.clone());
        if model.trim().is_empty() || model.contains(char::is_whitespace) {
            return Err(bad(format!("{model:?} isn't a model ID")));
        }
        if by > 0 && !h.models.contains(&model) {
            return Err(bad(format!(
                "model {model} isn't allowed for {harness} (allowed: {})",
                h.models.join(", ")
            )));
        }
        let effort = req.effort.unwrap_or_else(|| h.effort.clone());
        check_choice(&harness, &model, &effort)?;
        if by > 0 && !h.efforts.contains(&effort) {
            return Err(bad(format!(
                "effort {effort} isn't allowed for {harness} (allowed: {})",
                h.efforts.join(", ")
            )));
        }
        if req.task.trim().is_empty() {
            return Err(bad("the task is empty"));
        }
        // Limits: soft warns, hard refuses agents and needs confirming for the user.
        // An agent handing over with `done` no longer counts.
        if req.done {
            st.db
                .execute("UPDATE agents SET done_req=1 WHERE id=?1", [by])?;
        }
        let mut warnings = Vec::new();
        let mut checks = st.limit_checks(project, &harness)?;
        if is_fable(&model) {
            checks.extend(
                st.usage_checks(&s.limits, &harness, Some(&model))?
                    .into_iter()
                    .filter(|c| c.what.contains("weekly Fable")),
            );
        }
        for c in checks {
            if c.over(c.lim.hard) {
                if mode == LaunchMode::Preview {
                    continue;
                }
                let msg = c.line("Hard");
                if by > 0 {
                    return Err(conflict(format!("{msg}. Launch refused.")));
                }
                if !req.force {
                    return Err(conflict(format!(
                        "{msg}. Confirm to launch anyway (--force)."
                    )));
                }
                warnings.push(format!("{msg}; launched anyway."));
            } else if c.over(c.lim.soft) {
                warnings.push(c.line("Soft"));
            }
        }

        let id = Self::create_agent(
            st,
            by,
            via,
            project,
            LaunchReq {
                task: req.task,
                harness: Some(harness),
                model: Some(model),
                effort: Some(effort),
                name: req.name,
                group: req.group,
                force: req.force && by == 0 && via.is_none_or(|id| id <= 0),
                done: false,
                ack_crashes: true,
            },
            "idle",
        )?;
        if mode != LaunchMode::Preview {
            // Commit the attempt with the identity, including for scheduled starts.
            // A restart can then report interruption without replaying a launch
            // or applying a --done request to a later turn of the same caller.
            st.db.execute(
                "INSERT INTO agent_starts(agent_id,predecessor,attempted) VALUES(?1,0,1)",
                [id],
            )?;
        }
        Ok((id, warnings))
    }

    /// Persist a resolved choice. Waiting successors are created as done, never
    /// briefly active or members of active-only threads.
    pub(super) fn create_agent(
        st: &St,
        by: i64,
        via: Option<i64>,
        project: i64,
        req: LaunchReq,
        state: &str,
    ) -> R<i64> {
        let harness = req
            .harness
            .as_deref()
            .ok_or_else(|| bad("missing resolved harness"))?;
        let model = req
            .model
            .as_deref()
            .ok_or_else(|| bad("missing resolved model"))?;
        let effort = req
            .effort
            .as_deref()
            .ok_or_else(|| bad("missing resolved effort"))?;
        let limits = st.settings_for(Some(project)).limits;
        if let Some(reason) = safeguards::creation_hold(st, project, &limits)? {
            return Err(conflict(reason));
        }
        let provider_hold = safeguards::provider_hold(st, project, harness, &limits)?;
        if let Some(reason) = &provider_hold {
            if by != 0 || via.is_some_and(|id| id > 0) {
                return Err(conflict(reason.clone()));
            }
            if !req.force {
                return Err(conflict(format!(
                    "{reason} Confirm once to launch anyway (--force)."
                )));
            }
        }
        accounts::catch_up(st)?;
        let session = if harness == "claude" {
            Some(crate::harness::new_uuid())
        } else {
            None
        };
        st.db.execute(
            "INSERT INTO agents(project,name,grp,task,harness,model,effort,state,session_id,launched_by,launched_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![project, req.name.clone().unwrap_or_default(), req.group, req.task, harness, model, effort, state, session, by, now()],
        )?;
        let id = st.db.last_insert_rowid();
        if let Some(reason) = provider_hold {
            st.event(
                project,
                Some(id),
                None,
                "agent.launch-confirmed",
                "user",
                json!({"reason":reason}),
            )?;
        }
        if req.name.as_deref().unwrap_or("").is_empty() {
            st.db.execute(
                "UPDATE agents SET name=?2 WHERE id=?1",
                params![id, format!("agent {id}")],
            )?;
        }
        st.log(
            Some(project),
            &actor(by, via),
            &format!(
                "{} agent {id} ({harness} / {model} / {effort})",
                if state == "done" {
                    "created waiting replacement"
                } else {
                    "launched"
                }
            ),
        )?;
        Ok(id)
    }

    /// Something arrived for an agent. An idle agent is woken at once. A done agent
    /// isn't counted as active, so it joins the wake line instead, which `drain_wakes` serves
    /// oldest first whenever there's room under the hard limits.
    pub fn maybe_wake(self: &Arc<Self>, st: &mut St, id: i64) -> R<()> {
        if st.shutting_down || st.starts_held {
            return Ok(());
        }
        st.atomic(|st| {
            accounts::sync(st)?;
            subscriptions::process(st)
        })?;
        if st.procs.contains_key(&id) || st.stopping_agents.contains(&id) {
            return Ok(()); // still stopping; turn_ended wakes it if needed
        }
        let a = st.agent(id)?;
        if !matches!(a.state.as_str(), "idle" | "done") {
            return Ok(());
        }
        if Self::has_start(st, id)? {
            return self.start_pending(st, id);
        }
        let attempted: bool = st.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_continuations WHERE agent_id=?1 AND attempted=1)",
            [id],
            |r| r.get(0),
        )?;
        if attempted {
            Self::failed_followup(
                st,
                id,
                "Continuation",
                "a previous start attempt did not commit; it will not be relaunched automatically",
            )?;
            return Ok(());
        }
        if Self::has_handoff(st, id)? {
            return self.commit_handoff(st, id);
        }
        if a.state == "idle" && self.continue_queued(st, id)? {
            return Ok(());
        }
        if !st.has_pending_messages(id)? && (a.state != "idle" || !subscriptions::pending(st, id)?)
        {
            return Ok(());
        }
        if a.state == "idle" {
            if st
                .usage_checks(
                    &st.settings_for(Some(a.project)).limits,
                    &a.harness,
                    Some(&a.model),
                )?
                .iter()
                .any(|c| c.over(c.lim.hard))
            {
                return self.pause_locked(st, id, "limit", "acom");
            }
            if subscriptions::pending(st, id)? {
                let previous:Option<String>=st.db.query_row("SELECT coalesce(error,'Subscription wake startup was interrupted before it committed') FROM subscription_starts WHERE agent=?1",[id],|r|r.get(0)).optional()?;
                let result = if let Some(error) = previous {
                    Err(conflict(error))
                } else {
                    st.db.execute(
                        "INSERT INTO subscription_starts(agent,at) VALUES(?1,?2)",
                        params![id, now()],
                    )?;
                    self.wake(st, id, "idle")
                };
                if let Err(error) = result {
                    st.atomic(|st| {
                        st.db.execute("UPDATE subscription_starts SET error=?2 WHERE agent=?1",params![id,error.1])?;
                        st.save_failure(id, &crate::harness::Failure {
                            message: error.1.clone(), kind: crate::harness::FailureKind::Startup,
                            code: None, source: Some("subscription_wake".into()),
                        })?;
                        st.remember_crash(id,&a)?;
                        st.set_state(id,"crashed")?;
                        st.db.execute("UPDATE agents SET problem=?2 WHERE id=?1",params![id,error.1])?;
                        st.release_all(id,"subscription wake startup failed")?;
                        st.event(a.project,Some(id),None,"agent.failed","acom",json!({"reason":error.1,"phase":"subscription-wake","harness":a.harness,"model":a.model,"effort":a.effort}))?;
                        st.log_for(id,"acom",&format!("subscription wake for agent {id} failed: {}",error.1))
                    })?;
                    return Err(error);
                }
                return Ok(());
            }
            return self.message_wake(st, id, "idle");
        }
        st.db.execute(
            "UPDATE agents SET wake_queued_at=?2 WHERE id=?1 AND wake_queued_at IS NULL",
            params![id, now()],
        )?;
        self.drain_wakes(st)?;
        Ok(())
    }

    pub(super) fn wake(self: &Arc<Self>, st: &mut St, id: i64, rest: &str) -> R<()> {
        let mut prompt = guidance::compose(st, id, Occasion::Wake, String::new())?;
        let never_started: bool = st.db.query_row(
            "SELECT turns=0 AND session_started=0 FROM agents WHERE id=?1",
            [id],
            |r| r.get(0),
        )?;
        if never_started {
            prompt = format!("{}\n{prompt}", self.briefing(st, id)?);
        }
        let turn = st.atomic(|st| {
            st.db.execute(
                "UPDATE agents SET rest=?2,wake_queued_at=NULL,wake_why=NULL WHERE id=?1",
                params![id, rest],
            )?;
            run::prepare_turn(self, st, id, &prompt, None)
        })?;
        run::activate_turn(self, st, id, turn);
        Ok(())
    }

    fn message_wake(self: &Arc<Self>, st: &mut St, id: i64, rest: &str) -> R<()> {
        let Err(error) = self.wake(st, id, rest) else {
            return Ok(());
        };
        // The sender keeps its saved message and receives a truthful wake error.
        // Record the failed start for both direct and queued wakes; otherwise a
        // direct idle wake has no later executor after its sender returns.
        st.atomic(|st| {
            Self::failed_start(st, id, &error.1)?;
            st.db.execute(
                "UPDATE agents SET wake_queued_at=NULL,wake_why=NULL WHERE id=?1",
                [id],
            )?;
            Ok(())
        })?;
        self.issue(crate::issues::START, Some(id))
            .record(json!({"phase":"message","status":error.0}));
        Err(error)
    }

    /// Wake agents in the wake line, oldest first, while there's room. Returns whether any woke.
    pub(super) fn drain_wakes(self: &Arc<Self>, st: &mut St) -> R<bool> {
        if st.shutting_down || st.starts_held {
            return Ok(false);
        }
        let queued = rows(
            &st.db,
            "SELECT id, wake_why FROM agents WHERE wake_queued_at IS NOT NULL ORDER BY wake_queued_at, id",
            [],
        )?;
        let mut woke = false;
        for r in queued {
            let id = r["id"].as_i64().unwrap();
            if st.procs.contains_key(&id) || st.stopping_agents.contains(&id) {
                continue;
            }
            let a = st.agent(id)?;
            if a.state == "idle" && st.has_pending_messages(id)? {
                // Messages saved during a startup hold can queue idle agents too.
                // Idle agents already occupy an active slot and use the normal wake checks.
                self.maybe_wake(st, id)?;
                woke |= st.procs.contains_key(&id);
                continue;
            }
            if a.state != "done"
                || Self::has_handoff(st, id)?
                || Self::has_start(st, id)?
                || !st.has_pending_messages(id)?
            {
                // Reopened, paused, or nothing left to hear about: it leaves the line.
                st.db.execute(
                    "UPDATE agents SET wake_queued_at=NULL, wake_why=NULL WHERE id=?1",
                    [id],
                )?;
                continue;
            }
            match st.model_no_room(a.project, &a.harness, &a.model)? {
                Some(why) => {
                    if r["wake_why"].is_null() {
                        st.db.execute(
                            "UPDATE agents SET wake_why=?2 WHERE id=?1",
                            params![id, why],
                        )?;
                        st.log_for(
                            id,
                            "acom",
                            &format!("agent {id} is waiting to be woken: {why}"),
                        )?;
                    }
                }
                None => {
                    if !r["wake_why"].is_null() {
                        st.log_for(
                            id,
                            "acom",
                            &format!("woke agent {id} (it was waiting for room under the limits)"),
                        )?;
                    }
                    self.message_wake(st, id, &a.state)?;
                    woke = true;
                }
            }
        }
        Ok(woke)
    }

    /// Called when an agent's process exits. `error` explains a failed exit, if known.
    pub fn turn_ended(self: &Arc<Self>, id: i64, pid: u32, ok: bool, error: Option<&str>) -> R<()> {
        let mut st = self.lock();
        while !st.shutting_down
            && st.stopping_agents.contains(&id)
            && st.procs.get(&id).is_some_and(|p| p.pid == pid)
        {
            st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        if st.procs.get(&id).is_some_and(|p| p.pid != pid) {
            return Ok(()); // not this process's entry; never happens since turns don't overlap
        }
        let mut a = st.agent(id)?;
        if st.shutting_down && a.state == "working" {
            // A shutdown save may have failed. Once persistence recovers, the
            // exit must still become a restart pause, not idle or a crash.
            st.atomic(|st| {
                Self::cancel_followups(st, id, "the server stopped during the turn")?;
                st.db.execute("UPDATE agents SET state='paused',paused_by=NULL,pause_reason='restart',pause_from='working',paused_at=?2,pid=NULL WHERE id=?1",params![id,now()])?;
                tokens::finish(st, id)?;
                st.log_for(id,"acom",&format!("paused agent {id}: the server stopped during its turn"))?;
                Ok(())
            })?;
            st.procs.remove(&id);
            st.reaped.remove(&id);
            self.cv.notify_all();
            return Ok(());
        }
        if a.state == "working"
            && st.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_quota_blocks WHERE agent_id=?1)",
                [id],
                |r| r.get::<_, bool>(0),
            )?
        {
            self.pause_locked(&mut st, id, "limit", "acom")?;
            a = st.agent(id)?;
        }
        let failure = st.procs.get(&id).and_then(|p| p.failure_detail().cloned());
        let stopping = st.procs.get(&id).is_some_and(|p| p.stopping);
        let failed = (!ok || failure.is_some()) && !stopping && a.state == "working";
        if a.state != "working" {
            // Paused or closed by someone: they already set the state.
            st.atomic(|st| {
                tokens::finish(st, id)?;
                st.db.execute(
                    "UPDATE agents SET pid=NULL WHERE id=?1 AND pid=?2",
                    params![id, pid],
                )?;
                Ok(())
            })?;
            st.procs.remove(&id);
            st.reaped.remove(&id);
            if let Err(e) = self.maybe_wake(&mut st, id) {
                let _ = st.log_for(id, "acom", &format!("couldn't start agent {id}: {}", e.1));
            }
            self.cv.notify_all();
            return Ok(());
        }
        let s = st.settings_for(Some(a.project));
        let next = if failed {
            "crashed"
        } else if Self::has_handoff(&st, id)? {
            "done"
        } else if a.done_req {
            if s.done_closes { "closed" } else { "done" }
        } else if st.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_continuations WHERE agent_id=?1)",
            [id],
            |r| r.get::<_, bool>(0),
        )? {
            "idle"
        } else {
            a.rest.as_str()
        };
        st.atomic(|st| {
            tokens::finish(st, id)?;
            if failed {
                // Retain the actual running model/effort until all exit writes
                // commit. A transient database failure can safely be retried.
                st.remember_crash(id, &a)?;
                Self::cancel_followups(st, id, "the current turn failed")?;
            }
            st.db.execute(
                "UPDATE agents SET pid=NULL WHERE id=?1 AND pid=?2",
                params![id, pid],
            )?;
            st.db.execute(
                "UPDATE agents SET done_req=0, rest='idle' WHERE id=?1",
                [id],
            )?;
            let next=if matches!(next,"closed"|"done") && !Self::has_handoff(st,id)? && Self::finish_reopen(st,&a)? {"done"}else{next};
            st.set_state(id, next)?;
            if next != "idle" {
                st.release_all(id, &format!("you became {next}"))?;
            }
            if next == "crashed" {
                let failure = failure.clone().unwrap_or_else(|| crate::harness::Failure {
                    message: error.unwrap_or("its process exited with an error").into(),
                    kind: crate::harness::FailureKind::ProcessExit,
                    code: None,
                    source: Some("process_exit".into()),
                });
                let why = &failure.message;
                st.save_failure(id, &failure)?;
                st.db
                    .execute("UPDATE agents SET problem=?2 WHERE id=?1", params![id, why])?;
                st.log_for(id, "acom", &format!("agent {id} crashed: {why}"))?;
                st.event(
                    a.project,
                    Some(id),
                    None,
                    "agent.failed",
                    "acom",
                    json!({"reason":why,"failure":failure,"harness":a.harness,"model":st.procs.get(&id).map_or(a.model.as_str(),|p|p.model.as_str()),"effort":st.procs.get(&id).map_or(a.effort.as_str(),|p|p.effort.as_str())}),
                )?;
            } else {
                st.db
                    .execute("DELETE FROM agent_retries WHERE agent_id=?1", [id])?;
                st.db.execute("DELETE FROM worker_crashes WHERE agent=?1", [id])?;
                if a.done_req {
                    st.log_for(id, &who(id), &format!("finished: {next}"))?;
                }
            }
            Ok(())
        })?;
        let incident = self
            .issue(crate::issues::TURN, Some(id))
            .session(a.session.as_deref())
            .turn(a.turns);
        if failed {
            let cause = failure
                .as_ref()
                .map_or(crate::harness::FailureKind::ProcessExit, |failure| {
                    failure.kind
                });
            incident.record(json!({"provider":a.harness,"cause":cause}));
        } else {
            incident.resolved();
            self.issue(crate::issues::START, Some(id)).resolved();
        }
        st.procs.remove(&id);
        st.reaped.remove(&id);
        if let Err(e) = self.maybe_wake(&mut st, id) {
            let _ = st.log_for(id, "acom", &format!("couldn't start agent {id}: {}", e.1));
        }
        self.cv.notify_all();
        Ok(())
    }
}
