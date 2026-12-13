// Starting turns, following their output, and stopping them.

mod input;
use crate::activity;
use crate::app::{App, Fail, Proc, R, St};
use crate::harness::{self, Event, Launch};
use rusqlite::params;
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

pub fn kill_group(pid: u32, sig: i32) {
    unsafe {
        libc::kill(-(pid as i32), sig);
    }
}

/// Whether a PID still belongs to this agent of this server, not a process that reused the number.
#[cfg(test)]
pub fn is_our_agent(pid: u32, id: i64, url: &str) -> bool {
    let Ok(env) = std::fs::read(format!("/proc/{pid}/environ")) else {
        return false;
    };
    let vars: Vec<&[u8]> = env.split(|&b| b == 0).collect();
    vars.contains(&format!("ACOM_ID={id}").as_bytes())
        && vars.contains(&format!("ACOM_URL={url}").as_bytes())
}

/// Scan once for registered agents' tools, including separate process groups.
pub fn server_tools(agent_ids: &HashSet<i64>, url: &str, home: &Path) -> Vec<(i64, u32)> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let server_pid = std::process::id();
    let address = format!("ACOM_URL={url}");
    let home_marker = home_marker(home);
    entries
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
            if pid == 0 || pid > i32::MAX as u32 || pid == server_pid {
                return None;
            }
            let env = std::fs::read(entry.path().join("environ")).ok()?;
            let id = server_tool_id(&env, address.as_bytes(), &home_marker)?;
            agent_ids.contains(&id).then_some((id, pid))
        })
        .collect()
}

/// A matching worker without a home marker cannot be safely owned or ignored.
pub fn unmarked_tools(agent_ids: &HashSet<i64>, url: &str) -> Vec<(i64, u32)> {
    if agent_ids.is_empty() {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let address = format!("ACOM_URL={url}");
    entries
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
            if pid == 0 || pid > i32::MAX as u32 || pid == std::process::id() {
                return None;
            }
            let env = std::fs::read(entry.path().join("environ")).ok()?;
            let vars: Vec<&[u8]> = env.split(|&b| b == 0).collect();
            if !vars.contains(&address.as_bytes())
                || vars.iter().any(|v| v.starts_with(b"ACOM_HOME="))
            {
                return None;
            }
            let id = vars.iter().find_map(|v| {
                std::str::from_utf8(v.strip_prefix(b"ACOM_ID=")?)
                    .ok()?
                    .parse::<i64>()
                    .ok()
            })?;
            (id > 0 && agent_ids.contains(&id)).then_some((id, pid))
        })
        .collect()
}

fn home_marker(home: &Path) -> Vec<u8> {
    let mut marker = b"ACOM_HOME=".to_vec();
    marker.extend_from_slice(home.as_os_str().as_bytes());
    marker
}

fn server_tool_id(env: &[u8], address: &[u8], home: &[u8]) -> Option<i64> {
    let vars = env.split(|&b| b == 0);
    if !vars.clone().any(|v| v == address) || !vars.clone().any(|v| v == home) {
        return None;
    }
    vars.filter_map(|v| {
        std::str::from_utf8(v.strip_prefix(b"ACOM_ID=")?)
            .ok()?
            .parse::<i64>()
            .ok()
    })
    .find(|id| *id > 0)
}

fn matches_server_tool(pid: u32, id: i64, address: &[u8], home: &[u8]) -> bool {
    id > 0
        && pid > 0
        && pid <= i32::MAX as u32
        && pid != std::process::id()
        && std::fs::read(format!("/proc/{pid}/environ"))
            .ok()
            .and_then(|env| server_tool_id(&env, address, home))
            == Some(id)
}

pub fn is_server_tool(pid: u32, id: i64, url: &str, home: &Path) -> bool {
    matches_server_tool(
        pid,
        id,
        format!("ACOM_URL={url}").as_bytes(),
        &home_marker(home),
    )
}

#[cfg(test)]
pub fn kill_server_tools(tools: &[(i64, u32)], url: &str, home: &Path, sig: i32) {
    let address = format!("ACOM_URL={url}");
    let home_marker = home_marker(home);
    for &(id, pid) in tools {
        // Revalidate after waiting: never signal an unrelated reused PID.
        if matches_server_tool(pid, id, address.as_bytes(), &home_marker) {
            unsafe {
                libc::kill(pid as i32, sig);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct ProcessIdentity {
    start: u64,
    group: u32,
    state: u8,
}

fn process_gone(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

fn process_identity(pid: u32) -> R<Option<ProcessIdentity>> {
    let raw = match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(raw) => raw,
        Err(e) if process_gone(&e) => return Ok(None),
        Err(e) => return Err(Fail(500, format!("can't verify worker PID {pid}: {e}"))),
    };
    let text = String::from_utf8_lossy(&raw);
    let fields: Vec<_> = text
        .rsplit_once(") ")
        .map(|(_, tail)| tail.split_whitespace().collect())
        .unwrap_or_default();
    let identity = fields
        .get(19)
        .and_then(|start| start.parse().ok())
        .zip(fields.get(2).and_then(|group| group.parse().ok()))
        .zip(
            fields
                .first()
                .and_then(|state| state.as_bytes().first().copied()),
        )
        .map(|((start, group), state)| ProcessIdentity {
            start,
            group,
            state,
        });
    identity.map(Some).ok_or_else(|| {
        Fail(
            500,
            format!("can't verify worker PID {pid}: invalid process identity"),
        )
    })
}

/// A retryable stop operation. Call without holding the app mutex. Remembering
/// start times keeps an exec-time environment gap from looking like an exit.
pub struct StopTools {
    ids: HashSet<i64>,
    groups: Vec<(i64, u32)>,
    url: String,
    home: PathBuf,
    tools: HashMap<(u32, u64), i64>,
    signalled: HashSet<(u32, u64, i32)>,
    signalled_groups: HashSet<(u32, i32)>,
}

impl StopTools {
    pub fn new(app: &App, ids: &HashSet<i64>, groups: &[(i64, u32)], url: &str) -> R<Self> {
        let mut stop = Self {
            ids: ids.clone(),
            groups: groups.to_vec(),
            url: url.into(),
            home: app.home.clone(),
            tools: HashMap::new(),
            signalled: HashSet::new(),
            signalled_groups: HashSet::new(),
        };
        stop.capture()?;
        Ok(stop)
    }

    fn capture(&mut self) -> R<()> {
        for (id, pid) in server_tools(&self.ids, &self.url, &self.home) {
            if let Some(p) = process_identity(pid)?
                && !matches!(p.state, b'Z' | b'X')
                && is_server_tool(pid, id, &self.url, &self.home)
            {
                self.tools.insert((pid, p.start), id);
            }
        }
        Ok(())
    }

    fn live(&self, pid: u32, start: u64) -> R<Option<ProcessIdentity>> {
        Ok(process_identity(pid)?.filter(|p| p.start == start && !matches!(p.state, b'Z' | b'X')))
    }

    fn signal(&mut self, sig: i32) -> R<()> {
        let supervisor_group = unsafe { libc::getpgrp() } as u32;
        for &(id, group) in &self.groups {
            // A stale root must never authorize signalling the supervisor's own group.
            if group == 0
                || group > i32::MAX as u32
                || group == supervisor_group
                || self.signalled_groups.contains(&(group, sig))
            {
                continue;
            }
            let mut members = Vec::new();
            let mut owned = false;
            for (&(pid, start), &owner) in &self.tools {
                if self.live(pid, start)?.is_some_and(|p| p.group == group) {
                    members.push((pid, start));
                    owned |= owner == id && is_server_tool(pid, id, &self.url, &self.home);
                }
            }
            if !owned {
                continue;
            }
            signal_worker(-(group as i32), sig)?;
            self.signalled_groups.insert((group, sig));
            self.signalled
                .extend(members.into_iter().map(|(pid, start)| (pid, start, sig)));
        }
        for (&(pid, start), &id) in &self.tools {
            if !self.signalled.contains(&(pid, start, sig))
                && is_server_tool(pid, id, &self.url, &self.home)
                && self.live(pid, start)?.is_some()
            {
                signal_worker(pid as i32, sig)?;
                self.signalled.insert((pid, start, sig));
            }
        }
        Ok(())
    }

    fn pending(&self, app: &App) -> R<bool> {
        let native_pending = {
            let st = app.lock();
            self.ids
                .iter()
                .any(|id| st.procs.contains_key(id) && !st.reaped.contains(id))
        };
        if native_pending {
            return Ok(true);
        }
        for &(pid, start) in self.tools.keys() {
            if self.live(pid, start)?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn wait(&mut self, app: &App, duration: Duration, sig: i32) -> R<bool> {
        let deadline = Instant::now() + duration;
        loop {
            self.capture()?;
            self.signal(sig)?;
            if !self.pending(app)? {
                // Recheck after a short quiet interval, including late forks.
                thread::sleep(Duration::from_millis(20));
                self.capture()?;
                if !self.pending(app)? {
                    return Ok(true);
                }
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn stop(&mut self, app: &App) -> R<()> {
        if self.wait(app, Duration::from_secs(6), libc::SIGTERM)?
            || self.wait(app, Duration::from_millis(500), libc::SIGKILL)?
        {
            return Ok(());
        }
        Err(Fail(500, "owned workers are still stopping; locks must remain unavailable until cleanup succeeds".into()))
    }
}

fn signal_worker(pid: i32, sig: i32) -> R<()> {
    if unsafe { libc::kill(pid, sig) } == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        return Ok(());
    }
    Err(Fail(500, format!("can't stop worker {pid}: {error}")))
}

/// A reaped leader can leave owned tools in its process group. Validate a live
/// member of exactly that group before allowing startup to stop its leftovers.
#[cfg(test)]
pub fn is_our_agent_group(group: u32, id: i64, url: &str) -> bool {
    if group == 0 || group > i32::MAX as u32 {
        return false;
    }
    let belongs = |pid: u32| unsafe { libc::getpgid(pid as i32) == group as i32 };
    if belongs(group) && is_our_agent(group, id, url) && belongs(group) {
        return true;
    }
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    entries.flatten().any(|entry| {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            return false;
        };
        belongs(pid) && is_our_agent(pid, id, url) && belongs(pid)
    })
}

pub fn log_path(app: &App, id: i64, ext: &str) -> PathBuf {
    app.home.join("logs").join(format!("{id}.{ext}"))
}

fn capture(app: &App, id: i64, source: u8, line: impl AsRef<[u8]>, at: i64) -> bool {
    match app.activity.write(&app.home, id, source, line.as_ref(), at) {
        Ok(new_second) => new_second,
        Err(e) => {
            app.issue(crate::issues::ACTIVITY, Some(id))
                .record(serde_json::json!({"phase":"write","status":e.0}));
            app.report_agent_error(id, format_args!("could not capture activity: {}", e.1));
            true
        }
    }
}

pub(crate) fn record_input(app: &App, id: i64, title: &str, state: &str, text: &str) {
    if text.is_empty() {
        return;
    }
    let input = serde_json::json!({"title":title,"state":state,"body":text});
    capture(
        app,
        id,
        activity::INPUT,
        input.to_string(),
        crate::app::now(),
    );
    flush_capture(app, id);
}

fn flush_capture(app: &App, id: i64) {
    if let Err(e) = app.activity.flush(id) {
        app.issue(crate::issues::ACTIVITY, Some(id))
            .record(serde_json::json!({"phase":"flush","status":e.0}));
        app.report_agent_error(id, format_args!("could not flush activity: {}", e.1));
    }
}

fn stdout_line(
    app: &Arc<App>,
    id: i64,
    harness: &str,
    model: &str,
    bytes: impl AsRef<[u8]>,
    tracker: Option<&mut input::Tracker>,
) {
    let bytes = bytes.as_ref();
    let at = crate::app::now();
    let source = if harness == "claude" {
        activity::CLAUDE
    } else {
        activity::CODEX
    };
    let (source, line) = bytes
        .strip_suffix(b"\n")
        .map_or((source.to_ascii_lowercase(), bytes), |line| (source, line));
    if capture(app, id, source, line, at)
        && let Err(error) = app.record_output(id, at)
    {
        app.issue(crate::issues::EVENT, Some(id))
            .record(serde_json::json!({"phase":"output","status":error.0}));
        app.report_agent_error(id, format_args!("couldn't record output time: {}", error.1));
    }
    let Ok(value) = serde_json::from_slice(line) else {
        return;
    };
    for event in harness::parse_event(harness, &value) {
        apply(app, id, harness, model, event);
    }
    if let Some(output) = tracker {
        output.observe(&value);
    }
}

/// A child waiting for its prompt. Until the surrounding transaction commits,
/// dropping this value stops and reaps it without delivering the task.
pub(crate) struct PreparedTurn {
    notifications: Vec<crate::app::NotificationRange>,
    delivery: crate::app::UpdateDelivery,
    child: Option<Child>,
    input: Option<String>,
    stream: bool,
    harness: String,
    model: String,
    effort: String,
    session: Option<String>,
    side_file: Option<SideFileStart>,
    turns: i64,
    err_from: u64,
}

struct SideFileStart {
    path: PathBuf,
    pos: u64,
    identity: Option<(u64, u64)>,
}

impl SideFileStart {
    fn new(path: PathBuf, pos: Option<u64>) -> Self {
        let metadata = std::fs::metadata(&path).ok();
        Self {
            path,
            pos: pos.unwrap_or_else(|| metadata.as_ref().map_or(0, |m| m.len())),
            identity: metadata.map(|m| (m.dev(), m.ino())),
        }
    }
}

impl Drop for PreparedTurn {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            kill_group(child.id(), libc::SIGKILL);
            let _ = child.wait();
        }
    }
}

/// Start one turn of an agent with this prompt. The agent becomes `working`.
pub fn start_turn(
    app: &Arc<App>,
    st: &mut St,
    id: i64,
    prompt: &str,
    replaces: Option<i64>,
) -> R<()> {
    st.db.execute_batch("SAVEPOINT turn_preparation")?;
    let result = prepare_turn(app, st, id, prompt, replaces);
    match result {
        Ok(turn) => {
            if let Err(e) = st.db.execute_batch("RELEASE turn_preparation") {
                let _ = st
                    .db
                    .execute_batch("ROLLBACK TO turn_preparation; RELEASE turn_preparation");
                return Err(e.into());
            }
            activate_turn(app, st, id, turn);
            Ok(())
        }
        Err(e) => {
            st.db
                .execute_batch("ROLLBACK TO turn_preparation; RELEASE turn_preparation")?;
            Err(e)
        }
    }
}

pub(crate) fn prepare_turn(
    app: &Arc<App>,
    st: &mut St,
    id: i64,
    prompt: &str,
    replaces: Option<i64>,
) -> R<PreparedTurn> {
    st.require_starts_allowed()?;
    if st.db.is_autocommit() {
        return Err(crate::app::bad("turn preparation requires a transaction"));
    }
    if st.procs.contains_key(&id) {
        return Err(crate::app::conflict(format!(
            "agent {id} is still stopping; try again in a moment"
        )));
    }
    let a = st.agent(id)?;
    if a.state == "replaced" {
        return Err(crate::app::conflict(
            "a replaced agent is read-only; use its replacement",
        ));
    }
    let s = st.settings_for(Some(a.project));
    let (turns, started): (i64, bool) = st.db.query_row(
        "SELECT turns, session_started FROM agents WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let flags = s
        .harnesses
        .get(&a.harness)
        .map(|h| h.flags.clone())
        .unwrap_or_default();
    // The working transition reconciles live memberships before taking updates
    // or rendering a prompt. Failed starts roll all of this back, including
    // notification/history cursors. The mutex also prevents concurrent posts.
    st.expire_locks()?;
    let continuation = st
        .db
        .execute("DELETE FROM agent_continuations WHERE agent_id=?1", [id])?
        > 0;
    if continuation {
        st.event(
            a.project,
            Some(id),
            None,
            "agent.continuation-started",
            "acom",
            serde_json::json!({"model":a.model,"effort":a.effort}),
        )?;
    }
    st.set_state(id, "working")?;
    st.db
        .execute("DELETE FROM agent_starts WHERE agent_id=?1", [id])?;
    let (updates, notifications, delivery) = st.take_turn_updates(id)?;
    let summary = st.coordination_summary(id, true)?;
    let prompt = [prompt.to_string(), updates, summary]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let prompt = prompt.as_str();
    // Resume only a session the harness actually started. Otherwise this is a fresh
    // session (e.g. the first turn crashed early), which needs the briefing again.
    let resume = started && a.session.is_some();
    let briefed;
    let prompt = if resume {
        // Closed/crashed agents do not receive rule-change notices. Refresh every
        // continuation, after queued notices so older rules cannot be the last word.
        briefed = crate::app::continued(
            prompt,
            &format!("{} / {} / effort {}", a.harness, a.model, a.effort),
            &st.limits_text(Some(a.project))?,
        );
        &briefed
    } else if turns > 0 || matches!(a.state.as_str(), "crashed" | "paused") {
        briefed = format!("{}\n{prompt}", app.briefing(st, id)?);
        &briefed
    } else {
        prompt
    };
    let launch = Launch {
        harness: &a.harness,
        model: &a.model,
        effort: &a.effort,
        session: a.session.as_deref(),
        resume,
        prompt,
        // 0: no hard context limit, so the harness keeps its own default.
        context_limit: s.limits.context.hard.map_or(0, |h| h as u64),
        flags: &flags,
        acom: &app.exe,
    };
    let (mut cmd, input) = harness::command(&launch);
    let bin_dir = app
        .exe
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    #[cfg(not(test))]
    let path = format!("{bin_dir}:{}", std::env::var("PATH").unwrap_or_default());
    // Unit fixtures never search the user's PATH: a missing/invalid fake client
    // must fail rather than fall through to an installed provider client.
    #[cfg(test)]
    let path = bin_dir;
    let err_from = std::fs::metadata(log_path(app, id, "err")).map_or(0, |m| m.len());
    let err = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path(app, id, "err"))
        .map_err(|e| Fail(500, e.to_string()))?;
    let (_, project_dir) = st.project(a.project)?;
    cmd.current_dir(project_dir)
        .env("ACOM_ID", id.to_string())
        .env("ACOM_URL", &app.url)
        .env("ACOM_HOME", &app.home)
        .env("PATH", path)
        .stdout(Stdio::piped())
        .stderr(err)
        .process_group(0);
    if input.is_none() {
        cmd.stdin(Stdio::null());
    }
    // Snapshot resumed history before the client can append this turn's events.
    // The asynchronous follower may not run until after task delivery.
    let side_file = if resume {
        a.session
            .as_deref()
            .and_then(|s| harness::side_file(&a.harness, s))
            .map(|p| SideFileStart::new(p, None))
    } else {
        None
    };
    let mut child = cmd
        .spawn()
        .map_err(|e| Fail(500, format!("can't start {}: {e}", a.harness)))?;
    let pid = child.id();
    // Don't feed the task or register a worker until its state is saved. A DB
    // failure after spawn must stop and reap the child, not leave it unattended.
    let saved = (|| -> R<()> {
        st.db.execute_batch("SAVEPOINT turn_start")?;
        crate::app::tokens::begin(st, id, a.session.as_deref())?;
        let cause = if continuation {
            "continuation"
        } else if matches!(a.state.as_str(), "paused" | "crashed") {
            "resume"
        } else if turns == 0 {
            "launch"
        } else if !notifications.is_empty() {
            "message"
        } else {
            "wake"
        };
        crate::app::cost::start(st, &a, turns + 1, cause)?;
        st.db.execute(
            "UPDATE agents SET seen_model=NULL,state='working',pid=?2,turns=turns+1,ended_at=NULL WHERE id=?1",
            params![id, pid])?;
        if let Some(old) = replaces {
            let changed = st.db.execute(
                "UPDATE agents SET state='replaced' WHERE id=?1 AND state IN ('crashed','done')",
                [old],
            )?;
            if changed != 1 {
                return Err(crate::app::conflict(
                    "replacement predecessor is not crashed or awaiting handoff",
                ));
            }
            st.event(
                a.project,
                Some(old),
                None,
                "agent.replaced",
                "acom",
                serde_json::json!({"replacement":id}),
            )?;
            st.event(
                a.project,
                Some(id),
                None,
                "agent.replacement",
                "acom",
                serde_json::json!({"predecessor":old}),
            )?;
        }
        st.event(a.project,Some(id),None,"agent.turn-started","acom",
            serde_json::json!({"turn":turns+1,"cause":cause,"group":a.grp,"harness":a.harness,"model":a.model,"effort":a.effort}))?;
        if input.is_none() {
            st.finish_delivery_inner(id, &notifications, &delivery, true)?;
        }
        st.db.execute_batch("RELEASE turn_start")?;
        Ok(())
    })();
    if let Err(e) = saved {
        let _ = st
            .db
            .execute_batch("ROLLBACK TO turn_start; RELEASE turn_start");
        kill_group(pid, libc::SIGKILL);
        let _ = child.wait();
        return Err(e);
    }
    Ok(PreparedTurn {
        stream: a.harness == "claude" && harness::stream_input(&flags),
        notifications,
        delivery,
        child: Some(child),
        input,
        harness: a.harness,
        model: a.model,
        effort: a.effort,
        session: a.session,
        side_file,
        turns,
        err_from,
    })
}

/// Call only after the last enclosing savepoint has committed, under the mutex.
pub(crate) fn activate_turn(app: &Arc<App>, st: &mut St, id: i64, mut turn: PreparedTurn) {
    debug_assert!(st.db.is_autocommit());
    let mut child = turn.child.take().unwrap();
    let pid = child.id();
    let model = std::mem::take(&mut turn.model);
    let harness = std::mem::take(&mut turn.harness);
    let side_file = turn.side_file.take();
    let session = turn.session.take();
    let turns = turn.turns;
    let err_from = turn.err_from;
    st.procs.insert(
        id,
        Proc {
            pid,
            stopping: false,
            model: model.clone(),
            effort: std::mem::take(&mut turn.effort),
            failure: None,
            diagnostic: None,
            completed: false,
        },
    );
    st.reaped.remove(&id);
    capture(
        app,
        id,
        activity::START,
        (turns + 1).to_string(),
        crate::app::now(),
    );
    let exited = Arc::new(AtomicBool::new(false));
    let (mut tracker, stream) = if turn.stream {
        let (output, input) = input::track();
        (Some(output), Some(input))
    } else {
        (None, None)
    };
    let writer = turn
        .input
        .take()
        .zip(child.stdin.take())
        .map(|(text, stdin)| {
            let app = app.clone();
            let input = input::Input {
                stdin,
                stream,
                exited: exited.clone(),
            };
            let notifications = std::mem::take(&mut turn.notifications);
            let delivery = std::mem::take(&mut turn.delivery);
            thread::spawn(move || input.deliver(&app, id, text, notifications, delivery))
        });
    let app = app.clone();
    thread::spawn(move || {
        let done = Arc::new(AtomicBool::new(false));
        let events = Arc::new(std::sync::Mutex::new(()));
        let side = {
            let (app, harness, done, events) =
                (app.clone(), harness.clone(), done.clone(), events.clone());
            thread::spawn(move || {
                follow_side_file(&app, id, &harness, session, side_file, &done, &events)
            })
        };
        let out = child.stdout.take();
        // Reap independently of stdout: a descendant can otherwise keep its
        // inherited pipe open after the harness exits and stall a handoff forever.
        let waiter = {
            let app = app.clone();
            thread::spawn(move || {
                let ok = child.wait().map(|s| s.success()).unwrap_or(false);
                exited.store(true, Ordering::Release);
                let ended_at = crate::app::now();
                cleanup_ended_turn(&app, id, pid, ok, false);
                (ok, ended_at)
            })
        };
        if let Some(out) = out {
            let mut reader = BufReader::new(out);
            let mut line = Vec::new();
            loop {
                line.clear();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        let _events = events.lock().unwrap_or_else(|e| e.into_inner());
                        stdout_line(&app, id, &harness, &model, &line, tracker.as_mut());
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        app.issue(crate::issues::OUTPUT, Some(id))
                            .record(serde_json::json!({"io_kind":format!("{:?}",e.kind())}));
                        app.report_agent_error(
                            id,
                            format_args!("could not read harness output: {e}"),
                        );
                        break;
                    }
                }
            }
        }
        drop(tracker);
        let (ok, ended_at) = waiter.join().unwrap_or_else(|_| (false, crate::app::now()));
        let exit_error = (!ok)
            .then(|| last_line(&log_path(&app, id, "err"), err_from))
            .flatten();
        done.store(true, Ordering::SeqCst);
        let _ = side.join();
        cleanup_ended_turn(&app, id, pid, ok, true);
        let written = writer.is_none_or(|handle| handle.join().unwrap_or(false));
        let ok = ok && written;
        let exit_error = exit_error.or_else(|| {
            (!written).then(|| "could not deliver the complete turn prompt".to_string())
        });
        capture(
            &app,
            id,
            activity::END,
            if ok { "ended" } else { "ended with an error" },
            ended_at,
        );
        if let Err(e) = app.activity.finish(id) {
            app.issue(crate::issues::ACTIVITY, Some(id))
                .record(serde_json::json!({"phase":"finish","status":e.0}));
            app.report_agent_error(id, format_args!("could not close activity log: {}", e.1));
        }
        let mut last_error = None;
        while let Err(e) = app.turn_ended(id, pid, ok, exit_error.as_deref()) {
            if last_error.as_deref() != Some(e.1.as_str()) {
                app.issue(crate::issues::EXIT, Some(id))
                    .record(serde_json::json!({"status":e.0}));
                app.report_agent_error(
                    id,
                    format_args!("couldn't save turn exit; retrying: {}", e.1),
                );
                last_error = Some(e.1);
            }
            thread::sleep(Duration::from_secs(1));
        }
        app.issue(crate::issues::EXIT, Some(id)).resolved();
        app.capture_agent_metrics(id, true);
    });
}

/// Only unfinished idle success may keep owned background tools.
fn cleanup_ended_turn(app: &Arc<App>, id: i64, pid: u32, ok: bool, drained: bool) {
    let mut st = app.lock();
    let current = st.procs.get(&id).is_some_and(|p| p.pid == pid);
    if current {
        st.reaped.insert(id);
    }
    // A completion may still arrive from either stream and resolve diagnostics.
    let kill = st.procs.get(&id).is_some_and(|p| {
        p.pid == pid
            && (!ok
                || p.failure.is_some()
                || (drained && p.failure_reason().is_some())
                || p.stopping)
    });
    let finishing = current
        && st
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_handoffs WHERE agent_id=?1)
                OR EXISTS(SELECT 1 FROM agent_continuations WHERE agent_id=?1)
                OR EXISTS(SELECT 1 FROM agents WHERE id=?1 AND (done_req=1 OR rest='done'))",
                [id],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(true);
    if (kill || finishing)
        && let Err(error) = app.finish_stop(&mut st, id, "turn", None)
    {
        app.issue(crate::issues::CLEANUP, Some(id))
            .record(serde_json::json!({"operation":"turn","status":error.0}));
        app.report_agent_error(
            id,
            format_args!("couldn't begin owned-tool cleanup: {}", error.1),
        );
    }
}

/// The last non-empty line written to a file after `from` bytes.
fn last_line(path: &PathBuf, from: u64) -> Option<String> {
    let mut f = File::open(path).ok()?;
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let line = text.lines().rev().find(|l| !l.trim().is_empty())?;
    Some(line.chars().take(300).collect())
}

fn apply(app: &Arc<App>, id: i64, harness: &str, asked: &str, ev: Event) {
    let r = match ev {
        Event::Session(s) => app.set_session(id, &s),
        Event::Tokens(usage) => app.record_tokens(id, usage),
        Event::Context(n) => app.record_context(id, n),
        Event::Usage {
            win,
            used_pct,
            resets_at,
        } => app.record_usage(harness, &win, used_pct, resets_at),
        Event::Failed(reason) => app.fail_turn_detail(id, reason),
        Event::Diagnostic(reason) => app.diagnose_turn_detail(id, reason),
        Event::TurnCompleted => app.complete_turn(id),
        Event::ModelSwitched(reason) => app.fail_and_stop(id, &reason),
        Event::LimitHit(text) => app.limit_hit(id, &text),
        Event::WindowLimitHit { win, text } => app.window_limit_hit(id, &win, &text),
        Event::Model(m) => app.check_model(id, asked, &m),
    };
    if let Err(e) = r {
        app.issue(crate::issues::EVENT, Some(id))
            .record(serde_json::json!({"phase":"event","status":e.0}));
        app.report_agent_error(id, format_args!("{}", e.1));
    }
}

#[derive(Default)]
struct BackupReport {
    last_error: String,
    last_report: Option<Instant>,
    consecutive: u32,
}
impl BackupReport {
    fn failure(&mut self, error: &std::io::Error, finished: bool, now: Instant) -> Option<u32> {
        self.consecutive = self.consecutive.saturating_add(1);
        let message = error.to_string();
        let report = finished
            || message != self.last_error
            || self
                .last_report
                .is_none_or(|at| now.duration_since(at) >= Duration::from_secs(300));
        self.last_error = message;
        if report {
            self.last_report = Some(now);
            Some(self.consecutive)
        } else {
            None
        }
    }
    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Some harnesses write usage to a file instead of stdout. Read it while the turn runs.
/// On a resumed session the file already holds earlier turns, so start at its end.
fn follow_side_file(
    app: &Arc<App>,
    id: i64,
    harness: &str,
    mut session: Option<String>,
    initial: Option<SideFileStart>,
    done: &AtomicBool,
    events: &std::sync::Mutex<()>,
) {
    let (mut path, mut pos, mut identity) = initial.map_or((None, 0, None), |start| {
        (Some(start.path), start.pos, start.identity)
    });
    let mut file_was_missing = false;
    let mut partial = Vec::new();
    let mut backup_at = None;
    let mut backup_report = BackupReport::default();
    let mut unknown_shapes = NativeShapeSampler::default();
    let (project_path, turn) = {
        let st = app.lock();
        (
            st.project(1).ok().map(|(_, path)| path),
            st.db
                .query_row("SELECT turns FROM agents WHERE id=?", [id], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap_or_default(),
        )
    };
    let report_read_error = |error: &crate::app::Fail| {
        app.issue(crate::issues::NATIVE_READ, Some(id))
            .turn(turn)
            .record(serde_json::json!({"status":error.0,"provider":harness}));
        app.report_agent_error(
            id,
            format_args!("couldn't check native session: {}", error.1),
        );
    };
    'follow: loop {
        let finished = done.load(Ordering::SeqCst);
        flush_capture(app, id);
        let current = match current_session(app, id) {
            Ok(session) => session,
            Err(error) => {
                report_read_error(&error);
                if finished {
                    return;
                }
                thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        if session != current {
            session = current;
            path = None;
            pos = 0;
            identity = None;
            file_was_missing = false;
            partial.clear();
            backup_at = None;
            backup_report.reset();
        }
        if path.is_none() {
            path = session
                .as_deref()
                .and_then(|s| harness::side_file(harness, s));
        }
        if let Some(p) = &path
            && let Ok(mut f) = File::open(p)
            && let Ok(metadata) = f.metadata()
        {
            let current_identity = (metadata.dev(), metadata.ino());
            let changed = file_was_missing
                || identity.is_some_and(|old| old != current_identity)
                || metadata.len() < pos;
            if changed {
                // The new bytes may include old observations. Start at its end and
                // retain only subsequent appends; a warning records the gap.
                let old_pos = pos;
                pos = metadata.len();
                partial.clear();
                let _events = events.lock().unwrap_or_else(|e| e.into_inner());
                match current_session(app, id) {
                    Ok(current) if current == session => {}
                    Ok(_) => continue 'follow,
                    Err(error) => {
                        report_read_error(&error);
                        drop(_events);
                        if finished {
                            return;
                        }
                        thread::sleep(Duration::from_secs(1));
                        continue 'follow;
                    }
                }
                app.issue(crate::issues::NATIVE_GAP, Some(id))
                    .turn(turn)
                    .session(session.as_deref())
                    .subject(&crate::paging::fingerprint(session.as_deref().unwrap_or_default()))
                    .record(serde_json::json!({"provider":harness,"previous_offset":old_pos,
                        "skipped_bytes":pos,"identity_changed":identity.is_some_and(|old| old != current_identity)}));
                let message = format!(
                    "Native transcript changed at offset {old_pos}. Skipped {pos} existing bytes to avoid replay. Usage and diagnostics may be incomplete."
                );
                let warning = serde_json::json!({"type":"event_msg","payload":{"type":"error","message":message}});
                capture(
                    app,
                    id,
                    activity::SIDE,
                    warning.to_string(),
                    crate::app::now(),
                );
                app.report_agent_error(id, format_args!("{message}"));
            }
            identity = Some(current_identity);
            file_was_missing = false;
            if f.seek(SeekFrom::Start(pos)).is_ok() {
                let mut reader = BufReader::new(f);
                while native_line_ready(&mut reader, &mut partial, &mut pos, finished) {
                    let applied = match session.as_deref() {
                        Some(session) => apply_side_line_with_shapes(
                            app,
                            id,
                            harness,
                            session,
                            String::from_utf8_lossy(&partial).trim_end(),
                            events,
                            &mut unknown_shapes,
                        ),
                        None => Ok(false),
                    };
                    match applied {
                        Ok(true) => {
                            partial.clear();
                        }
                        Ok(false) => {
                            partial.clear();
                            continue 'follow;
                        }
                        Err(error) => {
                            report_read_error(&error);
                            if finished {
                                return;
                            }
                            thread::sleep(Duration::from_secs(1));
                            continue 'follow;
                        }
                    }
                }
            }
        } else if path.is_some() {
            file_was_missing |= identity.is_some();
        }
        if let (Some(session), Some(project)) = (session.as_deref(), project_path.as_deref())
            && (finished
                || backup_at.is_none_or(|at: Instant| at.elapsed() >= Duration::from_secs(30)))
        {
            backup_at = Some(Instant::now());
            match crate::native_backup::capture_session(
                &app.home,
                id,
                harness,
                session,
                project,
                path.as_deref(),
                finished,
            ) {
                Ok(notice) => {
                    backup_report.reset();
                    let key = crate::paging::fingerprint(session);
                    app.issue(crate::issues::NATIVE_BACKUP, Some(id))
                        .subject(&key)
                        .resolved();
                    if finished {
                        app.issue(crate::issues::NATIVE_FINAL, Some(id))
                            .subject(&key)
                            .resolved();
                    }
                    if let Some(change) = notice {
                        // The backup transaction has committed. The incident is a pointer
                        // to the retained evidence, never a second copy of its contents.
                        app.issue(crate::issues::NATIVE_REWRITE, Some(id))
                            .turn(turn)
                            .session(Some(session))
                            .subject(&format!("{}-{}", key, change.revision))
                            .record(
                                serde_json::json!({"provider":harness,"revision":change.revision,
                                "previous":change.previous,"changes":change.changes,"change_id":change.change_id,
                                "first_difference":change.first_difference,"kind":change.kind}),
                            );
                        app.report_agent_error(id,format_args!(
                            "native backup: earlier content changed, retained revisions {} and {} for review",
                            change.previous,change.revision));
                    }
                }
                Err(e) => {
                    if let Some(consecutive) = backup_report.failure(&e, finished, Instant::now()) {
                        let kind = if finished {
                            crate::issues::NATIVE_FINAL
                        } else {
                            crate::issues::NATIVE_BACKUP
                        };
                        let mut facts = crate::native_backup::change_evidence(&e)
                            .unwrap_or_else(|| serde_json::json!({}));
                        facts["provider"] = serde_json::json!(harness);
                        facts["io_kind"] = serde_json::json!(format!("{:?}", e.kind()));
                        facts["consecutive"] = serde_json::json!(consecutive);
                        app.issue(kind, Some(id))
                            .turn(turn)
                            .session(Some(session))
                            .subject(&crate::paging::fingerprint(session))
                            .record(facts);
                        app.report_agent_error(
                            id,
                            format_args!(
                                "native backup: {e} ({} checkpoint, {consecutive} failed in a row)",
                                if finished { "final" } else { "periodic" }
                            ),
                        );
                    }
                }
            }
        }
        if finished {
            return;
        }
        thread::sleep(Duration::from_secs(1));
    }
}

// Keep an unfinished line across polls and a finished line until it has been applied.
fn native_line_ready(
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
    pos: &mut u64,
    finished: bool,
) -> bool {
    if !line.ends_with(b"\n") {
        let before = line.len();
        let result = reader.read_until(b'\n', line);
        *pos += (line.len() - before) as u64;
        if result.is_err() {
            return false;
        }
    }
    line.ends_with(b"\n") || (finished && !line.is_empty())
}

fn current_session(app: &App, id: i64) -> R<Option<String>> {
    Ok(app
        .lock()
        .db
        // Claude gets an ID before process startup. It is not a transcript until
        // the provider confirms the session, just as for resume eligibility.
        .query_row(
            "SELECT CASE WHEN session_started=1 THEN session_id END FROM agents WHERE id=?1",
            [id],
            |row| row.get(0),
        )?)
}

const MAX_NATIVE_SHAPES_PER_TURN: usize = 32;

#[derive(Default)]
struct NativeShapeSampler {
    seen: HashSet<String>,
    overflow: bool,
}

impl NativeShapeSampler {
    fn record(&mut self, app: &App, id: i64, shape: String) {
        if self.seen.contains(&shape) {
            return;
        }
        let shape = if self.seen.len() < MAX_NATIVE_SHAPES_PER_TURN {
            self.seen.insert(shape.clone());
            shape
        } else if !self.overflow {
            self.overflow = true;
            "overflow".into()
        } else {
            return;
        };
        let sample = serde_json::json!({"type":"native_shape_sample","shape":shape});
        capture(
            app,
            id,
            activity::SIDE,
            sample.to_string(),
            crate::app::now(),
        );
    }
}

fn apply_side_line_with_shapes(
    app: &Arc<App>,
    id: i64,
    harness: &str,
    session: &str,
    line: &str,
    events: &std::sync::Mutex<()>,
    unknown_shapes: &mut NativeShapeSampler,
) -> R<bool> {
    // Match stdout's gate->application lock order: a confirmed session change
    // cannot interleave with an already-read old session's state mutations.
    let _events = events.lock().unwrap_or_else(|error| error.into_inner());
    if current_session(app, id)?.as_deref() != Some(session) {
        return Ok(false);
    }
    let value = serde_json::from_str::<serde_json::Value>(line).ok();
    let events = value
        .as_ref()
        .map(|v| harness::parse_event(harness, v))
        .unwrap_or_default();
    if harness == "codex" && events.is_empty() {
        match value.as_ref() {
            Some(v) => {
                if let Some(shape) = activity::unknown_native_shape(v) {
                    unknown_shapes.record(app, id, shape);
                }
            }
            None => unknown_shapes.record(app, id, "non-json".into()),
        }
    }
    if events.iter().any(|e| {
        matches!(
            e,
            Event::Diagnostic(_)
                | Event::ModelSwitched(_)
                | Event::Failed(_)
                | Event::WindowLimitHit { .. }
                | Event::LimitHit(_)
        )
    }) {
        capture(app, id, activity::SIDE, line, crate::app::now());
    }
    for ev in events {
        if !matches!(ev, Event::Session(_)) {
            let asked = app
                .lock()
                .procs
                .get(&id)
                .map(|p| p.model.clone())
                .unwrap_or_default();
            apply(app, id, harness, &asked, ev);
        }
    }
    Ok(true)
}

#[cfg(test)]
fn apply_side_line(
    app: &Arc<App>,
    id: i64,
    harness: &str,
    session: &str,
    line: &str,
    events: &std::sync::Mutex<()>,
) -> R<bool> {
    apply_side_line_with_shapes(
        app,
        id,
        harness,
        session,
        line,
        events,
        &mut NativeShapeSampler::default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::now;
    use std::sync::Mutex;

    #[test]
    fn native_backup_failures_report_first_periodic_and_final_attempts() {
        let mut report = BackupReport::default();
        let start = Instant::now();
        let changed = std::io::Error::new(std::io::ErrorKind::WouldBlock, "source changed");
        assert_eq!(report.failure(&changed, false, start), Some(1));
        assert_eq!(
            report.failure(&changed, false, start + Duration::from_secs(30)),
            None
        );
        assert_eq!(
            report.failure(&changed, false, start + Duration::from_secs(301)),
            Some(3)
        );
        assert_eq!(
            report.failure(&changed, true, start + Duration::from_secs(302)),
            Some(4)
        );
        report.reset();
        assert_eq!(
            report.failure(&changed, false, start + Duration::from_secs(303)),
            Some(1)
        );
        let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "read denied");
        assert_eq!(
            report.failure(&denied, false, start + Duration::from_secs(304)),
            Some(2)
        );
    }

    #[test]
    fn native_lines_resume_partial_reads_and_retry_delivery_without_skipping() {
        let (mut line, mut pos) = (Vec::new(), 0);
        let mut first = b"one\ntw".as_slice();
        assert!(native_line_ready(&mut first, &mut line, &mut pos, false));
        assert_eq!((&line[..], pos), (&b"one\n"[..], 4));
        assert!(native_line_ready(&mut first, &mut line, &mut pos, false));
        assert_eq!(first, b"tw");
        line.clear();
        assert!(!native_line_ready(&mut first, &mut line, &mut pos, false));
        assert_eq!(pos, 6);
        let mut next = b"o\nthree\n".as_slice();
        for expected in [b"two\n".as_slice(), b"three\n"] {
            assert!(native_line_ready(&mut next, &mut line, &mut pos, false));
            assert_eq!(line, expected);
            line.clear();
        }
        assert!(!native_line_ready(&mut next, &mut line, &mut pos, false));
        assert_eq!(pos, 14);

        let mut tail = b"final".as_slice();
        assert!(!native_line_ready(&mut tail, &mut line, &mut pos, false));
        assert!(native_line_ready(&mut tail, &mut line, &mut pos, true));
        assert_eq!((&line[..], pos), (&b"final"[..], 19));
        line.clear();
        assert!(!native_line_ready(&mut tail, &mut line, &mut pos, true));
    }

    #[test]
    fn native_follower_skips_rewritten_prefixes_and_resumes_new_appends() {
        const FIXTURE: &str = "ACOM_NATIVE_VERSION_TEST_DIR";
        let Some(home) = std::env::var_os(FIXTURE).map(PathBuf::from) else {
            let home =
                std::env::temp_dir().join(format!("acom-native-version-{}", harness::new_uuid()));
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "run::tests::native_follower_skips_rewritten_prefixes_and_resumes_new_appends",
                    "--nocapture",
                ])
                .env(FIXTURE, &home)
                .env("CODEX_HOME", home.join("codex"))
                .env("ACOM_HOME", home.join("state"))
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(home);
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };
        let sessions = home.join("codex/sessions/2026/01/01");
        std::fs::create_dir_all(&sessions).unwrap();
        let native = sessions.join("rollout-synthetic-version.jsonl");
        let usage = |input| {
            serde_json::json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":input,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":0}}}}).to_string()
        };
        let prefix = format!("{}\n", usage(10));
        std::fs::write(
            &native,
            format!("{prefix}{{\"incomplete\":{}", " ".repeat(400)),
        )
        .unwrap();
        let app = test_app(0);
        std::fs::create_dir_all(app.home.join("logs")).unwrap();
        app.set_session(1, "synthetic-version").unwrap();
        app.record_tokens(
            1,
            crate::harness::TokenUsage {
                source: crate::harness::TokenSource::CodexSession { finalized: false },
                counts: [Some(10), Some(0), Some(0), Some(0)],
                total: Some(10),
            },
        )
        .unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let events = Arc::new(Mutex::new(()));
        let follower = {
            let (app, done, events, native) =
                (app.clone(), done.clone(), events.clone(), native.clone());
            thread::spawn(move || {
                follow_side_file(
                    &app,
                    1,
                    "codex",
                    Some("synthetic-version".into()),
                    Some(SideFileStart::new(native, Some(prefix.len() as u64))),
                    &done,
                    &events,
                )
            })
        };
        let warnings = || {
            app.activity.flush(1).unwrap();
            activity::page(
                &activity::path(&app.home, 1),
                None,
                None,
                20,
                16000,
                true,
                None,
            )
            .unwrap()["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| {
                    row["title"]
                        .as_str()
                        .unwrap_or("")
                        .contains("Native transcript changed")
                })
                .count()
        };
        let wait = |check: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(4);
            while Instant::now() < deadline {
                if check() {
                    return true;
                }
                thread::sleep(Duration::from_millis(20));
            }
            false
        };
        // Let the follower collect the old unfinished line before it is shortened.
        thread::sleep(Duration::from_millis(1100));
        std::fs::write(&native, format!("{}\n", usage(500))).unwrap();
        let shortened = wait(&|| warnings() == 1);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&native)
            .unwrap()
            .write_all(format!("{}\n", usage(12)).as_bytes())
            .unwrap();
        let resumed = wait(&|| app.agent_view_for(1, None).unwrap()["fresh_in"] == 12);
        let replacement = native.with_extension("replacement");
        std::fs::write(&replacement, format!("{}\n", usage(700))).unwrap();
        std::fs::rename(&replacement, &native).unwrap();
        let replaced = wait(&|| warnings() == 2);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&native)
            .unwrap()
            .write_all(format!("{}\n", usage(13)).as_bytes())
            .unwrap();
        let resumed_after_replace =
            wait(&|| app.agent_view_for(1, None).unwrap()["fresh_in"] == 13);
        done.store(true, Ordering::SeqCst);
        follower.join().unwrap();
        // A resumed turn can replace the file before its follower thread starts.
        let start = SideFileStart::new(native.clone(), None);
        std::fs::write(&replacement, format!("{}\n", usage(900))).unwrap();
        std::fs::rename(&replacement, &native).unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let follower = {
            let (app, done, events) = (app.clone(), done.clone(), events.clone());
            thread::spawn(move || {
                follow_side_file(
                    &app,
                    1,
                    "codex",
                    Some("synthetic-version".into()),
                    Some(start),
                    &done,
                    &events,
                )
            })
        };
        let replaced_before_start = wait(&|| warnings() == 3);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&native)
            .unwrap()
            .write_all(format!("{}\n", usage(14)).as_bytes())
            .unwrap();
        let resumed_after_prestart_replace =
            wait(&|| app.agent_view_for(1, None).unwrap()["fresh_in"] == 14);
        done.store(true, Ordering::SeqCst);
        follower.join().unwrap();
        let issues = app
            .issues
            .list(Default::default(), "all", Default::default())
            .unwrap();
        let gap = issues["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["code"] == "native.gap")
            .expect("the reader must flag skipped observations in Issues");
        assert_eq!(gap["occurrences"], 3);
        assert_eq!(gap["session"], "synthetic-version");
        assert_eq!(gap["details"]["skipped_bytes"], usage(900).len() as u64 + 1);
        assert!(shortened, "shortening did not produce a visible warning");
        assert!(resumed, "new append after shortening was not observed");
        assert!(replaced, "replacement did not produce a separate warning");
        assert!(
            resumed_after_replace,
            "new append after replacement was not observed"
        );
        assert!(
            replaced_before_start,
            "pre-start replacement was not detected"
        );
        assert!(
            resumed_after_prestart_replace,
            "new append after pre-start replacement was not observed"
        );
        assert!(app.lock().procs[&1].failure.is_none());
    }

    #[test]
    fn captured_activity_preserves_diagnostics_and_classifies_new_events() {
        let app = test_app(0);
        std::fs::create_dir_all(app.home.join("logs")).unwrap();
        stdout_line(
            &app,
            1,
            "codex",
            "test",
            r#"{"type":"error","message":"captured failure"}"#,
            None,
        );
        stdout_line(
            &app,
            1,
            "codex",
            "test",
            r#"{"type":"future.feature","text":"raw only"}"#,
            None,
        );
        flush_capture(&app, 1);
        let path = activity::path(&app.home, 1);
        let page = activity::page(&path, None, None, 40, 16000, false, None).unwrap();
        assert_eq!(page["items"][0]["title"], "captured failure");
        assert_eq!(page["items"][1]["kind"], "unknown");
        assert!(
            activity::coverage(&path)
                .unwrap()
                .to_string()
                .contains("future.feature")
        );
        assert_eq!(
            app.lock().procs[&1].diagnostic.as_ref().unwrap().message,
            "captured failure"
        );
        std::fs::remove_dir_all(&app.home).unwrap();
    }

    #[test]
    fn native_only_unknown_event_is_visible_to_offline_coverage_without_payload() {
        let app = test_app(0);
        std::fs::create_dir_all(app.home.join("logs")).unwrap();
        app.set_session(1, "native-shape-test").unwrap();
        let events = Mutex::new(());
        assert!(apply_side_line(
            &app,
            1,
            "codex",
            "native-shape-test",
            r#"{"type":"turn_context","payload":{"model":"gpt-6-sol","text":"private known body"}}"#,
            &events,
        ).unwrap());
        assert!(
            apply_side_line(
                &app,
                1,
                "codex",
                "native-shape-test",
                r#"{"type":"response_item","payload":{"text":"private response body"}}"#,
                &events,
            )
            .unwrap()
        );
        assert!(apply_side_line(
            &app,
            1,
            "codex",
            "native-shape-test",
            r#"{"type":"event_msg","payload":{"type":"future_notice","text":"private synthetic body"}}"#,
            &events,
        ).unwrap());
        app.activity.flush(1).unwrap();
        let log = activity::path(&app.home, 1);
        activity::validate_snapshot(&log).unwrap();
        let rows = activity::coverage(&log).unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert!(rows.as_array().unwrap().iter().any(|r| r["event"]
            == "codex/native_shape_sample/event_msg/future_notice"
            && r["unknown"] == 1));
        let page = activity::page(&log, None, None, 20, 16000, false, None).unwrap();
        assert_eq!(page["items"][0]["has_detail"], false);
        let mut exported = Vec::new();
        activity::export_stdout(&log, &mut exported).unwrap();
        assert!(exported.is_empty());
        let db = rusqlite::Connection::open(&log).unwrap();
        let (size, data): (usize, Vec<u8>) = db
            .query_row("SELECT size,data FROM frames LIMIT 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        let raw = crate::compression::decompress(&data, size).unwrap();
        assert!(
            !raw.windows(b"private synthetic body".len())
                .any(|w| w == b"private synthetic body")
        );
        assert!(
            !raw.windows(b"private known body".len())
                .any(|w| w == b"private known body")
        );
        assert!(
            !raw.windows(b"private response body".len())
                .any(|w| w == b"private response body")
        );
        std::fs::remove_dir_all(&app.home).unwrap();
    }

    #[test]
    fn native_shape_samples_are_bounded_and_deduplicated_per_turn() {
        let app = test_app(0);
        std::fs::create_dir_all(app.home.join("logs")).unwrap();
        app.set_session(1, "native-shape-test").unwrap();
        let events = Mutex::new(());
        let mut shapes = NativeShapeSampler::default();
        for i in 0..40 {
            let line = serde_json::json!({"type":"event_msg","payload":{"type":format!("future_{i}"),"text":"private synthetic body"}}).to_string();
            apply_side_line_with_shapes(
                &app,
                1,
                "codex",
                "native-shape-test",
                &line,
                &events,
                &mut shapes,
            )
            .unwrap();
        }
        apply_side_line_with_shapes(
            &app,
            1,
            "codex",
            "native-shape-test",
            r#"{"type":"event_msg","payload":{"type":"future_0"}}"#,
            &events,
            &mut shapes,
        )
        .unwrap();
        let log = activity::path(&app.home, 1);
        let db = rusqlite::Connection::open(&log).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM frames", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        app.activity.flush(1).unwrap();
        let rows = activity::coverage(&log).unwrap();
        assert_eq!(
            rows.as_array().unwrap().len(),
            MAX_NATIVE_SHAPES_PER_TURN + 1
        );
        assert!(
            rows.as_array()
                .unwrap()
                .iter()
                .any(|r| r["event"] == "codex/native_shape_sample/overflow" && r["unknown"] == 1)
        );
        assert_eq!(shapes.seen.len(), MAX_NATIVE_SHAPES_PER_TURN);
        std::fs::remove_dir_all(&app.home).unwrap();
    }

    #[test]
    fn resumed_side_file_keeps_events_appended_before_the_follower_starts() {
        const FIXTURE: &str = "ACOM_NATIVE_BASELINE_TEST_DIR";
        // Give this fixture its own environment: other parallel tests must not
        // observe its CODEX_HOME or client directory.
        let Some(home) = std::env::var_os(FIXTURE).map(PathBuf::from) else {
            let home =
                std::env::temp_dir().join(format!("acom-native-test-{}", harness::new_uuid()));
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "run::tests::resumed_side_file_keeps_events_appended_before_the_follower_starts",
                    "--nocapture",
                ])
                .env(FIXTURE, &home)
                .env("CODEX_HOME", home.join("codex"))
                .env("ACOM_HOME", home.join("state"))
                .env("PATH", home.join("bin"))
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&home);
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };
        use std::os::unix::fs::PermissionsExt;
        struct OwnedGroup(u32);
        impl Drop for OwnedGroup {
            fn drop(&mut self) {
                kill_group(self.0, libc::SIGKILL);
            }
        }
        let bin = home.join("bin");
        let sessions = home.join("codex/sessions/2026/10/08");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        let native = sessions.join("rollout-native-audit-session.jsonl");
        std::fs::write(&native, "{}\n{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"old text must not be replayed\"}}\n{\"type\":\"item.completed\",\"item\":{\"type\":\"command_execution\",\"command\":\"old tool must not be replayed\"}}\n").unwrap();
        let wrote = home.join("native-wrote");
        let event = serde_json::json!({
            "type":"event_msg", "payload":{
                "type":"token_count",
                "info":{"total_token_usage":{"input_tokens":300,"cached_input_tokens":100,"output_tokens":50},"last_token_usage":{"total_tokens":123}},
                "rate_limits":{"primary":{"used_percent":98,"window_minutes":300,"resets_at":now()+3600}}
            }
        });
        let text = serde_json::json!({"type":"item.completed","item":{"type":"agent_message","text":"current stdout message"}});
        let tool = serde_json::json!({"type":"item.completed","item":{"type":"command_execution","command":"current stdout tool"}});
        let session =
            serde_json::json!({"type":"thread.started","thread_id":"native-audit-session"});
        let tokens = serde_json::json!({"type":"turn.completed","usage":{"input_tokens":20,"output_tokens":2}});
        let quote =
            |p: &std::path::Path| format!("'{}'", p.display().to_string().replace('\'', "'\\''"));
        let client = bin.join("codex");
        std::fs::write(&client, format!(
            "#!/bin/sh\nwhile IFS= read -r task; do :; done\nprintf '%s\\n' '{event}' '{text}' '{tool}' >> {}\n: > {}\nprintf '%s\\n' '{session}' '{text}' '{tool}' '{tokens}'\n",
            quote(&native), quote(&wrote)
        )).unwrap();
        std::fs::set_permissions(&client, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut app = App::open(home.join("state"), "http://127.0.0.1:0".into()).unwrap();
        Arc::get_mut(&mut app).unwrap().exe = bin.join("acom");
        let project = app.add_project(home.to_str().unwrap(), "test").unwrap()["id"]
            .as_i64()
            .unwrap();
        let mut st = app.lock();
        st.db.execute(
            "INSERT INTO agents(id,project,name,task,harness,model,effort,state,session_id,session_started,launched_by,launched_at)
             VALUES(1,?1,'a','t','codex','gpt-6-sol','medium','idle','native-audit-session',1,0,0)",
            [project],
        ).unwrap();
        start_turn(&app, &mut st, 1, "isolated fake resumed turn", None).unwrap();
        let _worker = OwnedGroup(st.procs[&1].pid);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        // Holding the normal start mutex keeps the follower from initializing
        // until the client has definitely written this turn's native events.
        while !wrote.exists() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            wrote.exists(),
            "fake client did not write its native events"
        );
        drop(st);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !app.lock().procs.is_empty() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        let st = app.lock();
        assert!(st.procs.is_empty(), "fake turn did not finish");
        assert_eq!(
            st.db
                .query_row(
                    "SELECT value FROM context_observations WHERE agent_id=1",
                    [],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
            "123"
        );
        assert_eq!(st.used_pct("codex").unwrap(), Some(98.0));
        let output = activity::page(
            &activity::path(&app.home, 1),
            None,
            None,
            100,
            16000,
            false,
            None,
        )
        .unwrap();
        let titles = output["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["title"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            titles,
            [
                "Turn 1 started",
                "Turn prompt",
                "current stdout message",
                "shell: current stdout tool",
                "Provider reply finished",
                "Turn 1 ended"
            ]
        );
    }

    fn test_app(pid: u32) -> Arc<App> {
        let home = std::env::temp_dir().join(format!("acom-worker-test-{}", harness::new_uuid()));
        let app = App::open(home, String::new()).unwrap();
        {
            let mut st = app.lock();
            st.db.execute_batch("INSERT INTO projects(id,path,name,created_at) VALUES(1,'/synthetic','Synthetic',0);
                INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(1,1,'Worker','Synthetic task','codex','gpt-6-sol','medium','working',0,0)").unwrap();
            st.procs.insert(
                1,
                Proc {
                    pid,
                    stopping: false,
                    model: "gpt-6-sol".into(),
                    effort: "medium".into(),
                    failure: None,
                    diagnostic: None,
                    completed: false,
                },
            );
        }
        app
    }
    #[test]
    fn old_session_events_are_fenced_by_the_same_gate_as_confirmed_stdout_sessions() {
        let app = test_app(0);
        app.set_session(1, "old-session").unwrap();
        app.record_tokens(
            1,
            crate::harness::TokenUsage {
                source: crate::harness::TokenSource::CodexSession { finalized: false },
                counts: [Some(10), Some(0), Some(0), Some(0)],
                total: Some(10),
            },
        )
        .unwrap();
        let events = Arc::new(Mutex::new(()));
        let changing = events.lock().unwrap();
        let stale = {
            let (app, events) = (app.clone(), events.clone());
            thread::spawn(move || {
                for line in [
                    r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":500,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":0}}}}"#,
                    r#"{"type":"event_msg","payload":{"type":"task_complete","error":{"message":"Synthetic old-session failure"}}}"#,
                ] {
                    assert!(
                        !apply_side_line(&app, 1, "codex", "old-session", line, &events).unwrap()
                    );
                }
            })
        };
        app.set_session(1, "new-session").unwrap();
        app.record_tokens(
            1,
            crate::harness::TokenUsage {
                source: crate::harness::TokenSource::CodexSession { finalized: false },
                counts: [Some(2), Some(0), Some(0), Some(0)],
                total: Some(2),
            },
        )
        .unwrap();
        drop(changing);
        stale.join().unwrap();
        assert_eq!(app.agent_view_for(1, None).unwrap()["fresh_in"], 12);
        assert!(app.lock().procs[&1].failure.is_none());
        assert!(
            apply_side_line(
                &app,
                1,
                "codex",
                "new-session",
                r#"{"type":"thread.started","thread_id":"history-must-not-change-session"}"#,
                &events
            )
            .unwrap()
        );
        assert_eq!(
            current_session(&app, 1).unwrap().as_deref(),
            Some("new-session")
        );
    }

    #[test]
    fn native_follower_retargets_new_sessions_and_discards_old_partial_lines() {
        const FIXTURE: &str = "ACOM_NATIVE_RETARGET_TEST_DIR";
        let Some(home) = std::env::var_os(FIXTURE).map(PathBuf::from) else {
            let home =
                std::env::temp_dir().join(format!("acom-native-retarget-{}", harness::new_uuid()));
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact","run::tests::native_follower_retargets_new_sessions_and_discards_old_partial_lines","--nocapture"])
                .env(FIXTURE,&home).env("CODEX_HOME",home.join("codex")).env("ACOM_HOME",home.join("state"))
                .output().unwrap();
            let _ = std::fs::remove_dir_all(home);
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };
        let sessions = home.join("codex/sessions/2026/01/01");
        std::fs::create_dir_all(&sessions).unwrap();
        let usage = |input| {
            serde_json::json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":input,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":0}}}}).to_string()
        };
        let a = sessions.join("rollout-synthetic-native-a.jsonl");
        let b = sessions.join("rollout-synthetic-native-b.jsonl");
        std::fs::write(&a, format!("{}\n{{\"type\":\"", usage(10))).unwrap();
        std::fs::write(&b, format!("{}\n", usage(2))).unwrap();
        let app = test_app(0);
        app.set_session(1, "synthetic-native-a").unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let events = Arc::new(Mutex::new(()));
        let follower = {
            let (app, done, events) = (app.clone(), done.clone(), events.clone());
            thread::spawn(move || {
                follow_side_file(
                    &app,
                    1,
                    "codex",
                    Some("synthetic-native-a".into()),
                    Some(SideFileStart::new(a, Some(0))),
                    &done,
                    &events,
                )
            })
        };
        let wait = |expected| {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            loop {
                let actual = app.agent_view_for(1, None).unwrap()["fresh_in"]
                    .as_i64()
                    .unwrap_or(0);
                if actual == expected {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "expected {expected} tokens, observed {actual}"
                );
                thread::sleep(Duration::from_millis(5));
            }
        };
        wait(10);
        {
            let _events = events.lock().unwrap();
            app.set_session(1, "synthetic-native-b").unwrap();
        }
        wait(12);
        done.store(true, Ordering::SeqCst);
        follower.join().unwrap();
        assert_eq!(
            current_session(&app, 1).unwrap().as_deref(),
            Some("synthetic-native-b")
        );
    }

    #[test]
    fn a_preassigned_session_does_not_trigger_capture_before_provider_confirmation() {
        let app = test_app(0);
        app.lock().db.execute("UPDATE agents SET harness='claude',session_id='synthetic',session_started=0 WHERE id=1", []).unwrap();
        assert_eq!(current_session(&app, 1).unwrap(), None);
        app.set_session(1, "synthetic").unwrap();
        assert_eq!(
            current_session(&app, 1).unwrap().as_deref(),
            Some("synthetic")
        );
    }

    #[test]
    fn a_failed_session_lookup_is_not_an_absent_or_changed_session() {
        let app = test_app(0);
        assert_eq!(current_session(&app, 1).unwrap(), None);
        app.lock()
            .db
            .execute(
                "ALTER TABLE agents RENAME COLUMN session_id TO hidden_session",
                [],
            )
            .unwrap();
        assert!(current_session(&app, 1).is_err());
        assert!(
            apply_side_line(
                &app,
                1,
                "codex",
                "old-session",
                r#"{"type":"turn.failed","error":{"message":"Synthetic failure"}}"#,
                &Mutex::new(())
            )
            .is_err()
        );
        assert!(app.lock().procs[&1].failure.is_none());
    }

    struct StopWorker(Child);
    impl Drop for StopWorker {
        fn drop(&mut self) {
            if matches!(self.0.try_wait(), Ok(None)) {
                kill_group(self.0.id(), libc::SIGKILL);
            }
            let _ = self.0.wait();
        }
    }

    fn stop_test_app() -> Arc<App> {
        let mut app = test_app(0);
        let inner = Arc::get_mut(&mut app).unwrap();
        inner.url = format!("http://127.0.0.1:65530/stop-{}", harness::new_uuid());
        std::fs::create_dir_all(&inner.home).unwrap();
        inner.lock().procs.clear();
        app
    }

    fn stop_worker(
        app: &App,
        id: i64,
        url: &str,
        home: &Path,
        name: &str,
        resistant: bool,
    ) -> StopWorker {
        let ready = app.home.join(format!("{name}-ready"));
        let terms = app.home.join(format!("{name}-terms"));
        let script = if resistant {
            "trap '' TERM; printf ready > \"$2\"; exec /bin/sleep 30"
        } else {
            "trap 'printf t >> \"$1\"; exit' TERM; printf ready > \"$2\"; while :; do /bin/sleep 30; done"
        };
        let worker = StopWorker(
            std::process::Command::new("/bin/sh")
                .args(["-c", script, "stop-worker"])
                .arg(terms)
                .arg(&ready)
                .env("ACOM_ID", id.to_string())
                .env("ACOM_URL", url)
                .env("ACOM_HOME", home)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ready.exists() {
            assert!(
                Instant::now() < deadline,
                "stop worker did not become ready"
            );
            thread::sleep(Duration::from_millis(5));
        }
        worker
    }

    #[test]
    fn stop_tools_cleans_group_and_late_detached_tools_without_duplicate_term_or_foreign_signals() {
        let app = stop_test_app();
        let mut root = stop_worker(&app, 1, &app.url, &app.home, "root", false);
        let mut foreign_home = stop_worker(
            &app,
            1,
            &app.url,
            &app.home.join("foreign"),
            "foreign-home",
            false,
        );
        let mut foreign_url = stop_worker(
            &app,
            1,
            "http://127.0.0.1:1",
            &app.home,
            "foreign-url",
            false,
        );
        let mut unregistered = stop_worker(&app, 2, &app.url, &app.home, "unregistered", false);
        let mut stop =
            StopTools::new(&app, &HashSet::from([1]), &[(1, root.0.id())], &app.url).unwrap();
        let mut detached = stop_worker(&app, 1, &app.url, &app.home, "late-detached", false);
        stop.stop(&app).unwrap();
        assert!(root.0.try_wait().unwrap().is_some());
        assert!(detached.0.try_wait().unwrap().is_some());
        assert_eq!(
            std::fs::read_to_string(app.home.join("root-terms")).unwrap(),
            "t"
        );
        assert_eq!(
            std::fs::read_to_string(app.home.join("late-detached-terms")).unwrap(),
            "t"
        );
        assert!(foreign_home.0.try_wait().unwrap().is_none());
        assert!(foreign_url.0.try_wait().unwrap().is_none());
        assert!(unregistered.0.try_wait().unwrap().is_none());
        stop.stop(&app).unwrap();
        assert_eq!(
            std::fs::read_to_string(app.home.join("root-terms")).unwrap(),
            "t"
        );
        assert_eq!(
            std::fs::read_to_string(app.home.join("late-detached-terms")).unwrap(),
            "t"
        );
    }

    #[test]
    fn proc_stat_exit_race_is_missing_not_a_cleanup_failure() {
        let mut worker = StopWorker(
            std::process::Command::new("/bin/sleep")
                .arg("30")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()
                .unwrap(),
        );
        let pid = worker.0.id();
        assert!(process_identity(pid).unwrap().is_some());
        let mut stat = File::open(format!("/proc/{pid}/stat")).unwrap();
        worker.0.kill().unwrap();
        worker.0.wait().unwrap();
        // The process can exit after fs::read opens stat but before its read.
        let error = stat.read_to_end(&mut Vec::new()).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::ESRCH));
        assert!(process_gone(&error));
        assert!(process_identity(pid).unwrap().is_none());
        assert!(process_gone(&std::io::Error::from_raw_os_error(
            libc::ENOENT
        )));
        for code in [libc::EACCES, libc::EPERM, libc::EIO, libc::EINVAL] {
            assert!(!process_gone(&std::io::Error::from_raw_os_error(code)));
        }
    }

    #[test]
    fn stop_tools_remembers_live_identity_without_markers_and_rejects_reused_pid_generation() {
        let app = stop_test_app();
        let mut worker = stop_worker(
            &app,
            1,
            &app.url,
            &app.home.join("foreign"),
            "unmarked-proof",
            false,
        );
        let mut stop = StopTools::new(&app, &HashSet::from([1]), &[], &app.url).unwrap();
        let pid = worker.0.id();
        let start = process_identity(pid).unwrap().unwrap().start;
        // Model a captured worker whose environment markers are now absent.
        stop.tools.insert((pid, start), 1);
        assert!(!is_server_tool(pid, 1, &app.url, &app.home));
        assert!(stop.pending(&app).unwrap());
        assert!(
            !stop
                .wait(&app, Duration::from_millis(30), libc::SIGTERM)
                .unwrap()
        );
        assert!(worker.0.try_wait().unwrap().is_none());
        assert_eq!(stop.tools.get(&(pid, start)), Some(&1));
        stop.tools.remove(&(pid, start));
        stop.tools.insert((pid, start + 1), 1);
        assert!(!stop.pending(&app).unwrap());
        stop.signal(libc::SIGKILL).unwrap();
        assert!(worker.0.try_wait().unwrap().is_none());
        {
            let mut st = app.lock();
            st.procs.insert(
                1,
                Proc {
                    pid,
                    stopping: true,
                    model: "m".into(),
                    effort: "e".into(),
                    failure: None,
                    diagnostic: None,
                    completed: false,
                },
            );
        }
        assert!(stop.pending(&app).unwrap());
        app.lock().reaped.insert(1);
        assert!(!stop.pending(&app).unwrap());
    }

    #[test]
    fn stop_tools_force_kills_term_resistant_worker_with_a_bounded_wait() {
        use std::os::unix::process::ExitStatusExt;
        let app = stop_test_app();
        let mut worker = stop_worker(&app, 1, &app.url, &app.home, "resistant", true);
        let mut stop =
            StopTools::new(&app, &HashSet::from([1]), &[(1, worker.0.id())], &app.url).unwrap();
        let started = Instant::now();
        stop.stop(&app).unwrap();
        assert!(started.elapsed() >= Duration::from_secs(6));
        assert!(started.elapsed() < Duration::from_secs(9));
        assert!(worker.0.wait().unwrap().signal() == Some(libc::SIGKILL));
        assert!(!stop.pending(&app).unwrap());
    }

    #[test]
    fn stop_tools_never_signals_the_supervisors_group() {
        struct SingleWorker(Child);
        impl Drop for SingleWorker {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let app = stop_test_app();
        let mut worker = SingleWorker(
            std::process::Command::new("/bin/sleep")
                .arg("30")
                .env("ACOM_ID", "1")
                .env("ACOM_URL", &app.url)
                .env("ACOM_HOME", &app.home)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let supervisor_group = unsafe { libc::getpgrp() } as u32;
        assert_eq!(
            process_identity(worker.0.id()).unwrap().unwrap().group,
            supervisor_group
        );
        let mut stop = StopTools::new(
            &app,
            &HashSet::from([1]),
            &[(1, supervisor_group)],
            &app.url,
        )
        .unwrap();
        stop.stop(&app).unwrap();
        assert!(worker.0.try_wait().unwrap().is_some());
        assert!(
            !stop
                .signalled_groups
                .contains(&(supervisor_group, libc::SIGTERM))
        );
        assert!(
            !stop
                .signalled_groups
                .contains(&(supervisor_group, libc::SIGKILL))
        );
    }

    #[test]
    fn structured_failure_is_retained_without_ending_the_worker() {
        let app = test_app(0);
        for reason in ["stream disconnected", "duplicate failure"] {
            apply(&app, 1, "codex", "gpt-6-sol", Event::Failed(reason.into()));
        }
        let st = app.lock();
        let worker = st.procs.get(&1).unwrap();
        assert_eq!(
            worker
                .failure
                .as_ref()
                .map(|failure| failure.message.as_str()),
            Some("stream disconnected")
        );
        assert!(!worker.stopping);
        assert_eq!(
            st.db
                .query_row("SELECT state FROM agents WHERE id=1", [], |r| r
                    .get::<_, String>(0))
                .unwrap(),
            "working"
        );
    }

    #[test]
    fn recovered_codex_diagnostics_do_not_fail_a_completed_turn_in_either_source_order() {
        let diagnostic = r#"{"type":"error","message":"temporary transport interruption"}"#;
        let completed = r#"{"type":"turn.completed"}"#;
        for lines in [[diagnostic, completed], [completed, diagnostic]] {
            let app = test_app(0);
            for line in lines {
                for ev in harness::parse_line("codex", line) {
                    apply(&app, 1, "codex", "gpt-6-sol", ev);
                }
            }
            let st = app.lock();
            let worker = &st.procs[&1];
            assert!(worker.completed);
            assert!(worker.diagnostic.is_none());
            assert!(worker.failure_reason().is_none());
        }
    }

    #[test]
    fn terminal_codex_failure_is_not_masked_by_an_earlier_diagnostic() {
        let app = test_app(0);
        for line in [
            r#"{"type":"error","message":"temporary transport interruption"}"#,
            r#"{"type":"turn.failed","error":{"message":"terminal synthetic failure"}}"#,
        ] {
            for ev in harness::parse_line("codex", line) {
                apply(&app, 1, "codex", "gpt-6-sol", ev);
            }
        }
        assert_eq!(
            app.lock().procs[&1]
                .failure
                .as_ref()
                .map(|failure| failure.message.as_str()),
            Some("terminal synthetic failure")
        );
    }

    #[test]
    fn startup_diagnostics_do_not_mask_the_actual_turn_failure() {
        let app = test_app(0);
        let warning = r#"{"type":"item.completed","item":{"id":"item_0","type":"error","message":"`--dangerously-bypass-hook-trust` is enabled. Enabled hooks may run without review for this invocation."}}"#;
        for ev in harness::parse_line("codex", warning) {
            apply(&app, 1, "codex", "gpt-6-sol", ev);
        }
        assert!(app.lock().procs[&1].failure.is_none());
        for line in [
            r#"{"type":"error","message":"actual request rejected"}"#,
            r#"{"type":"turn.failed","error":{"message":"actual request rejected"}}"#,
        ] {
            for ev in harness::parse_line("codex", line) {
                apply(&app, 1, "codex", "gpt-6-sol", ev);
            }
        }
        assert_eq!(
            app.lock().procs[&1]
                .failure
                .as_ref()
                .map(|failure| failure.message.as_str()),
            Some("actual request rejected")
        );
    }

    #[test]
    fn server_tool_cleanup_matches_registered_identity_and_revalidates_before_signalling() {
        let url = format!("http://127.0.0.1:65530/owned-{}", std::process::id());
        let home = PathBuf::from(format!("/owned/run-tools/{}", std::process::id()));
        let spawn = |id: i64, address: &str, home: &Path| {
            std::process::Command::new("sleep")
                .arg("30")
                .env("ACOM_ID", id.to_string())
                .env("ACOM_URL", address)
                .env("ACOM_HOME", home)
                .spawn()
                .unwrap()
        };
        let mut first = spawn(1, &url, &home);
        let mut second = spawn(2, &url, &home);
        let mut unregistered = spawn(3, &url, &home);
        let mut foreign = spawn(1, "http://127.0.0.1:1", &home);
        let mut foreign_home = spawn(1, &url, Path::new("/owned/another-server"));
        let mut missing_home = std::process::Command::new("sleep")
            .arg("30")
            .env("ACOM_ID", "1")
            .env("ACOM_URL", &url)
            .env_remove("ACOM_HOME")
            .spawn()
            .unwrap();
        let mut found = server_tools(&HashSet::from([1, 2]), &url, &home);
        found.sort_unstable();
        let expected = vec![(1, first.id()), (2, second.id())];
        let identity_matches = is_server_tool(first.id(), 1, &url, &home)
            && !is_server_tool(first.id(), 2, &url, &home)
            && !is_server_tool(foreign.id(), 1, &url, &home)
            && !is_server_tool(foreign_home.id(), 1, &url, &home)
            && !is_server_tool(missing_home.id(), 1, &url, &home)
            && !is_server_tool(std::process::id(), 1, &url, &home);
        kill_server_tools(
            &[
                (1, first.id()),
                (1, foreign.id()),
                (1, foreign_home.id()),
                (1, missing_home.id()),
                (99, second.id()),
                (1, 0),
                (1, std::process::id()),
            ],
            &url,
            &home,
            libc::SIGKILL,
        );
        let first_stopped = !first.wait().unwrap().success();
        let others_alive = [
            &mut second,
            &mut unregistered,
            &mut foreign,
            &mut foreign_home,
            &mut missing_home,
        ]
        .into_iter()
        .all(|child| child.try_wait().unwrap().is_none());
        for child in [
            &mut second,
            &mut unregistered,
            &mut foreign,
            &mut foreign_home,
            &mut missing_home,
        ] {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert_eq!(
            found, expected,
            "foreign URLs, homes, missing markers and unregistered IDs are excluded"
        );
        assert!(first_stopped);
        assert!(
            identity_matches,
            "fresh group guards require the same full ownership identity"
        );
        assert!(
            others_alive,
            "each positive PID is revalidated, not signalled by snapshot alone"
        );
    }

    #[test]
    fn failed_group_cleanup_preserves_successful_and_unrelated_workers() {
        for (ok, failed, stopping) in [
            (true, false, false),
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let app = test_app(0);
            let mut child = std::process::Command::new("sleep")
                .arg("30")
                .env("ACOM_ID", "1")
                .env("ACOM_URL", &app.url)
                .env("ACOM_HOME", &app.home)
                .process_group(0)
                .spawn()
                .unwrap();
            let pid = child.id();
            {
                let mut st = app.lock();
                let worker = st.procs.get_mut(&1).unwrap();
                worker.pid = pid;
                worker.failure = failed.then(|| "turn failed".into());
                worker.stopping = stopping;
            }
            cleanup_ended_turn(&app, 1, pid + 1, false, false);
            let unaffected = child.try_wait().unwrap().is_none();
            cleanup_ended_turn(&app, 1, pid, ok, false);
            let successful_still_running = if ok && !failed && !stopping {
                let running = child.try_wait().unwrap().is_none();
                kill_group(pid, libc::SIGKILL);
                running
            } else {
                true
            };
            let status = child.wait().unwrap();
            let mut st = app.lock();
            while st.stopping_agents.contains(&1) {
                st = app.cv.wait(st).unwrap();
            }
            assert!(unaffected, "an unrelated PID must not affect this worker");
            assert!(
                successful_still_running,
                "successful turns keep their background work"
            );
            assert!(!status.success());
        }
    }

    #[test]
    fn provisional_diagnostics_only_clean_owned_tools_after_final_drain_without_completion() {
        for completed in [false, true] {
            let app = test_app(0);
            let mut child = StopWorker(
                std::process::Command::new("sleep")
                    .arg("30")
                    .env("ACOM_ID", "1")
                    .env("ACOM_URL", &app.url)
                    .env("ACOM_HOME", &app.home)
                    .process_group(0)
                    .spawn()
                    .unwrap(),
            );
            let pid = child.0.id();
            app.lock().procs.get_mut(&1).unwrap().pid = pid;
            cleanup_ended_turn(&app, 1, pid, true, false);
            app.diagnose_turn(1, "pending diagnostic").unwrap();
            assert!(child.0.try_wait().unwrap().is_none());
            if completed {
                app.complete_turn(1).unwrap();
                app.diagnose_turn(1, "late duplicate diagnostic").unwrap();
            }
            cleanup_ended_turn(&app, 1, pid, true, true);
            if completed {
                assert!(child.0.try_wait().unwrap().is_none());
            } else {
                let deadline = Instant::now() + Duration::from_secs(3);
                loop {
                    if let Some(status) = child.0.try_wait().unwrap() {
                        assert!(!status.success());
                        break;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "unresolved failure left owned tools running"
                    );
                    thread::sleep(Duration::from_millis(5));
                }
                let mut st = app.lock();
                while st.stopping_agents.contains(&1) {
                    st = app.cv.wait(st).unwrap();
                }
            }
        }
    }

    #[test]
    fn late_failure_cleans_a_reaped_workers_remaining_group() {
        let app = test_app(0);
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .env("ACOM_ID", "1")
            .env("ACOM_URL", &app.url)
            .env("ACOM_HOME", &app.home)
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        app.lock().procs.get_mut(&1).unwrap().pid = pid;
        cleanup_ended_turn(&app, 1, pid, true, false);
        assert!(child.try_wait().unwrap().is_none());
        assert!(app.lock().reaped.contains(&1));
        app.fail_turn(1, "late buffered failure").unwrap();
        assert!(!child.wait().unwrap().success());
        let mut st = app.lock();
        while st.stopping_agents.contains(&1) {
            st = app.cv.wait(st).unwrap();
        }
    }
}
