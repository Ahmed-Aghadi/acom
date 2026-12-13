use super::*;
use serde_json::{Value, json};
use std::os::fd::AsRawFd;
use std::process::ChildStdin;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};

pub(super) enum Phase {
    Replying,
    Waiting,
    Close,
}

pub(super) struct Tracker {
    jobs: HashSet<String>,
    ready: bool,
    send: Sender<Phase>,
}

pub(super) fn track() -> (Tracker, Receiver<Phase>) {
    let (send, receive) = mpsc::channel();
    (
        Tracker {
            jobs: HashSet::new(),
            ready: false,
            send,
        },
        receive,
    )
}

impl Tracker {
    pub(super) fn observe(&mut self, v: &Value) {
        let kind = v["type"].as_str();
        if kind == Some("result") {
            self.ready = !self.jobs.is_empty() && v["is_error"] == false;
            let _ = self.send.send(if self.ready {
                Phase::Waiting
            } else {
                Phase::Close
            });
        } else if kind == Some("system") {
            let id = v["task_id"].as_str().filter(|id| !id.is_empty());
            match v["subtype"].as_str() {
                Some("init") => {
                    self.ready = false;
                    let _ = self.send.send(Phase::Replying);
                }
                Some("task_started") if v["is_backgrounded"] == true => {
                    if let Some(id) = id {
                        self.jobs.insert(id.into());
                    }
                }
                Some("task_notification") => {
                    if let Some(id) = id {
                        self.jobs.remove(id);
                    }
                }
                Some("background_tasks_changed")
                    if v["tasks"].as_array().is_some_and(Vec::is_empty) =>
                {
                    self.jobs.clear()
                }
                _ => return,
            }
            if self.ready && self.jobs.is_empty() {
                let _ = self.send.send(Phase::Close);
            }
        }
    }
}

fn write(
    stdin: &mut ChildStdin,
    exited: &AtomicBool,
    text: &str,
    stream: bool,
) -> std::io::Result<()> {
    let frame;
    let mut pending = if stream {
        frame = format!(
            "{}\n",
            json!({"type":"user","message":{"role":"user","content":text}})
        );
        frame.as_bytes()
    } else {
        text.as_bytes()
    };
    // A descendant may retain a pipe after the harness exits.
    if unsafe { libc::fcntl(stdin.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    while !pending.is_empty() {
        match stdin.write(pending) {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Ok(n) => pending = &pending[n..],
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    && !exited.load(Ordering::Acquire) =>
            {
                thread::sleep(Duration::from_millis(5))
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub(super) struct Input {
    pub stdin: ChildStdin,
    pub stream: Option<Receiver<Phase>>,
    pub exited: Arc<AtomicBool>,
}

impl Input {
    pub fn deliver(
        mut self,
        app: &App,
        id: i64,
        mut text: String,
        mut notifications: Vec<crate::app::NotificationRange>,
        mut delivery: crate::app::UpdateDelivery,
    ) -> bool {
        let mut title = "Turn prompt";
        loop {
            let sent = write(&mut self.stdin, &self.exited, &text, self.stream.is_some()).is_ok();
            record_input(
                app,
                id,
                title,
                if sent { "written" } else { "failed" },
                &text,
            );
            if !sent {
                app.issue(crate::issues::INPUT, Some(id))
                    .record(serde_json::json!({"streaming":self.stream.is_some()}));
            }
            if let Err(error) = app.finish_delivery(id, &notifications, &delivery, sent) {
                app.issue(crate::issues::RECEIPTS, Some(id))
                    .record(serde_json::json!({"status":error.0,"phase":"prompt"}));
                app.report_agent_error(
                    id,
                    format_args!("record prompt notification receipts: {}", error.1),
                );
            }
            let Some(rx) = &self.stream else { return sent };
            if !sent {
                return false;
            }
            let mut waiting = false;
            loop {
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(Phase::Waiting) => waiting = true,
                    Ok(Phase::Replying) => waiting = false,
                    Ok(Phase::Close) | Err(RecvTimeoutError::Disconnected) => return true,
                    Err(RecvTimeoutError::Timeout) => {}
                }
                if self.exited.load(Ordering::Acquire) {
                    return true;
                }
                if !waiting {
                    continue;
                }
                match app.background_updates(id) {
                    Ok(Some(batch)) => {
                        (text, notifications, delivery) = batch;
                        title = "Background update";
                        break;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        app.report_agent_error(
                            id,
                            format_args!("check pending background messages: {}", e.1),
                        );
                        return true;
                    }
                }
            }
        }
    }
}
