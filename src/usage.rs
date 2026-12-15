// Read subscription status without running a model turn or spending reset credits.
use crate::app::{App, R, now, rows};
use rusqlite::params;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, mpsc};
use std::time::Duration;

#[derive(Debug)]
pub struct Window {
    pub name: String,
    pub used: f64,
    pub reset: Option<i64>,
}

pub fn parse(provider: &str, v: &Value) -> Result<Vec<Window>, String> {
    let mut out = Vec::new();
    let mut invalid = false;
    if provider == "claude" {
        let mut add = |name: &str, used: &Value, reset: &Value| {
            if let Some(used) = used.as_f64() {
                if !used.is_finite() || !(0.0..=100.0).contains(&used) {
                    invalid = true;
                    return;
                }
                let reset = reset
                    .as_str()
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .map(|t| t.timestamp() + i64::from(t.timestamp_subsec_nanos() != 0));
                let name = crate::harness::claude_window_name(name);
                // Alternate provider representations can describe the same bucket.
                // Keep the highest reading instead of inserting duplicate DB keys.
                if let Some(old) = out.iter_mut().find(|w: &&mut Window| w.name == name) {
                    if used >= old.used {
                        old.used = used;
                        old.reset = reset;
                    }
                } else {
                    out.push(Window {
                        name: name.into(),
                        used,
                        reset,
                    });
                }
            }
        };
        for (name, w) in v.as_object().into_iter().flatten() {
            add(name, &w["utilization"], &w["resets_at"]);
        }
        // OAuth /usage reports model windows in limits[]; get_usage exposes
        // them as model_scoped[]. Neither omission nor null means zero usage.
        for row in v["limits"].as_array().into_iter().flatten() {
            if row["kind"] == "weekly_scoped"
                && is_fable_label(&row["scope"]["model"]["display_name"])
            {
                add("seven_day_fable", &row["percent"], &row["resets_at"]);
            }
        }
        for row in v["model_scoped"].as_array().into_iter().flatten() {
            if is_fable_label(&row["display_name"]) {
                add("seven_day_fable", &row["utilization"], &row["resets_at"]);
            }
        }
    } else {
        let buckets: Vec<(&str, &Value)> = match v["rateLimitsByLimitId"].as_object() {
            Some(m) if !m.is_empty() => m.iter().map(|(k, v)| (k.as_str(), v)).collect(),
            _ => vec![("codex", &v["rateLimits"])],
        };
        for (bucket, b) in buckets {
            for name in ["primary", "secondary"] {
                let w = &b[name];
                if let Some(used) = w["usedPercent"].as_f64() {
                    out.push(Window {
                        name: format!("{bucket} {name}"),
                        used,
                        reset: w["resetsAt"].as_i64(),
                    });
                }
            }
            let blocked = b["spendControlReached"] == true || !b["rateLimitReachedType"].is_null();
            let cleared = b["spendControlReached"] == false
                && b.get("rateLimitReachedType").is_some_and(Value::is_null);
            if blocked || cleared {
                out.push(Window {
                    name: format!("{bucket} account limit"),
                    used: if blocked { 100.0 } else { 0.0 },
                    reset: None,
                });
            }
        }
        if let Some(allowed) = v["ordinaryUsageAllowed"].as_bool() {
            out.push(Window {
                name: "account limit".into(),
                used: if allowed { 0.0 } else { 100.0 },
                reset: None,
            });
        }
    }
    if provider == "claude"
        && ["five_hour", "seven_day"]
            .iter()
            .any(|name| !out.iter().any(|w| w.name == *name))
    {
        return Err("Claude usage response omitted the five-hour or weekly window; keeping the last reading.".into());
    }
    if invalid
        || out.is_empty()
        || out
            .iter()
            .any(|w| !w.used.is_finite() || !(0.0..=100.0).contains(&w.used))
    {
        return Err(
            "Provider returned no usable subscription windows; keeping the last reading.".into(),
        );
    }
    Ok(out)
}

fn is_fable_label(value: &Value) -> bool {
    value.as_str().is_some_and(|label| {
        label.eq_ignore_ascii_case("Fable") || label.to_ascii_lowercase().starts_with("fable ")
    })
}

fn read(provider: &str) -> Result<Vec<Window>, String> {
    let value = if provider == "claude" {
        claude()?
    } else {
        codex()?
    };
    parse(provider, &value)
}

fn claude() -> Result<Value, String> {
    let home = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".claude")
        });
    let load = || -> Result<Value, String> {
        let bytes = std::fs::read(home.join(".credentials.json")).map_err(|_| "Claude subscription credentials unavailable. Sign in with claude; API-key-only usage cannot be checked.".to_string())?;
        serde_json::from_slice(&bytes)
            .map_err(|_| "Cannot read Claude subscription credentials.".to_string())
    };
    let token = if let Ok(token) = std::env::var("CLAUDE_CODE_OAUTH_TOKEN") {
        token
    } else {
        let mut credentials = load()?;
        if credentials["claudeAiOauth"]["expiresAt"]
            .as_i64()
            .is_some_and(|t| t <= (now() + 60) * 1000)
        {
            refresh_claude(&credentials["claudeAiOauth"], "claude")?;
            credentials = load()?;
        }
        credentials["claudeAiOauth"]["accessToken"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Claude OAuth access token unavailable.")?
            .to_string()
    };
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(12)))
            .build(),
    );
    let mut response = agent.get("https://api.anthropic.com/api/oauth/usage")
        .header("Authorization", format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20").call()
        .map_err(|_| "Claude usage check failed. The login may have expired or the provider is unavailable; agents stay paused until usage is confirmed.".to_string())?;
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|_| "Cannot read Claude usage response.".to_string())?;
    serde_json::from_str(&body).map_err(|_| "Invalid Claude usage response.".to_string())
}

// Let the installed CLI renew its own login instead of maintaining another token store.
fn refresh_claude(oauth: &Value, program: &str) -> Result<(), String> {
    let token = oauth["refreshToken"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("Claude login expired. Run claude auth login.")?;
    let scopes = oauth["scopes"]
        .as_array()
        .ok_or("Claude login scopes unavailable. Run claude auth login.")?
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    if scopes.is_empty() {
        return Err("Claude login scopes unavailable. Run claude auth login.".into());
    }
    let mut child = Command::new(program)
        .args(["auth", "login"])
        .env("CLAUDE_CODE_OAUTH_REFRESH_TOKEN", token)
        .env("CLAUDE_CODE_OAUTH_SCOPES", scopes)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|_| "Cannot refresh Claude login. Run claude auth login.".to_string())?;
    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                break if status.success() {
                    Ok(())
                } else {
                    Err("Claude login refresh failed. Run claude auth login.".into())
                };
            }
            Err(_) => break Err("Cannot check Claude login refresh.".into()),
            _ if std::time::Instant::now() >= deadline => {
                break Err(
                    "Claude login refresh timed out; keeping the last usage reading.".into(),
                );
            }
            _ => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    crate::run::kill_group(child.id(), libc::SIGKILL);
    let _ = child.wait();
    result
}

fn codex() -> Result<Value, String> {
    let mut child = Command::new("codex")
        .args(["app-server", "--listen", "stdio://"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|_| "Cannot start codex app-server for the subscription check.".to_string())?;
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && tx.send(v).is_err()
            {
                break;
            }
        }
    });
    let result = (|| {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(stdin, "{}", json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"acom","title":"acom","version":env!("CARGO_PKG_VERSION")}}}))
            .map_err(|_| "Codex usage check pipe closed.".to_string())?;
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let v = rx.recv_timeout(remaining).map_err(|_| {
                "Codex usage check timed out; keeping the last reading.".to_string()
            })?;
            if v["id"] == 1 {
                if !v["error"].is_null() {
                    return Err("Codex app-server initialization failed.".into());
                }
                writeln!(
                    stdin,
                    "{}\n{}",
                    json!({"method":"initialized"}),
                    json!({"id":2,"method":"account/rateLimits/read"})
                )
                .map_err(|_| "Codex usage check pipe closed.".to_string())?;
            } else if v["id"] == 2 {
                return if v["error"].is_null() {
                    Ok(v["result"].clone())
                } else {
                    Err("Codex could not read subscription usage. Check sign-in; API-key-only usage is unavailable.".into())
                };
            }
        }
    })();
    drop(child.stdin.take());
    crate::run::kill_group(child.id(), libc::SIGKILL);
    let _ = child.wait();
    let _ = reader.join();
    result
}

/// Earliest of the periodic check and a provider-reported reset not already checked.
pub fn next_check(at: i64, interval: u64, resets: impl Iterator<Item = i64>) -> i64 {
    resets
        .filter(|r| *r > at)
        .fold(at + interval as i64, |n, r| n.min(r))
}

fn check_due(
    attempted: Option<i64>,
    next: i64,
    at: i64,
    mut resets: impl Iterator<Item = i64>,
) -> bool {
    next <= at || resets.any(|reset| reset <= at && reset > attempted.unwrap_or(0))
}

fn next_known_check(db: &rusqlite::Connection, provider: &str, at: i64, interval: u64) -> R<i64> {
    let resets = rows(
        db,
        "SELECT resets_at FROM global.usage WHERE provider=?1 AND resets_at IS NOT NULL",
        [provider],
    )?;
    Ok(next_check(
        at,
        interval,
        resets.iter().filter_map(|row| row["resets_at"].as_i64()),
    ))
}

pub fn schedule(app: &Arc<App>) -> R<()> {
    let mut due = Vec::new();
    {
        let st = app.lock();
        if st.shutting_down {
            return Ok(());
        }
        // No worker starts until every reservation in this batch commits.
        let tx =
            rusqlite::Transaction::new_unchecked(&st.db, rusqlite::TransactionBehavior::Immediate)?;
        let interval = st.global_settings()?.usage_poll_secs;
        for provider in crate::harness::KNOWN {
            st.db.execute(
                "INSERT OR IGNORE INTO global.usage_checks(provider,next_check) VALUES(?1,?2)",
                params![provider, now()],
            )?;
            let (attempt, next, busy): (Option<i64>, i64, bool) = st.db.query_row("SELECT attempted_at, coalesce(next_check,0),in_flight FROM global.usage_checks WHERE provider=?1", [provider], |r| Ok((r.get(0)?, r.get(1)?,r.get(2)?)))?;
            if busy {
                continue;
            }
            let resets = rows(
                &st.db,
                "SELECT resets_at FROM global.usage WHERE provider=?1 AND resets_at IS NOT NULL",
                [provider],
            )?;
            if check_due(
                attempt,
                next,
                now(),
                resets.iter().filter_map(|row| row["resets_at"].as_i64()),
            ) {
                // Reserve before releasing the mutex; at most one request per provider at a time.
                st.db.execute("UPDATE global.usage_checks SET attempted_at=?2,next_check=?3,in_flight=1 WHERE provider=?1", params![provider, now(), now()+interval as i64])?;
                due.push(provider.to_string());
            }
        }
        tx.commit()?;
    }
    for provider in due {
        let app = app.clone();
        std::thread::spawn(move || {
            let result = read(&provider);
            complete(&app, &provider, result);
        });
    }
    Ok(())
}

fn complete(app: &Arc<App>, provider: &str, result: Result<Vec<Window>, String>) {
    if let Err(e) = finish(app, provider, result) {
        app.issue(crate::issues::USAGE_SAVE, None)
            .subject(provider)
            .record(json!({"provider":provider,"status":e.0}));
        e.report(format_args!("save {provider} usage check"));
        let mut st = app.lock();
        // Retain ownership until storage recovers. Retry cleanup, not the provider
        // request or its old reading, which must not acquire a fresh timestamp.
        while !st.shutting_down {
            if st
                .db
                .execute(
                    "UPDATE global.usage_checks SET in_flight=0,error=?2 WHERE provider=?1",
                    params![
                        provider,
                        "Could not save usage status; keeping the last reading."
                    ],
                )
                .is_ok()
            {
                break;
            }
            st = app.cv.wait_timeout(st, Duration::from_secs(1)).unwrap().0;
        }
    }
}

pub fn finish(app: &Arc<App>, provider: &str, result: Result<Vec<Window>, String>) -> R<()> {
    let st = app.lock();
    let interval = st.global_settings()?.usage_poll_secs;
    let success = result.is_ok();
    // A machine with only one installed client does not have an incident
    // just because the other provider has never supplied a reading.
    let previous: Option<i64> = st.db.query_row(
        "SELECT max(checked_at) FROM global.usage_checks WHERE provider=?1",
        [provider],
        |r| r.get(0),
    )?;
    match result {
        Ok(mut windows) => {
            let marker = rows(
                &st.db,
                "SELECT at FROM global.usage WHERE provider=?1 AND win='limit' AND at>=coalesce((SELECT attempted_at FROM global.usage_checks WHERE provider=?1),0)",
                [provider],
            )?;
            if !marker.is_empty()
                && windows
                    .iter()
                    .filter(|w| w.name != "seven_day_fable")
                    .all(|w| w.used < 100.0)
            {
                windows.push(Window {
                    name: "limit".into(),
                    used: 100.0,
                    reset: None,
                });
            }
            // A check begun before a Fable exhaustion event cannot clear it.
            let fable_marker = rows(&st.db, "SELECT at FROM global.usage WHERE provider=?1 AND win='seven_day_fable'
                AND used_pct>=100 AND at>=coalesce((SELECT attempted_at FROM global.usage_checks WHERE provider=?1),0)", [provider])?;
            if !fable_marker.is_empty() {
                windows.retain(|w| w.name != "seven_day_fable");
            }
            let tx = rusqlite::Transaction::new_unchecked(
                &st.db,
                rusqlite::TransactionBehavior::Immediate,
            )?;
            // Missing Codex buckets and optional Fable usage are unknown, not resets.
            // Keep their reading timestamps; only fresh observations replace them.
            for w in &windows {
                st.observe_usage(provider, &w.name, w.used, w.reset)?;
            }
            let names: Vec<_> = windows.iter().map(|w| w.name.as_str()).collect();
            tx.execute("DELETE FROM global.usage WHERE provider=?1 AND (provider<>'codex' OR win='limit') AND NOT (provider='claude' AND win='seven_day_fable') AND NOT EXISTS(SELECT 1 FROM json_each(?2) WHERE value=usage.win)",params![provider,serde_json::json!(names).to_string()])?;
            let next = next_known_check(&st.db, provider, now(), interval)?;
            tx.execute("INSERT INTO global.usage_checks(provider,checked_at,attempted_at,next_check,error) VALUES(?1,?2,?2,?3,NULL)
                ON CONFLICT(provider) DO UPDATE SET checked_at=?2,next_check=?3,error=NULL,in_flight=0", params![provider,now(),next])?;
            tx.commit()?;
        }
        Err(error) => {
            let next = next_known_check(&st.db, provider, now(), interval)?;
            st.db.execute(
                "UPDATE global.usage_checks SET next_check=?2,error=?3,in_flight=0 WHERE provider=?1",
                params![provider, next, error],
            )?;
        }
    }
    drop(st);
    let issue = app.issue(crate::issues::USAGE, None).subject(provider);
    if success {
        issue.resolved();
    } else if let Some(last) = previous {
        issue.record(json!({"provider":provider,"last_success":last}));
    }
    app.issue(crate::issues::USAGE_SAVE, None)
        .subject(provider)
        .resolved();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_incidents_count_failed_checks_until_that_provider_recovers() {
        let home =
            std::env::temp_dir().join(format!("acom-usage-test-{}", crate::harness::new_uuid()));
        let app = App::open(home.clone(), "http://127.0.0.1:0".into()).unwrap();
        let fail = |provider| finish(&app, provider, Err("unavailable".into())).unwrap();
        let succeed = |provider| {
            finish(
                &app,
                provider,
                Ok(vec![Window {
                    name: "five_hour".into(),
                    used: 42.0,
                    reset: None,
                }]),
            )
            .unwrap()
        };
        fail("codex");
        assert_eq!(app.issues.counts(Default::default()).unwrap()["all"], 0);
        succeed("codex");
        fail("codex");
        let first = app.issues.read(1).unwrap();
        assert_eq!(first["code"], "usage.check");
        assert_eq!(first["details"]["provider"], "codex");
        app.issues
            .acknowledge(1, first["version"].as_i64().unwrap(), true)
            .unwrap();
        succeed("claude");
        for _ in 0..4 {
            fail("codex");
        }
        assert_eq!(app.issues.read(1).unwrap()["occurrences"], 5);
        assert_eq!(
            app.issues.counts(Default::default()).unwrap()["acknowledged"],
            1
        );
        succeed("codex");
        fail("codex");
        assert!(app.issues.read(1).unwrap()["resolved_at"].is_number());
        assert_eq!(app.issues.read(2).unwrap()["occurrences"], 1);
        assert_eq!(app.issues.counts(Default::default()).unwrap()["open"], 1);
        drop(app);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn failed_completion_releases_its_reservation_when_storage_recovers() {
        let home =
            std::env::temp_dir().join(format!("acom-usage-test-{}", crate::harness::new_uuid()));
        let app = App::open(home.clone(), "http://127.0.0.1:0".into()).unwrap();
        let (attempted, attempts) = mpsc::channel();
        app.lock()
            .db
            .create_scalar_function(
                "usage_write_attempt",
                0,
                rusqlite::functions::FunctionFlags::SQLITE_UTF8,
                move |_| {
                    let _ = attempted.send(());
                    Ok(0)
                },
            )
            .unwrap();
        app.lock().db.execute_batch(
            "INSERT INTO global.usage_checks(provider,checked_at,next_check,in_flight) VALUES('claude',10,20,1);
             INSERT INTO global.usage(provider,win,used_pct,at) VALUES('claude','five_hour',42,10);
             CREATE TEMP TRIGGER reject_usage_completion BEFORE UPDATE ON global.usage_checks
             BEGIN SELECT usage_write_attempt(); SELECT RAISE(ABORT,'completion rejected'); END;",
        ).unwrap();
        let (done, completed) = mpsc::channel();
        let worker = {
            let app = app.clone();
            std::thread::spawn(move || {
                complete(
                    &app,
                    "claude",
                    Ok(vec![Window {
                        name: "five_hour".into(),
                        used: 60.0,
                        reset: None,
                    }]),
                );
                done.send(()).unwrap();
            })
        };
        // Observe both failed writes before allowing storage to recover.
        attempts.recv_timeout(Duration::from_secs(5)).unwrap();
        attempts.recv_timeout(Duration::from_secs(5)).unwrap();
        app.lock()
            .db
            .execute_batch("DROP TRIGGER reject_usage_completion")
            .unwrap();
        app.cv.notify_all();
        let recovered = completed.recv_timeout(Duration::from_secs(5));
        app.lock().shutting_down = true;
        app.cv.notify_all();
        worker.join().unwrap();
        recovered.unwrap();
        let st = app.lock();
        let check = rows(
            &st.db,
            "SELECT in_flight,checked_at,error FROM global.usage_checks WHERE provider='claude'",
            [],
        )
        .unwrap();
        assert_eq!(check[0]["in_flight"], 0);
        assert_eq!(check[0]["checked_at"], 10);
        let reading = rows(
            &st.db,
            "SELECT used_pct,at FROM global.usage WHERE provider='claude' AND win='five_hour'",
            [],
        )
        .unwrap();
        assert_eq!(reading[0]["used_pct"], 42.0);
        assert_eq!(reading[0]["at"], 10);
        assert!(
            check[0]["error"]
                .as_str()
                .unwrap()
                .contains("Could not save")
        );
        drop(st);
        drop(app);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn shutdown_stops_usage_scheduling_and_failed_completion_cleanup() {
        let home =
            std::env::temp_dir().join(format!("acom-usage-test-{}", crate::harness::new_uuid()));
        let app = App::open(home.clone(), "http://127.0.0.1:0".into()).unwrap();
        {
            let mut st = app.lock();
            st.shutting_down = true;
            st.db
                .execute_batch(
                    "CREATE TEMP TRIGGER reject_usage_schedule BEFORE INSERT ON global.usage_checks
                 BEGIN SELECT RAISE(ABORT,'must not schedule'); END;",
                )
                .unwrap();
        }
        schedule(&app).unwrap();
        complete(&app, "claude", Ok(vec![]));
        assert!(
            rows(&app.lock().db, "SELECT * FROM global.usage_checks", [])
                .unwrap()
                .is_empty()
        );
        drop(app);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn resets_and_poll_interval_both_schedule_checks() {
        assert_eq!(next_check(100, 120, [150, 900].into_iter()), 150);
        assert_eq!(next_check(100, 120, [90, 900].into_iter()), 220);
    }

    #[test]
    fn persisted_retry_deadline_prevents_restarting_a_slow_failed_check() {
        assert!(!check_due(Some(10), 220, 100, [].into_iter()));
        assert!(check_due(Some(10), 100, 100, [].into_iter()));
        assert!(check_due(Some(10), 220, 100, [100].into_iter()));
        assert!(!check_due(Some(100), 220, 100, [100].into_iter()));
        assert!(!check_due(Some(10), 220, 100, [101].into_iter()));
        assert!(check_due(None, 100, 100, [].into_iter()));
    }
    #[test]
    fn provider_responses_and_unknowns() {
        let a = parse(
            "claude",
            &json!({"five_hour":{"utilization":100,"resets_at":"2026-10-08T11:30:00Z"},"seven_day":{"utilization":0}}),
        )
        .unwrap();
        assert_eq!(a[0].used, 100.0);
        assert!(a[0].reset.is_some());
        let b = parse("codex", &json!({"rateLimits":{"primary":{"usedPercent":12,"resetsAt":99}},"ordinaryUsageAllowed":false})).unwrap();
        assert_eq!(b[1].used, 100.0);
        assert!(parse("claude", &json!({})).is_err());
        assert!(parse("claude", &json!({"five_hour":{"utilization":0}})).is_err());
    }

    #[test]
    fn usage_windows_are_complete_and_invalid_readings_do_not_clear_limits() {
        let value = json!({"rateLimits":{"primary":{"usedPercent":0}},"rateLimitsByLimitId":{
            "codex":{"primary":{"usedPercent":10},"secondary":{"usedPercent":100,"resetsAt":999}},
            "other":{"primary":{"usedPercent":20}}
        }});
        let windows = parse("codex", &value).unwrap();
        assert_eq!(windows.len(), 3);
        assert!(
            windows
                .iter()
                .any(|w| w.name == "codex secondary" && w.used == 100.0)
        );
        assert!(
            parse(
                "codex",
                &json!({"rateLimits":{"primary":{"usedPercent":-1}}})
            )
            .is_err()
        );
        assert!(
            parse(
                "codex",
                &json!({"rateLimits":{"primary":{"usedPercent":null}}})
            )
            .is_err()
        );
        let windows = parse("claude", &json!({"five_hour":{"utilization":100,"resets_at":"2026-10-08T17:00:00+05:30"},"seven_day":{"utilization":56}})).unwrap();
        assert_eq!(
            windows
                .iter()
                .find(|w| w.name == "five_hour")
                .unwrap()
                .reset,
            Some(1791459000)
        );
        assert_eq!(windows.len(), 2);
        assert_eq!(
            parse(
                "claude",
                &json!({"five_hour":{"utilization":100,"resets_at":"2026-10-08T11:30:00.254Z"},"seven_day":{"utilization":0}})
            )
            .unwrap()[0]
                .reset,
            Some(1791459001)
        );
    }

    #[test]
    fn codex_derived_account_windows_require_explicit_clear_evidence() {
        let windows = parse(
            "codex",
            &json!({"rateLimits":{
            "primary":{"usedPercent":10},"spendControlReached":false,"rateLimitReachedType":null
        },"ordinaryUsageAllowed":true}),
        )
        .unwrap();
        for name in ["codex account limit", "account limit"] {
            assert!(
                windows
                    .iter()
                    .any(|window| window.name == name && window.used == 0.0)
            );
        }
        for flags in [
            json!({}),
            json!({"spendControlReached":false}),
            json!({"rateLimitReachedType":null}),
        ] {
            let mut bucket = flags;
            bucket["primary"] = json!({"usedPercent":10});
            let windows = parse("codex", &json!({"rateLimits":bucket})).unwrap();
            assert!(
                windows
                    .iter()
                    .all(|window| !window.name.contains("account limit")),
                "missing flags are not evidence of availability"
            );
        }
        let windows = parse("codex",&json!({"rateLimitsByLimitId":{
            "other":{"primary":{"usedPercent":10},"spendControlReached":false,"rateLimitReachedType":null}
        },"ordinaryUsageAllowed":true})).unwrap();
        assert!(
            !windows
                .iter()
                .any(|window| window.name == "codex account limit"),
            "an absent bucket is not recovered"
        );
        let windows = parse(
            "codex",
            &json!({"rateLimits":{
            "primary":{"usedPercent":10},"spendControlReached":false,"rateLimitReachedType":"weekly"
        },"ordinaryUsageAllowed":false}),
        )
        .unwrap();
        assert_eq!(
            windows
                .iter()
                .filter(|window| window.name.contains("account limit") && window.used == 100.0)
                .count(),
            2
        );
    }

    #[test]
    fn fable_weekly_usage_handles_oauth_and_cli_representations() {
        let mut value = json!({
            "five_hour":{"utilization":10}, "seven_day":{"utilization":20},
            "limits":[
                {"kind":"weekly_scoped","percent":87,"resets_at":"2026-10-08T11:30:00Z","scope":{"model":{"display_name":"Fable 5.1"}}},
                {"kind":"weekly_scoped","percent":100,"scope":{"model":{"display_name":"Other"}}},
                {"kind":"daily_scoped","percent":100,"scope":{"model":{"display_name":"Fable"}}}
            ]
        });
        let windows = parse("claude", &value).unwrap();
        assert_eq!(windows.len(), 3);
        let fable = windows
            .iter()
            .find(|w| w.name == "seven_day_fable")
            .unwrap();
        assert_eq!(fable.used, 87.0);
        assert_eq!(fable.reset, Some(1791459000));
        value["model_scoped"] = json!([{"display_name":"fable","utilization":90}]);
        value["seven_day_fable"] = json!({"utilization":0});
        value["seven_day_overage_included"] = json!({"utilization":80});
        let windows = parse("claude", &value).unwrap();
        assert_eq!(windows.len(), 3);
        assert_eq!(
            windows
                .iter()
                .find(|w| w.name == "seven_day_fable")
                .unwrap()
                .used,
            90.0
        );
        value["model_scoped"][0]["utilization"] = json!(-1);
        assert!(parse("claude", &value).is_err());
    }

    #[test]
    fn fable_window_is_optional_but_zero_is_a_real_reading() {
        let mut value = json!({"five_hour":{"utilization":10},"seven_day":{"utilization":20}});
        for optional in [Value::Null, json!({"utilization":null})] {
            value["seven_day_fable"] = optional;
            assert_eq!(parse("claude", &value).unwrap().len(), 2);
        }
        value["limits"] = json!([{"kind":"weekly_scoped","percent":null,"scope":{"model":{"display_name":"Fable"}}}]);
        value["model_scoped"] = json!([{"display_name":"Fable","utilization":null}]);
        assert_eq!(parse("claude", &value).unwrap().len(), 2);
        value["seven_day_fable"] = json!({"utilization":0});
        let windows = parse("claude", &value).unwrap();
        assert_eq!(
            windows
                .iter()
                .find(|w| w.name == "seven_day_fable")
                .unwrap()
                .used,
            0.0
        );
        value.as_object_mut().unwrap().remove("seven_day");
        assert!(parse("claude", &value).is_err());
    }

    #[test]
    fn login_renewal_requires_refresh_credentials_and_a_successful_cli() {
        assert!(refresh_claude(&json!({}), "/usr/bin/true").is_err());
        assert!(
            refresh_claude(
                &json!({"refreshToken":"example","scopes":[]}),
                "/usr/bin/true"
            )
            .is_err()
        );
        let oauth = json!({"refreshToken":"example","scopes":["user:profile","user:inference"]});
        assert!(refresh_claude(&oauth, "/usr/bin/true").is_ok());
        assert!(refresh_claude(&oauth, "/usr/bin/false").is_err());
    }
}
