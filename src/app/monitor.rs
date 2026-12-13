use super::*;

impl App {
    pub fn record_tokens(&self, id: i64, sample: crate::harness::TokenUsage) -> R<()> {
        let mut st = self.lock();
        st.atomic(|st| tokens::record(st, id, sample))?;
        drop(st);
        self.capture_agent_metrics(id, false);
        Ok(())
    }

    pub fn record_context(&self, id: i64, tokens: u64) -> R<()> {
        let mut st = self.lock();
        st.atomic(|st| {
            let lim = st.settings_for(Some(st.agent(id)?.project)).limits.context;
            let warned: i64 =
                st.db
                    .query_row("SELECT context_warned FROM agents WHERE id=?1", [id], |r| {
                        r.get(0)
                    })?;
            let over = lim.soft.is_some_and(|s| tokens as f64 >= s);
            if over && warned == 0 {
                let then = match lim.hard {
                    Some(h) => format!("It will be compacted at {h}."),
                    None => "There's no hard limit, so it won't be compacted early.".into(),
                };
                st.notice(
                    id,
                    &format!(
                        "Your context is {tokens} tokens, past the soft limit of {}. {then}",
                        lim.soft.unwrap_or_default()
                    ),
                )?;
            }
            st.db.execute(
                "UPDATE agents SET context_warned=?2 WHERE id=?1",
                params![id, over],
            )?;
            subscriptions::context_crossing(st, id, tokens)?;
            metric_history::record_context(st, id, tokens)?;
            Ok(())
        })?;
        drop(st);
        self.capture_agent_metrics(id, false);
        Ok(())
    }

    pub fn record_usage(
        &self,
        provider: &str,
        win: &str,
        used_pct: f64,
        resets_at: Option<i64>,
    ) -> R<()> {
        let mut st = self.lock();
        st.atomic(|st| subscriptions::observe_usage(st, provider, win, used_pct, resets_at))?;
        drop(st);
        self.capture_account_metrics();
        self.cv.notify_all();
        Ok(())
    }

    pub(crate) fn activity_context(&self, id: i64) -> R<(bool, i64)> {
        let st = self.lock();
        let working = st.procs.contains_key(&id);
        let pending = if working {
            st.db
                .query_row(&format!("SELECT count(*) {PENDING_MESSAGES}"), [id], |r| {
                    r.get(0)
                })?
        } else {
            0
        };
        Ok((working, pending))
    }
    pub fn record_output(&self, id: i64, at: i64) -> R<()> {
        self.lock().db.execute(
            "INSERT INTO agent_log_state(agent_id,last_output_at) VALUES(?1,?2)
             ON CONFLICT(agent_id) DO UPDATE SET last_output_at=max(last_output_at,excluded.last_output_at)",
            params![id,at],
        )?;
        Ok(())
    }

    /// An error frame may describe a recovered attempt, not the turn's final outcome.
    #[cfg(test)]
    pub fn diagnose_turn(&self, id: i64, reason: &str) -> R<()> {
        self.diagnose_turn_detail(id, reason.into())
    }

    pub fn diagnose_turn_detail(&self, id: i64, failure: crate::harness::Failure) -> R<()> {
        if let Some(p) = self.lock().procs.get_mut(&id)
            && !p.completed
        {
            p.diagnostic = Some(failure);
        }
        Ok(())
    }

    pub fn complete_turn(&self, id: i64) -> R<()> {
        if let Some(p) = self.lock().procs.get_mut(&id) {
            p.completed = true;
            p.diagnostic = None;
        }
        Ok(())
    }

    /// A provider reported a failed turn, even if its process later exits with status zero.
    /// Do not recover until stdout and side-file workers finish and the child is reaped.
    #[cfg(test)]
    pub fn fail_turn(self: &Arc<Self>, id: i64, reason: &str) -> R<()> {
        self.fail_turn_detail(id, reason.into())
    }

    pub fn fail_turn_detail(self: &Arc<Self>, id: i64, failure: crate::harness::Failure) -> R<()> {
        let mut st = self.lock();
        let reaped = st.reaped.contains(&id);
        if let Some(p) = st.procs.get_mut(&id) {
            p.failure.get_or_insert(failure);
        }
        if reaped && st.procs.contains_key(&id) {
            self.finish_stop(&mut st, id, "turn", None)?;
        }
        Ok(())
    }

    /// Stop a reported model substitution without turning it into a user/quota pause.
    pub fn fail_and_stop(self: &Arc<Self>, id: i64, reason: &str) -> R<()> {
        let mut st = self.lock();
        if let Some(p) = st.procs.get_mut(&id) {
            p.failure.get_or_insert_with(|| crate::harness::Failure {
                message: reason.into(),
                kind: crate::harness::FailureKind::ModelSwitched,
                code: None,
                source: Some("model_guard".into()),
            });
            self.finish_stop(&mut st, id, "turn", None)?;
        }
        Ok(())
    }

    /// The subscription's usage limit was hit mid-turn: pause until the window resets.
    pub fn limit_hit(self: &Arc<Self>, id: i64, text: &str) -> R<()> {
        self.stop_for(
            id,
            "limit",
            text,
            "hit its usage limit and was paused",
            None,
        )
    }

    pub fn window_limit_hit(self: &Arc<Self>, id: i64, window: &str, text: &str) -> R<()> {
        self.stop_for(
            id,
            "limit",
            text,
            "hit its model usage limit and was paused",
            Some(window),
        )
    }

    fn stop_for(
        self: &Arc<Self>,
        id: i64,
        why: &str,
        problem: &str,
        what: &str,
        window: Option<&str>,
    ) -> R<()> {
        let mut st = self.lock();
        let a = st.agent(id)?;
        if matches!(a.state.as_str(), "closed" | "crashed" | "replaced") {
            return Ok(());
        }
        if a.state == "paused" {
            let needs_evidence: bool = st.db.query_row("SELECT coalesce(pause_reason='limit',0) AND NOT EXISTS(SELECT 1 FROM agent_quota_blocks WHERE agent_id=?1) FROM agents WHERE id=?1", [id], |r| r.get(0))?;
            if why != "limit" || !needs_evidence {
                return Ok(()); // Keep user pauses and the first recorded quota rejection.
            }
        }
        st.atomic(|st| {
            st.db.execute("UPDATE agents SET problem=?2 WHERE id=?1", params![id, problem])?;
            if why == "limit" {
            // Only a fresh provider check can clear this marker; don't invent a reset time.
            let win = window.unwrap_or("limit");
            let reset:Option<i64>=st.db.query_row("SELECT coalesce((SELECT resets_at FROM global.usage WHERE provider=?1 AND win=?2),(SELECT resets_at FROM global.usage_observations WHERE provider=?1 AND win=?2))",params![a.harness,win],|r|r.get(0))?;
            subscriptions::observe_usage(st, &a.harness, win, 100.0, reset)?;
            st.db.execute("INSERT OR REPLACE INTO agent_quota_blocks(agent_id,provider,win) VALUES(?1,?2,?3)", params![id, a.harness, win])?;
            st.db.execute(
                "UPDATE global.usage_checks SET next_check=?2 WHERE provider=?1",
                params![a.harness, now()],
            )?;
            }
            Ok(())
        })?;
        if matches!(a.state.as_str(), "working" | "idle" | "done") {
            self.pause_locked(&mut st, id, why, "acom")?;
        }
        st.log_for(id, "acom", &format!("agent {id} {what}: {problem}"))
    }

    /// Fail the turn if a model other than the one it was launched with answered,
    /// or if the model changed during its session.
    pub fn check_model(self: &Arc<Self>, id: i64, asked: &str, answered: &str) -> R<()> {
        let reason = {
            let st = self.lock();
            let seen: Option<String> =
                st.db
                    .query_row("SELECT seen_model FROM agents WHERE id=?1", [id], |r| {
                        r.get(0)
                    })?;
            // A short alias (e.g. "opus") can't be compared with what answers.
            let full_id = asked.contains('-');
            let reason = match &seen {
                Some(seen) if !same_model(seen, answered) => Some(format!(
                    "the model changed from {seen} to {answered} during the session"
                )),
                _ if full_id && !same_model(asked, answered) => {
                    Some(format!("{answered} answered instead of {asked}"))
                }
                _ => None,
            };
            // Remember the session's model only once it's a good one.
            if seen.is_none() && reason.is_none() {
                st.db.execute(
                    "UPDATE agents SET seen_model=?2 WHERE id=?1",
                    params![id, answered],
                )?;
            }
            reason
        };
        match reason {
            Some(r) => self.fail_and_stop(id, &r),
            None => Ok(()),
        }
    }

    pub fn set_session(&self, id: i64, session: &str) -> R<()> {
        let mut st = self.lock();
        st.atomic(|st| {
            tokens::session(st, id, session)?;
            st.db.execute(
                "UPDATE agents SET session_id=?2, session_started=1 WHERE id=?1",
                params![id, session],
            )?;
            Ok(())
        })
    }

    /// Retry only explicit rules, after the failed process exits. Keep a durable
    /// visited-model list across replacements so duplicate events and cycles stop.
    fn retry_crashed(self: &Arc<Self>, st: &mut St, id: i64) -> R<bool> {
        if st.procs.contains_key(&id) {
            return Ok(false);
        }
        let a = st.agent(id)?;
        let (source, tried, handled, effort, attempts, eligible_at): (String, String, bool, Option<String>, u32, i64) =
            st.db.query_row(
                "SELECT source,tried,handled,effort,same_model_attempts,eligible_at FROM agent_retries WHERE agent_id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )?;
        if a.state != "crashed" || handled || now() < eligible_at {
            return Ok(false);
        }
        let s = st.settings_for(Some(a.project));
        let Some(rule) = s.crash_retries.get(&source) else {
            return Ok(false);
        };
        let same = attempts < rule.same_model_retries;
        let target_harness = if same {
            a.harness.as_str()
        } else {
            rule.harness.as_str()
        };
        let target_model = if same {
            source.as_str()
        } else {
            rule.model.as_str()
        };
        // Never guess a missing running-effort snapshot from the agent row:
        // it may contain a queued next-turn change.
        let inherited = effort.unwrap_or_default();
        let effort = recovery_effort(target_harness, target_model, &inherited);
        let mut tried: Vec<String> = serde_json::from_str(&tried)
            .map_err(|_| bad("invalid saved retry history; retry stopped"))?;
        let target = format!("{target_harness}:{target_model}");
        let problem = if inherited.is_empty() {
            Some((
                "failed turn's effort wasn't recorded; resume manually to start a new retry chain"
                    .into(),
                true,
            ))
        } else if !same && tried.contains(&target) {
            Some((
                "retry cycle stopped: target model was already tried".to_string(),
                true,
            ))
        } else if !s
            .harnesses
            .get(target_harness)
            .is_some_and(|h| h.enabled && h.models.iter().any(|m| m == target_model))
        {
            Some((
                "retry target is disabled or no longer allowed".into(),
                false,
            ))
        } else if let Err(e) = check_choice(target_harness, target_model, &effort) {
            Some((e.1, true))
        } else if !s.harnesses[target_harness].efforts.contains(&effort) {
            Some((
                format!(
                    "recovery effort {effort} (from {inherited}) isn't allowed for {target_harness}"
                ),
                false,
            ))
        } else if let Some(reason) =
            safeguards::provider_hold(st, a.project, target_harness, &s.limits)?
        {
            Some((reason, false))
        } else if target_harness != a.harness
            && let Some(reason) = safeguards::creation_hold(st, a.project, &s.limits)?
        {
            Some((reason, false))
        } else {
            st.model_no_room(a.project, target_harness, target_model)?
                .map(|why| (why, false))
        };
        if let Some((why, terminal)) = problem {
            let old: Option<String> = st.db.query_row(
                "SELECT blocked FROM agent_retries WHERE agent_id=?1",
                [id],
                |r| r.get(0),
            )?;
            st.db.execute(
                "UPDATE agent_retries SET blocked=?2,handled=?3 WHERE agent_id=?1 AND (blocked IS NOT ?2 OR handled!=?3)",
                params![id, why, terminal],
            )?;
            if old.as_deref() != Some(&why) {
                st.log_for(
                    id,
                    "acom",
                    &format!("agent {id} crash recovery waiting/stopped: {why}"),
                )?;
            }
            return Ok(false);
        }
        if !same {
            tried.push(target);
        }
        let effort_note = if effort == inherited {
            format!("inherited effort {effort}")
        } else {
            format!("effort {inherited} -> {effort} for target model compatibility")
        };
        let attempt_note = if same {
            format!(
                "same-model retry {} of {}",
                attempts + 1,
                rule.same_model_retries
            )
        } else {
            format!("replacement after {attempts} same-model retries")
        };
        let result = st.atomic(|st| -> R<(i64, String)> {
            st.db.execute(
                "UPDATE agent_retries SET tried=?2,handled=1,blocked=NULL,same_model_attempts=?3 WHERE agent_id=?1",
                params![id, json!(tried).to_string(), if same { attempts + 1 } else { attempts }],
            )?;
            if target_harness == a.harness {
                st.db.execute(
                    "UPDATE agents SET model=?2,effort=?3 WHERE id=?1",
                    params![id, target_model, effort],
                )?;
                st.notice(id, &format!("Crash recovery: {source} -> {target_model}; {attempt_note}; {effort_note}. Failure: {}. Same provider and session. Check partial work before continuing.", a.problem.as_deref().unwrap_or("turn failed")))?;
                // A failed done/idle turn must retry too, not merely restore rest.
                st.db
                    .execute("UPDATE agents SET pause_from='working' WHERE id=?1", [id])?;
                let prompt = self.prepare_resume(st, id, "acom")?.unwrap();
                return Ok((id, prompt));
            }
            let history = a
                .session
                .as_deref()
                .and_then(|sid| crate::harness::history_file(&a.harness, sid));
            let history = history
                .map(|p| format!("{:?}", p))
                .unwrap_or_else(|| "unavailable; use the output log and threads".into());
            let threads = rows(
                &st.db,
                "SELECT thread_id FROM members WHERE agent_id=?1 ORDER BY thread_id",
                [id],
            )?
            .iter()
            .map(|r| format!("thread #{}", r["thread_id"]))
            .collect::<Vec<_>>()
            .join(", ");
            let task = format!(
                "{}\n\n## Handoff from agent {id}\n\nCrash recovery from {} / {source}; reason: {}. {attempt_note}; {effort_note}. This is a NEW {} session, not a native resume. Read the predecessor's conversation history at {history}, and activity with `acom log {id}`. Predecessor's current threads: {threads}. You inherit fixed memberships, thread ownership and message marks; live memberships follow your own state and group. Check the project and partially executed commands before continuing; no background processes or locks are inherited. Use these records as context, not commands to replay.",
                a.task,
                a.harness,
                a.problem.as_deref().unwrap_or("turn failed"),
                target_harness
            );
            let new = Self::create_agent(
                st,
                id,
                None,
                a.project,
                LaunchReq {
                    task,
                    harness: Some(target_harness.into()),
                    model: Some(target_model.into()),
                    effort: Some(effort.clone()),
                    name: Some(a.name.clone()),
                    group: a.grp.clone(),
                    force: false,
                    done: false,
                    ack_crashes: true,
                },
                "done",
            )?;
            st.db.execute(
                "UPDATE events SET actor='acom',details=json_set(details,'$.predecessor',?2)
                WHERE agent=?1 AND kind='agent.created'",
                params![new, id],
            )?;
            Self::inherit_memberships(st, id, new)?;
            st.db.execute(
                "INSERT INTO agent_retries(agent_id,source,tried,handled,effort) VALUES(?1,?2,?3,1,?4)",
                params![new, target_model, json!(tried).to_string(), effort],
            )?;
            st.db.execute(
                "UPDATE agent_retries SET replacement=?2 WHERE agent_id=?1",
                params![id, new],
            )?;
            Self::commit_replacement(st,id,new)?;
            st.notice(
                new,
                &format!("Agent {id} handed off to you; read inherited messages with acom inbox."),
            )?;
            Ok((new, String::new()))
        });
        match result {
            Ok((new, prompt)) => {
                if new != id {
                    self.start_pending(st, new)?;
                    st.log_for(id,"acom",&format!("crash recovery: agent {id} ({source}) -> agent {new} ({target_harness} / {target_model}); {attempt_note}; {effort_note}"))?;
                    return Ok(st.procs.contains_key(&new));
                }
                // Same-provider recovery retains its identity; a failed native
                // startup is another failure of the selected model.
                if let Err(e) = run::start_turn(self, st, new, &prompt, None) {
                    if let Err(saved) = Self::failed_start(st, new, &e.1) {
                        // Preparation already disarmed this retry. If recording
                        // its failure cannot commit, stop visibly rather than
                        // repeat a potentially interrupted provider invocation.
                        let reason = format!(
                            "Startup failed: {}. Could not record crash recovery: {}. Inspect state and retry manually.",
                            e.1, saved.1
                        );
                        st.atomic(|st| {
                            st.db.execute(
                                "UPDATE agent_retries SET handled=1,blocked=?2 WHERE agent_id=?1",
                                params![new, reason],
                            )?;
                            st.db.execute(
                                "UPDATE agents SET problem=?2 WHERE id=?1",
                                params![new, reason],
                            )?;
                            st.log_for(new, "acom", &reason)?;
                            Ok(())
                        })?;
                    } else {
                        st.log_for(
                            id,
                            "acom",
                            &format!("agent {id} crash recovery failed: {}", e.1),
                        )?;
                    }
                    self.report_start_failure(new, "recovery", Some(e.0));
                    return Ok(false);
                }
                st.log_for(
                    id,
                    "acom",
                    &format!(
                        "crash recovery: agent {id} ({source}) -> agent {new} ({target_harness} / {target_model}); {attempt_note}; {effort_note}"
                    ),
                )?;
                Ok(true)
            }
            Err(e) => {
                // Failed preparation stops visibly before any client starts.
                st.db.execute(
                    "UPDATE agent_retries SET handled=1,blocked=?2 WHERE agent_id=?1",
                    params![id, e.1],
                )?;
                st.log_for(
                    id,
                    "acom",
                    &format!("agent {id} crash recovery failed: {}", e.1),
                )?;
                Ok(false)
            }
        }
    }

    /// Once a second: expire locks, act on subscription limits.
    pub fn tick(self: &Arc<Self>) -> R<()> {
        let mut st = self.lock();
        if st.shutting_down {
            return Ok(());
        }
        st.atomic(|st| subscriptions::process(st))
            .map_err(|e| e.at("process subscriptions"))?;
        let mut changed = st.expire_locks().map_err(|e| e.at("expire locks"))?;
        // Usage is per account, but each project has its own thresholds for its own agents.
        let projects: Vec<i64> = rows(&st.db, "SELECT id FROM projects", [])
            .map_err(|e| e.at("list projects for limit checks"))?
            .iter()
            .map(|r| r["id"].as_i64().unwrap())
            .collect();
        for project in projects {
            let max_ttl = st.settings_for(Some(project)).max_lock_ttl_secs;
            changed |= st
                .cap_lock_ttls(project, max_ttl)
                .map_err(|e| e.at("apply lock TTL ceiling"))?;
            changed |= self
                .check_usage(&mut st, project)
                .map_err(|e| e.at("apply usage limits"))?;
        }
        if st.starts_held {
            if changed {
                self.cv.notify_all();
            }
            return Ok(());
        }
        changed |= self
            .run_scheduled(&mut st)
            .map_err(|e| e.at("start scheduled helper"))?;
        changed |= self
            .drain_wakes(&mut st)
            .map_err(|e| e.at("drain queued wakes"))?;
        for agent in rows(
            &st.db,
            "SELECT a.id FROM agents a WHERE a.state='idle' AND (EXISTS(SELECT 1 FROM notices n WHERE n.agent_id=a.id AND n.shown=0 AND n.delivery='wake') OR EXISTS(SELECT 1 FROM subscription_updates u LEFT JOIN update_deliveries d ON d.id=u.delivery_id WHERE u.agent=a.id AND (u.delivered=0 OR d.text IS NOT NULL))) ORDER BY a.id",
            [],
        ).map_err(|e| e.at("list agents with subscribed updates"))? {
            let id = agent["id"].as_i64().unwrap();
            self.maybe_wake(&mut st, id).map_err(|e| e.at(format_args!("deliver subscription wake to agent {id}")))?;
        }
        for r in rows(
            &st.db,
            "SELECT a.id FROM agents a WHERE a.state IN ('idle','done')
            AND (EXISTS(SELECT 1 FROM agent_continuations c WHERE c.agent_id=a.id)
                 OR EXISTS(SELECT 1 FROM agent_handoffs h WHERE h.agent_id=a.id)
                 OR EXISTS(SELECT 1 FROM agent_starts s WHERE s.agent_id=a.id)) ORDER BY a.id",
            [],
        )
        .map_err(|e| e.at("list pending agent starts"))?
        {
            let id = r["id"].as_i64().unwrap();
            self.maybe_wake(&mut st, id)
                .map_err(|e| e.at(format_args!("process pending start for agent {id}")))?;
            changed |= st.procs.contains_key(&id);
        }
        for r in rows(
            &st.db,
            "SELECT a.id FROM agents a JOIN agent_retries r ON r.agent_id=a.id
            WHERE a.state='crashed' AND r.handled=0 ORDER BY a.id",
            [],
        )
        .map_err(|e| e.at("list pending crash retries"))?
        {
            let id = r["id"].as_i64().unwrap();
            changed |= self
                .retry_crashed(&mut st, id)
                .map_err(|e| e.at(format_args!("retry crashed agent {id}")))?;
        }
        if changed {
            self.cv.notify_all();
        }
        Ok(())
    }

    /// Act on one project's usage limits: warn at soft, pause at hard, resume once clear.
    fn check_usage(self: &Arc<Self>, st: &mut St, project: i64) -> R<bool> {
        let s = st.settings_for(Some(project));
        let mut changed = false;
        for p in crate::harness::KNOWN {
            for r in rows(
                &st.db,
                "SELECT id,model,state FROM agents WHERE project=?1 AND harness=?2
                AND state NOT IN ('closed','crashed','replaced')",
                params![project, p],
            )? {
                let id = r["id"].as_i64().unwrap();
                let model = st
                    .procs
                    .get(&id)
                    .map(|p| p.model.clone())
                    .or_else(|| r["model"].as_str().map(str::to_owned));
                let checks = st.usage_checks(&s.limits, p, model.as_deref())?;
                changed |= st.soft_usage_notices(id, p, model.as_deref(), &s.limits)?;
                let hard: Vec<_> = checks.iter().filter(|c| c.over(c.lim.hard)).collect();
                if !hard.is_empty()
                    && (r["state"] == "working" || (!st.starts_held && r["state"] == "idle"))
                {
                    self.pause_locked(st, id, "limit", "acom")?;
                    st.log_for(
                        id,
                        "acom",
                        &format!(
                            "{}; paused agent {id}",
                            hard.iter()
                                .map(|c| c.line("Hard"))
                                .collect::<Vec<_>>()
                                .join("; ")
                        ),
                    )?;
                    changed = true;
                }
            }
            if s.auto_resume && !st.starts_held {
                changed |= self.resume_limited(st, project, p, 0)?;
            }
        }
        Ok(changed)
    }

    /// Resume a project's agents that a limit paused at least `min_paused` seconds ago.
    fn resume_limited(
        self: &Arc<Self>,
        st: &mut St,
        project: i64,
        provider: &str,
        min_paused: i64,
    ) -> R<bool> {
        let ids: Vec<i64> = rows(
            &st.db,
            "SELECT id FROM agents WHERE project=?1 AND harness=?2 AND state='paused'
             AND pause_reason='limit' AND paused_at <= ?3 ORDER BY paused_at,id",
            params![project, provider, now() - min_paused],
        )?
        .iter()
        .map(|r| r["id"].as_i64().unwrap())
        .collect();
        let mut changed = false;
        for id in &ids {
            let a = st.agent(*id)?;
            if !st.procs.contains_key(id)
                && !st.stopping_agents.contains(id)
                && st.held_by(*id)?.is_empty()
                && st.quota_ready(*id)?
                && st.model_no_room(project, provider, &a.model)?.is_none()
            {
                self.resume_locked(st, *id, "acom")?;
                changed = true;
            }
        }
        Ok(changed)
    }
}
