//! Operational incidents are local to this installation. Their storage is
//! independent of coordination transactions, and never contains provider output.
pub(crate) mod cli;
use crate::app::{App, Fail, PageQuery, R, bad, conflict, not_found, now};
use crate::paging::fingerprint;
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

#[derive(Clone, Copy)]
pub(crate) struct Kind {
    pub code: &'static str,
    severity: &'static str,
    title: &'static str,
    message: &'static str,
    action: &'static str,
}

// Persist a short code and typed evidence, not repeated prose or error strings
// that might contain prompts, account data, paths or tool output.
macro_rules! catalog {
    ($($name:ident: $code:literal, $severity:literal, $title:literal, $message:literal, $action:literal;)*) => {
        $(pub(crate) const $name:Kind=Kind{code:$code,severity:$severity,title:$title,message:$message,action:$action};)*
        const CATALOG:&[Kind]=&[$($name,)*];
    };
}

catalog! {
    UNCLEAN: "server.unclean", "warning", "Previous startup or shutdown was interrupted",
        "SQLite checks passed for the registry, shared settings and registered project databases. Interrupted turns remain paused.",
        "Check project files and recent activity before resuming agents. For a fuller check, stop the server and run acom doctor --deep.";
    UNREGISTERED: "registry.unregistered", "error", "Unregistered project data found",
        "Some project directories have no matching registry entry. Startup left them in place.",
        "Preserve the full data directory. Stop the server and run acom doctor to identify the affected projects before adding folders again.";
    COMPACTION_RECOVERED: "storage.compaction_recovered", "warning", "Interrupted compaction cleaned up",
        "Startup verified the project database and removed temporary copies from interrupted compaction. The queue was not resumed.",
        "Scan unused database pages again if you still want to compact this project.";
    COMPACTION_REVIEW: "storage.compaction_review", "error", "Compaction files need review",
        "Startup could not safely clean up all temporary compaction files. They may contain private data.",
        "Preserve the project directory. Stop the server and run acom doctor to check the project before reviewing leftover files.";
    NATIVE_REWRITE: "native.rewrite", "error", "Earlier session content changed",
        "A verified snapshot differs from previously saved content. The prior revision was retained.",
        "Compare the revisions and recover either copy if needed.";
    NATIVE_BACKUP: "native.backup", "warning", "Session backup delayed",
        "A periodic backup failed. Any previously saved copy is unchanged.",
        "Check the next capture time and status before relying on this backup.";
    NATIVE_FINAL: "native.final", "error", "Final session backup failed",
        "The backup may be missing the end of this turn.",
        "Keep the original provider files and check the latest successful capture.";
    NATIVE_GAP: "native.gap", "warning", "Native observations skipped",
        "The session file was replaced, shortened or temporarily absent. The reader skipped existing bytes to avoid counting events twice. Usage or diagnostics may be incomplete.",
        "Check the session and compare retained versions. This warning alone does not establish a loss of content.";
    NATIVE_READ: "native.read", "warning", "Cannot follow session output",
        "Some native activity or usage evidence may be delayed or missing.",
        "Inspect the provider session and agent activity.";
    ACTIVITY: "activity.write", "error", "Activity could not be saved",
        "The activity log may be incomplete.",
        "Check available space and storage access. Review the session backup.";
    OUTPUT: "agent.output", "warning", "Agent output could not be read",
        "The latest turn may have incomplete output.",
        "Inspect the turn status and check its session backup.";
    EVENT: "agent.event", "error", "Agent event could not be recorded",
        "The recorded state may lag the provider.",
        "Check the agent, its activity and the server diagnostic.";
    INPUT: "agent.input", "error", "Agent input could not be delivered",
        "The provider may not have received all of the input.",
        "Inspect the agent and delivery state before sending again.";
    TURN: "agent.failed", "error", "Agent turn failed",
        "The agent stopped before completing its turn.",
        "Inspect the failure in agent details and check for a recovery attempt.";
    START: "agent.start", "error", "Agent could not start",
        "The requested turn did not start.",
        "Check the configured client and the agent’s last failure before retrying.";
    EXIT: "agent.exit", "error", "Turn exit could not be saved",
        "The server is retrying the exit record.",
        "Keep the server running and check storage access.";
    CLEANUP: "agent.cleanup", "error", "Tool cleanup incomplete",
        "Owned processes may still be running and holding resources.",
        "Check agent state and the server diagnostic before starting more work.";
    TICK: "project.maintenance", "error", "Project maintenance delayed",
        "Scheduled work, notifications or usage updates may be delayed.",
        "The server retries automatically. Check the reported stage if the issue persists.";
    METRICS: "metrics.write", "warning", "Usage history unavailable",
        "Some chart samples may be missing. Core accounting is separate.",
        "Check history status and storage before trying to recover the recorder.";
    USAGE: "usage.check", "warning", "Usage check failed",
        "Account readings may be stale and automatic resume may be delayed.",
        "Check the provider’s usage status and next scheduled check.";
    USAGE_SAVE: "usage.save", "error", "Usage check could not be saved",
        "Scheduling or recording a usage check failed.",
        "Inspect the account status and server diagnostic.";
    RECEIPTS: "message.receipts", "warning", "Delivery confirmation failed",
        "Some delivery receipts could not be updated.",
        "Inspect message history before resending.";
    SHUTDOWN: "server.shutdown", "error", "Shutdown state incomplete",
        "Some interrupted agents could not be saved cleanly.",
        "Review paused agents and restart recovery before resuming work.";
    HTTP_READ: "request.read", "warning", "Server read failed",
        "An internal error prevented a read from completing.",
        "Check server diagnostics and the affected view.";
    HTTP_WRITE: "request.write", "error", "Server operation failed",
        "The request returned a server error. Some actions may have already completed.",
        "Inspect the current state before repeating the operation.";
}

const SCHEMA: &str = "
BEGIN IMMEDIATE;
CREATE TABLE issues(
  id INTEGER PRIMARY KEY,
  version INTEGER NOT NULL UNIQUE,
  project TEXT NOT NULL, agent INTEGER NOT NULL, code TEXT NOT NULL,
  subject TEXT NOT NULL, session TEXT, turn INTEGER,
  first_at INTEGER NOT NULL, last_at INTEGER NOT NULL, occurrences INTEGER NOT NULL,
  acknowledged_at INTEGER, resolved_at INTEGER, details TEXT NOT NULL
);
CREATE UNIQUE INDEX active_issues ON issues(project,agent,code,subject) WHERE resolved_at IS NULL;
CREATE INDEX project_issues ON issues(project,agent,id);
PRAGMA application_id=1094929737;
PRAGMA user_version=1;
COMMIT;";
const SELECT: &str =
    "SELECT id,version,nullif(project,'') AS project,nullif(agent,0) AS agent,code,
session,turn,first_at,last_at,occurrences,acknowledged_at,resolved_at,details FROM issues";

pub(crate) struct Store {
    path: PathBuf,
    db: Mutex<Option<Journal>>,
    persistent: std::sync::atomic::AtomicBool,
}

// One writer per installation. Invalidate the summary on every mutation.
// Keep per-second project checks off the database on healthy installations.
struct Journal {
    db: Connection,
    summary: Option<Value>,
    delayed: HashSet<String>,
}

impl Journal {
    fn counts(&mut self, filter: &Filter<'_>) -> R<Value> {
        if filter.project.is_some() {
            return filter.counts(&self.db);
        }
        if let Some(value) = &self.summary {
            return Ok(value.clone());
        }
        let value = filter.counts(&self.db)?;
        self.summary = Some(value.clone());
        Ok(value)
    }
}

pub(crate) struct Report<'a> {
    store: &'a Store,
    project: &'a str,
    agent: i64,
    code: &'static str,
    subject: &'a str,
    session: Option<&'a str>,
    turn: Option<i64>,
}

impl App {
    pub(crate) fn issue(&self, kind: Kind, agent: Option<i64>) -> Report<'_> {
        Report {
            store: &self.issues,
            project: self.project_key().unwrap_or(""),
            agent: agent.unwrap_or(0),
            code: kind.code,
            subject: "",
            session: None,
            turn: None,
        }
    }
}

impl<'a> Report<'a> {
    pub(crate) fn subject(mut self, key: &'a str) -> Self {
        self.subject = key;
        self
    }
    pub(crate) fn session(mut self, session: Option<&'a str>) -> Self {
        self.session = session.filter(|id| {
            !id.is_empty()
                && id.len() <= 128
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        });
        self
    }
    pub(crate) fn turn(mut self, turn: i64) -> Self {
        self.turn = (turn > 0).then_some(turn);
        self
    }
    pub(crate) fn record(&self, details: Value) {
        self.persist(Some(details));
    }
    pub(crate) fn resolved(&self) {
        self.persist(None);
    }
    fn persist(&self, details: Option<Value>) {
        if let Err(err) = self.store.write(self, details) {
            // An issue-store failure must never turn a committed action into a failed action.
            crate::app::report_diagnostic(format_args!(
                "cannot save {} diagnostic for project {} agent {}: {}",
                self.code, self.project, self.agent, err.1
            ));
        }
    }
}

fn describe(mut item: Value) -> R<Value> {
    let Some(kind) = CATALOG.iter().find(|kind| item["code"] == kind.code) else {
        return Err(Fail(503, "unrecognized operational issue type".into()));
    };
    item["title"] = json!(kind.title);
    item["severity"] = json!(kind.severity);
    item["message"] = json!(kind.message);
    item["action"] = json!(kind.action);
    item["details"] = serde_json::from_str(item["details"].as_str().unwrap_or(""))
        .map_err(|_| Fail(503, "invalid operational issue evidence".into()))?;
    Ok(item)
}

#[derive(Default)]
pub(crate) struct Filter<'a> {
    pub project: Option<&'a str>,
    pub agent: Option<i64>,
}

impl Filter<'_> {
    fn validate(&self) -> R<()> {
        if let Some(project) = self.project {
            crate::workspace::validate_uuid(project)?;
        }
        if self
            .agent
            .is_some_and(|agent| agent < 1 || self.project.is_none())
        {
            return Err(bad("agent_id must be positive and paired with a project"));
        }
        Ok(())
    }
    fn counts(&self, db: &Connection) -> R<Value> {
        let (all,ack,resolved):(i64,i64,i64)=db.query_row(
            "SELECT count(*),count(CASE WHEN resolved_at IS NULL THEN acknowledged_at END),count(resolved_at)
             FROM issues WHERE (?1 IS NULL OR project=?1) AND (?2 IS NULL OR agent=?2)",
            params![self.project,self.agent],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        Ok(json!({"all":all,"open":all-ack-resolved,"acknowledged":ack,"resolved":resolved}))
    }
}

impl Store {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            persistent: std::sync::atomic::AtomicBool::new(!matches!(path.try_exists(), Ok(false))),
            path,
            db: Mutex::new(None),
        }
    }
    fn open(&self, persist: bool) -> R<Journal> {
        let new_file = persist && !self.path.exists();
        let db = if persist {
            let db = Connection::open_with_flags(
                &self.path,
                OpenFlags::SQLITE_OPEN_CREATE
                    | OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )?;
            db.busy_timeout(Duration::from_millis(25))?;
            db
        } else {
            Connection::open_in_memory()?
        };
        let (app_id,version,tables):(i64,i64,i64)=db.query_row(
            "SELECT application_id,user_version,(SELECT count(*) FROM sqlite_schema) FROM pragma_application_id,pragma_user_version",[],
            |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        let empty = (app_id, version, tables) == (0, 0, 0);
        if !empty && (app_id != 1094929737 || version != 1) {
            return Err(Fail(
                503,
                "unrecognized operational issue database, existing file left unchanged".into(),
            ));
        }
        if persist {
            db.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=EXTRA")?;
        }
        if empty {
            db.execute_batch(SCHEMA)?;
        }
        if new_file {
            std::fs::File::open(self.path.parent().unwrap_or(std::path::Path::new(".")))
                .and_then(|parent| parent.sync_all())
                .map_err(|e| Fail(500, e.to_string()))?;
        }
        let delayed = db
            .prepare("SELECT project FROM issues WHERE code=? AND resolved_at IS NULL")?
            .query_map([TICK.code], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(Journal {
            db,
            delayed,
            summary: None,
        })
    }
    fn with<T>(&self, create: bool, operation: impl FnOnce(&mut Journal) -> R<T>) -> R<T> {
        let mut connection = self.db.lock().unwrap_or_else(|e| e.into_inner());
        use std::sync::atomic::Ordering;
        let persistent = self.persistent.load(Ordering::Relaxed);
        if connection.is_none() || create && !persistent {
            let db = self.open(create || persistent)?;
            *connection = Some(db);
            self.persistent
                .store(create || persistent, Ordering::Relaxed);
        }
        operation(connection.as_mut().unwrap())
    }
    fn write(&self, report: &Report<'_>, details: Option<Value>) -> R<()> {
        let Report {
            project,
            agent,
            code,
            subject,
            session,
            turn,
            ..
        } = report;
        if details.is_none() && !self.persistent.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(());
        }
        let evidence = details
            .map(|value| {
                let text = value.to_string();
                if !value.is_object() || text.len() > 2048 || subject.len() > 192 {
                    return Err(bad("issue evidence exceeds capture bounds"));
                }
                Ok(text)
            })
            .transpose()?;
        self.with(evidence.is_some(), |journal| {
            let db=&journal.db;
            if let Some(text)=evidence {
                db.execute(
                    "INSERT INTO issues(version,project,agent,code,subject,session,turn,first_at,last_at,occurrences,details)
                     VALUES((SELECT coalesce(max(version),0)+1 FROM issues),?1,?2,?3,?4,?5,?6,?7,?7,1,?8)
                     ON CONFLICT(project,agent,code,subject) WHERE resolved_at IS NULL DO UPDATE SET
                       version=excluded.version,last_at=max(last_at,excluded.last_at),occurrences=occurrences+1,
                       session=excluded.session,turn=excluded.turn,details=excluded.details",
                    params![project,agent,code,subject,session,turn,now(),text],
                )?;
                if *code==TICK.code {journal.delayed.insert((*project).to_owned());}
            }else{
                if *code==TICK.code && !journal.delayed.contains(*project){return Ok(());}
                let active=db.prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM issues WHERE project=?1 AND agent=?2 AND code=?3 AND subject=?4 AND resolved_at IS NULL)"
                )?.query_row(params![project,agent,code,subject],|row|row.get::<_,bool>(0))?;
                if !active {return Ok(());}
                db.execute(
                    "UPDATE issues SET resolved_at=max(last_at,?5),version=(SELECT max(version)+1 FROM issues)
                     WHERE project=?1 AND agent=?2 AND code=?3 AND subject=?4 AND resolved_at IS NULL",
                    params![project,agent,code,subject,now()],
                )?;
                if *code==TICK.code {journal.delayed.remove(*project);}
            }
            journal.summary=None;
            Ok(())
        })
    }
    // Acknowledgement only records that an operator saw the issue.
    pub(crate) fn storage_evidence(
        &self,
        project: Option<&str>,
        agent: Option<i64>,
        metrics: bool,
    ) -> R<bool> {
        self.with(false, |journal| {
            Ok(journal.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM issues WHERE resolved_at IS NULL
                 AND project=?1 AND (?2 IS NULL OR agent=?2) AND (?3=0 OR code=?4))",
                params![project.unwrap_or(""), agent, metrics, METRICS.code],
                |row| row.get(0),
            )?)
        })
    }
    pub(crate) fn captured_evidence(&self, project: &str, agents: &HashSet<i64>) -> R<bool> {
        if agents.is_empty() {
            return Ok(false);
        }
        self.with(false,|journal|{
            let mut query=journal.db.prepare(
                "SELECT DISTINCT agent FROM issues WHERE project=?1 AND resolved_at IS NULL AND agent>0"
            )?;
            let mut rows=query.query([project])?;
            while let Some(row)=rows.next()? {
                if agents.contains(&row.get::<_,i64>(0)?) {return Ok(true)}
            }
            Ok(false)
        })
    }

    pub(crate) fn counts(&self, filter: Filter<'_>) -> R<Value> {
        filter.validate()?;
        self.with(false, |journal| journal.counts(&filter))
    }
    pub(crate) fn list(&self, filter: Filter<'_>, state: &str, page: PageQuery) -> R<Value> {
        filter.validate()?;
        page.validate()?;
        let condition = match state {
            "open" => "resolved_at IS NULL AND acknowledged_at IS NULL",
            "acknowledged" => "resolved_at IS NULL AND acknowledged_at IS NOT NULL",
            "resolved" => "resolved_at IS NOT NULL",
            "all" => "1",
            _ => return Err(bad("state must be open, acknowledged, resolved or all")),
        };
        self.with(false, |journal| {
            let (version,latest):(i64,i64)=journal.db.query_row(
                "SELECT coalesce(max(version),0),(SELECT coalesce(max(id),0) FROM issues) FROM issues",
                [], |r|Ok((r.get(0)?,r.get(1)?)),
            )?;
            let through=page.through.unwrap_or(latest);
            let revision=fingerprint((version,filter.project,filter.agent,state,through));
            if let Some(result)=page.snapshot(&revision)?{return Ok(result);}
            let counts=journal.counts(&filter)?;
            let order=if page.ascending(){"ASC"}else{"DESC"};
            let query=format!("{SELECT} WHERE (?1 IS NULL OR project=?1) AND (?2 IS NULL OR agent=?2)
                 AND (?3 IS NULL OR id<?3) AND (?4 IS NULL OR id>?4) AND id<=?5 AND {condition} ORDER BY id {order} LIMIT ?6");
            let candidates=crate::app::rows(&journal.db,&query,
                params![filter.project,filter.agent,page.before,page.after,through,page.limit+1])?;
            let items=candidates.into_iter().map(describe).collect::<R<Vec<_>>>()?;
            page.finish_with(items,counts[state].as_i64().unwrap(),through,&revision,&json!({"counts":counts}))
        })
    }
    fn find(db: &Connection, id: i64) -> R<Value> {
        let item = crate::app::rows(db, &format!("{SELECT} WHERE id=?"), [id])?
            .pop()
            .ok_or_else(|| not_found(format!("no issue {id}")))?;
        describe(item)
    }
    pub(crate) fn read(&self, id: i64) -> R<Value> {
        self.with(false, |journal| Self::find(&journal.db, id))
    }
    pub(crate) fn acknowledge(&self, id: i64, version: i64, ack: bool) -> R<Value> {
        if version < 1 {
            return Err(bad("version must be a positive number"));
        }
        self.with(false, |journal| {
            let db=&journal.db;
            let tx=db.unchecked_transaction()?;
            let changed=tx.execute(
                "UPDATE issues SET acknowledged_at=?3,version=(SELECT max(version)+1 FROM issues)
                 WHERE id=?1 AND version=?2 AND resolved_at IS NULL AND (acknowledged_at IS NULL)=?4",
                 params![id,version,ack.then(now),ack])?;
            let item=Self::find(&tx,id)?;
            if changed==0 {return Err(conflict("this issue changed or is no longer actionable, refresh it before continuing"));}
            tx.commit()?;
            journal.summary=None;
            Ok(item)
        })
    }
}
#[cfg(test)]
mod tests;
