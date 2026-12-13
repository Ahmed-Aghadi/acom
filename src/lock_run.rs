// Linux foreground supervisor. The server owns the lease, never the command line.
use crate::{app::now, request_with_timeout, workspace};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io,
    os::unix::process::{CommandExt, ExitStatusExt},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

static CANCEL: AtomicBool = AtomicBool::new(false);
extern "C" fn cancel(_: libc::c_int) {
    CANCEL.store(true, Ordering::Relaxed);
}

fn post(path: &str, body: Value, seconds: u64) -> Result<Value, String> {
    request_with_timeout("POST", path, Some(body), Some(Duration::from_secs(seconds)))
        .map_err(|(_, e)| e)
}

pub fn execute(
    agent: i64,
    name: &str,
    global: bool,
    wait: u64,
    ttl: Option<u64>,
    command: &[OsString],
) -> Result<i32, String> {
    // Reparent orphaned grandchildren here so detached tools cannot silently
    // outlive a successful release. This command is a dedicated CLI process.
    unsafe {
        if libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) < 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            if libc::signal(sig, cancel as *const () as libc::sighandler_t) == libc::SIG_ERR {
                return Err(io::Error::last_os_error().to_string());
            }
        }
    }
    let mut claim = json!({"agent":agent,"name":name,"global":global,"ttl":ttl});
    let lease = post(
        "/locks/acquire",
        json!({"agent":agent,"name":name,"global":global,"wait":wait,"ttl":ttl,"run":true}),
        wait.checked_add(5)
            .ok_or("wait too long")?
            .min(u32::MAX as u64),
    )?;
    let id = lease["run_id"]
        .as_str()
        .filter(|s| workspace::validate_uuid(s).is_ok())
        .ok_or("missing command lease")?;
    claim["renew"] = json!(id);
    let outcome = supervise(command, lease["expires_at"].as_i64().unwrap_or(0), claim);
    cleanup().map_err(|e| format!("command cleanup failed, leaving lease to expire: {e}"))?;
    let release = post(
        "/locks/release",
        json!({"agent":agent,"name":name,"global":global,"run_id":id}),
        2,
    );
    let code = outcome?;
    release.map_err(|e| format!("command exited {code}, could not confirm lock release: {e}"))?;
    Ok(code)
}

fn supervise(command: &[OsString], mut expires: i64, claim: Value) -> Result<i32, String> {
    let mut child = None;
    loop {
        if CANCEL.load(Ordering::Relaxed) {
            return Err("lock run interrupted".into());
        }
        let remaining = expires - now();
        if remaining < 3 {
            return Err("insufficient confirmed lock time".into());
        }
        let refresh = Instant::now() + Duration::from_secs((remaining as u64 / 3).clamp(1, 10));
        if child.is_none() {
            let parent = std::process::id();
            let mut cmd = Command::new(&command[0]);
            cmd.args(&command[1..]);
            unsafe {
                cmd.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::getppid() != parent as i32 {
                        return Err(io::Error::from_raw_os_error(libc::ECHILD));
                    }
                    Ok(())
                });
            }
            child = Some(
                cmd.spawn()
                    .map_err(|e| format!("command failed to start: {e}"))?,
            );
        }
        while !CANCEL.load(Ordering::Relaxed) && Instant::now() < refresh && now() < expires - 2 {
            if let Some(status) = child
                .as_mut()
                .unwrap()
                .try_wait()
                .map_err(|e| e.to_string())?
            {
                return Ok(status.code().unwrap_or(128 + status.signal().unwrap_or(0)));
            }
            thread::sleep(Duration::from_millis(40));
        }
        if CANCEL.load(Ordering::Relaxed) || now() >= expires - 1 {
            return Err("command stopped before lease renewal".into());
        }
        let next = post("/locks/acquire", claim.clone(), 1)
            .map_err(|e| format!("command stopped, lock renewal failed: {e}"))?;
        if next["run_id"] != claim["renew"] {
            return Err("command lease changed".into());
        }
        expires = next["expires_at"].as_i64().unwrap_or(0);
    }
}

fn cleanup() -> io::Result<()> {
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        // A direct child cannot have its PID reused until we reap it.
        let waited = unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) };
        if waited == -1 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::ECHILD) {
                return Ok(());
            }
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
        if Instant::now() >= end {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if waited == 0 {
            for pid in std::fs::read_to_string("/proc/thread-self/children")?
                .split_whitespace()
                .filter_map(|p| p.parse::<i32>().ok())
                .filter(|p| *p > 0)
            {
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}
