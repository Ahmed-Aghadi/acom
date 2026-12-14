//! One serial maintenance worker per workspace. Reviews and status are
//! deliberately ephemeral. A restart can never replay a confirmation.
use super::*;
use std::collections::VecDeque;
use std::sync::MutexGuard;
use std::thread::{self, JoinHandle};

const HISTORY: usize = 8;

pub(in crate::storage) struct Plan {
    pub(in crate::storage) project: String,
    pub(in crate::storage) token: String,
    pub(in crate::storage) background: bool,
    pub(in crate::storage) item: Value,
}

pub(in crate::storage) fn review(ws: &Workspace, projects: &[String]) -> R<(Value, Vec<Plan>)> {
    let mut plans = Vec::with_capacity(projects.len());
    let mut estimate = 0_u64;
    let mut required = 0_u64;
    for project in projects {
        let plan = preview(ws, project, true).map_err(|e| e.at(project))?;
        estimate = estimate
            .checked_add(plan.item["estimated_bytes"].as_u64().unwrap())
            .ok_or_else(|| conflict("combined savings estimate is too large"))?;
        required = required.max(plan.item["minimum_temporary_bytes"].as_u64().unwrap());
        plans.push(plan);
    }
    let items = plans.iter().map(|plan| &plan.item).collect::<Vec<_>>();
    let response = json!({"preview":true, "items":items, "estimated_bytes":estimate,
        "minimum_temporary_bytes":required});
    Ok((response, plans))
}

#[derive(Default)]
pub(in crate::storage) struct Queue {
    jobs: VecDeque<Arc<Job>>,
    worker: Option<JoinHandle<()>>,
}

struct Job {
    id: String,
    cancel: Arc<AtomicBool>,
    status: Mutex<Status>,
}

struct Status {
    state: &'static str,
    items: Vec<Value>,
    error: Option<&'static str>,
}

impl Status {
    fn active(&self) -> bool {
        matches!(self.state, "running" | "cancelling")
    }
}

pub(in crate::storage) struct Progress<'a> {
    job: &'a Job,
    index: usize,
}

impl Progress<'_> {
    pub(super) fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.job.cancel.clone()
    }

    pub(super) fn phase(&self, phase: &'static str) -> R<()> {
        let mut status = self.job.lock();
        if self.job.cancel.load(Ordering::Acquire) {
            return Err(conflict("compaction cancelled before publication"));
        }
        status.items[self.index]["phase"] = json!(phase);
        Ok(())
    }
}

impl Job {
    fn new(id: String, plans: &[Plan]) -> Self {
        let items = plans
            .iter()
            .map(|plan| {
                let mut item = plan.item.clone();
                item["state"] = json!("queued");
                item
            })
            .collect();
        Self {
            id,
            cancel: Default::default(),
            status: Mutex::new(Status {
                state: "running",
                items,
                error: None,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Status> {
        self.status.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn report(&self, cancel: bool) -> Value {
        let mut status = self.lock();
        if cancel && status.active() {
            self.cancel.store(true, Ordering::Release);
            status.state = "cancelling";
        }
        json!({"id":self.id,"state":status.state,"items":status.items,"error":status.error})
    }

    fn run(&self, ws: &Workspace, plans: Vec<Plan>) {
        for (index, plan) in plans.into_iter().enumerate() {
            {
                let mut status = self.lock();
                if self.cancel.load(Ordering::Acquire) || ws.is_stopping() {
                    break;
                }
                status.items[index]["state"] = json!("running");
            }
            // Status and cancellation never wait for SQLite or the project lock.
            let progress = Progress { job: self, index };
            let outcome = apply(ws, &plan.project, &plan.token, Some(&progress));
            let mut status = self.lock();
            let item = &mut status.items[index];
            match outcome {
                Ok(mut result) => {
                    result["state"] = json!("completed");
                    *item = result;
                }
                Err(Fail(code, reason)) => {
                    let state = if item["phase"] != "applying"
                        && (self.cancel.load(Ordering::Acquire) || ws.is_stopping())
                    {
                        "cancelled"
                    } else if item["phase"].is_null() && matches!(code, 404 | 409) {
                        "skipped"
                    } else {
                        "failed"
                    };
                    item["state"] = json!(state);
                    item["error"] = json!(reason.chars().take(512).collect::<String>());
                    item.as_object_mut().unwrap().remove("phase");
                }
            }
        }
    }

    fn finish(&self, failed: bool) {
        let mut status = self.lock();
        let mut cancelled = false;
        for item in &mut status.items {
            if item["state"] == "queued" {
                item["state"] = json!("cancelled");
            } else if item["state"] == "running" {
                item["state"] = json!("failed");
                item["error"] = json!("Worker stopped. Inspect the database before retrying.");
            }
            cancelled |= item["state"] == "cancelled";
        }
        status.state = if failed {
            status.error =
                Some("Compaction worker stopped unexpectedly. Check the individual results.");
            "failed"
        } else if cancelled {
            "cancelled"
        } else if status.items.iter().any(|item| item["state"] == "failed") {
            status.error =
                Some("One or more databases could not be compacted. Check the individual results.");
            "failed"
        } else {
            "completed"
        };
    }
}

impl Workspace {
    fn compactions(&self) -> MutexGuard<'_, Queue> {
        self.storage
            .compactions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn compaction_active(&self) -> bool {
        self.compactions()
            .jobs
            .back()
            .is_some_and(|job| job.lock().active())
    }

    // The caller holds the scan gate until the worker is registered. Thereafter
    // the job's active state excludes competing scans and cleanup confirmations.
    pub(in crate::storage) fn enqueue_compactions(self: &Arc<Self>, plans: Vec<Plan>) -> R<Value> {
        let id = crate::harness::try_new_uuid().map_err(crate::archive::io)?;
        let job = Arc::new(Job::new(id, &plans));
        let mut queue = self.compactions();
        self.require_running()?;
        let worker = job.clone();
        let ws = self.clone();
        let handle = thread::Builder::new()
            .name("core-compaction".to_owned())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    worker.run(&ws, plans);
                }));
                ws.forget_storage_reports();
                worker.finish(outcome.is_err());
            })
            .map_err(|e| {
                Fail(
                    500,
                    format!("could not start compaction worker: {e}. Preview again."),
                )
            })?;
        queue.worker = Some(handle);
        if queue.jobs.len() == HISTORY {
            queue.jobs.pop_front();
        }
        queue.jobs.push_back(job.clone());
        Ok(json!({"preview":false,"job":job.report(false)}))
    }

    pub(crate) fn compaction_status(&self, id: Option<&str>, cancel: bool) -> R<Value> {
        let queue = self.compactions();
        let job =
            if let Some(id) = id {
                crate::workspace::validate_uuid(id)?;
                Some(queue.jobs.iter().find(|job| job.id == id).ok_or_else(|| {
                    crate::app::not_found("compaction job not found on this server")
                })?)
            } else {
                queue.jobs.back()
            };
        Ok(json!({"job":job.map(|job| job.report(cancel))}))
    }

    pub(crate) fn stop_compactions(&self) {
        let worker = {
            let mut queue = self.compactions();
            if let Some(job) = queue.jobs.back() {
                job.report(true);
            }
            queue.worker.take()
        };
        // Keep the installation lock until staging has been cleaned up and
        // any publication already under way has committed or rolled back.
        if let Some(worker) = worker {
            let _ = worker.join();
        }
    }
}
