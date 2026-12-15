// Project state and rules; related transitions serialize under its core mutex.
// Shared account transactions and optional history have separate storage lifecycles.

use crate::run;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::paging::fingerprint;
pub use crate::paging::{PageQuery, bounded_record};
mod accounts;
pub(crate) use accounts::check_saved_configs;
mod agent_query;
mod agent_sort;
mod controls;
pub(crate) mod cost;
mod launch;
mod maintenance;
mod monitor;
mod notifications;
mod project_locks;
mod scheduled;
mod threads;
mod views;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchOptions {
    pub grants: Option<Vec<PermissionGrant>>,
    pub launch_guidance: Option<String>,
    pub preferences: Option<Value>,
}

#[derive(Clone, Copy, PartialEq)]
enum LaunchMode {
    Now,
    Preview,
    Scheduled,
}
impl LaunchOptions {
    fn authorize(&self, by: i64, via: Option<i64>) -> R<()> {
        if self.launch_guidance.is_some() && (by != 0 || via.is_some_and(|v| v > 0)) {
            return Err(Fail(403, "only the user can set launch guidance".into()));
        }
        if let Some(rules) = &self.grants
            && (via.is_some_and(|id| id > 0) || (by != 0 && rules.is_empty()))
        {
            return Err(Fail(
                403,
                "agents must use their own identity and specify nonempty authorized grants".into(),
            ));
        }
        Ok(())
    }
    fn install(self, st: &St, id: i64, by: i64, via: Option<i64>) -> R<()> {
        let LaunchOptions {
            grants,
            launch_guidance,
            preferences,
        } = self;
        match grants {
            Some(grants) if by != 0 => {
                controls::delegation::issue(st, by, id, grants, true, &who(by))?;
            }
            grants => controls::initial_grants(st, id, grants.unwrap_or_default())?,
        }
        if let Some(prefs) = preferences {
            if via.is_some_and(|v| v > 0) {
                return Err(Fail(
                    403,
                    "use the actual launcher identity for preferences".into(),
                ));
            }
            preferences::apply(st, id, by, &prefs, true, false)?;
        }
        if let Some(text) = launch_guidance {
            guidance::at_launch(st, id, text)?;
        }
        Ok(())
    }
}
mod diagnostics;
mod drafts;
mod globals;
mod guidance;
pub(crate) use guidance::{Occasion, PromptRule, continued};
mod message_receipts;
pub(crate) use message_receipts::{FetchEvidence, NotificationRange};

#[derive(Default)]
struct UpdateBatch {
    text: String,
    subscriptions: Vec<i64>,
    ranges: Vec<NotificationRange>,
    token: Option<String>,
}

#[derive(Default)]
pub(crate) struct UpdateDelivery {
    pub token: Option<String>,
    pub receipt: Option<i64>,
}
mod message_search;
pub(crate) mod metric_history;
mod owner_watch;
pub(crate) mod portable;
mod preferences;
mod safeguards;
mod shared_locks;
pub use shared_locks::{LockLookup, ProjectNames};
mod subscriptions;
mod thread_history;
mod thread_sort;
pub(crate) mod tokens;
pub use agent_query::ParsedAgentQuery;
pub use controls::{ControlRequest, ControlTargets, PermissionGrant};
pub use globals::GlobalSettings;
pub use message_search::MessageSearch;
pub use owner_watch::OwnerWatch;
pub use subscriptions::UsageWatch;
pub use thread_sort::ThreadFilter;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectedAgentConfig {
    model: String,
    effort: String,
}

#[derive(Deserialize)]
pub struct AgentConfigEdit {
    model: Option<String>,
    effort: Option<String>,
    continuation: Option<String>,
    #[serde(default)]
    ack_crashes: bool,
    if_config: Option<ExpectedAgentConfig>,
}

pub const GUIDE: &str = include_str!("guide.md");
pub const MODELS: &str = include_str!("models.md");
pub const STATES: [&str; 7] = [
    "working", "idle", "paused", "done", "closed", "crashed", "replaced",
];
pub const MARKS: [&str; 3] = ["new", "in-progress", "handled"];
pub const MAX_IDLE_WAIT_SECS: u64 = 7 * 24 * 60 * 60;

pub fn validate_wait_timeout(seconds: u64, idle: bool) -> R<()> {
    if idle {
        if !(1..=MAX_IDLE_WAIT_SECS).contains(&seconds) {
            return Err(bad("idle wait timeout must be between 1s and 7d"));
        }
    } else if !(1..=3600).contains(&seconds) {
        return Err(bad(
            "foreground wait timeout must be between 1s and 1h. For a longer deadline use acom wait --idle. For recurring events use acom subscribe.",
        ));
    }
    Ok(())
}

const PAUSE_ELIGIBLE: &str = "state IN ('working','idle','done')";
const RESUME_ELIGIBLE: &str = "state='paused'";
const RESTART_PAUSED: &str = "state='paused' AND pause_reason='restart'";
const PENDING_MESSAGES: &str =
    "FROM messages m JOIN members b ON b.thread_id=m.thread_id AND b.agent_id=?1
    WHERE m.id>b.last_notified AND m.sender<>?1 AND EXISTS(
        SELECT 1 FROM member_intervals i WHERE i.thread_id=m.thread_id AND i.agent_id=?1
        AND m.id>i.start_after AND (i.end_after IS NULL OR m.id<=i.end_after))";

#[derive(Clone, Copy, Debug)]
pub struct AgentFilter<'a> {
    pub group: Option<&'a str>,
    pub category: &'a str,
    pub search: &'a str,
    pub state: Option<&'a str>,
    pub pause_reason: Option<&'a str>,
    pub provider: Option<&'a str>,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub sort: Option<&'a str>,
    pub direction: Option<&'a str>,
    pub cursor: Option<&'a str>,
}

impl Default for AgentFilter<'_> {
    fn default() -> Self {
        Self {
            group: None,
            category: "all",
            search: "",
            state: None,
            pause_reason: None,
            provider: None,
            model: None,
            effort: None,
            sort: None,
            direction: None,
            cursor: None,
        }
    }
}

impl AgentFilter<'_> {
    pub fn normalized(self) -> R<ParsedAgentQuery> {
        ParsedAgentQuery::from_filter(self)
    }
}

/// Where acom keeps its data: `ACOM_HOME`, or `~/.acom`.
pub fn acom_home() -> PathBuf {
    match std::env::var_os("ACOM_HOME") {
        Some(h) => PathBuf::from(h),
        None => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".acom"),
    }
}

pub fn private_directory(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[derive(Debug)]
pub struct Fail(pub u16, pub String);
pub type R<T> = Result<T, Fail>;

impl Fail {
    pub fn at(self, operation: impl std::fmt::Display) -> Self {
        Self(self.0, format!("{operation}: {}", self.1))
    }

    pub fn report(&self, operation: impl std::fmt::Display) {
        report_diagnostic(format_args!("{operation}: {}", self.1));
    }
}

pub(crate) fn report_diagnostic(message: std::fmt::Arguments<'_>) {
    let timestamp: chrono::DateTime<chrono::Utc> = SystemTime::now().into();
    eprintln!("[{}] {message}", timestamp.format("%Y-%m-%dT%H:%M:%SZ"));
}

impl From<rusqlite::Error> for Fail {
    fn from(e: rusqlite::Error) -> Self {
        Fail(500, format!("database: {e}"))
    }
}
pub fn bad(m: impl Into<String>) -> Fail {
    Fail(400, m.into())
}
pub fn conflict(m: impl Into<String>) -> Fail {
    Fail(409, m.into())
}
pub fn not_found(m: impl Into<String>) -> Fail {
    Fail(404, m.into())
}

// ---------- settings ----------

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Limit {
    pub soft: Option<f64>,
    pub hard: Option<f64>,
}

impl Limit {
    /// "soft 6, hard 8", "soft none, hard 95%", or "no limit".
    pub fn text(&self, unit: &str) -> String {
        let v = |x: Option<f64>| x.map_or("none".to_string(), |x| format!("{x}{unit}"));
        match (self.soft, self.hard) {
            (None, None) => "no limit".into(),
            (s, h) => format!("soft {}, hard {}", v(s), v(h)),
        }
    }
}

/// One limit, checked against the value it would have after a launch or wake.
pub struct Check {
    what: String,
    value: f64,
    lim: Limit,
    unit: &'static str,
}

impl Check {
    fn over(&self, limit: Option<f64>) -> bool {
        // Counts are over once the new agent would exceed them; percentages once reached.
        limit.is_some_and(|l| {
            if self.unit.is_empty() {
                self.value > l
            } else {
                self.value >= l
            }
        })
    }
    fn line(&self, kind: &str) -> String {
        let now = if self.unit.is_empty() {
            format!("{} {}", self.value - 1.0, self.what)
        } else {
            format!("{} {:.0}{}", self.what, self.value, self.unit)
        };
        format!("{kind} limit reached: {now} ({})", self.lim.text(self.unit))
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct HarnessCfg {
    pub enabled: bool,
    pub models: Vec<String>,
    pub efforts: Vec<String>,
    pub model: String,
    pub effort: String,
    pub flags: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub active: Limit,
    pub active_per_harness: BTreeMap<String, Limit>,
    pub usage: BTreeMap<String, Limit>,
    pub context: Limit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_agents_created: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegated_crash_retries: Option<u32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_crashes: BTreeMap<String, safeguards::CrashThresholds>,
}

impl Limits {
    fn usage_limit(&self, provider: &str, window: &str) -> Option<&Limit> {
        if provider == "claude" {
            let key = match window {
                "five_hour" => "claude_five_hour",
                "seven_day" => "claude_seven_day",
                "seven_day_fable" => return self.usage.get("claude_seven_day_fable"),
                _ => return None,
            };
            self.usage.get(key)
        } else {
            self.usage.get(provider)
        }
    }
}

fn window_label(window: &str) -> &str {
    match window {
        "five_hour" => "five-hour",
        "seven_day" => "weekly",
        "seven_day_fable" => "weekly Fable",
        _ => window,
    }
}

fn is_fable(model: &str) -> bool {
    model == "fable" || model.starts_with("claude-fable-")
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub harnesses: BTreeMap<String, HarnessCfg>,
    pub limits: Limits,
    pub auto_resume: bool,
    pub done_closes: bool,
    pub max_lock_ttl_secs: u32,
    pub prompts: Prompts,
    #[serde(default, deserialize_with = "object_only")]
    pub preference_limits: PreferenceLimits,
    pub allow_agent_model_change: bool,
    pub allow_agent_effort_change: bool,
    pub crash_retries: BTreeMap<String, RetryRule>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct RetryRule {
    pub harness: String,
    pub model: String,
    #[serde(default)]
    pub same_model_retries: u32,
}

/// Only documented catalog conversions; custom models retain the requested effort.
fn recovery_effort(harness: &str, model: &str, inherited: &str) -> String {
    let Some(m) = crate::harness::catalog(harness)
        .into_iter()
        .find(|m| m.id == model)
    else {
        return inherited.into();
    };
    if m.efforts.contains(&inherited) {
        inherited.into()
    } else if m.efforts.len() == 1 {
        m.efforts[0].into()
    } else if matches!(inherited, "ultra" | "persistent") && m.efforts.contains(&"max") {
        "max".into()
    } else {
        inherited.into()
    }
}

fn check_model(harness: &str, model: &str) -> R<()> {
    if model.trim().is_empty() || model.contains(char::is_whitespace) {
        return Err(bad(format!("{model:?} isn't a model ID")));
    }
    for h in crate::harness::KNOWN {
        if crate::harness::catalog(h)
            .into_iter()
            .any(|m| m.id == model)
            && h != harness
        {
            return Err(bad(format!("{model} belongs to {h}, not {harness}")));
        }
    }
    Ok(())
}

fn check_choice(harness: &str, model: &str, effort: &str) -> R<()> {
    check_model(harness, model)?;
    if effort.trim().is_empty() || effort.contains(char::is_whitespace) {
        return Err(bad("choose a nonempty effort level"));
    }
    if let Some(m) = crate::harness::catalog(harness)
        .into_iter()
        .find(|m| m.id == model)
        && !m.efforts.contains(&effort)
    {
        return Err(bad(format!(
            "{model} doesn't support effort {effort} (it supports {})",
            m.efforts.join(", ")
        )));
    }
    Ok(())
}

fn default_max_lock_ttl_secs() -> u32 {
    900
}

#[derive(Default, Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Prompts {
    pub launch: String,
    pub wake: String,
    pub resume: String,
    pub compact: String,
}

// Only an omitted field gets None. Decode any supplied value, including null, as T.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

// Serde also decodes a struct from a positional array. An empty array would
// silently stand in for a policy initialized entirely from its defaults.
fn object_only<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let fields = serde_json::Map::<String, Value>::deserialize(d)?;
    T::deserialize(Value::Object(fields)).map_err(serde::de::Error::custom)
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct PreferenceLimits {
    pub guidance_bytes: Option<u32>,
    pub compact_bytes: Option<u32>,
}

impl Default for PreferenceLimits {
    fn default() -> Self {
        Self {
            guidance_bytes: Some(2000),
            compact_bytes: Some(1000),
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        // Allow every model acom knows, and every effort any of them supports.
        let cfg = |harness: &str, model: &str, flag: &str| {
            let models = crate::harness::catalog(harness);
            let mut efforts: Vec<String> = Vec::new();
            for e in models.iter().flat_map(|m| m.efforts) {
                if !efforts.iter().any(|x| x == e) {
                    efforts.push(e.to_string());
                }
            }
            HarnessCfg {
                enabled: true,
                models: models.iter().map(|m| m.id.to_string()).collect(),
                efforts,
                model: model.into(),
                effort: "medium".into(),
                flags: vec![flag.into()],
            }
        };
        let mut harnesses = BTreeMap::new();
        harnesses.insert(
            "claude".into(),
            cfg(
                "claude",
                "claude-opus-5-5",
                "--dangerously-skip-permissions",
            ),
        );
        harnesses.insert(
            "codex".into(),
            cfg(
                "codex",
                "gpt-6-sol",
                "--dangerously-bypass-approvals-and-sandbox",
            ),
        );
        let per = |s, h| Limit {
            soft: Some(s),
            hard: Some(h),
        };
        let mut active_per_harness = BTreeMap::new();
        let mut usage = BTreeMap::new();
        for h in ["claude", "codex"] {
            active_per_harness.insert(h.to_string(), per(4.0, 6.0));
        }
        for k in [
            "claude_five_hour",
            "claude_seven_day",
            "claude_seven_day_fable",
            "codex",
        ] {
            usage.insert(k.to_string(), per(80.0, 95.0));
        }
        Settings {
            harnesses,
            limits: Limits {
                active: per(6.0, 8.0),
                active_per_harness,
                usage,
                context: per(160_000.0, 200_000.0),
                max_agents_created: None,
                delegated_crash_retries: None,
                provider_crashes: BTreeMap::new(),
            },
            auto_resume: true,
            done_closes: true,
            max_lock_ttl_secs: default_max_lock_ttl_secs(),
            prompts: Prompts::default(),
            preference_limits: PreferenceLimits::default(),
            allow_agent_model_change: false,
            allow_agent_effort_change: false,
            crash_retries: BTreeMap::new(),
        }
    }
}

impl Settings {
    fn check(&self) -> R<()> {
        if self.max_lock_ttl_secs == 0 {
            return Err(bad("maximum lock TTL must be a positive number of seconds"));
        }
        for limit in [
            self.preference_limits.guidance_bytes,
            self.preference_limits.compact_bytes,
        ]
        .into_iter()
        .flatten()
        {
            if limit == 0 || limit > preferences::MAX_GUIDANCE_POLICY_BYTES {
                return Err(bad(format!(
                    "preference limits must be 1–{} UTF-8 bytes or null for no custom cap",
                    preferences::MAX_GUIDANCE_POLICY_BYTES
                )));
            }
        }
        if self.prompts.compact.len() > 4000 {
            return Err(bad("after-compaction guidance must be at most 4000 bytes"));
        }
        if [
            &self.prompts.launch,
            &self.prompts.wake,
            &self.prompts.resume,
        ]
        .iter()
        .any(|s| s.len() > 20_000)
        {
            return Err(bad(
                "prompt guidance must be at most 20000 bytes per scenario",
            ));
        }
        for (name, h) in &self.harnesses {
            if !crate::harness::KNOWN.contains(&name.as_str()) {
                return Err(bad(format!("unknown harness {name}")));
            }
            check_choice(name, &h.model, &h.effort)
                .map_err(|Fail(code, message)| Fail(code, format!("{name}: {message}")))?;
            for model in &h.models {
                check_model(name, model)?;
            }
            if h.efforts
                .iter()
                .any(|effort| effort.is_empty() || effort.contains(char::is_whitespace))
            {
                return Err(bad(format!(
                    "{name}: allowed efforts must be nonempty effort IDs"
                )));
            }
            if !h.models.contains(&h.model) {
                return Err(bad(format!(
                    "{name}: default model {} isn't in its allowed models",
                    h.model
                )));
            }
            if !h.efforts.contains(&h.effort) {
                return Err(bad(format!(
                    "{name}: default effort {} isn't in its allowed efforts",
                    h.effort
                )));
            }
        }
        for (source, rule) in &self.crash_retries {
            if source.trim().is_empty()
                || source.contains(char::is_whitespace)
                || source == &rule.model
            {
                return Err(bad(
                    "retry rules need a source model ID and a different target model",
                ));
            }
            check_model(&rule.harness, &rule.model)?;
            let target = self
                .harnesses
                .get(&rule.harness)
                .filter(|h| h.enabled)
                .ok_or_else(|| {
                    bad(format!(
                        "retry target harness {} isn't enabled",
                        rule.harness
                    ))
                })?;
            if !target.models.contains(&rule.model) {
                return Err(bad(
                    "retry target model must be in the target harness's allowed models",
                ));
            }
        }
        let l = &self.limits;
        for (provider, rule) in &l.provider_crashes {
            rule.check(provider)?;
        }
        for k in l.active_per_harness.keys() {
            if !crate::harness::KNOWN.contains(&k.as_str()) {
                return Err(bad(format!("unknown harness {k} in limits")));
            }
        }
        for (k, lim) in &l.usage {
            if ![
                "claude_five_hour",
                "claude_seven_day",
                "claude_seven_day_fable",
                "codex",
            ]
            .contains(&k.as_str())
            {
                return Err(bad(format!("unknown subscription window {k}")));
            }
            if [lim.soft, lim.hard].iter().flatten().any(|v| *v > 100.0) {
                return Err(bad(format!("{k}: usage limits must be between 0 and 100%")));
            }
        }
        let mut all = vec![
            ("active agents".to_string(), &l.active),
            ("context".to_string(), &l.context),
        ];
        all.extend(
            l.active_per_harness
                .iter()
                .map(|(k, v)| (format!("{k} active agents"), v)),
        );
        all.extend(l.usage.iter().map(|(k, v)| (format!("{k} usage"), v)));
        for (name, lim) in all {
            if [lim.soft, lim.hard]
                .iter()
                .flatten()
                .any(|v| !v.is_finite())
            {
                return Err(bad(format!("{name}: limits must be finite numbers")));
            }
            let negative = [lim.soft, lim.hard].iter().flatten().any(|v| *v < 0.0);
            let backwards = matches!((lim.soft, lim.hard), (Some(s), Some(h)) if s > h);
            if negative || backwards {
                return Err(bad(format!(
                    "{name}: limits can't be negative, and soft can't be above hard"
                )));
            }
        }
        Ok(())
    }
}

// ---------- state ----------

pub struct Proc {
    pub pid: u32,
    pub stopping: bool,
    pub model: String,
    pub effort: String,
    pub failure: Option<crate::harness::Failure>,
    pub diagnostic: Option<crate::harness::Failure>,
    pub completed: bool,
}

impl Proc {
    pub fn failure_reason(&self) -> Option<&str> {
        self.failure_detail()
            .map(|failure| failure.message.as_str())
    }

    pub fn failure_detail(&self) -> Option<&crate::harness::Failure> {
        self.failure.as_ref().or(if self.completed {
            None
        } else {
            self.diagnostic.as_ref()
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WaitAgents {
    All(String),
    Selected(Vec<i64>),
}

#[derive(Clone, Debug, Default)]
pub struct WaitOptions {
    pub context_above: Option<i64>,
    pub message_tag: Option<String>,
    pub agents: Option<WaitAgents>,
    pub states: Option<Vec<String>>,
    pub status_text: bool,
    pub after: Option<i64>,
    pub usage: Option<UsageWatch>,
    pub lock: Option<LockWatch>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockWatch {
    pub name: String,
    #[serde(default)]
    pub global: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentWatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    context_above: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message_tag: Option<String>,
    agents: Option<WaitAgents>,
    states: Vec<String>,
    status_text: bool,
    usage: Option<UsageWatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lock: Option<LockWatch>,
}

#[derive(Clone, Debug)]
pub struct Waiting {
    started_at: i64,
    expires_at: i64,
    deadline: Instant,
    watch: Option<AgentWatch>,
}

impl Waiting {
    pub fn view(&self) -> Value {
        let mut value = json!({
            "started_at":self.started_at,
            "expires_at":self.expires_at,
            "remaining_secs":self.deadline.saturating_duration_since(Instant::now()).as_secs_f64().ceil() as u64,
        });
        if let Some(watch) = &self.watch {
            if let Some(tag) = &watch.message_tag {
                value["message_tag"] = json!(tag);
            }
            value["agents"] = json!(watch.agents);
            value["states"] = json!(watch.states);
            value["status_text"] = json!(watch.status_text);
            value["usage"] = json!(watch.usage);
            value["lock"] = json!(watch.lock);
        }
        value
    }

    fn detail_view(&self) -> Value {
        let mut value = self.view();
        // Chunked details must not change version merely because a second passes.
        value.as_object_mut().unwrap().remove("remaining_secs");
        value
    }
}

pub struct St {
    project_key: Option<String>,
    pub db: Connection,
    pub shutting_down: bool,
    pub starts_held: bool,
    pub waiting_updates: HashMap<i64, Waiting>,
    pub stopping_agents: HashSet<i64>,
    /// Lock queues by (project, lock name).
    pub queues: HashMap<(i64, String), Vec<i64>>,
    pub procs: HashMap<i64, Proc>,
    /// Reaped workers can still have buffered failure events to drain.
    pub reaped: HashSet<i64>,
}

#[derive(Default)]
struct DashboardCache {
    agents: Option<(i64, Value)>,
    unread: Option<(i64, i64)>,
    lifecycle: agent_sort::LifecycleCache,
    agent_order: Option<(String, Vec<i64>)>,
}

pub struct App {
    pub(crate) issues: Arc<crate::issues::Store>,
    dashboard_cache: Mutex<DashboardCache>,
    maintenance: std::sync::RwLock<Option<maintenance::Directory>>,
    pub(crate) activity: crate::activity::Capture,
    pub(crate) project_names: Arc<std::sync::RwLock<ProjectNames>>,
    pub st: Mutex<St>,
    pub cv: Condvar,
    /// Where acom keeps its data (`~/.acom`).
    pub home: PathBuf,
    pub url: String,
    pub exe: PathBuf,
    pub metric_history: Mutex<metric_history::History>,
}

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS projects (id INTEGER PRIMARY KEY AUTOINCREMENT, path TEXT NOT NULL UNIQUE, name TEXT NOT NULL, created_at INTEGER NOT NULL,
  config INTEGER DEFAULT 1, custom TEXT);
CREATE TABLE IF NOT EXISTS agents (
  id INTEGER PRIMARY KEY, project INTEGER NOT NULL, name TEXT NOT NULL, grp TEXT, task TEXT NOT NULL,
  harness TEXT NOT NULL, model TEXT NOT NULL, effort TEXT NOT NULL,
  state TEXT NOT NULL, rest TEXT NOT NULL DEFAULT 'idle', status_text TEXT, session_id TEXT,
  launched_by INTEGER NOT NULL, launched_at INTEGER NOT NULL, pid INTEGER,
  pause_reason TEXT, pause_from TEXT, paused_at INTEGER, done_req INTEGER NOT NULL DEFAULT 0,
  context_warned INTEGER NOT NULL DEFAULT 0,
  turns INTEGER NOT NULL DEFAULT 0, ended_at INTEGER, wake_queued_at INTEGER, wake_why TEXT,
  session_started INTEGER NOT NULL DEFAULT 0, seen_model TEXT, problem TEXT, paused_by TEXT);
CREATE INDEX IF NOT EXISTS agents_launcher ON agents(launched_by);
CREATE TABLE IF NOT EXISTS threads (id INTEGER PRIMARY KEY, project INTEGER NOT NULL, title TEXT NOT NULL, created_by INTEGER NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS thread_access (thread_id INTEGER PRIMARY KEY, private INTEGER NOT NULL CHECK(private IN (0,1)), joinable INTEGER NOT NULL CHECK(joinable IN (0,1)));
CREATE TABLE IF NOT EXISTS closed_threads (thread_id INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS thread_owners (thread_id INTEGER PRIMARY KEY, agent_id INTEGER NOT NULL CHECK(agent_id>0));
CREATE TABLE IF NOT EXISTS thread_exclusions (thread_id INTEGER NOT NULL, agent_id INTEGER NOT NULL, PRIMARY KEY(thread_id,agent_id));
CREATE TABLE IF NOT EXISTS members (thread_id INTEGER NOT NULL, agent_id INTEGER NOT NULL, last_notified INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (thread_id, agent_id));
CREATE TABLE IF NOT EXISTS reopen_requests (agent INTEGER NOT NULL, message INTEGER PRIMARY KEY);
CREATE INDEX IF NOT EXISTS reopen_agent ON reopen_requests(agent);
CREATE TRIGGER IF NOT EXISTS cancel_reopen AFTER UPDATE OF state ON agents
 WHEN OLD.state='working' AND NEW.state<>'working' BEGIN
 DELETE FROM reopen_requests WHERE agent=NEW.id;
END;
CREATE TRIGGER IF NOT EXISTS leave_reopen AFTER DELETE ON members BEGIN
 DELETE FROM reopen_requests WHERE agent=OLD.agent_id AND message IN (SELECT id FROM messages WHERE thread_id=OLD.thread_id);
END;
CREATE TABLE IF NOT EXISTS message_tags (id INTEGER PRIMARY KEY, message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE, tag TEXT NOT NULL, UNIQUE(message_id,tag));
CREATE INDEX IF NOT EXISTS tag_messages ON message_tags(tag,message_id);
CREATE TABLE IF NOT EXISTS messages (id INTEGER PRIMARY KEY, thread_id INTEGER NOT NULL, sender INTEGER NOT NULL, text TEXT NOT NULL, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS messages_thread ON messages(thread_id, id);
CREATE INDEX IF NOT EXISTS messages_recent ON messages(thread_id, at DESC, id DESC);
CREATE TABLE IF NOT EXISTS user_reads (thread_id INTEGER PRIMARY KEY, message_id INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS user_drafts (thread_id INTEGER PRIMARY KEY, text TEXT NOT NULL, version TEXT NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS message_receipts (message_id INTEGER NOT NULL, agent_id INTEGER NOT NULL, notified_at INTEGER, fetched_at INTEGER, PRIMARY KEY(message_id,agent_id));
CREATE TABLE IF NOT EXISTS wait_message_receipts (delivery_id INTEGER NOT NULL, agent_id INTEGER NOT NULL, thread_id INTEGER NOT NULL, after_id INTEGER NOT NULL, through_id INTEGER NOT NULL, PRIMARY KEY(delivery_id,thread_id));
CREATE TABLE IF NOT EXISTS message_chunk_ranges (agent_id INTEGER NOT NULL, resource TEXT NOT NULL, version TEXT NOT NULL, start_byte INTEGER NOT NULL, end_byte INTEGER NOT NULL, PRIMARY KEY(agent_id,resource,version,start_byte));
CREATE TABLE IF NOT EXISTS marks (agent_id INTEGER NOT NULL, message_id INTEGER NOT NULL, mark TEXT NOT NULL, PRIMARY KEY (agent_id, message_id));
CREATE TABLE IF NOT EXISTS locks (project INTEGER NOT NULL, name TEXT NOT NULL, about TEXT NOT NULL, created_at INTEGER NOT NULL,
  holder INTEGER, acquired_at INTEGER, expires_at INTEGER, run_id TEXT,
  PRIMARY KEY (project, name));
CREATE TABLE IF NOT EXISTS lock_controls (project INTEGER NOT NULL, name TEXT NOT NULL,
  disabled INTEGER NOT NULL CHECK(disabled IN (0,1)), generation INTEGER NOT NULL CHECK(generation>0),
  PRIMARY KEY(project,name), FOREIGN KEY(project,name) REFERENCES locks(project,name) ON DELETE CASCADE);
CREATE TABLE IF NOT EXISTS notices (id INTEGER PRIMARY KEY, agent_id INTEGER NOT NULL, text TEXT NOT NULL, at INTEGER NOT NULL, shown INTEGER NOT NULL DEFAULT 0, delivery TEXT NOT NULL DEFAULT 'normal');
CREATE INDEX IF NOT EXISTS pending_notices ON notices(agent_id,delivery) WHERE shown=0;
CREATE INDEX IF NOT EXISTS notices_agent ON notices(agent_id,id);
CREATE INDEX IF NOT EXISTS notices_delivery ON notices(agent_id,shown,id);
CREATE TABLE IF NOT EXISTS update_deliveries (id INTEGER PRIMARY KEY AUTOINCREMENT, agent_id INTEGER NOT NULL UNIQUE, text TEXT);
CREATE TABLE IF NOT EXISTS wait_watch_cursors (agent_id INTEGER NOT NULL, filter TEXT NOT NULL, event_id INTEGER NOT NULL,
  PRIMARY KEY(agent_id,filter));
CREATE TABLE IF NOT EXISTS usage_soft_warnings (agent_id INTEGER NOT NULL, provider TEXT NOT NULL, scope TEXT NOT NULL,
  threshold REAL NOT NULL, windows TEXT NOT NULL, PRIMARY KEY(agent_id,provider,scope));
CREATE TABLE IF NOT EXISTS agent_retries (agent_id INTEGER PRIMARY KEY, source TEXT NOT NULL, effort TEXT, tried TEXT NOT NULL, handled INTEGER NOT NULL DEFAULT 0, replacement INTEGER, blocked TEXT, same_model_attempts INTEGER NOT NULL DEFAULT 0, eligible_at INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS agent_quota_blocks (agent_id INTEGER PRIMARY KEY, provider TEXT NOT NULL, win TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS agent_failures (agent_id INTEGER PRIMARY KEY, details TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS agent_log_state (agent_id INTEGER PRIMARY KEY, last_output_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS account_cursor(id INTEGER PRIMARY KEY CHECK(id=1), event_id INTEGER NOT NULL);
INSERT OR IGNORE INTO account_cursor VALUES(1,0);
CREATE TABLE IF NOT EXISTS pending_config_changes(config INTEGER PRIMARY KEY, previous TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS agent_continuations (agent_id INTEGER PRIMARY KEY, text TEXT NOT NULL, blocked TEXT, attempted INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS agent_handoffs (agent_id INTEGER PRIMARY KEY, request TEXT NOT NULL, blocked TEXT, attempted INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS agent_starts (agent_id INTEGER PRIMARY KEY, predecessor INTEGER NOT NULL, blocked TEXT, attempted INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS activity (id INTEGER PRIMARY KEY, project INTEGER, at INTEGER NOT NULL, actor TEXT NOT NULL, what TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS thread_filters (thread_id INTEGER PRIMARY KEY, states TEXT NOT NULL, groups TEXT NOT NULL, watch TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS member_intervals (id INTEGER PRIMARY KEY AUTOINCREMENT, thread_id INTEGER NOT NULL, agent_id INTEGER NOT NULL,
  start_after INTEGER NOT NULL, end_after INTEGER);
CREATE INDEX IF NOT EXISTS intervals_member ON member_intervals(thread_id,agent_id,start_after,end_after);
CREATE TABLE IF NOT EXISTS events (id INTEGER PRIMARY KEY AUTOINCREMENT, project INTEGER NOT NULL, at INTEGER NOT NULL,
  kind TEXT NOT NULL, actor TEXT NOT NULL, agent INTEGER, thread INTEGER, lock TEXT, details TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS events_agent ON events(project,agent,id);
CREATE INDEX IF NOT EXISTS events_thread ON events(project,thread,id);
CREATE INDEX IF NOT EXISTS thread_changes ON events(thread,id) WHERE kind GLOB 'thread.*';
CREATE TABLE IF NOT EXISTS summary_cursors (agent_id INTEGER PRIMARY KEY, event_id INTEGER NOT NULL DEFAULT 0);

-- Membership intervals and their events are part of the statement that joins/leaves.
CREATE TRIGGER IF NOT EXISTS member_joined AFTER INSERT ON members BEGIN
  INSERT INTO member_intervals(thread_id,agent_id,start_after)
    VALUES(NEW.thread_id,NEW.agent_id,(SELECT coalesce(max(id),0) FROM messages WHERE thread_id=NEW.thread_id));
  INSERT INTO events(project,at,kind,actor,agent,thread,details)
    SELECT project,unixepoch(),'thread.joined','acom',NEW.agent_id,NEW.thread_id,
      json_object('reason',CASE WHEN NEW.agent_id<>0 AND EXISTS(SELECT 1 FROM thread_filters WHERE thread_id=NEW.thread_id)
                               THEN 'matched live filters' ELSE 'member added' END)
    FROM threads WHERE id=NEW.thread_id;
END;
CREATE TRIGGER IF NOT EXISTS member_left AFTER DELETE ON members BEGIN
  UPDATE member_intervals SET end_after=(SELECT coalesce(max(id),0) FROM messages WHERE thread_id=OLD.thread_id)
    WHERE thread_id=OLD.thread_id AND agent_id=OLD.agent_id AND end_after IS NULL;
  INSERT INTO events(project,at,kind,actor,agent,thread,details)
    SELECT project,unixepoch(),'thread.left','acom',OLD.agent_id,OLD.thread_id,
      json_object('reason',CASE WHEN OLD.agent_id<>0 AND EXISTS(SELECT 1 FROM thread_filters WHERE thread_id=OLD.thread_id)
                               THEN 'no longer matched live filters' ELSE 'member removed' END)
    FROM threads WHERE id=OLD.thread_id;
END;

-- Every state/group write, including recovery and startup writes, reconciles the
-- live audience in the same SQLite statement. No separate tick can lag behind it.
DROP TRIGGER IF EXISTS agent_created;
CREATE TRIGGER agent_created AFTER INSERT ON agents BEGIN
  INSERT INTO events(project,at,kind,actor,agent,details)
    VALUES(NEW.project,unixepoch(),'agent.created',CASE WHEN NEW.launched_by=0 THEN 'user' ELSE 'agent '||NEW.launched_by END,
      NEW.id,json_object('state',NEW.state,'group',NEW.grp,'harness',NEW.harness,'model',NEW.model,'effort',NEW.effort));
  INSERT OR IGNORE INTO members(thread_id,agent_id,last_notified)
    SELECT t.id,NEW.id,(SELECT coalesce(max(id),0) FROM messages WHERE thread_id=t.id)
    FROM threads t JOIN thread_filters f ON f.thread_id=t.id WHERE t.project=NEW.project
      AND NOT EXISTS(SELECT 1 FROM thread_exclusions x WHERE x.thread_id=t.id AND x.agent_id=NEW.id)
      AND NOT EXISTS(SELECT 1 FROM thread_access p WHERE p.thread_id=t.id AND (p.private=1 OR p.joinable=0))
      AND EXISTS(SELECT 1 FROM json_each(f.states) WHERE value=NEW.state)
      AND (json_array_length(f.groups)=0 OR EXISTS(SELECT 1 FROM json_each(f.groups) WHERE value=NEW.grp));
END;
DROP TRIGGER IF EXISTS agent_audience;
CREATE TRIGGER agent_audience AFTER UPDATE OF state,grp ON agents
WHEN OLD.state<>NEW.state OR OLD.grp IS NOT NEW.grp BEGIN
  INSERT INTO events(project,at,kind,actor,agent,details)
    SELECT NEW.project,unixepoch(),'agent.state','acom',NEW.id,json_object('from',OLD.state,'to',NEW.state)
    WHERE OLD.state<>NEW.state;
  INSERT INTO events(project,at,kind,actor,agent,details)
    SELECT NEW.project,unixepoch(),'agent.group','agent '||NEW.id,NEW.id,json_object('from',OLD.grp,'to',NEW.grp)
    WHERE OLD.grp IS NOT NEW.grp;
  DELETE FROM members WHERE agent_id=NEW.id AND thread_id IN (
    SELECT t.id FROM threads t JOIN thread_filters f ON f.thread_id=t.id WHERE t.project=NEW.project
      AND NOT (EXISTS(SELECT 1 FROM json_each(f.states) WHERE value=NEW.state)
        AND (json_array_length(f.groups)=0 OR EXISTS(SELECT 1 FROM json_each(f.groups) WHERE value=NEW.grp))));
  INSERT OR IGNORE INTO members(thread_id,agent_id,last_notified)
    SELECT t.id,NEW.id,(SELECT coalesce(max(id),0) FROM messages WHERE thread_id=t.id)
    FROM threads t JOIN thread_filters f ON f.thread_id=t.id WHERE t.project=NEW.project
      AND NOT EXISTS(SELECT 1 FROM thread_exclusions x WHERE x.thread_id=t.id AND x.agent_id=NEW.id)
      AND NOT EXISTS(SELECT 1 FROM thread_access p WHERE p.thread_id=t.id AND (p.private=1 OR p.joinable=0))
      AND EXISTS(SELECT 1 FROM json_each(f.states) WHERE value=NEW.state)
      AND (json_array_length(f.groups)=0 OR EXISTS(SELECT 1 FROM json_each(f.groups) WHERE value=NEW.grp));
END;
CREATE TRIGGER IF NOT EXISTS agent_status AFTER UPDATE OF status_text ON agents
WHEN OLD.status_text IS NOT NEW.status_text BEGIN
  INSERT INTO events(project,at,kind,actor,agent,details)
    VALUES(NEW.project,unixepoch(),'agent.status','agent '||NEW.id,NEW.id,json_object('from',OLD.status_text,'to',NEW.status_text));
END;
CREATE TRIGGER IF NOT EXISTS agent_configured AFTER UPDATE OF model,effort ON agents
WHEN OLD.model<>NEW.model OR OLD.effort<>NEW.effort BEGIN
  INSERT INTO events(project,at,kind,actor,agent,details)
    VALUES(NEW.project,unixepoch(),'agent.configured','acom',NEW.id,
      json_object('from_model',OLD.model,'model',NEW.model,'from_effort',OLD.effort,'effort',NEW.effort));
END;
CREATE TRIGGER IF NOT EXISTS lock_acquired AFTER UPDATE OF holder ON locks
WHEN NEW.holder IS NOT NULL AND OLD.holder IS NOT NEW.holder BEGIN
  INSERT INTO events(project,at,kind,actor,agent,lock,details)
    VALUES(NEW.project,unixepoch(),'lock.acquired','agent '||NEW.holder,NEW.holder,NEW.name,
      json_object('expires_at',NEW.expires_at));
END;
CREATE TRIGGER IF NOT EXISTS lock_created AFTER INSERT ON locks BEGIN
  INSERT INTO events(project,at,kind,actor,agent,lock,details)
    VALUES(NEW.project,unixepoch(),'lock.created','acom',NEW.holder,NEW.name,json_object('about',NEW.about));
END;
DROP TRIGGER IF EXISTS lock_released;
CREATE TRIGGER lock_released AFTER UPDATE OF holder ON locks
WHEN OLD.holder IS NOT NULL AND OLD.holder IS NOT NEW.holder BEGIN
  INSERT INTO events(project,at,kind,actor,agent,lock,details)
    VALUES(OLD.project,unixepoch(),CASE WHEN OLD.expires_at<=unixepoch() THEN 'lock.expired' ELSE 'lock.released' END,
      'acom',OLD.holder,OLD.name,json_object('acquired_at',OLD.acquired_at,'expires_at',OLD.expires_at,
        'available',json(CASE WHEN EXISTS(SELECT 1 FROM lock_controls WHERE project=OLD.project AND name=OLD.name AND disabled=1)
                              THEN 'false' ELSE 'true' END)));
END;
CREATE TRIGGER IF NOT EXISTS lock_changed AFTER UPDATE OF expires_at ON locks
WHEN NEW.holder IS NOT NULL AND OLD.holder=NEW.holder
  AND OLD.expires_at IS NOT NEW.expires_at BEGIN
  INSERT INTO events(project,at,kind,actor,agent,lock,details)
    VALUES(NEW.project,unixepoch(),CASE WHEN NEW.expires_at<OLD.expires_at THEN 'lock.shortened' ELSE 'lock.renewed' END,
      'acom',NEW.holder,NEW.name,json_object('expires_at',NEW.expires_at));
END;
CREATE TABLE IF NOT EXISTS view_revisions (name TEXT PRIMARY KEY, value INTEGER NOT NULL);
INSERT OR IGNORE INTO view_revisions VALUES('epoch',0);
CREATE TABLE IF NOT EXISTS view_ids (name TEXT PRIMARY KEY, id INTEGER NOT NULL);
INSERT OR IGNORE INTO view_ids SELECT 'activity',coalesce(max(id),0) FROM activity;
INSERT OR IGNORE INTO view_ids SELECT 'messages',coalesce(max(id),0) FROM messages;
INSERT OR IGNORE INTO view_ids SELECT 'threads',coalesce(max(id),0) FROM threads;
INSERT OR IGNORE INTO view_ids SELECT 'locks',coalesce(max(rowid),0) FROM locks;
INSERT OR IGNORE INTO view_ids SELECT 'notices',coalesce(max(id),0) FROM notices;
PRAGMA application_id=1094929731;
PRAGMA user_version=3;
";

// Revision counters participate in the same SQLite transaction as their rows,
// including external writes. No-op updates do not invalidate a snapshot.
fn initialize_views(db: &Connection) -> R<()> {
    db.execute_batch(controls::SCHEMA)?;
    db.execute_batch(controls::delegation::SCHEMA)?;
    db.execute_batch(preferences::SCHEMA)?;
    db.execute_batch(guidance::SCHEMA)?;
    db.execute_batch(safeguards::SCHEMA)?;
    accounts::initialize(db, None)?;
    db.execute_batch(subscriptions::SCHEMA)?;
    db.execute_batch(diagnostics::SCHEMA)?;
    db.execute_batch(tokens::SCHEMA)?;
    db.execute_batch(cost::SCHEMA)?;
    db.execute_batch(scheduled::SCHEMA)?;
    db.execute_batch(metric_history::SCHEMA)?;
    db.create_scalar_function(
        "acom_lower",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(ctx.get::<String>(0)?.to_lowercase()),
    )?;
    db.create_scalar_function(
        "acom_snippet",
        2,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            Ok(message_search::snippet(
                &ctx.get::<String>(0)?,
                &ctx.get::<String>(1)?,
            ))
        },
    )?;
    for table in [
        "projects",
        "agents",
        "agent_token_usage",
        "scheduled_launches",
        "turn_costs",
        "model_notes",
        "context_observations",
        "message_receipts",
        "quiet_messages",
        "reopen_requests",
        "threads",
        "messages",
        "members",
        "member_intervals",
        "thread_filters",
        "thread_access",
        "closed_threads",
        "thread_owners",
        "thread_exclusions",
        "user_reads",
        "marks",
        "locks",
        "lock_controls",
        "activity",
        "events",
        "notices",
        "agent_handoffs",
        "agent_starts",
        "agent_retries",
        "agent_failures",
        "agent_log_state",
        "subscriptions",
        "subscription_updates",
    ] {
        db.execute("INSERT OR IGNORE INTO view_revisions VALUES(?1,0)", [table])?;
        let columns: Vec<String> = rows(db, &format!("PRAGMA table_info({table})"), [])?
            .into_iter()
            .map(|v| v["name"].as_str().unwrap().to_string())
            .collect();
        let changed = columns
            .iter()
            .map(|column| format!("OLD.\"{column}\" IS NOT NEW.\"{column}\""))
            .collect::<Vec<_>>()
            .join(" OR ");
        for operation in ["INSERT", "UPDATE", "DELETE"] {
            let when = if operation == "UPDATE" {
                format!("WHEN {changed}")
            } else {
                String::new()
            };
            db.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS view_{table}_{operation} AFTER {operation} ON {table} {when} BEGIN UPDATE view_revisions SET value=value+1 WHERE name='{table}'; END;"))?;
        }
    }
    for table in ["activity", "messages", "threads", "locks", "notices"] {
        db.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS view_id_{table} AFTER INSERT ON {table} BEGIN UPDATE view_ids SET id=max(id,NEW.rowid) WHERE name='{table}'; END;"))?;
    }
    db.execute(
        "INSERT OR IGNORE INTO view_revisions VALUES('project_counts',0)",
        [],
    )?;
    for operation in ["INSERT", "UPDATE", "DELETE"] {
        let when = if operation == "UPDATE" {
            "WHEN OLD.project IS NOT NEW.project OR (OLD.state IN ('working','idle')) IS NOT (NEW.state IN ('working','idle'))"
        } else {
            ""
        };
        db.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS view_project_counts_{operation} AFTER {operation} ON agents {when} BEGIN UPDATE view_revisions SET value=value+1 WHERE name='project_counts'; END;"))?;
    }
    db.execute(
        "UPDATE view_revisions SET value=value+1 WHERE name='epoch'",
        [],
    )?;
    Ok(())
}

/// Development schemas changed before release; don't serve a half-working old
/// database or alter its records. Starting with a separate ACOM_HOME is safe.
pub(crate) fn check_stored_schema(db: &Connection) -> R<()> {
    let populated: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table')",
        [],
        |r| r.get(0),
    )?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let application: i64 = db.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    if (populated || version != 0 || application != 0)
        && (version != 3 || application != 1094929731)
    {
        return Err(conflict(
            "this database uses an unsupported development format. It has not been changed. Keep a backup and use a fresh ACOM_HOME.",
        ));
    }
    if populated {
        for saved in rows(
            db,
            "SELECT id,custom FROM projects WHERE custom IS NOT NULL",
            [],
        )? {
            let id = &saved["id"];
            let text = saved["custom"].as_str().ok_or_else(|| {
                bad(format!(
                    "invalid saved settings type for project {id}; saved data has not been changed"
                ))
            })?;
            let settings: Settings = serde_json::from_str(text).map_err(|e| {
                bad(format!(
                    "invalid saved settings for project {id}: {e}; saved data has not been changed"
                ))
            })?;
            settings.check().map_err(|e| {
                bad(format!(
                    "invalid saved settings for project {id}: {}; saved data has not been changed",
                    e.1
                ))
            })?;
        }
    }
    Ok(())
}
/// An agent row, as the rules need it.
pub struct Agent {
    pub id: i64,
    pub project: i64,
    pub name: String,
    pub grp: Option<String>,
    pub task: String,
    pub harness: String,
    pub model: String,
    pub effort: String,
    pub state: String,
    pub rest: String,
    pub session: Option<String>,
    pub launched_by: i64,
    pub pause_from: Option<String>,
    pub paused_at: Option<i64>,
    pub done_req: bool,
    pub turns: i64,
    pub problem: Option<String>,
}

pub fn who(id: i64) -> String {
    if id == 0 {
        "user".into()
    } else {
        format!("agent {id}")
    }
}

/// "user", "agent 3", or "user (via agent 7)" for a user command an agent ran.
pub fn actor(agent: i64, via: Option<i64>) -> String {
    match (agent, via) {
        (0, Some(v)) => format!("user (via agent {v})"),
        (a, _) => who(a),
    }
}

fn public_project(value: &mut Value, project: &str) {
    match value {
        Value::Array(items) => {
            for item in items {
                public_project(item, project);
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                if key == "project" && item.is_number() {
                    *item = json!(project);
                } else {
                    public_project(item, project);
                }
            }
        }
        _ => {}
    }
}

pub fn hhmm(t: i64) -> String {
    // Local time without pulling in a date crate.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = t as libc::time_t;
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

fn sql_val(v: rusqlite::types::Value) -> Value {
    use rusqlite::types::Value as V;
    match v {
        V::Null | V::Blob(_) => Value::Null,
        V::Integer(i) => json!(i),
        V::Real(f) => json!(f),
        V::Text(t) => json!(t),
    }
}

/// Run a query and return each row as a JSON object keyed by column name.
pub fn rows(db: &Connection, sql: &str, p: impl rusqlite::Params) -> R<Vec<Value>> {
    let mut s = db.prepare(sql)?;
    let names: Vec<String> = s.column_names().map(str::to_owned).collect();
    let it = s.query_map(p, |r| {
        let mut m = serde_json::Map::new();
        for (i, n) in names.iter().enumerate() {
            m.insert(n.clone(), sql_val(r.get(i)?));
        }
        Ok(Value::Object(m))
    })?;
    Ok(it.collect::<Result<_, _>>()?)
}

#[derive(Default)]
pub struct LeaseRequest {
    pub run_id: Option<String>,
    pub renewing: bool,
}

impl LeaseRequest {
    fn ttl(&self, requested: Option<u64>, max: u64) -> R<u64> {
        let ttl = requested.unwrap_or(if self.run_id.is_some() {
            max.min(30)
        } else {
            max
        });
        if ttl == 0 || ttl > max {
            return Err(bad(format!(
                "lock TTL must be 1–{max} seconds; use --ttl within the project's maximum"
            )));
        }
        if self.run_id.is_some() && ttl < 5 {
            return Err(bad("lock run requires a lease of at least 5 seconds"));
        }
        Ok(ttl)
    }

    fn check(&self, mine: bool, current: Option<&str>) -> R<()> {
        if self.renewing && (!mine || current != self.run_id.as_deref()) {
            return Err(conflict("the command's lock lease ended"));
        }
        if mine && !self.renewing && (self.run_id.is_some() || current.is_some()) {
            return Err(conflict(
                "already held by this agent; lock run requires its own lease",
            ));
        }
        Ok(())
    }
}

struct LocalLock {
    run_id: Option<String>,
    holder: Option<i64>,
    acquired_at: i64,
    disabled: bool,
    generation: i64,
}

impl St {
    pub(crate) fn require_starts_allowed(&self) -> R<()> {
        if self.shutting_down {
            return Err(conflict("the server is stopping"));
        }
        if self.starts_held {
            return Err(conflict(
                "agent starts are held; allow automatic starts for this project first",
            ));
        }
        Ok(())
    }

    fn save_failure(&self, id: i64, failure: &crate::harness::Failure) -> R<()> {
        self.db.execute(
            "INSERT INTO agent_failures(agent_id,details) VALUES(?1,?2)
             ON CONFLICT(agent_id) DO UPDATE SET details=excluded.details",
            params![id, json!(failure).to_string()],
        )?;
        Ok(())
    }

    fn failure_details(&self, id: i64) -> R<Value> {
        let saved: Option<String> = self
            .db
            .query_row(
                "SELECT details FROM agent_failures WHERE agent_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        saved
            .map(|saved| serde_json::from_str(&saved).map_err(|e| Fail(500, e.to_string())))
            .transpose()
            .map(|value| value.unwrap_or(Value::Null))
    }

    /// Commit a related group of writes together, also inside an existing savepoint.
    fn atomic<T>(&mut self, change: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        let outer = self.db.is_autocommit();
        if outer {
            self.db.execute_batch("BEGIN IMMEDIATE")?;
        }
        if let Err(error) = self.db.execute_batch("SAVEPOINT change") {
            if outer {
                let _ = self.db.execute_batch("ROLLBACK");
            }
            return Err(error.into());
        }
        let result = change(self);
        match result {
            Ok(value) => {
                if let Err(e) = self.db.execute_batch("RELEASE change") {
                    let _ = self.db.execute_batch("ROLLBACK TO change; RELEASE change");
                    if outer {
                        let _ = self.db.execute_batch("ROLLBACK");
                    }
                    return Err(e.into());
                }
                if outer && let Err(e) = self.db.execute_batch("COMMIT") {
                    let _ = self.db.execute_batch("ROLLBACK");
                    return Err(e.into());
                }
                Ok(value)
            }
            Err(e) => {
                self.db
                    .execute_batch("ROLLBACK TO change; RELEASE change")?;
                if outer {
                    self.db.execute_batch("ROLLBACK")?;
                }
                Err(e)
            }
        }
    }

    pub(crate) fn event(
        &self,
        project: i64,
        agent: Option<i64>,
        thread: Option<i64>,
        kind: &str,
        actor: &str,
        details: Value,
    ) -> R<()> {
        self.db.execute(
            "INSERT INTO events(project,at,kind,actor,agent,thread,details) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![project,now(),kind,actor,agent,thread,details.to_string()],
        )?;
        Ok(())
    }

    pub(crate) fn observe_usage(
        &self,
        provider: &str,
        win: &str,
        used: f64,
        reset: Option<i64>,
    ) -> R<()> {
        subscriptions::observe_usage(self, provider, win, used, reset)
    }

    /// A project's settings: its custom ones, or the saved config it uses.
    /// No project means the Default config.
    pub fn settings_for(&self, project: Option<i64>) -> Settings {
        let json: Option<String> = match project {
            Some(p) => self
                .db
                .query_row(
                    "SELECT coalesce(p.custom, c.settings) FROM projects p
                     LEFT JOIN global.configs c ON c.id=p.config AND p.config<>1 WHERE p.id=?1",
                    [p],
                    |r| r.get(0),
                )
                .ok()
                .flatten(),
            None => None,
        };
        json.and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn agent(&self, id: i64) -> R<Agent> {
        self.db
            .query_row(
                "SELECT name,grp,task,harness,model,effort,state,rest,session_id,launched_by,
                        pause_from,paused_at,done_req,project,problem,turns FROM agents WHERE id=?1",
                [id],
                |r| {
                    Ok(Agent {
                        id,
                        name: r.get(0)?,
                        grp: r.get(1)?,
                        task: r.get(2)?,
                        harness: r.get(3)?,
                        model: r.get(4)?,
                        effort: r.get(5)?,
                        state: r.get(6)?,
                        rest: r.get(7)?,
                        session: r.get(8)?,
                        launched_by: r.get(9)?,
                        pause_from: r.get(10)?,
                        paused_at: r.get(11)?,
                        done_req: r.get::<_, i64>(12)? != 0,
                        project: r.get(13)?,
                        problem: r.get(14)?,
                        turns: r.get(15)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| not_found(format!("no agent {id}")))
    }

    /// A project's name and folder.
    pub fn project(&self, id: i64) -> R<(String, String)> {
        self.db
            .query_row("SELECT name, path FROM projects WHERE id=?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?
            .ok_or_else(|| not_found(format!("no project {id}")))
    }

    pub fn set_state(&self, id: i64, state: &str) -> R<()> {
        let ended = matches!(state, "done" | "closed" | "crashed" | "replaced");
        self.db.execute(
            "UPDATE agents SET state=?2, ended_at=CASE WHEN ?3 THEN ?4 ELSE NULL END WHERE id=?1",
            params![id, state, ended, now()],
        )?;
        Ok(())
    }

    /// Record an activity line, for one project or (None) for all of them.
    pub fn log(&self, project: Option<i64>, actor: &str, what: &str) -> R<()> {
        self.db.execute(
            "INSERT INTO activity(id,project,at,actor,what) VALUES((SELECT max((SELECT id FROM view_ids WHERE name='activity'),coalesce(max(id),0))+1 FROM activity),?1,?2,?3,?4)",
            params![project, now(), actor, what],
        )?;
        Ok(())
    }

    /// Record an activity line about an agent, in its project.
    pub fn log_for(&self, agent: i64, actor: &str, what: &str) -> R<()> {
        let project = self.agent(agent)?.project;
        self.log(Some(project), actor, what)
    }

    pub fn notice(&self, agent: i64, text: &str) -> R<()> {
        self.db.execute(
            "INSERT INTO notices(id,agent_id,text,at) VALUES((SELECT max((SELECT id FROM view_ids WHERE name='notices'),coalesce(max(id),0))+1 FROM notices),?1,?2,?3)",
            params![agent, text, now()],
        )?;
        Ok(())
    }

    fn notify_change(&self, id: i64, text: &str, delivery: &str) -> R<()> {
        self.notice(id, text)?;
        self.db.execute(
            "UPDATE notices SET delivery=?1 WHERE id=last_insert_rowid()",
            [delivery],
        )?;
        Ok(())
    }

    fn remember_crash(&self, id: i64, a: &Agent) -> R<()> {
        safeguards::record(self, id, &a.harness)?;
        let source = self
            .procs
            .get(&id)
            .map(|p| p.model.as_str())
            .unwrap_or(&a.model);
        let effort = self
            .procs
            .get(&id)
            .map(|p| p.effort.as_str())
            .unwrap_or(&a.effort);
        self.db.execute(
            "INSERT INTO agent_retries(agent_id,source,tried,effort,eligible_at) VALUES(?1,?2,?3,?4,?5)
            ON CONFLICT(agent_id) DO UPDATE SET
            same_model_attempts=CASE WHEN source=excluded.source THEN same_model_attempts ELSE 0 END,
            source=excluded.source,effort=excluded.effort,handled=0,blocked=NULL,eligible_at=excluded.eligible_at",
            params![
                id,
                source,
                json!([format!("{}:{source}", a.harness)]).to_string(),
                effort,
                // Round up since persisted timestamps have one-second precision:
                // even a failure at the end of a second gets a full 2s cooldown.
                now() + 3
            ],
        )?;
        Ok(())
    }

    /// Active agents in a project (or everywhere), in total and per harness.
    fn active_counts(&self, project: Option<i64>) -> R<(i64, BTreeMap<String, i64>)> {
        let mut per = BTreeMap::new();
        let mut total = 0;
        for r in rows(
            &self.db,
            "SELECT harness h, count(*) n FROM agents WHERE state IN ('working','idle') AND done_req=0
             AND (?1 IS NULL OR project=?1) GROUP BY harness",
            [project],
        )? {
            let n = r["n"].as_i64().unwrap_or(0);
            total += n;
            per.insert(r["h"].as_str().unwrap_or("").to_string(), n);
        }
        Ok((total, per))
    }

    /// Last observed usage, including expired windows until a fresh check confirms a reset.
    pub fn used_pct(&self, provider: &str) -> R<Option<f64>> {
        Ok(self.db.query_row(
            "SELECT max(used_pct) FROM global.usage WHERE provider=?1 AND win<>'seven_day_fable'",
            [provider],
            |r| r.get::<_, Option<f64>>(0),
        )?)
    }

    fn window_pct(&self, provider: &str, window: &str) -> R<Option<f64>> {
        Ok(self
            .db
            .query_row(
                "SELECT used_pct FROM global.usage WHERE provider=?1 AND win=?2",
                params![provider, window],
                |r| r.get(0),
            )
            .optional()?)
    }

    fn usage_checks(&self, limits: &Limits, provider: &str, model: Option<&str>) -> R<Vec<Check>> {
        let mut checks = Vec::new();
        if provider != "claude" {
            // Codex keeps one provider-wide threshold; stream and status window names can differ.
            if let (Some(lim), Some(value)) = (limits.usage.get(provider), self.used_pct(provider)?)
            {
                checks.push(Check {
                    what: format!("{provider} subscription usage"),
                    value,
                    lim: lim.clone(),
                    unit: "%",
                });
            }
        } else {
            for r in rows(
                &self.db,
                "SELECT win,used_pct FROM global.usage WHERE provider=?1",
                [provider],
            )? {
                let window = r["win"].as_str().unwrap();
                if window == "seven_day_fable" && !model.is_some_and(is_fable) {
                    continue;
                }
                if let Some(lim) = limits.usage_limit(provider, window) {
                    checks.push(Check {
                        what: format!("{provider} {} subscription usage", window_label(window)),
                        value: r["used_pct"].as_f64().unwrap(),
                        lim: lim.clone(),
                        unit: "%",
                    });
                }
            }
        }
        Ok(checks)
    }

    fn soft_usage_notices(
        &mut self,
        agent: i64,
        provider: &str,
        model: Option<&str>,
        limits: &Limits,
    ) -> R<bool> {
        self.atomic(|st| {
            let readings = rows(&st.db, "SELECT win,used_pct FROM global.usage WHERE provider=?1 AND win<>'limit'", [provider])?;
            let label = |scope: &str| {
                if scope.is_empty() {
                    format!("{provider} subscription usage")
                } else {
                    format!("{provider} {} subscription usage", window_label(scope))
                }
            };
            let mut changed = false;
            for warning in rows(&st.db, "SELECT scope,threshold,windows FROM usage_soft_warnings WHERE agent_id=?1 AND provider=?2", params![agent,provider])? {
                let scope = warning["scope"].as_str().unwrap();
                let threshold = warning["threshold"].as_f64().unwrap();
                let threshold = limits.usage_limit(provider, scope).and_then(|l| l.soft)
                    .map_or(threshold, |current| threshold.min(current));
                let mut windows: Vec<String> = serde_json::from_str(warning["windows"].as_str().unwrap())
                    .map_err(|e| Fail(500, format!("invalid soft-warning windows: {e}")))?;
                let applicable: Vec<_> = readings.iter().filter(|r| {
                    if scope.is_empty() { r["win"] != "seven_day_fable" } else { r["win"] == scope }
                }).collect();
                for reading in &applicable {
                    let window = reading["win"].as_str().unwrap();
                    if reading["used_pct"].as_f64().unwrap() >= threshold && !windows.iter().any(|w| w == window) {
                        windows.push(window.into());
                    }
                }
                // A missing bucket or an estimated reset cannot clear its last high observation.
                let mut recovered = !windows.is_empty();
                let mut used: f64 = 0.0;
                for window in &windows {
                    let observed: Option<f64> = st.db.query_row(
                        "SELECT used_pct FROM global.usage_observations WHERE provider=?1 AND win=?2",
                        params![provider,window], |r| r.get(0)).optional()?;
                    recovered &= observed.is_some_and(|v| v < threshold);
                    used = used.max(observed.unwrap_or(100.0));
                }
                recovered &= applicable.iter().all(|r| r["used_pct"].as_f64().unwrap() < threshold);
                used = applicable.iter().map(|r|r["used_pct"].as_f64().unwrap()).fold(used,f64::max);
                if recovered {
                    st.notice(agent, &format!("Previous soft warning cleared: {} is now {used}%, below {threshold}%. Other limits may still apply.",label(scope)))?;
                    st.db.execute("DELETE FROM usage_soft_warnings WHERE agent_id=?1 AND provider=?2 AND scope=?3",params![agent,provider,scope])?;
                    changed = true;
                } else {
                    st.db.execute("UPDATE usage_soft_warnings SET windows=?4 WHERE agent_id=?1 AND provider=?2 AND scope=?3",params![agent,provider,scope,json!(windows).to_string()])?;
                }
            }
            let scopes: BTreeSet<String> = readings.iter().filter_map(|r| {
                let window = r["win"].as_str().unwrap();
                if provider != "claude" { Some(String::new()) }
                else if window != "seven_day_fable" || model.is_some_and(is_fable) { Some(window.into()) }
                else { None }
            }).collect();
            for scope in scopes {
                let Some(limit) = limits.usage_limit(provider, &scope) else { continue };
                let Some(threshold) = limit.soft else { continue };
                let offenders: Vec<_> = readings.iter().filter(|r| {
                    (scope.is_empty() || r["win"] == scope) && r["used_pct"].as_f64().unwrap() >= threshold
                }).collect();
                if offenders.is_empty() { continue; }
                let windows: Vec<_> = offenders.iter().map(|r| r["win"].as_str().unwrap()).collect();
                if st.db.execute("INSERT OR IGNORE INTO usage_soft_warnings(agent_id,provider,scope,threshold,windows) VALUES(?1,?2,?3,?4,?5)",params![agent,provider,scope,threshold,json!(windows).to_string()])? == 1 {
                    let check = Check {what:label(&scope),value:offenders.iter().map(|r|r["used_pct"].as_f64().unwrap()).fold(0.0,f64::max),lim:limit.clone(),unit:"%"};
                    st.notice(agent, &check.line("Soft"))?;
                    changed = true;
                }
            }
            Ok(changed)
        })
    }

    /// A project's limits and rules, with current usage, as agents are told them.
    pub fn limits_text(&self, project: Option<i64>) -> R<String> {
        let s = self.settings_for(project);
        let safeguards = safeguards::summary(self, project, &s.limits)?;
        self.limits_text_with(project, &s, &safeguards)
    }

    fn limits_text_with(
        &self,
        project: Option<i64>,
        s: &Settings,
        safeguards: &[String],
    ) -> R<String> {
        let l = &s.limits;
        let (total, per) = self.active_counts(project)?;
        let mut out = format!("Active agents: {total} ({})", l.active.text(""));
        for (h, lim) in &l.active_per_harness {
            out += &format!("; {h}: {} ({})", per.get(h).unwrap_or(&0), lim.text(""));
        }
        for line in safeguards {
            out.push('\n');
            out.push_str(line);
        }
        out += "\nSubscription usage:";
        for (h, window) in [
            ("claude", "five_hour"),
            ("claude", "seven_day"),
            ("claude", "seven_day_fable"),
            ("codex", ""),
        ] {
            let lim = l.usage_limit(h, window).cloned().unwrap_or(Limit {
                soft: None,
                hard: None,
            });
            let value = if window.is_empty() {
                self.used_pct(h)?
            } else {
                self.window_pct(h, window)?
            };
            let used = match value {
                Some(p) => format!("{p:.0}%"),
                None => "unknown".into(),
            };
            let label = if window.is_empty() {
                h.to_string()
            } else {
                format!("{h} {} [{window}]", window_label(window))
            };
            out += &format!("\n  {label} {used} ({})", lim.text("%"));
        }
        out += &format!("\nContext per agent: {}", l.context.text(" tokens"));
        if l.context.hard.is_some() {
            out += " (the harness compacts at the hard value)";
        }
        out += &format!(
            "\nLock TTL: maximum {}s per acquisition or renewal; omitted --ttl uses this maximum. Pausing releases locks after your old worker stops; reacquire before protected work.",
            s.max_lock_ttl_secs
        );
        out += &format!(
            "\nAgent self-changes: model {}; effort {}. Configure applies next turn within the same provider; model permission also allows a new-provider replacement.",
            if s.allow_agent_model_change {
                "allowed"
            } else {
                "disabled"
            },
            if s.allow_agent_effort_change {
                "allowed"
            } else {
                "disabled"
            }
        );
        for (h, cfg) in &s.harnesses {
            out += &format!(
                "\n  {h} ({}): allowed models {}; allowed efforts {}.",
                if cfg.enabled { "enabled" } else { "disabled" },
                cfg.models.join(", "),
                cfg.efforts.join(", ")
            );
        }
        out += if s.auto_resume {
            "\nUsage-limit stops: paused. Auto-resume is on once usage is confirmed available and starts are allowed. Manual pauses require explicit resume."
        } else {
            "\nUsage-limit stops: paused. Auto-resume is off. Explicit resume is required."
        };
        if s.crash_retries.is_empty() {
            out += "\nOther crashes: automatic recovery is off.";
        } else {
            out += "\nOther crashes: model-specific recovery (2-second delay; limits apply; cycles stop). Keep supported effort. Unsupported ultra or persistent becomes max where supported. Fixed-effort models use their sole catalog effort. Allowed-effort restrictions still apply:";
            for (source, rule) in &s.crash_retries {
                out += &format!(
                    "\n  {source}: {} same-model retries, then {} / {}",
                    rule.same_model_retries, rule.harness, rule.model
                );
            }
        }
        out += if s.done_closes {
            "\nRunning `acom done` closes the agent. Messages wait until it is reopened."
        } else {
            "\nRunning `acom done` marks the agent done. New messages in its threads can wake it, subject to limits."
        };
        Ok(out)
    }

    /// The limits a new active agent of this harness in this project would be checked against.
    fn limit_checks(&self, project: i64, harness: &str) -> R<Vec<Check>> {
        let l = self.settings_for(Some(project)).limits;
        let (total, per) = self.active_counts(Some(project))?;
        let mut checks = vec![Check {
            what: "active agents".into(),
            value: (total + 1) as f64,
            lim: l.active.clone(),
            unit: "",
        }];
        if let Some(lim) = l.active_per_harness.get(harness) {
            checks.push(Check {
                what: format!("active {harness} agents"),
                value: (per.get(harness).unwrap_or(&0) + 1) as f64,
                lim: lim.clone(),
                unit: "",
            });
        }
        checks.extend(self.usage_checks(&l, harness, None)?);
        Ok(checks)
    }

    /// Why an agent of this harness in this project can't become active right now, if it can't.
    fn no_room(&self, project: i64, harness: &str) -> R<Option<String>> {
        let checks = self.limit_checks(project, harness)?;
        Ok(checks
            .iter()
            .find(|c| c.over(c.lim.hard))
            .map(|c| c.line("Hard")))
    }

    fn model_no_room(&self, project: i64, harness: &str, model: &str) -> R<Option<String>> {
        if let Some(why) = self.no_room(project, harness)? {
            return Ok(Some(why));
        }
        Ok(self
            .usage_checks(
                &self.settings_for(Some(project)).limits,
                harness,
                Some(model),
            )?
            .iter()
            .find(|c| c.over(c.lim.hard))
            .map(|c| c.line("Hard")))
    }

    fn quota_ready(&self, agent: i64) -> R<bool> {
        let a = self.agent(agent)?;
        let blocked: Option<(String, String)> = self
            .db
            .query_row(
                "SELECT provider,win FROM agent_quota_blocks WHERE agent_id=?1",
                [agent],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match blocked {
            Some((provider, win)) if win == "limit" => {
                Ok(self.used_pct(&provider)?.is_some_and(|pct| pct < 100.0))
            }
            Some((provider, win)) if win == "seven_day_fable" && !is_fable(&a.model) => {
                Ok(self.used_pct(&provider)?.is_some())
            }
            Some((provider, win)) => Ok(self
                .window_pct(&provider, &win)?
                .is_some_and(|pct| pct < 100.0)),
            None => Ok(self.used_pct(&a.harness)?.is_some()
                || (is_fable(&a.model)
                    && self.window_pct(&a.harness, "seven_day_fable")?.is_some())),
        }
    }
}

/// Whether the model that answered is the one asked for. A dated ID such as
/// claude-haiku-4-5-20251001 is the same model as claude-haiku-4-5.
pub fn same_model(asked: &str, answered: &str) -> bool {
    let dated = |long: &str, short: &str| {
        long.strip_prefix(short)
            .and_then(|r| r.strip_prefix('-'))
            .is_some_and(|r| r.len() == 8 && r.bytes().all(|b| b.is_ascii_digit()))
    };
    asked == answered || dated(answered, asked) || dated(asked, answered)
}

pub fn sender_list(ids: &[i64]) -> String {
    let names: Vec<String> = ids.iter().map(|&i| who(i)).collect();
    if names.len() <= 6 {
        return names.join(", ");
    }
    format!(
        "{}, … {}",
        names[..3].join(", "),
        names[names.len() - 2..].join(", ")
    )
}

fn parse_mark(m: &str) -> R<&str> {
    MARKS
        .iter()
        .find(|x| **x == m)
        .copied()
        .ok_or_else(|| bad(format!("mark must be one of {}", MARKS.join(", "))))
}

#[derive(Clone, Serialize, Deserialize)]
pub struct LaunchReq {
    pub task: String,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub name: Option<String>,
    pub group: Option<String>,
    pub force: bool,
    /// The launching agent marks itself done in the same step.
    pub done: bool,
    /// Acknowledge this agent's previous failures when requesting a replacement.
    pub ack_crashes: bool,
}

pub struct HistoryQuery {
    pub agent: Option<i64>,
    pub thread: Option<i64>,
    pub lock: Option<String>,
    pub kind: Option<String>,
    pub before: Option<i64>,
    pub after: Option<i64>,
    pub limit: i64,
    pub max_bytes: i64,
}

pub struct ThreadReq {
    pub title: String,
    pub members: Vec<String>,
    pub include_user: bool,
    pub watch: Vec<String>,
    pub private: bool,
    pub joinable: bool,
}

struct SelectedPage {
    unchanged: Option<Value>,
    items: Vec<Value>,
    through: i64,
    total: i64,
    revision: String,
    project_key: Option<String>,
}
impl SelectedPage {
    fn finish(mut self, q: &PageQuery) -> R<Value> {
        if let Some(project) = &self.project_key {
            for item in &mut self.items {
                public_project(item, project);
            }
        }
        match self.unchanged {
            Some(value) => Ok(value),
            None => q.finish(self.items, self.total, self.through, &self.revision),
        }
    }

    fn finish_with(mut self, q: &PageQuery, extra: &Value) -> R<Value> {
        if let Some(project) = &self.project_key {
            for item in &mut self.items {
                public_project(item, project);
            }
        }
        match self.unchanged {
            Some(value) => Ok(value),
            None => q.finish_with(self.items, self.total, self.through, &self.revision, extra),
        }
    }
}

impl App {
    pub fn project_key(&self) -> Option<&str> {
        self.url.rsplit_once("/p/").map(|(_, id)| id)
    }

    pub fn report_agent_error(&self, id: i64, message: std::fmt::Arguments<'_>) {
        match self.project_key() {
            Some(project) => {
                report_diagnostic(format_args!("project {project}, agent {id}: {message}"))
            }
            None => report_diagnostic(format_args!("agent {id}: {message}")),
        }
    }

    pub fn public_value(&self, mut value: Value) -> Value {
        if let Some(project) = self.project_key() {
            public_project(&mut value, project);
        }
        value
    }
    #[cfg(test)]
    pub fn open(home: PathBuf, url: String) -> R<Arc<App>> {
        let shared = home.join("shared.db");
        let issues = Arc::new(crate::issues::Store::new(home.join("issues.db")));
        let app = Self::open_shared(home, url, &shared, Default::default(), issues)?;
        app.lock()
            .db
            .execute("UPDATE global.usage_checks SET in_flight=0", [])?;
        Ok(app)
    }

    pub fn open_shared(
        home: PathBuf,
        url: String,
        shared: &std::path::Path,
        project_names: Arc<std::sync::RwLock<ProjectNames>>,
        issues: Arc<crate::issues::Store>,
    ) -> R<Arc<App>> {
        private_directory(&home.join("logs")).map_err(|e| Fail(500, e.to_string()))?;
        let home = std::fs::canonicalize(home).map_err(|e| Fail(500, e.to_string()))?;
        let db = Connection::open(home.join("acom.db"))?;
        check_stored_schema(&db)?;
        // Refuse ambiguous live ownership before schema/cursor writes or cleanup.
        // The old address remains saved until startup completes, including when
        // this restart selects a different port.
        let previous_url =
            std::fs::read_to_string(home.join("server-url")).unwrap_or_else(|_| url.clone());
        let has_agents: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='agents')",
            [],
            |r| r.get(0),
        )?;
        let agent_ids: HashSet<i64> = if has_agents {
            rows(&db, "SELECT id FROM agents", [])?
                .iter()
                .map(|r| r["id"].as_i64().unwrap())
                .collect()
        } else {
            HashSet::new()
        };
        if let Some((id, pid)) = run::unmarked_tools(&agent_ids, &previous_url).first() {
            return Err(conflict(format!(
                "cannot verify ownership of live agent {id} worker PID {pid}: ACOM_HOME is missing. Stop its workers using the previous server/version, then restart; no workers or saved agent state were changed."
            )));
        }
        accounts::initialize(&db, Some(shared))?;
        db.execute_batch(SCHEMA)?;
        initialize_views(&db)?;
        db.execute("UPDATE scheduled_launches SET state='interrupted',reason='Server stopped during startup. Inspect the assigned agent before retrying.' WHERE state='starting'",[])?;
        let mut st = St {
            project_key: url.rsplit_once("/p/").map(|(_, id)| id.to_owned()),
            db,
            shutting_down: false,
            starts_held: false,
            waiting_updates: HashMap::new(),
            stopping_agents: HashSet::new(),
            queues: HashMap::new(),
            procs: HashMap::new(),
            reaped: HashSet::new(),
        };
        // No requests are served until old workers stop and paused locks release.
        let interrupted = rows(
            &st.db,
            "SELECT id, pid, state FROM agents WHERE state='working' OR pid IS NOT NULL",
            [],
        )?;
        let groups: Vec<_> = interrupted
            .iter()
            .filter_map(|r| Some((r["id"].as_i64()?, u32::try_from(r["pid"].as_i64()?).ok()?)))
            .collect();
        for r in interrupted {
            let id = r["id"].as_i64().unwrap();
            if r["state"] != "working" {
                continue;
            }
            st.atomic(|st| {
                Self::cancel_followups(st,id,"the server restarted during the turn")?;
                st.db.execute(
                    "UPDATE agents SET state='paused', paused_by=NULL, pause_reason='restart', pause_from='working', paused_at=?2 WHERE id=?1",
                    params![id, now()],
                )?;
                tokens::finish(st, id)?;
                Ok(())
            })?;
            st.log_for(
                id,
                "acom",
                &format!("paused agent {id}: the server restarted during its turn"),
            )?;
        }
        let exe = std::env::current_exe().map_err(|e| Fail(500, e.to_string()))?;
        let metric_history = Mutex::new(metric_history::History::open_optional(
            home.join("metrics.db"),
        ));
        let app = Arc::new(App {
            issues,
            dashboard_cache: Mutex::default(),
            maintenance: Default::default(),
            activity: Default::default(),
            project_names,
            st: Mutex::new(st),
            cv: Condvar::new(),
            home,
            url,
            exe,
            metric_history,
        });
        run::StopTools::new(&app, &agent_ids, &groups, &previous_url)?.stop(&app)?;
        app.lock().atomic(|st| {
            subscriptions::reset_abandoned_claims(st)?;
            let interrupted_locks = rows(
                &st.db,
                "SELECT id,state FROM agents WHERE state IN ('paused','done','closed','crashed','replaced') AND id IN
                    (SELECT holder FROM locks WHERE holder IS NOT NULL UNION ALL
                     SELECT holder FROM global.shared_locks WHERE holder_project=?1)",
                [&st.project_key],
            )?;
            for r in interrupted_locks {
                st.release_all(r["id"].as_i64().unwrap(), &format!("your state is {}",r["state"].as_str().unwrap()))?;
            }
            st.db
                .execute("UPDATE agents SET pid=NULL WHERE pid IS NOT NULL", [])?;
            Ok(())
        })?;
        std::fs::write(app.home.join("server-url"), &app.url)
            .map_err(|e| Fail(500, format!("cannot save server ownership marker: {e}")))?;
        let recorder = app.issue(crate::issues::METRICS, None).subject("open");
        if app
            .metric_history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .store
            .is_none()
        {
            recorder.record(json!({"phase":"open"}));
        } else {
            recorder.resolved();
        }
        Ok(app)
    }

    pub fn lock(&self) -> MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---------- agent controls (user commands) ----------

    pub fn pause(self: &Arc<Self>, id: i64, by: &str) -> R<()> {
        self.pause_as(id, by, None)
    }

    pub fn keep_paused(&self, id: i64, by: &str) -> R<()> {
        self.lock().atomic(|st| {
            let a = st.agent(id)?;
            if st.db.execute(
                "UPDATE agents SET pause_reason='user',paused_by=?2 WHERE id=?1 AND state='paused' AND pause_reason='limit'",
                params![id, by],
            )? == 0 {
                return Err(conflict(format!("agent {id} is not paused by a usage limit")));
            }
            st.event(a.project, Some(id), None, "agent.pause-held", by,
                json!({"from":"limit","to":"user"}))?;
            st.log_for(id, by, &format!("kept agent {id} paused after a usage limit"))
        })
    }

    fn pause_as(
        self: &Arc<Self>,
        id: i64,
        by: &str,
        guard: Option<&controls::ControlGuard>,
    ) -> R<()> {
        let mut st = self.lock();
        self.pause_locked_as(&mut st, id, "user", by, guard)
    }

    fn pause_locked(self: &Arc<Self>, st: &mut St, id: i64, reason: &str, by: &str) -> R<()> {
        self.pause_locked_as(st, id, reason, by, None)
    }

    fn pause_locked_as(
        self: &Arc<Self>,
        st: &mut St,
        id: i64,
        reason: &str,
        by: &str,
        guard: Option<&controls::ControlGuard>,
    ) -> R<()> {
        controls::check(st, guard, id, "pause")?;
        let a = st.agent(id)?;
        if !matches!(a.state.as_str(), "working" | "idle" | "done") {
            return Err(conflict(format!("agent {id} is {}", a.state)));
        }
        st.atomic(|st| {
          if reason != "limit" || a.state != "idle" {
              Self::cancel_followups(st, id, "the agent was paused")?;
          }
          st.db.execute(
            "UPDATE agents SET state='paused', pause_reason=?2, pause_from=?3, paused_at=?4, paused_by=?5 WHERE id=?1",
            params![id, reason, a.state, now(), matches!(reason, "user" | "all").then_some(by)],
          )?;
          if matches!(reason, "user" | "all") {
              st.log_for(id, by, &format!("paused agent {id}"))?;
          }
          controls::audit(st, guard, id, "pause", &a.state)?;
          Ok(())
        })?;
        if let Some(p) = st.procs.get_mut(&id) {
            p.stopping = true;
        }
        self.finish_stop(st, id, "pause", Some("you were paused"))?;
        self.cv.notify_all();
        Ok(())
    }

    /// Stop asynchronously: the process waiter needs this mutex to record exit.
    pub(crate) fn finish_stop(
        self: &Arc<Self>,
        st: &mut St,
        id: i64,
        action: &'static str,
        reason: Option<&'static str>,
    ) -> R<()> {
        if st.stopping_agents.contains(&id) {
            return Ok(());
        }
        let groups: Vec<_> = st
            .procs
            .get(&id)
            .map(|p| vec![(id, p.pid)])
            .unwrap_or_default();
        st.stopping_agents.insert(id);
        let app = self.clone();
        std::thread::spawn(move || {
            let mut cleanup = None;
            let mut last_error = None;
            loop {
                let stopped = match cleanup.as_mut() {
                    Some(stop) => run::StopTools::stop(stop, &app),
                    None => run::StopTools::new(&app, &HashSet::from([id]), &groups, &app.url)
                        .map(|stop| {
                            cleanup = Some(stop);
                        })
                        .and_then(|_| cleanup.as_mut().unwrap().stop(&app)),
                };
                let result = stopped.and_then(|_| {
                    let mut st = app.lock();
                    st.atomic(|st| {
                        // A pause/close can supersede turn cleanup while its tools stop.
                        let state: String =
                            st.db
                                .query_row("SELECT state FROM agents WHERE id=?1", [id], |r| {
                                    r.get(0)
                                })?;
                        let reason = match state.as_str() {
                            "paused" => Some("you were paused"),
                            "closed" => Some("you were closed"),
                            _ => reason,
                        };
                        if let Some(reason) = reason {
                            st.release_all(id, reason)?;
                        }
                        st.db.execute(
                            "UPDATE view_revisions SET value=value+1 WHERE name='agents'",
                            [],
                        )?;
                        Ok(())
                    })?;
                    st.stopping_agents.remove(&id);
                    app.cv.notify_all();
                    Ok(())
                });
                match result {
                    Ok(()) => {
                        app.issue(crate::issues::CLEANUP, Some(id)).resolved();
                        break;
                    }
                    Err(e) => {
                        if last_error.as_deref() != Some(e.1.as_str()) {
                            app.issue(crate::issues::CLEANUP, Some(id))
                                .record(json!({"status":e.0,"operation":action}));
                            app.report_agent_error(
                                id,
                                format_args!("{action} cleanup incomplete; retrying: {}", e.1),
                            );
                            let _ = app.lock().log_for(
                                id,
                                "acom",
                                &format!(
                                    "agent {id}: {action} cleanup incomplete; retrying: {}",
                                    e.1
                                ),
                            );
                            last_error = Some(e.1);
                        }
                        std::thread::sleep(Duration::from_secs(1));
                    }
                }
            }
        });
        Ok(())
    }

    /// Wait (a few seconds at most) for these agents' old processes to exit,
    /// so a new turn never overlaps one that's still stopping.
    fn wait_stopped<'a>(&'a self, mut st: MutexGuard<'a, St>, ids: &[i64]) -> MutexGuard<'a, St> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while ids
            .iter()
            .any(|i| st.procs.contains_key(i) || st.stopping_agents.contains(i))
            && Instant::now() < deadline
        {
            st = self
                .cv
                .wait_timeout(st, Duration::from_millis(200))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        st
    }

    pub fn resume(self: &Arc<Self>, id: i64, by: &str) -> R<Vec<String>> {
        self.resume_as(id, by, None)
    }

    fn resume_as(
        self: &Arc<Self>,
        id: i64,
        by: &str,
        guard: Option<&controls::ControlGuard>,
    ) -> R<Vec<String>> {
        let st = self.lock();
        controls::check(&st, guard, id, "resume")?;
        let mut st = if st.procs.contains_key(&id) || st.stopping_agents.contains(&id) {
            let through = st
                .db
                .query_row("SELECT coalesce(max(id),0) FROM events", [], |r| r.get(0))?;
            let st = self.wait_stopped(st, &[id]);
            if !Self::unchanged_pause(&st, id, None, "state IN ('paused','crashed')", through)? {
                controls::check(&st, guard, id, "resume")?;
                return Err(conflict(format!(
                    "agent {id} changed while waiting to resume"
                )));
            }
            st
        } else {
            st
        };
        self.resume_locked_as(&mut st, id, by, guard)?;
        // A failed stop can still reserve locks until cleanup is confirmed.
        let project = st.agent(id)?.project;
        let mut warn = Vec::new();
        for r in rows(
            &st.db,
            "SELECT l.holder h, group_concat(l.name, ', ') n FROM locks l JOIN agents a ON a.id=l.holder
             WHERE a.state='paused' AND l.project=?1 GROUP BY l.holder",
            [project],
        )? {
            warn.push(format!("agent {} is still stopping and holds {}", r["h"], r["n"].as_str().unwrap_or("")));
        }
        Ok(warn)
    }

    fn resume_locked(self: &Arc<Self>, st: &mut St, id: i64, by: &str) -> R<()> {
        self.resume_locked_as(st, id, by, None)
    }

    fn resume_locked_as(
        self: &Arc<Self>,
        st: &mut St,
        id: i64,
        by: &str,
        guard: Option<&controls::ControlGuard>,
    ) -> R<()> {
        let mut start_error = None;
        let result = st.atomic(|st| {
            controls::check(st, guard, id, "resume")?;
            let before = st.agent(id)?.state;
            controls::charge_recovery(st, guard, id)?;
            let turn = match self.prepare_resume(st, id, by)? {
                Some(prompt) => run::prepare_turn(self, st, id, &prompt, None)
                    .map(Some)
                    .inspect_err(|e| start_error = Some(e.0)),
                None => Ok(None),
            }?;
            controls::audit(st, guard, id, "resume", &before)?;
            Ok(turn)
        });
        // A failed startup rolls back prompts, receipts and lifecycle state. The
        // authorized attempt still spends its allowance while this mutex is held.
        if let Some(status) = start_error {
            if guard.is_some() {
                st.atomic(|st| controls::charge_recovery(st, guard, id))?;
            }
            self.report_start_failure(id, "resume", Some(status));
        }
        if let Some(turn) = result? {
            run::activate_turn(self, st, id, turn);
            Ok(())
        } else {
            self.maybe_wake(st, id)
        }
    }

    fn prepare_resume(&self, st: &mut St, id: i64, by: &str) -> R<Option<String>> {
        st.require_starts_allowed()?;
        let a = st.agent(id)?;
        if a.state != "paused" && a.state != "crashed" {
            return Err(conflict(format!("agent {id} is {}, not paused", a.state)));
        }
        if st.procs.contains_key(&id)
            || st.stopping_agents.contains(&id)
            || !st.held_by(id)?.is_empty()
        {
            return Err(conflict(format!(
                "agent {id} is still stopping; try again in a moment"
            )));
        }
        accounts::catch_up(st)?;
        if by != "acom" {
            st.db
                .execute("DELETE FROM agent_retries WHERE agent_id=?1", [id])?;
        }
        st.db
            .execute("DELETE FROM agent_quota_blocks WHERE agent_id=?1", [id])?;
        st.db.execute(
            "UPDATE agents SET pause_reason=NULL, paused_by=NULL, pause_from=NULL, paused_at=NULL, problem=NULL, seen_model=NULL,done_req=0,rest='idle' WHERE id=?1",
            [id],
        )?;
        st.log_for(id, by, &format!("resumed agent {id}"))?;
        let when = a
            .paused_at
            .map(|t| format!(" at {}", hhmm(t)))
            .unwrap_or_default();
        let resumed = format!(
            "{}{}",
            hhmm(now()),
            if a.state == "crashed" {
                " after an error"
            } else {
                ""
            }
        );
        let interrupted = guidance::interruption(
            &when,
            a.problem.as_deref().unwrap_or("the process was stopped"),
            &resumed,
        );
        if a.state == "crashed" {
            let prompt = guidance::compose(st, id, Occasion::Resume, interrupted)?;
            return Ok(Some(prompt));
        }
        let from = a.pause_from.unwrap_or_else(|| "idle".into());
        if from == "working" {
            let prompt = guidance::compose(st, id, Occasion::Resume, interrupted)?;
            Ok(Some(prompt))
        } else {
            st.set_state(id, &from)?;
            if st.has_pending_messages(id)? {
                st.db.execute(
                    "UPDATE agents SET wake_queued_at=?2 WHERE id=?1 AND wake_queued_at IS NULL",
                    params![id, now()],
                )?;
            }
            Ok(None)
        }
    }

    fn check_action_project(st: &St, project: Option<i64>) -> R<()> {
        if let Some(project) = project {
            if project <= 0 {
                return Err(bad("project must be a positive ID"));
            }
            st.project(project)?;
        }
        Ok(())
    }

    fn action_ids(st: &St, project: Option<i64>, eligible: &str) -> R<Vec<i64>> {
        Self::check_action_project(st, project)?;
        Ok(rows(
            &st.db,
            &format!("SELECT id FROM agents WHERE ({eligible}) AND (?1 IS NULL OR project=?1) ORDER BY id"),
            [project],
        )?
        .iter()
        .map(|r| r["id"].as_i64().unwrap())
        .collect())
    }

    pub(crate) fn action_counts(st: &St, project: Option<i64>) -> R<Value> {
        let (pause, resume, restart): (i64, i64, i64) = st.db.query_row(
            &format!(
                "SELECT coalesce(sum({PAUSE_ELIGIBLE}),0), coalesce(sum({RESUME_ELIGIBLE}),0),
                coalesce(sum({RESTART_PAUSED}),0) FROM agents WHERE ?1 IS NULL OR project=?1"
            ),
            [project],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        Ok(
            json!({"pause_eligible":pause, "resume_eligible":if st.starts_held {0} else {resume},
            "restart_paused":if st.starts_held {0} else {restart}}),
        )
    }

    fn unchanged_pause(
        st: &St,
        id: i64,
        project: Option<i64>,
        eligible: &str,
        through: i64,
    ) -> R<bool> {
        Ok(st.db.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM agents a WHERE id=?1 AND (?2 IS NULL OR project=?2) AND ({eligible})
                AND NOT EXISTS(SELECT 1 FROM events e WHERE e.project=a.project AND e.agent=a.id AND e.kind IN ('agent.state','agent.pause-held') AND e.id>?3))"),
            params![id, project, through],
            |r| r.get(0),
        )?)
    }

    fn bulk_controls(ids: Vec<i64>, errors: Vec<String>) -> Value {
        let mut result = json!({"ids":ids});
        if !errors.is_empty() {
            result["errors"] = json!(errors);
        }
        result
    }

    pub fn pause_all(self: &Arc<Self>, project: Option<i64>, by: &str) -> R<Value> {
        let mut st = self.lock();
        let ids = Self::action_ids(&st, project, PAUSE_ELIGIBLE)?;
        let mut paused = Vec::new();
        let mut errors = Vec::new();
        for &id in &ids {
            match self.pause_locked(
                &mut st,
                id,
                if project.is_some() { "user" } else { "all" },
                by,
            ) {
                Ok(()) => paused.push(id),
                Err(e) => errors.push(format!("agent {id}: {}", e.1)),
            }
        }
        Ok(Self::bulk_controls(paused, errors))
    }

    pub fn resume_all(self: &Arc<Self>, project: Option<i64>, by: &str) -> R<Value> {
        let st = self.lock();
        st.require_starts_allowed()?;
        let ids = Self::action_ids(&st, project, RESUME_ELIGIBLE)?;
        let through = st
            .db
            .query_row("SELECT coalesce(max(id),0) FROM events", [], |r| r.get(0))?;
        let mut st = self.wait_stopped(st, &ids);
        Self::check_action_project(&st, project)?;
        st.require_starts_allowed()?;
        let mut resumed = Vec::new();
        let mut errors = Vec::new();
        for id in ids {
            // Waiting releases the mutex; a new pause belongs to the newer action.
            if !Self::unchanged_pause(&st, id, project, RESUME_ELIGIBLE, through)?
                || st.procs.contains_key(&id)
                || st.stopping_agents.contains(&id)
            {
                continue;
            }
            match self.resume_locked(&mut st, id, by) {
                Ok(()) => resumed.push(id),
                Err(e) => errors.push(format!("agent {id}: {}", e.1)),
            }
        }
        Ok(Self::bulk_controls(resumed, errors))
    }

    /// Unlike Resume all, leave manual and usage-limit pauses alone.
    pub fn resume_restart(self: &Arc<Self>, project: Option<i64>, by: &str) -> R<Value> {
        let st = self.lock();
        let ids = Self::action_ids(&st, project, RESTART_PAUSED)?;
        let through = st
            .db
            .query_row("SELECT coalesce(max(id),0) FROM events", [], |r| r.get(0))?;
        let mut st = self.wait_stopped(st, &ids);
        Self::check_action_project(&st, project)?;
        let mut resumed = Vec::new();
        let mut errors = Vec::new();
        for id in ids {
            // Waiting releases the mutex: don't undo a concurrent user action.
            if !Self::unchanged_pause(&st, id, project, RESTART_PAUSED, through)? {
                continue;
            }
            match self.resume_locked(&mut st, id, by) {
                Ok(()) => resumed.push(id),
                Err(e) => errors.push(format!("agent {id}: {}", e.1)),
            }
        }
        let warnings: Vec<String> = rows(
            &st.db,
            "SELECT DISTINCT a.id FROM agents a JOIN locks l ON l.holder=a.id
             WHERE a.state='paused' AND (?1 IS NULL OR a.project=?1) ORDER BY a.id",
            [project],
        )?
        .iter()
        .map(|r| format!("agent {} is still stopping and holds locks", r["id"]))
        .collect();
        self.cv.notify_all();
        Ok(json!({"ids":resumed,"errors":errors,"warnings":warnings}))
    }

    /// Stop turns deliberately, so shutdown never invokes crash recovery.
    pub fn shutdown(self: &Arc<Self>) -> R<()> {
        let mut st = self.lock();
        st.shutting_down = true;
        let agent_ids: HashSet<i64> = rows(&st.db, "SELECT id FROM agents", [])
            .map(|rs| rs.iter().map(|r| r["id"].as_i64().unwrap()).collect())
            .unwrap_or_else(|_| st.procs.keys().copied().collect());
        let groups: Vec<_> = st.procs.iter().map(|(&id, p)| (id, p.pid)).collect();
        let saved = st.atomic(|st| {
            let ids = rows(&st.db, "SELECT id FROM agents WHERE state='working' ORDER BY id", [])?;
            for row in ids {
                let id = row["id"].as_i64().unwrap();
                Self::cancel_followups(st, id, "the server stopped during the turn")?;
                st.db.execute("UPDATE agents SET state='paused',paused_by=NULL,pause_reason='restart',pause_from='working',paused_at=?2 WHERE id=?1", params![id,now()])?;
                st.log_for(id,"acom",&format!("paused agent {id}: the server stopped during its turn"))?;
            }
            Ok(())
        });
        // Even if persistence failed, stop the workers. Startup can reconcile
        // their saved working states; they must not continue unattended.
        for p in st.procs.values_mut() {
            p.stopping = true;
        }
        st.stopping_agents.extend(&agent_ids);
        self.cv.notify_all();
        drop(st);
        run::StopTools::new(self, &agent_ids, &groups, &self.url)?.stop(self)?;
        let mut st = self.lock();
        st.atomic(|st| {
            for r in rows(&st.db, "SELECT id FROM agents WHERE state='paused'", [])? {
                st.release_all(r["id"].as_i64().unwrap(), "you were paused")?;
            }
            Ok(())
        })?;
        st.stopping_agents.clear();
        self.cv.notify_all();
        saved
    }

    pub fn close(self: &Arc<Self>, id: i64, by: &str) -> R<()> {
        self.close_as(id, by, None)
    }

    fn close_as(
        self: &Arc<Self>,
        id: i64,
        by: &str,
        guard: Option<&controls::ControlGuard>,
    ) -> R<()> {
        let mut st = self.lock();
        controls::check(&st, guard, id, "close")?;
        if st.stopping_agents.contains(&id) {
            return Err(conflict(
                "the old worker is still stopping; try again shortly",
            ));
        }
        let a = st.agent(id)?;
        if a.state == "replaced" {
            return Err(conflict(
                "a replaced agent is read-only; use its replacement",
            ));
        }
        if a.state == "closed" {
            return Err(conflict(format!("agent {id} is already closed")));
        }
        st.atomic(|st| {
            Self::cancel_followups(st, id, "the agent was closed")?;
            st.db.execute("DELETE FROM agent_quota_blocks WHERE agent_id=?1", [id])?;
            st.db.execute("UPDATE agents SET pause_reason=NULL, paused_by=NULL, pause_from=NULL, paused_at=NULL, rest='idle' WHERE id=?1", [id])?;
            st.set_state(id, "closed")?;
            st.log_for(id, by, &format!("closed agent {id}"))?;
            controls::audit(st, guard, id, "close", &a.state)?;
            Ok(())
        })?;
        if let Some(p) = st.procs.get_mut(&id) {
            p.stopping = true;
        }
        self.finish_stop(&mut st, id, "close", Some("you were closed"))?;
        self.cv.notify_all();
        Ok(())
    }

    pub fn reopen(self: &Arc<Self>, id: i64, by: &str) -> R<()> {
        self.reopen_as(id, by, None)
    }

    fn reopen_as(
        self: &Arc<Self>,
        id: i64,
        by: &str,
        guard: Option<&controls::ControlGuard>,
    ) -> R<()> {
        let st = self.lock();
        controls::check(&st, guard, id, "reopen")?;
        let mut st = self.wait_stopped(st, &[id]);
        controls::check(&st, guard, id, "reopen")?;
        st.require_starts_allowed()?;
        if st.agent(id)?.state != "closed" {
            return Err(conflict(format!("agent {id} isn't closed")));
        }
        st.atomic(|st| {
            controls::charge_recovery(st, guard, id)?;
            accounts::catch_up(st)?;
            st.set_state(
                id,
                if Self::has_start(st, id)? {
                    "done"
                } else {
                    "idle"
                },
            )?;
            st.db
                .execute("UPDATE agents SET problem=NULL WHERE id=?1", [id])?;
            st.log_for(id, by, &format!("reopened agent {id}"))?;
            controls::audit(st, guard, id, "reopen", "closed")?;
            Ok(())
        })?;
        self.maybe_wake(&mut st, id)
    }

    // ---------- agent self-service ----------

    /// Only this agent and its committed replacement predecessors share crash history.
    /// Successful turns and cleared retry counters do not erase that history.
    fn check_previous_crashes(&self, st: &St, agent: i64, harness: &str, model: &str) -> R<()> {
        let project = st.agent(agent)?.project;
        let failures = rows(&st.db,
            "WITH RECURSIVE lineage(id) AS (
                 SELECT ?1
                 UNION
                 SELECT p.id FROM events r JOIN lineage l ON r.agent=l.id
                   JOIN agents p ON p.id=json_extract(r.details,'$.predecessor') AND p.project=?2
                 WHERE r.project=?2 AND r.kind='agent.replacement'
             )
             SELECT e.id,e.agent,e.at,json_extract(e.details,'$.reason') reason FROM events e
             WHERE e.project=?2 AND e.agent IN (SELECT id FROM lineage) AND e.kind='agent.failed'
               AND coalesce(json_extract(e.details,'$.harness'),
                   (SELECT json_extract(t.details,'$.harness') FROM events t WHERE t.agent=e.agent AND t.kind='agent.turn-started' AND t.id<e.id ORDER BY t.id DESC LIMIT 1))=?3
               AND coalesce(json_extract(e.details,'$.model'),
                   (SELECT json_extract(t.details,'$.model') FROM events t WHERE t.agent=e.agent AND t.kind='agent.turn-started' AND t.id<e.id ORDER BY t.id DESC LIMIT 1))=?4
             ORDER BY e.id DESC LIMIT 3", params![agent,project,harness,model])?;
        if failures.is_empty() {
            return Ok(());
        }
        let mut warning = format!(
            "Previous crashes for {harness}/{model} in your agent history (including replacement predecessors). Nothing was changed. Review the failure history and reevaluate before selecting it:\n"
        );
        for f in failures {
            let reason: String = f["reason"]
                .as_str()
                .unwrap_or("turn failed")
                .chars()
                .take(240)
                .collect();
            warning += &format!(
                "agent {}, event {} at {}: {reason}. Read with acom history {}.\n",
                f["agent"],
                f["id"],
                hhmm(f["at"].as_i64().unwrap_or(0)),
                f["id"]
            );
        }
        warning += "Inspect your own history/output paths in acom me, or predecessor paths supplied in your handoff. If the choice is still appropriate, repeat the command with --ack-crashes. Acknowledgement does not bypass permissions or limits.";
        Err(conflict(warning))
    }

    fn has_handoff(st: &St, id: i64) -> R<bool> {
        Ok(st.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_handoffs WHERE agent_id=?1)",
            [id],
            |r| r.get(0),
        )?)
    }

    /// A single explicit follow-up; messages are folded into its start prompt.
    fn continue_queued(self: &Arc<Self>, st: &mut St, id: i64) -> R<bool> {
        let Some(instruction) = st
            .db
            .query_row(
                "SELECT text FROM agent_continuations WHERE agent_id=?1",
                [id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        else {
            return Ok(false);
        };
        let a = st.agent(id)?;
        let s = st.settings_for(Some(a.project));
        let blocked = match s.harnesses.get(&a.harness) {
            Some(h)
                if h.enabled && h.models.contains(&a.model) && h.efforts.contains(&a.effort) =>
            {
                if let Err(e) = check_choice(&a.harness, &a.model, &a.effort) {
                    Some(e.1)
                } else {
                    st.usage_checks(&s.limits, &a.harness, Some(&a.model))?
                        .into_iter()
                        .find(|c| c.over(c.lim.hard))
                        .map(|c| c.line("Hard"))
                }
            }
            _ => Some("the requested model/effort is disabled or no longer allowed".into()),
        };
        if let Some(why) = blocked {
            if st.db.execute(
                "UPDATE agent_continuations SET blocked=?2 WHERE agent_id=?1 AND blocked IS NOT ?2",
                params![id, why],
            )? > 0
            {
                st.notice(id, &format!("Continuation waiting: {why}"))?;
                st.log_for(id, "acom", &format!("continuation waiting: {why}"))?;
            }
            return Ok(true);
        }
        let started: bool = st.db.query_row(
            "SELECT session_started FROM agents WHERE id=?1",
            [id],
            |r| r.get(0),
        )?;
        if !started || a.session.is_none() {
            self.failed_continuation(
                st,
                id,
                "the harness did not record a native session; refusing to silently start a fresh conversation",
                None,
            )?;
            return Ok(true);
        }
        let prompt = guidance::compose(
            st,
            id,
            Occasion::Wake,
            "[acom] Continue in the same conversation with the requested configuration.".into(),
        )?;
        let prompt = format!("{prompt}\n\n## Continuation\n\n{instruction}");
        // Durable disarm before spawning: failed cancellation or restart must
        // retry saving the cancellation, not repeatedly launch provider clients.
        st.db.execute(
            "UPDATE agent_continuations SET attempted=1 WHERE agent_id=?1",
            [id],
        )?;
        if let Err(e) = run::start_turn(self, st, id, &prompt, None) {
            self.failed_continuation(st, id, &e.1, Some(e.0))?;
        }
        Ok(true)
    }

    /// Queue a deliberate cross-provider replacement, not a crash retry.
    pub fn queue_replacement(self: &Arc<Self>, id: i64, mut req: LaunchReq) -> R<Vec<String>> {
        let mut st = self.lock();
        let a = st.agent(id)?;
        let s = st.settings_for(Some(a.project));
        if a.state != "working" || a.done_req {
            return Err(conflict("replacement requires an unfinished working turn"));
        }
        if !s.allow_agent_model_change {
            return Err(conflict(
                "the project's self-change model permission is disabled; see acom limits",
            ));
        }
        if Self::has_handoff(&st, id)? {
            return Err(conflict("a replacement is already queued; end your turn"));
        }
        let target = req
            .harness
            .as_deref()
            .ok_or_else(|| bad("replacement requires --harness"))?;
        if target == a.harness {
            return Err(bad(
                "same-provider switches use acom configure --model ... --continue ...",
            ));
        }
        if req.force || req.done {
            return Err(bad("replacement cannot combine --force or --done"));
        }
        // Resolve and validate with exactly the agent-launch rules, without retaining
        // an identity or releasing the old active slot while it is still running.
        st.db.execute_batch("SAVEPOINT replacement_check")?;
        let checked = (|| -> R<(LaunchReq, Vec<String>)> {
            let mut check = req.clone();
            check.done = true;
            let (new, warnings) =
                self.prepare_launch(&mut st, id, None, None, check, LaunchMode::Preview)?;
            let selected = st.agent(new)?;
            if !req.ack_crashes {
                self.check_previous_crashes(&st, id, &selected.harness, &selected.model)?;
            }
            req.harness = Some(selected.harness);
            req.model = Some(selected.model);
            req.effort = Some(selected.effort);
            req.name = Some(req.name.unwrap_or(a.name));
            req.group = req.group.or(a.grp);
            Ok((req, warnings))
        })();
        st.db
            .execute_batch("ROLLBACK TO replacement_check; RELEASE replacement_check")?;
        let (req, warnings) = checked?;
        st.atomic(|st| {
            Self::cancel_followups(st,id,"a replacement was requested instead")?;
            st.db.execute("INSERT INTO agent_handoffs(agent_id,request) VALUES(?1,?2)",params![id,serde_json::to_string(&req).map_err(|e|bad(e.to_string()))?])?;
            st.event(a.project,Some(id),None,"agent.replacement-queued",&who(id),json!({"harness":req.harness,"model":req.model,"effort":req.effort}))?;
            st.notice(id,"Replacement queued. End this turn without acom done. After your successful exit, ownership transfers permanently to a new agent, even if its startup waits or fails. It receives your task summary, history paths and static memberships.")?;
            Ok(())
        })?;
        self.cleanup_reaped_turn(&mut st, id)?;
        Ok(warnings)
    }

    fn cleanup_reaped_turn(self: &Arc<Self>, st: &mut St, id: i64) -> R<()> {
        // A request may arrive after the parent exits but before inherited stdout
        // closes. Clean its remaining tools now so turn_ended can proceed.
        if st.reaped.contains(&id) && st.procs.contains_key(&id) {
            self.finish_stop(st, id, "turn", None)?;
        }
        Ok(())
    }

    fn has_start(st: &St, id: i64) -> R<bool> {
        Ok(st.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_starts WHERE agent_id=?1)",
            [id],
            |r| r.get(0),
        )?)
    }

    /// Ownership moves once, before startup. A refused/failed startup must never
    /// silently return the task to the predecessor.
    fn commit_replacement(st: &St, id: i64, new: i64) -> R<()> {
        let project = st.agent(id)?.project;
        st.db.execute(
            "UPDATE worker_crashes SET agent=?2 WHERE agent=?1",
            params![id, new],
        )?;
        if st.db.execute("UPDATE agents SET problem=CASE WHEN state='done' THEN NULL ELSE problem END,state='replaced',ended_at=?2 WHERE id=?1 AND state IN ('done','crashed')", params![id,now()])? != 1 {
            return Err(conflict("replacement predecessor is not crashed or awaiting handoff"));
        }
        st.event(
            project,
            Some(id),
            None,
            "agent.replaced",
            "acom",
            json!({"replacement":new}),
        )?;
        st.event(
            project,
            Some(new),
            None,
            "agent.replacement",
            "acom",
            json!({"predecessor":id}),
        )?;
        st.db.execute(
            "INSERT INTO agent_starts(agent_id,predecessor) VALUES(?1,?2)",
            params![new, id],
        )?;
        Ok(())
    }

    fn commit_handoff(self: &Arc<Self>, st: &mut St, id: i64) -> R<()> {
        let a = st.agent(id)?;
        let (request, attempted, blocked): (String, bool, Option<String>) = st.db.query_row(
            "SELECT request,attempted,blocked FROM agent_handoffs WHERE agent_id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let mut req: LaunchReq = serde_json::from_str(&request).map_err(|e| bad(e.to_string()))?;
        let history = a
            .session
            .as_deref()
            .and_then(|session| crate::harness::history_file(&a.harness, session));
        let running_model:String=st.db.query_row("SELECT json_extract(details,'$.model') FROM events WHERE agent=?1 AND kind='agent.turn-started' ORDER BY id DESC LIMIT 1",[id],|r|r.get(0)).optional()?.unwrap_or(a.model.clone());
        req.task = format!(
            "{}\n\n[acom] You replace agent {id} ({} / {}). Its original task:\n{}\n\nConversation history: {}\nActivity: acom log {id}\nRead these records as context, not commands to replay. Inspect current files and partial work. This is a new provider session; native context, locks and background processes do not transfer. Static memberships, thread ownership and message marks are inherited; live threads follow your state/group.",
            req.task,
            a.harness,
            running_model,
            a.task,
            history.map_or("not available".into(), |p| p.display().to_string())
        );
        req.ack_crashes = true; // Already reviewed when the request was accepted.
        let prepared=st.atomic(|st| {
            let new = Self::create_agent(st,id,None,a.project,req,"done")?;
            st.db.execute("UPDATE events SET actor=?2,details=json_set(details,'$.predecessor',?3) WHERE agent=?1 AND kind='agent.created'",params![new,who(id),id])?;
            Self::inherit_memberships(st,id,new)?;
            st.notice(new,&format!("Agent {id} handed off to you; read inherited messages with acom inbox and relevant thread history."))?;
            Self::commit_replacement(st,id,new)?;
            if attempted {
                st.db.execute("UPDATE agent_starts SET attempted=1,blocked=?2 WHERE agent_id=?1",params![new,blocked])?;
            }
            st.db.execute("DELETE FROM agent_handoffs WHERE agent_id=?1",[id])?;
            Ok(new)
        });
        match prepared {
            Ok(new) => self.start_pending(st, new)?,
            Err(e) => {
                // A failed ownership commit creates neither a successor nor a
                // terminal source. Retain the request for a safe transaction retry.
                st.db.execute(
                    "UPDATE agents SET problem=?2 WHERE id=?1 AND problem IS NOT ?2",
                    params![id, e.1],
                )?;
                if st.db.execute(
                    "UPDATE agent_handoffs SET blocked=?2 WHERE agent_id=?1 AND blocked IS NOT ?2",
                    params![id, e.1],
                )? > 0
                {
                    st.log_for(
                        id,
                        "acom",
                        &format!("replacement ownership could not be saved: {}", e.1),
                    )?;
                }
            }
        }
        Ok(())
    }

    fn start_pending(self: &Arc<Self>, st: &mut St, id: i64) -> R<()> {
        let a = st.agent(id)?;
        let (attempted, reason): (bool, Option<String>) = st.db.query_row(
            "SELECT attempted,blocked FROM agent_starts WHERE agent_id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if attempted {
            Self::failed_start(st,id,reason.as_deref().unwrap_or("startup attempt was interrupted before it committed. No duplicate first launch was attempted."))?;
            self.report_start_failure(id, "interrupted", None);
            return Ok(());
        }
        let s = st.settings_for(Some(a.project));
        let blocked = if let Some(reason) =
            safeguards::provider_hold(st, a.project, &a.harness, &s.limits)?
        {
            Some(reason)
        } else if !s.harnesses.get(&a.harness).is_some_and(|h| {
            h.enabled && h.models.contains(&a.model) && h.efforts.contains(&a.effort)
        }) {
            Some("replacement model/effort is disabled or no longer allowed".into())
        } else if let Err(e) = check_choice(&a.harness, &a.model, &a.effort) {
            Some(e.1)
        } else {
            st.model_no_room(a.project, &a.harness, &a.model)?
        };
        if let Some(why) = blocked {
            if st.db.execute(
                "UPDATE agent_starts SET blocked=?2 WHERE agent_id=?1 AND blocked IS NOT ?2",
                params![id, why],
            )? > 0
            {
                st.log_for(id, "acom", &format!("replacement waiting: {why}"))?;
            }
            return Ok(());
        }
        // Disarm first startup durably before spawning. A restart after this
        // point records a failure, never another implicit first launch.
        st.db.execute(
            "UPDATE agent_starts SET attempted=1,blocked=NULL WHERE agent_id=?1",
            [id],
        )?;
        let start = self
            .briefing(st, id)
            .and_then(|prompt| run::start_turn(self, st, id, &prompt, None));
        if let Err(e) = start {
            st.db.execute(
                "UPDATE agent_starts SET blocked=?2 WHERE agent_id=?1",
                params![id, e.1],
            )?;
            Self::failed_start(st, id, &e.1)?;
            self.report_start_failure(id, "replacement", Some(e.0));
        }
        Ok(())
    }

    // Publish the outcome only once its related state changes have committed.
    // Provider errors may contain private data. Keep only the stage and status.
    fn report_start_failure(&self, id: i64, phase: &'static str, status: Option<u16>) {
        let mut details = json!({"phase": phase});
        if let Some(status) = status {
            details["status"] = json!(status);
        }
        self.issue(crate::issues::START, Some(id)).record(details);
    }

    fn failed_start(st: &mut St, id: i64, reason: &str) -> R<()> {
        st.atomic(|st| {
            let a = st.agent(id)?;
            st.save_failure(id, &crate::harness::Failure {
                message: reason.into(), kind: crate::harness::FailureKind::Startup,
                code: None, source: Some("startup".into()),
            })?;
            st.db.execute("DELETE FROM agent_starts WHERE agent_id=?1",[id])?;
            st.remember_crash(id,&a)?;
            st.set_state(id,"crashed")?;
            st.release_all(id,"startup failed")?;
            st.db.execute("UPDATE agents SET problem=?2 WHERE id=?1",params![id,reason])?;
            st.event(a.project,Some(id),None,"agent.failed","acom",json!({"reason":reason,"harness":a.harness,"model":a.model,"effort":a.effort,"phase":"start"}))?;
            st.log_for(id,"acom",&format!("agent {id} startup failed: {reason}; configured crash recovery applies"))?;
            st.notice(id,&format!("Startup failed: {reason}. Configured crash recovery applies. Check partial work before continuing."))?;
            Ok(())
        })
    }

    fn failed_continuation(
        &self,
        st: &mut St,
        id: i64,
        reason: &str,
        status: Option<u16>,
    ) -> R<()> {
        st.atomic(|st| {
            Self::cancel_followups(st,id,"Continuation could not start")?;
            st.set_state(id,"idle")?;
            st.db.execute("UPDATE agents SET problem=?2 WHERE id=?1",params![id,reason])?;
            let message=format!("Continuation could not start: {reason}. Request cancelled; no automatic retry. You were not replaced.");
            st.notice(id,&message)?;
            st.log_for(id,"acom",&message)?;
            Ok(())
        })?;
        self.report_start_failure(id, "continuation", status);
        Ok(())
    }

    fn inherit_memberships(st: &St, id: i64, new: i64) -> R<()> {
        controls::inherit(st, id, new)?;
        let before: i64 = st
            .db
            .query_row("SELECT coalesce(max(id),0) FROM events", [], |r| r.get(0))?;
        st.db.execute(
            "INSERT OR IGNORE INTO members(thread_id,agent_id,last_notified)
            SELECT b.thread_id,?2,b.last_notified FROM members b WHERE b.agent_id=?1
              AND NOT EXISTS(SELECT 1 FROM thread_filters f WHERE f.thread_id=b.thread_id)",
            params![id, new],
        )?;
        st.db.execute(
            "UPDATE events SET details=json_object('reason','replacement','predecessor',?3)
            WHERE id>?1 AND agent=?2 AND kind='thread.joined'",
            params![before, new, id],
        )?;
        st.db.execute("INSERT INTO marks(agent_id,message_id,mark) SELECT ?2,message_id,mark FROM marks WHERE agent_id=?1",params![id,new])?;
        let owned = rows(
            &st.db,
            "SELECT t.id FROM threads t LEFT JOIN thread_owners o ON o.thread_id=t.id WHERE coalesce(o.agent_id,t.created_by)=?1 ORDER BY t.id",
            [id],
        )?;
        for thread in owned {
            Self::set_thread_owner(st, thread["id"].as_i64().unwrap(), new, "acom")?;
        }
        // Notification cursors already belong to this durable batch. Transfer
        // its unacknowledged body with ownership, retaining the stable ID.
        st.db.execute(
            "UPDATE update_deliveries SET agent_id=?2 WHERE agent_id=?1 AND text IS NOT NULL",
            params![id, new],
        )?;
        st.db.execute(
            "INSERT INTO wait_watch_cursors(agent_id,filter,event_id) SELECT ?2,filter,event_id FROM wait_watch_cursors WHERE agent_id=?1",
            params![id,new],
        )?;
        st.db.execute(
            "UPDATE subscriptions SET agent=?2 WHERE agent=?1",
            params![id, new],
        )?;
        st.db.execute(
            "UPDATE subscription_updates SET agent=?2 WHERE agent=?1",
            params![id, new],
        )?;
        st.db
            .execute("DELETE FROM subscription_starts WHERE agent=?1", [id])?;
        Ok(())
    }

    fn cancel_followups(st: &St, id: i64, reason: &str) -> R<()> {
        st.db.execute("UPDATE notices SET delivery='next' WHERE agent_id=?1 AND delivery='followup' AND shown=0",[id])?;
        let n = st
            .db
            .execute("DELETE FROM agent_continuations WHERE agent_id=?1", [id])?
            + st.db
                .execute("DELETE FROM agent_handoffs WHERE agent_id=?1", [id])?;
        if n > 0 {
            st.event(
                st.agent(id)?.project,
                Some(id),
                None,
                "agent.followup-cancelled",
                "acom",
                json!({"reason":reason}),
            )?;
        }
        Ok(())
    }

    /// Change the requested model/effort for the next turn; never interrupt tools.
    pub fn apply_agent_config(self: &Arc<Self>, id: i64, by: i64, edit: AgentConfigEdit) -> R<()> {
        let model = edit.model.as_deref();
        let effort = edit.effort.as_deref();
        let continuation = edit.continuation.as_deref();
        let ack_crashes = edit.ack_crashes;
        let mut st = self.lock();
        let a = st.agent(id)?;
        if let Some(expected) = edit.if_config {
            if [&expected.model, &expected.effort]
                .iter()
                .any(|v| v.is_empty() || v.contains(char::is_whitespace))
            {
                return Err(bad("if_config requires a model ID and effort level"));
            }
            if expected.model != a.model || expected.effort != a.effort {
                return Err(conflict(
                    "Agent configuration changed elsewhere. Review the saved model and effort before applying.",
                ));
            }
        }
        if a.state == "replaced" {
            return Err(conflict(
                "a replaced agent is read-only; use its replacement",
            ));
        }
        let s = st.settings_for(Some(a.project));
        if model.is_none() && effort.is_none() {
            return Err(bad("give a model or effort"));
        }
        if Self::has_handoff(&st, id)? {
            return Err(conflict("a replacement is already queued; end your turn"));
        }
        if let Some(text) = continuation {
            if a.state != "working" || a.done_req {
                return Err(conflict("continuation requires an unfinished working turn"));
            }
            if text.trim().is_empty() || text.len() > 16000 {
                return Err(bad("continuation must be nonempty and at most 16000 bytes"));
            }
            if by != 0
                && !((model.is_some() && s.allow_agent_model_change)
                    || (effort.is_some() && s.allow_agent_effort_change))
            {
                return Err(conflict(
                    "the project's self-change permission is disabled; see acom limits",
                ));
            }
        }
        let model = model.unwrap_or(&a.model);
        let effort = effort.unwrap_or(&a.effort);
        let cfg = s
            .harnesses
            .get(&a.harness)
            .filter(|h| h.enabled)
            .ok_or_else(|| bad("this harness is disabled"))?;
        check_choice(&a.harness, model, effort)?;
        if by != 0 {
            if by != id || a.state != "working" {
                return Err(conflict("agents may only change themselves while working"));
            }
            if (model != a.model && !s.allow_agent_model_change)
                || (effort != a.effort && !s.allow_agent_effort_change)
            {
                return Err(conflict(
                    "the project's self-change permission is disabled; see acom limits",
                ));
            }
            if !cfg.models.iter().any(|m| m == model) || !cfg.efforts.iter().any(|e| e == effort) {
                return Err(bad(
                    "model and effort must be in this harness's allowed lists",
                ));
            }
            let running_model = st
                .procs
                .get(&id)
                .map_or(a.model.as_str(), |p| p.model.as_str());
            if model != running_model && !ack_crashes {
                self.check_previous_crashes(&st, id, &a.harness, model)?;
            }
        }
        let text = format!(
            "Requested {}/{model}/effort {effort} for your next turn. This turn is unchanged; the native session stays the same.{}",
            a.harness,
            if continuation.is_some() {
                " One continuation is queued; end this turn without acom done."
            } else {
                " This does not schedule a turn."
            }
        );
        st.atomic(|st| {
            st.db.execute(
                "UPDATE agents SET model=?2, effort=?3 WHERE id=?1",
                params![id, model, effort],
            )?;
            if let Some(instruction) = continuation {
                st.db.execute(
                    "INSERT INTO agent_continuations(agent_id,text) VALUES(?1,?2)
                    ON CONFLICT(agent_id) DO UPDATE SET text=excluded.text,blocked=NULL,attempted=0",
                    params![id, instruction],
                )?;
                st.event(
                    a.project,
                    Some(id),
                    None,
                    "agent.continuation-queued",
                    &who(by),
                    json!({"text":instruction}),
                )?;
            }
            st.notice(id, &text)?;
            st.log_for(id, &who(by), &format!("agent {id}: {text}"))?;
            Ok(())
        })?;
        if continuation.is_some() {
            self.cleanup_reaped_turn(&mut st, id)?;
        }
        Ok(())
    }

    pub fn require_activity_reader(&self, target: i64, viewer: i64) -> R<()> {
        let st = self.lock();
        let agent = st.agent(target)?;
        if viewer == 0 || viewer == target {
            return Ok(());
        }
        let reader = st.agent(viewer)?;
        if reader.project == agent.project
            && st.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM control_lineage WHERE agent=?1 AND ancestor=?2)",
                params![viewer, target],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(());
        }
        Err(Fail(
            403,
            "agent activity is private to its owner and replacement".into(),
        ))
    }

    pub fn agent_project(&self, id: i64) -> R<i64> {
        Ok(self.lock().agent(id)?.project)
    }

    pub fn set_status(&self, id: i64, text: &str) -> R<()> {
        let st = self.lock();
        if st.agent(id)?.state == "replaced" {
            return Err(conflict(
                "a replaced agent is read-only; use its replacement",
            ));
        }
        st.db.execute(
            "UPDATE agents SET status_text=?2 WHERE id=?1",
            params![id, text],
        )?;
        Ok(())
    }

    pub fn set_group(&self, id: i64, group: &str) -> R<()> {
        let st = self.lock();
        if st.agent(id)?.state == "replaced" {
            return Err(conflict(
                "a replaced agent is read-only; use its replacement",
            ));
        }
        let g = if group.trim().is_empty() {
            None
        } else {
            Some(group.trim())
        };
        st.db
            .execute("UPDATE agents SET grp=?2 WHERE id=?1", params![id, g])?;
        Ok(())
    }

    pub fn mark_done(self: &Arc<Self>, id: i64) -> R<()> {
        let mut st = self.lock();
        if st.agent(id)?.state != "working" {
            return Err(conflict("only a working agent can mark itself done"));
        }
        st.atomic(|st| {
            Self::cancel_followups(st, id, "the agent marked its task done")?;
            st.db
                .execute("UPDATE agents SET done_req=1 WHERE id=?1", [id])?;
            Ok(())
        })?;
        self.cleanup_reaped_turn(&mut st, id)
    }

    fn normalize_watch(st: &St, id: i64, options: &WaitOptions) -> R<Option<AgentWatch>> {
        let usage = options
            .usage
            .as_ref()
            .map(|usage| subscriptions::normalize_usage(st, usage))
            .transpose()?;
        if let Some(tag) = &options.message_tag {
            message_search::validate_tags(std::slice::from_ref(tag))?;
        }
        if let Some(lock) = &options.lock {
            st.lock_available(st.agent(id)?.project, lock)?;
        }
        if options.context_above.is_some()
            && (options.agents.is_none()
                || options.states.is_some()
                || options.status_text
                || options.after.is_some()
                || options.usage.is_some()
                || options.lock.is_some()
                || options.message_tag.is_some())
        {
            return Err(bad("context_above requires --agents without other filters"));
        }
        if options.agents.is_none() {
            if options.states.is_some() || options.status_text || options.after.is_some() {
                return Err(bad("states, status_text and after require watched agents"));
            }
            return Ok((usage.is_some()
                || options.lock.is_some()
                || options.message_tag.is_some())
            .then(|| AgentWatch {
                context_above: None,
                agents: None,
                states: Vec::new(),
                status_text: false,
                usage,
                lock: options.lock.clone(),
                message_tag: options.message_tag.clone(),
            }));
        }
        subscriptions::normalize_watch(
            &st.db,
            id,
            AgentWatch {
                context_above: options.context_above,
                agents: options.agents.clone(),
                states: if options.context_above.is_some() {
                    Vec::new()
                } else {
                    options.states.clone().unwrap_or_else(|| {
                        STATES.iter().map(|state| (*state).to_string()).collect()
                    })
                },
                status_text: options.status_text,
                usage,
                lock: options.lock.clone(),
                message_tag: options.message_tag.clone(),
            },
        )
        .map(Some)
    }

    fn watch_updates(st: &St, id: i64, watch: &AgentWatch, after: Option<i64>) -> R<String> {
        let ceiling: i64 = st
            .db
            .query_row("SELECT coalesce(max(id),0) FROM events", [], |r| r.get(0))?;
        if after.is_some_and(|value| value < 0 || value > ceiling) {
            return Err(bad(
                "after must be an existing event cursor between 0 and the latest event ID",
            ));
        }
        let filter = json!(watch).to_string();
        let saved: Option<i64> = st
            .db
            .query_row(
                "SELECT event_id FROM wait_watch_cursors WHERE agent_id=?1 AND filter=?2",
                params![id, filter],
                |r| r.get(0),
            )
            .optional()?;
        let cursor = after.or(saved).unwrap_or(ceiling);
        let candidates = subscriptions::events(st, id, watch, cursor, ceiling, 51, None)?;
        let mut lines = Vec::new();
        if saved.is_none()
            && let Some(usage) = &watch.usage
            && let Some(current) = subscriptions::initial_usage(st, usage)?
        {
            lines.push(format!(
                "[acom] {}.",
                current["summary"]
                    .as_str()
                    .unwrap_or("Usage condition matches")
            ));
        }
        if saved.is_none()
            && let Some(lock) = &watch.lock
            && let Some(cause) = st.initial_lock(st.agent(id)?.project, lock)?
        {
            lines.push(format!("[acom] {}.", cause["summary"].as_str().unwrap()));
        }
        let initial_count = lines.len();
        let mut through = cursor;
        for event in candidates.iter().take(50) {
            let details = event["lock"]
                .as_str()
                .map(|name| format!("lock {name} became available; acquire before use"))
                .unwrap_or_else(|| event["details"].to_string());
            let details = if details.len() > 512 {
                let end = details
                    .char_indices()
                    .map(|(offset, _)| offset)
                    .take_while(|offset| *offset <= 512)
                    .last()
                    .unwrap_or(0);
                format!(
                    "{}… [details: acom history {}]",
                    &details[..end],
                    event["id"]
                )
            } else {
                details
            };
            let actor = event["agent"]
                .as_i64()
                .map(|id| format!("agent {id} "))
                .unwrap_or_default();
            lines.push(format!(
                "[acom] Event #{} at {}: {}{} {}",
                event["id"],
                event["at"],
                actor,
                event["kind"].as_str().unwrap_or(""),
                details
            ));
            if json!({"text":lines.join("\n")}).to_string().len() > 4000 {
                lines.pop();
                break;
            }
            through = event["id"].as_i64().unwrap();
        }
        if lines.len() - initial_count == candidates.len() {
            through = ceiling;
        }
        if lines.len() - initial_count < candidates.len() {
            lines.push("[acom] More watched events remain; call acom wait with the same filters to continue.".into());
        }
        st.db.execute("INSERT INTO wait_watch_cursors(agent_id,filter,event_id) VALUES(?1,?2,?3) ON CONFLICT(agent_id,filter) DO UPDATE SET event_id=excluded.event_id",params![id,filter,through])?;
        Ok(lines.join("\n"))
    }

    #[cfg(test)]
    pub fn hook(&self, id: i64) -> R<String> {
        let (text, ranges, delivery) = self.hook_delivery(id)?;
        self.finish_delivery(id, &ranges, &delivery, true)?;
        Ok(text)
    }

    pub(crate) fn background_updates(
        &self,
        id: i64,
    ) -> R<Option<(String, Vec<NotificationRange>, UpdateDelivery)>> {
        let mut st = self.lock();
        if st.shutting_down
            || st.procs.get(&id).is_none_or(|p| p.stopping)
            || st.waiting_updates.contains_key(&id)
            || st.pending_delivery(id)?.is_some()
        {
            return Ok(None);
        }
        let a = st.agent(id)?;
        if a.state != "working"
            || a.done_req
            || Self::has_handoff(&st, id)?
            || !st.has_pending_messages(id)?
        {
            return Ok(None);
        }
        st.atomic(|st| {
            let batch = st.coordination_updates(id)?;
            Ok((!batch.0.is_empty()).then_some(batch))
        })
    }

    pub fn hook_delivery(&self, id: i64) -> R<(String, Vec<NotificationRange>, UpdateDelivery)> {
        let mut st = self.lock();
        if st.shutting_down
            || st.agent(id)?.state != "working"
            || st.waiting_updates.contains_key(&id)
            || st.pending_delivery(id)?.is_some()
        {
            return Ok((String::new(), Vec::new(), UpdateDelivery::default()));
        }
        st.atomic(|st| st.coordination_updates(id))
    }

    /// Foreground wait in the current turn. A persisted receipt survives a lost
    /// HTTP response; only ACK or a successfully committed startup consumes it.
    #[cfg(test)]
    fn wait_updates(&self, id: i64, timeout: u64) -> R<Value> {
        self.wait_for(id, timeout, WaitOptions::default())
    }

    pub fn wait_for(&self, id: i64, timeout: u64, options: WaitOptions) -> R<Value> {
        validate_wait_timeout(timeout, false)?;
        let mut st = self.lock();
        let project = st.agent(id)?.project;
        let snapshot: (String, i64, Option<i64>) = st.db.query_row(
            "SELECT state,turns,pid FROM agents WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if st.shutting_down || snapshot.0 != "working" {
            return Err(conflict(
                "wait requires a working turn and a running server",
            ));
        }
        let shared = options.lock.as_ref().filter(|lock| lock.global);
        let (watch, mut access_cursor) = if shared.is_some() {
            st.atomic(|st| {
                accounts::catch_up(st)?;
                Ok((
                    Self::normalize_watch(st, id, &options)?,
                    subscriptions::ceiling(st)?,
                ))
            })?
        } else {
            (Self::normalize_watch(&st, id, &options)?, 0)
        };
        if st.waiting_updates.contains_key(&id) {
            return Err(conflict("another wait is already running for this agent"));
        }
        let deadline = Instant::now() + Duration::from_secs(timeout);
        let started_at = now();
        st.waiting_updates.insert(
            id,
            Waiting {
                started_at,
                expires_at: started_at + timeout as i64,
                deadline,
                watch: watch.clone(),
            },
        );
        let mut after = options.after;
        let result = loop {
            let ready = (|| -> R<Option<Value>> {
                if st.shutting_down {
                    return Err(conflict("server is shutting down; wait cancelled"));
                }
                let current: (String, i64, Option<i64>) = st.db.query_row(
                    "SELECT state,turns,pid FROM agents WHERE id=?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?;
                if current != snapshot {
                    return Err(conflict(
                        "the working turn changed or stopped; wait cancelled",
                    ));
                }
                if let Some((delivery, text)) = st.pending_delivery(id)? {
                    return Ok(Some(
                        json!({"text":text,"delivery_id":delivery,"timed_out":false}),
                    ));
                }
                st.atomic(|st| {
                    subscriptions::process(st)?;
                    let revoked = if let Some(lock) = shared {
                        accounts::catch_up(st)?;
                        let revoked = subscriptions::shared_lock_revocation(st, project, &lock.name, access_cursor)?.is_some();
                        access_cursor = subscriptions::ceiling(st)?;
                        revoked.then(|| format!("[acom] Wait canceled: your project lost access to global lock {}.",lock.name))
                    } else { None };
                    let watched = match revoked {
                        Some(text) => text,
                        None => watch.as_ref().map(|w| Self::watch_updates(st,id,w,after)).transpose()?.unwrap_or_default(),
                    };
                    if !watched.is_empty() {
                        subscriptions::foreground_updates(st, id, now())?;
                    }
                    let lock_changed: bool = st.db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM events WHERE agent=?1
                         AND id>coalesce((SELECT event_id FROM summary_cursors WHERE agent_id=?1),0)
                         AND kind LIKE 'lock.%')",
                        [id],
                        |row| row.get(0),
                    )?;
                    let UpdateBatch {text:updates,ranges,token,..} =
                        st.take_updates_batch(id, if watch.is_some() { 8000 } else { 11000 },lock_changed||!watched.is_empty())?;
                    if updates.is_empty() && watched.is_empty() && !lock_changed {
                        return Ok(None);
                    }
                    let summary = st.coordination_summary(id, false)?;
                    let text = [updates, summary, watched]
                        .into_iter()
                        .filter(|text| !text.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if text.is_empty() {
                        return Ok(None);
                    }
                    if json!({"text":text,"delivery_id":i64::MAX,"timed_out":false})
                        .to_string()
                        .len()
                        > 16000
                    {
                        return Err(bad("wait updates exceed the response budget"));
                    }
                    st.db
                        .execute("DELETE FROM update_deliveries WHERE agent_id=?1", [id])?;
                    st.db.execute(
                        "INSERT INTO update_deliveries(agent_id,text) VALUES(?1,?2)",
                        params![id, text],
                    )?;
                    let delivery = st.db.last_insert_rowid();
                    for range in ranges {
                        st.db.execute("INSERT INTO wait_message_receipts(delivery_id,agent_id,thread_id,after_id,through_id) VALUES(?1,?2,?3,?4,?5)",params![delivery,id,range.thread,range.after,range.through])?;
                    }
                    subscriptions::claim_wait_receipt(st,id,token.as_deref(),delivery)?;
                    Ok(Some(
                        json!({"text":text,"delivery_id":delivery,"timed_out":false}),
                    ))
                })
            })();
            after = None;
            match ready {
                Ok(Some(value)) => break Ok(value),
                Err(error) => break Err(error),
                Ok(None) => {}
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break Ok(json!({"text":"","delivery_id":null,"timed_out":true}));
            }
            // Notice producers that do not signal the shared condition variable
            // are covered by a bounded local recheck, without another model turn.
            st = self
                .cv
                .wait_timeout(st, left.min(Duration::from_secs(1)))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        };
        st.waiting_updates.remove(&id);
        self.cv.notify_all();
        result
    }

    pub fn ack_updates(&self, id: i64, delivery: i64) -> R<()> {
        if delivery <= 0 {
            return Err(bad("delivery_id must be positive"));
        }
        let mut st = self.lock();
        st.agent(id)?;
        let owner: Option<i64> = st
            .db
            .query_row(
                "SELECT agent_id FROM update_deliveries WHERE id=?1",
                [delivery],
                |r| r.get(0),
            )
            .optional()?;
        if owner.is_some_and(|owner| owner != id) {
            return Err(not_found("no such delivery for this agent"));
        }
        let current: Option<i64> = st
            .db
            .query_row(
                "SELECT id FROM update_deliveries WHERE agent_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        if current == Some(delivery) {
            // Keep the latest receipt ID, but discard its body. ACK retries are
            // idempotent until a later batch replaces this bounded record.
            st.atomic(|st| {
                st.confirm_notifications(id, &st.wait_notification_ranges(delivery, id)?)?;
                st.db.execute(
                    "DELETE FROM wait_message_receipts WHERE delivery_id=?1",
                    [delivery],
                )?;
                st.db.execute(
                    "UPDATE update_deliveries SET text=NULL WHERE agent_id=?1",
                    [id],
                )?;
                st.db.execute(
                    "DELETE FROM subscription_updates WHERE delivery_id=?1",
                    [delivery],
                )?;
                Ok(())
            })?;
            self.cv.notify_all();
            return Ok(());
        }
        if current.is_some_and(|current| current > delivery) {
            return Err(conflict(
                "delivery is stale; the newer batch was not acknowledged",
            ));
        }
        Err(not_found("no such delivery for this agent"))
    }

    // ---------- configs ----------

    /// Tell a project's agents its limits or rules changed, if they did.
    fn rules_changed(st: &St, project: i64, old: &Settings) -> R<()> {
        let mut new = st.settings_for(Some(project));
        // Prompt additions are read at their next occasion. A notice would resolve idle waits.
        new.prompts.clone_from(&old.prompts);
        if old == &new {
            return Ok(());
        }
        st.cap_lock_ttls_inner(project, new.max_lock_ttl_secs)?;
        let text = format!(
            "The user changed the limits or rules. Now:\n{}",
            st.limits_text(Some(project))?
        );
        for r in rows(
            &st.db,
            "SELECT id FROM agents WHERE project=?1 AND state NOT IN ('closed','crashed','replaced')",
            [project],
        )? {
            st.notice(r["id"].as_i64().unwrap(), &text)?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn configs(&self) -> R<Vec<Value>> {
        let st = self.lock();
        let mut v = vec![json!({"id":1,"name":"Default","settings":Settings::default()})];
        v.extend(rows(
            &st.db,
            "SELECT id, name, settings FROM global.configs ORDER BY id",
            [],
        )?);
        for c in &mut v {
            if let Some(text) = c["settings"].as_str() {
                let settings: Settings = serde_json::from_str(text).unwrap_or_default();
                c["settings"] = serde_json::to_value(settings).unwrap();
            }
            let used = rows(
                &st.db,
                "SELECT id FROM projects WHERE config=?1 AND custom IS NULL ORDER BY id",
                [c["id"].as_i64()],
            )?;
            c["projects"] = json!(used.iter().map(|r| r["id"].clone()).collect::<Vec<_>>());
        }
        Ok(v)
    }

    /// Save settings as a new named config.
    pub fn add_config(&self, name: &str, settings: Settings, by: &str) -> R<i64> {
        settings.check()?;
        let mut st = self.lock();
        let name = name.trim();
        if name.is_empty() {
            return Err(bad("give the config a name"));
        }
        if name == "Default" {
            return Err(conflict("Default is reserved for the built-in config"));
        }
        st.atomic(|st| {
            let added = st.db.execute(
                "INSERT OR IGNORE INTO global.configs(name,settings) VALUES(?1,?2)",
                params![name, serde_json::to_string(&settings).unwrap()],
            )?;
            if added == 0 {
                return Err(conflict(format!("there's already a config called {name}")));
            }
            let id = st.db.last_insert_rowid();
            st.log(None, by, &format!("saved config {name}"))?;
            Ok(id)
        })
    }

    /// Change a saved config (and every project using it).
    #[cfg(test)]
    pub fn put_config(&self, id: i64, name: Option<&str>, settings: Settings, by: &str) -> R<()> {
        self.patch_config(id, name, Some(settings), by)
    }

    pub fn patch_config(
        &self,
        id: i64,
        name: Option<&str>,
        settings: Option<Settings>,
        by: &str,
    ) -> R<()> {
        if id == 1 {
            return Err(conflict(
                "Default is read-only; save a new config or use Custom",
            ));
        }
        if name.is_none() && settings.is_none() {
            return Err(bad("provide a name or settings to update"));
        }
        if let Some(settings) = &settings {
            settings.check()?;
        }
        let name = name.map(str::trim);
        if name == Some("") {
            return Err(bad("give the config a name"));
        }
        let mut st = self.lock();
        st.atomic(|st| {
            let old_name: String = st
                .db
                .query_row("SELECT name FROM global.configs WHERE id=?1", [id], |r| {
                    r.get(0)
                })
                .optional()?
                .ok_or_else(|| not_found(format!("no config {id}")))?;
            let previous: String = st.db.query_row(
                "SELECT settings FROM global.configs WHERE id=?1",
                [id],
                |r| r.get(0),
            )?;
            let name = name.unwrap_or(&old_name);
            if name == "Default" {
                return Err(conflict("Default is reserved for the built-in config"));
            }
            st.db
                .execute(
                    "UPDATE global.configs SET name=?2, settings=COALESCE(?3,settings) WHERE id=?1",
                    params![id, name, settings.as_ref().map(|s| serde_json::to_string(s).unwrap())],
                )
                .map_err(|error| match error {
                    rusqlite::Error::SqliteFailure(code, _)
                        if code.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
                    {
                        conflict(format!("there's already a config called {name}"))
                    }
                    error => error.into(),
                })?;
            st.log(None, by, &format!("changed config {name}"))?;
            accounts::record(st,"config.changed",json!({"config":id,"previous":serde_json::from_str::<Value>(&previous).map_err(|e|Fail(500,e.to_string()))?}))?;
            Ok(())
        })
    }

    /// Remove a saved config no project uses. Default always stays.
    pub fn remove_config(&self, id: i64, by: &str) -> R<()> {
        let mut st = self.lock();
        if id == 1 {
            return Err(conflict("the Default config can't be removed"));
        }
        let name: String = st
            .db
            .query_row("SELECT name FROM global.configs WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()?
            .ok_or_else(|| not_found(format!("no config {id}")))?;
        st.atomic(|st| {
            let used: i64 = st.db.query_row(
                "SELECT (SELECT count(*) FROM projects WHERE config=?1 AND custom IS NULL)
                   +(SELECT count(*) FROM global.config_uses WHERE config=?1)",
                [id],
                |r| r.get(0),
            )?;
            if used > 0 {
                return Err(conflict(format!(
                    "{name} is used by {used} project(s); switch them first"
                )));
            }
            st.db
                .execute("DELETE FROM global.configs WHERE id=?1", [id])?;
            st.log(None, by, &format!("removed config {name}"))?;
            Ok(())
        })
    }

    /// Make a project use Default, a saved config, or its own custom settings.
    pub fn set_project_config(
        &self,
        project: i64,
        config: Option<i64>,
        custom: Option<Settings>,
        by: &str,
    ) -> R<()> {
        let mut st = self.lock();
        st.project(project)?;
        let old = st.settings_for(Some(project));
        st.atomic(|st| {
            match (config, custom) {
                (Some(id), None) => {
                    let name: String = if id == 1 {
                        "Default".into()
                    } else {
                        st.db
                            .query_row("SELECT name FROM global.configs WHERE id=?1", [id], |r| {
                                r.get(0)
                            })
                            .optional()?
                            .ok_or_else(|| not_found(format!("no config {id}")))?
                    };
                    st.db.execute(
                        "UPDATE projects SET config=?2, custom=NULL WHERE id=?1",
                        params![project, id],
                    )?;
                    st.log(
                        Some(project),
                        by,
                        &format!("project now uses config {name}"),
                    )?;
                }
                (None, Some(settings)) => {
                    settings.check()?;
                    st.db.execute(
                        "UPDATE projects SET config=NULL, custom=?2 WHERE id=?1",
                        params![project, serde_json::to_string(&settings).unwrap()],
                    )?;
                    st.log(Some(project), by, "changed the project's own settings")?;
                }
                _ => {
                    return Err(bad(
                        "give either config (Default or a saved config's id) or custom (settings)",
                    ));
                }
            }
            if let Some(key) = self.project_key() {
                st.db
                    .execute("DELETE FROM global.config_uses WHERE project=?1", [key])?;
                if let Some(config) = config {
                    st.db.execute(
                        "INSERT INTO global.config_uses(project,config) VALUES(?1,?2)",
                        params![key, config],
                    )?;
                }
            }
            Self::rules_changed(st, project, &old)
        })
    }

    // ---------- projects ----------

    /// Add a folder as a project, or return it if it already is one.
    pub fn add_project(&self, path: &str, by: &str) -> R<Value> {
        let st = self.lock();
        let p = std::fs::canonicalize(path).map_err(|e| bad(format!("{path}: {e}")))?;
        if !p.is_dir() {
            return Err(bad(format!("{} isn't a folder", p.display())));
        }
        let path = p.to_string_lossy().to_string();
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.clone());
        let added = st.db.execute(
            "INSERT OR IGNORE INTO projects(path,name,created_at) VALUES(?1,?2,?3)",
            params![path, name, now()],
        )? > 0;
        let id: i64 = st
            .db
            .query_row("SELECT id FROM projects WHERE path=?1", [&path], |r| {
                r.get(0)
            })?;
        if added {
            st.log(Some(id), by, &format!("added project {path}"))?;
        }
        let (name, path) = st.project(id)?;
        Ok(json!({ "id": id, "name": name, "path": path, "added": added }))
    }

    /// The project a folder is in: the closest project folder at or above it.
    pub fn project_at(&self, path: &str) -> R<Value> {
        let st = self.lock();
        let p = std::fs::canonicalize(path).map_err(|e| bad(format!("{path}: {e}")))?;
        let mut dir = Some(p.as_path());
        while let Some(d) = dir {
            let found = rows(
                &st.db,
                "SELECT id, name, path FROM projects WHERE path=?1",
                [d.to_string_lossy()],
            )?;
            if let Some(v) = found.into_iter().next() {
                return Ok(v);
            }
            dir = d.parent();
        }
        Err(not_found(format!(
            "{} isn't in an acom project; add it with `acom project add`",
            p.display()
        )))
    }

    #[cfg(test)]
    pub fn projects(&self) -> R<Vec<Value>> {
        let st = self.lock();
        rows(
            &st.db,
            &format!("{} ORDER BY p.name, p.id", Self::project_sql()),
            [],
        )
    }

    /// Remove a project that never had agents (e.g. one added by mistake).
    pub fn remove_project(&self, id: i64, by: &str) -> R<()> {
        let mut st = self.lock();
        let (_, path) = st.project(id)?;
        let n: i64 =
            st.db
                .query_row("SELECT count(*) FROM agents WHERE project=?1", [id], |r| {
                    r.get(0)
                })?;
        if n > 0 {
            return Err(conflict(format!(
                "{path} has agents, so it stays; only a project without agents can be removed"
            )));
        }
        st.atomic(|st| {
            for sql in [
                "DELETE FROM marks WHERE message_id IN (SELECT m.id FROM messages m JOIN threads t ON t.id=m.thread_id WHERE t.project=?1)",
                "DELETE FROM members WHERE thread_id IN (SELECT id FROM threads WHERE project=?1)",
                "DELETE FROM member_intervals WHERE thread_id IN (SELECT id FROM threads WHERE project=?1)",
                "DELETE FROM user_reads WHERE thread_id IN (SELECT id FROM threads WHERE project=?1)",
                "DELETE FROM thread_filters WHERE thread_id IN (SELECT id FROM threads WHERE project=?1)",
                "DELETE FROM thread_access WHERE thread_id IN (SELECT id FROM threads WHERE project=?1)",
                "DELETE FROM closed_threads WHERE thread_id IN (SELECT id FROM threads WHERE project=?1)",
                "DELETE FROM thread_owners WHERE thread_id IN (SELECT id FROM threads WHERE project=?1)",
                "DELETE FROM thread_exclusions WHERE thread_id IN (SELECT id FROM threads WHERE project=?1)",
                "DELETE FROM messages WHERE thread_id IN (SELECT id FROM threads WHERE project=?1)",
                "DELETE FROM threads WHERE project=?1",
                "DELETE FROM lock_controls WHERE project=?1",
                "DELETE FROM locks WHERE project=?1",
                "DELETE FROM events WHERE project=?1",
                "DELETE FROM activity WHERE project=?1",
                "DELETE FROM projects WHERE id=?1",
            ] { st.db.execute(sql,[id])?; }
            st.log(None,by,&format!("removed project {path}"))?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
