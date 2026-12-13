use super::*;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS scheduled_launches(
 id INTEGER PRIMARY KEY, launcher INTEGER NOT NULL, created INTEGER NOT NULL, due INTEGER NOT NULL,
 provider TEXT NOT NULL, model TEXT NOT NULL, effort TEXT NOT NULL, name TEXT,
 window TEXT, reset INTEGER, request TEXT, state TEXT NOT NULL, reason TEXT, assigned INTEGER,
 checked INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS schedule_due ON scheduled_launches(state,due);";

impl App {
    pub fn schedule(
        self: &Arc<Self>,
        by: i64,
        project: Option<i64>,
        mut req: LaunchReq,
        options: LaunchOptions,
        due: Option<i64>,
        window: Option<String>,
    ) -> R<Value> {
        options.authorize(by, None)?;
        if req.done || req.force || req.ack_crashes || due.is_some() == window.is_some() {
            return Err(bad(
                "use exactly one of --not-before or --at-reset on an ordinary launch without force, handoff or crash acknowledgement",
            ));
        }
        let mut st = self.lock();
        st.atomic(|st| {
            let created = now();
            if due.is_some_and(|at| at <= created || at > 253402300799) {
                return Err(bad(
                    "not-before requires a future Unix timestamp in seconds",
                ));
            }
            // Validate the complete resolved launch without allocating a permanent identity.
            st.db.execute_batch("SAVEPOINT schedule_check")?;
            let (id, warnings) =
                self.prepare_launch(st, by, None, project, req.clone(), LaunchMode::Preview)?;
            options.clone().install(st, id, by, None)?;
            let a = st.agent(id)?;
            st.db
                .execute_batch("ROLLBACK TO schedule_check; RELEASE schedule_check")?;
            req.harness = Some(a.harness.clone());
            req.model = Some(a.model.clone());
            req.effort = Some(a.effort.clone());
            let (win, reset) = if let Some(window) = window {
                let watch = subscriptions::normalize_usage(
                    st,
                    &UsageWatch {
                        provider: a.harness.clone(),
                        window,
                        condition: "reset-due".into(),
                        percent: None,
                    },
                )?;
                let reset: Option<i64> = st
                    .db
                    .query_row(
                        "SELECT resets_at FROM global.usage WHERE provider=?1 AND win=?2",
                        params![a.harness, watch.window],
                        |r| r.get(0),
                    )
                    .optional()?
                    .flatten();
                (
                    Some(watch.window),
                    Some(reset.ok_or_else(|| bad("no observed reset time for this provider window"))?),
                )
            } else {
                (None, None)
            };
            let due = due.or(reset).unwrap();
            st.db.execute("INSERT INTO scheduled_launches(launcher,created,due,provider,model,effort,name,window,reset,request,state) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'queued')",
                        params![by,created,due,a.harness,a.model,a.effort,req.name,win,reset,json!((&req,options)).to_string()])?;
            let id = st.db.last_insert_rowid();
            st.event(
                a.project,
                None,
                None,
                "launch.queued",
                &actor(by, None),
                json!({"schedule":id,"due":due,"provider":a.harness,"window":win}),
            )?;
            Ok(json!({"schedule":id,"state":"queued","due":due,"window":win,"warnings":warnings}))
        })
    }

    pub fn launches(&self, by: i64, q: PageQuery) -> R<Value> {
        let st = self.lock();
        if by < 0 {
            return Err(bad("invalid launcher"));
        }
        if by > 0 {
            st.agent(by)?;
        }
        self.select_page(&st,&q,&["scheduled_launches"],&format!("launches:{by}"),
            "SELECT id,launcher,created,due,provider,model,effort,name,window,state,reason,assigned FROM scheduled_launches WHERE ?1=0 OR launcher=?1",&[by.into()],true)?.finish(&q)
    }

    pub fn cancel_launch(&self, id: i64, by: i64) -> R<Value> {
        let mut st = self.lock();
        st.atomic(|st| {
            if by > 0 && st.agent(by)?.state != "working" {
                return Err(conflict(
                    "only a working launcher can cancel its own schedule",
                ));
            }
            if st.db.execute("UPDATE scheduled_launches SET state='canceled',request=NULL,reason=NULL WHERE id=?1 AND state='queued' AND (?2=0 OR launcher=?2)",params![id,by])?!=1{
                        return Err(conflict("no matching queued launch"));
                    }
            st.event(
                1,
                None,
                None,
                "launch.canceled",
                &actor(by, None),
                json!({"schedule":id}),
            )?;
            Ok(json!({"schedule":id,"state":"canceled"}))
        })
    }

    pub(super) fn run_scheduled(self: &Arc<Self>, st: &mut St) -> R<bool> {
        let at = now();
        // One eligible start per tick. A blocked entry must not starve later ones.
        let Some(row)=rows(&st.db,"SELECT id,launcher,provider,window,reset,created,reason FROM scheduled_launches WHERE state='queued' AND due<=?1 AND checked<=?1-10 ORDER BY checked,due,id LIMIT 1",[at])?.pop() else{return Ok(false)};
        let id = row["id"].as_i64().unwrap();
        let by = row["launcher"].as_i64().unwrap();
        let wait = |st: &St, reason: &str| -> R<bool> {
            st.db.execute(
                "UPDATE scheduled_launches SET checked=?2,reason=?3 WHERE id=?1",
                params![id, at, reason],
            )?;
            Ok(row["reason"] != reason)
        };
        if by > 0 && st.agent(by)?.state == "paused" {
            return wait(st, "Launcher is paused");
        }
        if let Some(window) = row["window"].as_str() {
            let fresh = at - 2 * st.global_settings()?.usage_poll_secs as i64;
            let available:bool=st.db.query_row("SELECT EXISTS(SELECT 1 FROM global.usage u WHERE provider=?1 AND win=?2 AND used_pct<100 AND resets_at>?3 AND resets_at>?4 AND at>=?3 AND at>?5 AND at>=?6 AND at<=?4 AND NOT EXISTS(SELECT 1 FROM global.usage_checks c WHERE c.provider=u.provider AND c.error IS NOT NULL AND c.attempted_at>=u.at))",
                params![row["provider"].as_str(),window,row["reset"].as_i64(),at,row["created"].as_i64(),fresh],|r|r.get(0))?;
            if !available {
                return wait(
                    st,
                    "Waiting for a fresh reading in the new window with available usage",
                );
            }
        }
        let result = st.atomic(|st| {
            let raw: String = st.db.query_row(
                "SELECT request FROM scheduled_launches WHERE id=?1 AND state='queued'",
                [id],
                |r| r.get(0),
            )?;
            let (req, options): (LaunchReq, LaunchOptions) =
                serde_json::from_str(&raw).map_err(|_| bad("invalid scheduled request"))?;
            options.authorize(by, None)?;
            let (agent, warnings) =
                self.prepare_launch(st, by, None, Some(1), req, LaunchMode::Scheduled)?;
            options.install(st, agent, by, None)?;
            st.db.execute("UPDATE scheduled_launches SET state='starting',request=NULL,assigned=?2,reason=NULL WHERE id=?1",params![id,agent])?;
            st.event(
                1,
                Some(agent),
                None,
                "launch.assigned",
                "acom",
                json!({"schedule":id,"warnings":warnings}),
            )?;
            Ok(agent)
        });
        let (state, reason) = match result {
            Ok(agent) => match self.start_launch(st, agent, None) {
                Ok(()) => ("started", None),
                Err(e) => ("failed", Some(e.1)),
            },
            Err(e) if e.0 >= 500 => return Err(e),
            Err(e)
                if e.0 == 409
                    && (by == 0 || matches!(st.agent(by)?.state.as_str(), "working" | "idle")) =>
            {
                return wait(st, &e.1);
            }
            Err(e) => ("failed", Some(e.1)),
        };
        st.atomic(|st| {
            st.db.execute(
                "UPDATE scheduled_launches SET state=?2,reason=?3,request=NULL WHERE id=?1",
                params![id, state, reason],
            )?;
            st.event(
                1,
                None,
                None,
                "launch.resolved",
                "acom",
                json!({"schedule":id,"state":state,"reason":reason}),
            )?;
            if by > 0 {
                st.notice(
                    by,
                    &format!("Scheduled launch #{id} {state}. See acom launches."),
                )?;
            }
            Ok(true)
        })
    }
}
