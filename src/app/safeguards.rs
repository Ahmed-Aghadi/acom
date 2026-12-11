use super::*;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS worker_crashes (
    agent INTEGER NOT NULL REFERENCES agents(id), provider TEXT NOT NULL,
    delegated_attempts INTEGER NOT NULL DEFAULT 0 CHECK(typeof(delegated_attempts)='integer' AND delegated_attempts BETWEEN 0 AND 4294967295),
    PRIMARY KEY(agent,provider)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS failures_by_provider_time ON events(project,json_extract(details,'$.harness'),at)
    WHERE kind='agent.failed';";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrashThresholds {
    pub unresolved: Option<u32>,
    pub failures: Option<u32>,
    pub window_secs: Option<u32>,
}

impl CrashThresholds {
    pub(super) fn check(&self, provider: &str) -> R<()> {
        if !crate::harness::KNOWN.contains(&provider) {
            return Err(bad(format!(
                "unknown provider {provider} in crash thresholds"
            )));
        }
        if self.unresolved == Some(0)
            || self.failures == Some(0)
            || self.window_secs == Some(0)
            || self.failures.is_some() != self.window_secs.is_some()
            || (self.unresolved.is_none() && self.failures.is_none())
        {
            return Err(bad(format!(
                "{provider} crash thresholds must be positive. Supply an unresolved count or both a failure count and window in seconds."
            )));
        }
        Ok(())
    }
}

fn created(st: &St, project: i64) -> R<i64> {
    Ok(st.db.query_row(
        "SELECT count(*) FROM agents WHERE project=?1",
        [project],
        |r| r.get(0),
    )?)
}

pub(super) fn creation_hold(st: &St, project: i64, limits: &Limits) -> R<Option<String>> {
    if let Some(max) = limits.max_agents_created {
        let count = created(st, project)?;
        if count >= i64::from(max) {
            return Ok(Some(format!(
                "Project creation budget reached ({count}/{max} agents). Raise the project budget to create another agent."
            )));
        }
    }
    Ok(None)
}

fn provider_readings(
    st: &St,
    project: i64,
    provider: &str,
    rule: &CrashThresholds,
) -> R<Vec<(String, bool)>> {
    let mut readings = Vec::new();
    if let Some(max) = rule.unresolved {
        let count: i64 = st.db.query_row(
            "SELECT count(*) FROM worker_crashes w JOIN agents a ON a.id=w.agent WHERE a.project=?1 AND w.provider=?2",
            params![project,provider],|r|r.get(0))?;
        readings.push((
            format!("{count}/{max} unresolved workers"),
            count >= i64::from(max),
        ));
    }
    if let (Some(max), Some(window)) = (rule.failures, rule.window_secs) {
        let count: i64 = st.db.query_row(
            "SELECT count(*) FROM events WHERE project=?1 AND kind='agent.failed'
             AND json_extract(details,'$.harness')=?2 AND at>?3-?4 AND at<=?3",
            params![project, provider, now(), window],
            |r| r.get(0),
        )?;
        readings.push((
            format!("{count}/{max} failures in {window}s"),
            count >= i64::from(max),
        ));
    }
    Ok(readings)
}

pub(super) fn provider_hold(
    st: &St,
    project: i64,
    provider: &str,
    limits: &Limits,
) -> R<Option<String>> {
    let Some(rule) = limits.provider_crashes.get(provider) else {
        return Ok(None);
    };
    let reasons: Vec<_> = provider_readings(st, project, provider, rule)?
        .into_iter()
        .filter_map(|(label, held)| held.then_some(label))
        .collect();
    Ok((!reasons.is_empty()).then(||format!("{provider} crash hold ({}). The owner can retry a worker explicitly or change the threshold.",reasons.join(", "))))
}

pub(super) fn summary(st: &St, project: Option<i64>, limits: &Limits) -> R<Vec<String>> {
    let mut lines = Vec::new();
    let Some(project) = project else {
        return Ok(lines);
    };
    if let Some(max) = limits.max_agents_created {
        let used = created(st, project)?;
        lines.push(format!(
            "Project agent creation budget: {used}/{max} used, including replacements.{}",
            if used >= i64::from(max) {
                " New agents are held."
            } else {
                ""
            }
        ));
    }
    if let Some(max) = limits.delegated_crash_retries {
        lines.push(format!("Delegated crash recovery: up to {max} attempts per worker before a successful turn, shared across controllers."));
    }
    for (provider, rule) in &limits.provider_crashes {
        let readings = provider_readings(st, project, provider, rule)?;
        let held = readings.iter().any(|(_, held)| *held);
        let values: Vec<_> = readings.into_iter().map(|(label, _)| label).collect();
        lines.push(format!(
            "{provider} crash thresholds: {}. {}",
            values.join(", "),
            if held {
                "New launches and retries are held."
            } else {
                "Below threshold."
            }
        ));
    }
    Ok(lines)
}

// Repeated failures keep one open incident per provider and logical worker.
// Ownership transfer moves its rows; an actual successful turn closes them together.
pub(super) fn record(st: &St, id: i64, provider: &str) -> R<()> {
    st.db.execute("INSERT INTO worker_crashes(agent,provider) VALUES(?1,?2) ON CONFLICT(agent,provider) DO NOTHING", params![id,provider])?;
    Ok(())
}

pub(super) fn attempts(st: &St, id: i64) -> R<Option<i64>> {
    Ok(st.db.query_row(
        "SELECT sum(delegated_attempts) FROM worker_crashes WHERE agent=?1",
        [id],
        |r| r.get(0),
    )?)
}

pub(super) fn delegated_recovery(st: &St, id: i64) -> R<()> {
    let Some(used) = attempts(st, id)? else {
        return Ok(());
    };
    let a = st.agent(id)?;
    let limits = st.settings_for(Some(a.project)).limits;
    if let Some(why) = provider_hold(st, a.project, &a.harness, &limits)? {
        return Err(conflict(why));
    }
    if let Some(max) = limits.delegated_crash_retries
        && used >= i64::from(max)
    {
        return Err(conflict(format!(
            "Agent {id} has used {used}/{max} delegated recovery attempts in this incident. An owner can retry it."
        )));
    }
    // Each accepted action charges one row, even when several providers have failed.
    st.db.execute("UPDATE worker_crashes SET delegated_attempts=min(delegated_attempts+1,4294967295) WHERE agent=?1 AND provider=(SELECT min(provider) FROM worker_crashes WHERE agent=?1)",[id])?;
    Ok(())
}

pub(super) fn validate_archive(db: &Connection) -> R<()> {
    let invalid:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM worker_crashes w LEFT JOIN agents a ON a.id=w.agent WHERE a.id IS NULL OR a.state='replaced' OR w.provider NOT IN ('claude','codex') OR typeof(w.delegated_attempts)!='integer' OR w.delegated_attempts NOT BETWEEN 0 AND 4294967295)",[],|r|r.get(0))?;
    if invalid {
        return Err(bad("archive contains an invalid worker crash incident"));
    }
    Ok(())
}
