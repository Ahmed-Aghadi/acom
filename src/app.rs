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
mod agent_query;
mod controls;
pub(crate) mod cost;
mod scheduled;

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
        if let Some(grants) = grants {
            if by == 0 {
                controls::initial_grants(st, id, grants)?;
            } else {
                controls::delegation::issue(st, by, id, grants, true, &who(by))?;
            }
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
}

pub struct App {
    pub(crate) issues: Arc<crate::issues::Store>,
    dashboard_cache: Mutex<DashboardCache>,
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

const SCHEMA: &str = "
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
fn check_stored_schema(db: &Connection) -> R<()> {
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

    // ---------- locks ----------

    fn set_local_lock_enabled(
        &mut self,
        project: i64,
        name: &str,
        enabled: bool,
        caller: Option<i64>,
    ) -> R<bool> {
        let changed = self.atomic(|st| {
            if let Some(id) = caller {
                controls::check_lock(st, id, project, name, enabled)?;
            }
            let by = who(caller.unwrap_or(0));
            let lease = App::lock_row(st, project, name)?;
            let disabled = !enabled;
            if lease.disabled == disabled {
                return Ok(false);
            }
            let action = if enabled { "enabled" } else { "disabled" };
            st.db.execute(
                "INSERT INTO events(project,at,kind,actor,agent,lock,details) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![project,now(),format!("lock.{action}"),by,lease.holder,name,json!({"global":false,"available":enabled && lease.holder.is_none()}).to_string()],
            )?;
            // The toggle event ID both invalidates older queue tickets and identifies the actor.
            st.db.execute(
                "INSERT INTO lock_controls(project,name,disabled,generation) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(project,name) DO UPDATE SET disabled=excluded.disabled,generation=excluded.generation",
                params![project,name,disabled,st.db.last_insert_rowid()],
            )?;
            if !enabled && let Some(holder) = lease.holder {
                st.notice(holder, &format!("Lock `{name}` was disabled. Finish using it and release it. Your current lease still expires and cannot be renewed while disabled."))?;
            }
            st.log(Some(project), &by, &format!("{action} lock {name}"))?;
            Ok(true)
        })?;
        if changed && !enabled {
            self.queues.remove(&(project, name.to_owned()));
        }
        Ok(changed)
    }

    fn release_lock(&mut self, project: i64, name: &str, why: Option<&str>) -> R<()> {
        self.atomic(|st| {
            let lease = App::lock_row(st, project, name)?;
            st.db.execute(
                "UPDATE locks SET run_id=NULL,holder=NULL, acquired_at=NULL, expires_at=NULL
                 WHERE project=?1 AND name=?2",
                params![project, name],
            )?;
            if let (Some(h), Some(why)) = (lease.holder, why) {
                let next = if lease.disabled {
                    "It remains disabled."
                } else {
                    "Acquire it again if you still need it."
                };
                st.notice(
                    h,
                    &format!("You no longer hold lock `{name}`: {why}. {next}"),
                )?;
            }
            Ok(())
        })
    }

    fn local_held_by(&self, agent: i64) -> R<Vec<String>> {
        let mut s = self
            .db
            .prepare("SELECT name FROM locks WHERE holder=?1 ORDER BY name")?;
        let v = s
            .query_map([agent], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    pub fn release_all(&mut self, agent: i64, why: &str) -> R<()> {
        let project = self.agent(agent)?.project;
        self.release_shared_by(agent, why)?;
        for name in self.local_held_by(agent)? {
            self.release_lock(project, &name, Some(why))?;
        }
        Ok(())
    }

    /// A stopping paused worker must not overlap the next holder, even if its
    /// lease expires during cleanup. Completed pauses release all their locks.
    pub fn expire_locks(&mut self) -> R<bool> {
        let mut s = self.db.prepare(
            "SELECT project, name, holder FROM locks WHERE holder IS NOT NULL AND expires_at <= ?1
             AND NOT EXISTS(SELECT 1 FROM agents a WHERE a.id=locks.holder AND a.state='paused')",
        )?;
        let expired: Vec<(i64, String, i64)> = s
            .query_map([now()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        drop(s);
        let expired: Vec<_> = expired
            .into_iter()
            .filter(|(_, _, holder)| !self.stopping_agents.contains(holder))
            .collect();
        for (project, name, _) in &expired {
            self.release_lock(*project, name, Some("its TTL ran out"))?;
        }
        Ok(self.expire_shared()? || !expired.is_empty())
    }

    /// Shorten oversized or untimed leases without extending valid leases.
    fn cap_lock_ttls(&mut self, project: i64, max: u32) -> R<bool> {
        self.atomic(|st| st.cap_lock_ttls_inner(project, max))
    }

    fn cap_lock_ttls_inner(&self, project: i64, max: u32) -> R<bool> {
        let st = self;
        let deadline = now() + i64::from(max);
        let affected = rows(
            &st.db,
            "SELECT name,holder FROM locks WHERE project=?1 AND holder IS NOT NULL AND run_id IS NULL AND
                 (expires_at IS NULL OR expires_at>?2)",
            params![project, deadline],
        )?;
        for l in &affected {
            let name = l["name"].as_str().unwrap();
            st.db.execute(
                "UPDATE locks SET expires_at=?3 WHERE project=?1 AND name=?2",
                params![project, name, deadline],
            )?;
            st.notice(
                l["holder"].as_i64().unwrap(),
                &format!(
                    "Lock `{name}` was shortened to the project's maximum TTL: {max}s remaining."
                ),
            )?;
        }
        Ok(st.cap_shared(max)? || !affected.is_empty())
    }

    // ---------- messages ----------

    fn next_message(
        &self,
        agent: i64,
        deadline: Option<i64>,
        tag: Option<&str>,
    ) -> R<Option<Value>> {
        let sql=format!("SELECT m.id,m.thread_id,m.sender {PENDING_MESSAGES}
            AND NOT EXISTS(SELECT 1 FROM quiet_messages q WHERE q.agent=?1 AND q.message=m.id)
            AND (?2 IS NULL OR m.at<?2)
            AND (m.sender=0 OR ?3 IS NULL OR EXISTS(SELECT 1 FROM message_tags g WHERE g.message_id=m.id AND g.tag=?3))
            ORDER BY m.id LIMIT 1");
        Ok(self.db.prepare_cached(&sql)?.query_row(params![agent,deadline,tag],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"thread_id":r.get::<_,i64>(1)?,"sender":r.get::<_,i64>(2)?}))).optional()?)
    }

    fn has_pending_messages(&self, agent: i64) -> R<bool> {
        if self.db.query_row("SELECT EXISTS(SELECT 1 FROM notices n JOIN agents a ON a.id=n.agent_id WHERE n.agent_id=?1 AND n.shown=0 AND (n.delivery='followup' OR (n.delivery='wake' AND a.state='idle')))",[agent],|r|r.get::<_,bool>(0))?{return Ok(true)}
        if let Some(waiting) = self.waiting_updates.get(&agent) {
            return Ok(self
                .next_message(
                    agent,
                    None,
                    waiting
                        .watch
                        .as_ref()
                        .and_then(|w| w.message_tag.as_deref()),
                )?
                .is_some());
        }
        let mut waits=self.db.prepare_cached("SELECT DISTINCT json_extract(watch,'$.message_tag') FROM subscriptions WHERE agent=?1 AND mode='once' AND state='active'")?;
        let mut filtered = false;
        for tag in waits.query_map([agent], |r| r.get::<_, Option<String>>(0))? {
            filtered = true;
            if self.next_message(agent, None, tag?.as_deref())?.is_some() {
                return Ok(true);
            }
        }
        Ok(!filtered && self.next_message(agent, None, None)?.is_some())
    }

    #[cfg(test)]
    fn pending(&self, agent: i64) -> R<Vec<(i64, i64)>> {
        let mut s = self.db.prepare(&format!(
            "SELECT m.id, m.sender {PENDING_MESSAGES} ORDER BY m.id"
        ))?;
        let v = s
            .query_map([agent], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    fn mark_notified(&self, agent: i64) -> R<()> {
        self.db.execute(
            "UPDATE members SET last_notified=(SELECT coalesce(max(id),0) FROM messages WHERE thread_id=members.thread_id)
             WHERE agent_id=?1",
            [agent],
        )?;
        Ok(())
    }

    fn pending_delivery(&self, agent: i64) -> R<Option<(i64, String)>> {
        Ok(self
            .db
            .query_row(
                "SELECT id,text FROM update_deliveries WHERE agent_id=?1 AND text IS NOT NULL",
                [agent],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// Recover an unacknowledged wait receipt at startup, then drain fresh updates.
    /// Startup's surrounding transaction restores the receipt if spawning fails.
    #[cfg(test)]
    pub fn take_updates(&mut self, agent: i64) -> R<String> {
        let (text, ranges, delivery) = self.take_updates_inner(agent, false)?;
        self.finish_delivery_inner(agent, &ranges, &delivery, true)?;
        Ok(text)
    }

    pub fn take_turn_updates(
        &mut self,
        agent: i64,
    ) -> R<(String, Vec<NotificationRange>, UpdateDelivery)> {
        self.take_updates_inner(agent, true)
    }

    fn take_updates_inner(
        &mut self,
        agent: i64,
        starting: bool,
    ) -> R<(String, Vec<NotificationRange>, UpdateDelivery)> {
        subscriptions::process(self)?;
        let Some((id, previous)) = self.pending_delivery(agent)? else {
            let UpdateBatch {
                text,
                subscriptions: updates,
                ranges,
                token,
            } = self.take_updates_batch(agent, 11000, starting)?;
            if starting {
                subscriptions::record_wake(self, agent, &updates)?;
            }
            return Ok((
                text,
                ranges,
                UpdateDelivery {
                    token,
                    receipt: None,
                },
            ));
        };
        let mut delivered: Vec<i64> = rows(
            &self.db,
            "SELECT id FROM subscription_updates WHERE agent=?1 AND delivery_id=?2",
            params![agent, id],
        )?
        .iter()
        .filter_map(|v| v["id"].as_i64())
        .collect();
        let previous = format!(
            "[acom] Recovered delivery #{id} (same batch; ignore if already received).\n{previous}"
        );
        let remaining = 14900usize.saturating_sub(json!({"text":previous}).to_string().len());
        let UpdateBatch {
            text: fresh,
            subscriptions: updates,
            mut ranges,
            token,
        } = self.take_updates_batch(agent, remaining, true)?;
        ranges.extend(self.wait_notification_ranges(id, agent)?);
        delivered.extend(updates);
        if starting {
            subscriptions::record_wake(self, agent, &delivered)?;
        }
        Ok((
            [previous, fresh]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
            ranges,
            UpdateDelivery {
                token,
                receipt: Some(id),
            },
        ))
    }

    fn coordination_updates(
        &mut self,
        agent: i64,
    ) -> R<(String, Vec<NotificationRange>, UpdateDelivery)> {
        let (updates, ranges, delivery) = self.take_updates_inner(agent, false)?;
        let summary = self.coordination_summary(agent, false)?;
        Ok((
            [updates, summary]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
            ranges,
            delivery,
        ))
    }

    /// Never includes message content: only bounded notices, counts and senders.
    fn take_updates_batch(
        &mut self,
        agent: i64,
        max_bytes: usize,
        starting: bool,
    ) -> R<UpdateBatch> {
        let mut ranges = Vec::new();
        if max_bytes < 512 {
            return Ok(UpdateBatch::default());
        }
        // Reserve room for the remaining-notice and message-count lines below.
        let has_subscription_updates: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM subscription_updates WHERE agent=?1 AND delivered=0)",
            [agent],
            |r| r.get(0),
        )?;
        if !starting && !has_subscription_updates && !self.has_pending_messages(agent)? && !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM notices WHERE agent_id=?1 AND shown=0 AND delivery<>'next')",[agent],|r|r.get::<_,bool>(0))? {
            return Ok(UpdateBatch::default());
        }
        let reserve = if has_subscription_updates {
            (max_bytes / 2).min(4500)
        } else {
            0
        };
        let notice_budget = max_bytes.saturating_sub(512 + reserve).min(10000);
        let mut lines = Vec::new();
        let mut s = self
            .db
            .prepare("SELECT id,substr(text,1,600),length(text)>600 FROM notices WHERE agent_id=?1 AND shown=0 ORDER BY id LIMIT 25")?;
        let notes: Vec<(i64, String, bool)> = s
            .query_map([agent], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        drop(s);
        for (id, text, truncated) in notes {
            lines.push(if truncated {format!("[acom] {text}… [Notice #{id} shortened; read `acom notices {id}` for the full notice.]")}else{format!("[acom] {text}")});
            if json!({"text":lines.join("\n")}).to_string().len() > notice_budget {
                lines.pop();
                break;
            }
            self.db
                .execute("UPDATE notices SET shown=1 WHERE id=?1", [id])?;
        }
        let left: i64 = self.db.query_row(
            "SELECT count(*) FROM notices WHERE agent_id=?1 AND shown=0",
            [agent],
            |r| r.get(0),
        )?;
        if left > 0 {
            lines.push(format!("[acom] {left} more notices waiting. Read `acom notices`; further hooks also deliver them."));
        }
        let eligible = PENDING_MESSAGES;
        let count: i64 =
            self.db
                .query_row(&format!("SELECT count(*) {eligible}"), [agent], |r| {
                    r.get(0)
                })?;
        if count > 0 {
            let first = rows(
                &self.db,
                &format!(
                    "SELECT m.sender id,min(m.id) first_seen {eligible} GROUP BY m.sender ORDER BY first_seen LIMIT 7"
                ),
                [agent],
            )?;
            let mut senders: Vec<i64> = first.iter().map(|v| v["id"].as_i64().unwrap()).collect();
            if senders.len() > 6 {
                senders.truncate(5);
                let mut last = rows(
                    &self.db,
                    &format!(
                        "SELECT m.sender id,min(m.id) first_seen {eligible} GROUP BY m.sender ORDER BY first_seen DESC LIMIT 2"
                    ),
                    [agent],
                )?;
                last.reverse();
                senders.extend(last.iter().map(|v| v["id"].as_i64().unwrap()));
            }
            lines.push(format!(
                "[acom] {} new message{} from {}. Read them with `acom inbox` when you're ready.",
                count,
                if count == 1 { "" } else { "s" },
                sender_list(&senders)
            ));
            let mut groups=self.db.prepare(&format!("SELECT m.thread_id,b.last_notified,max(m.id) {eligible} GROUP BY m.thread_id,b.last_notified"))?;
            ranges = groups
                .query_map([agent], |r| {
                    Ok(NotificationRange {
                        thread: r.get(0)?,
                        after: r.get(1)?,
                        through: r.get(2)?,
                    })
                })?
                .collect::<Result<_, _>>()?;
            self.mark_notified(agent)?;
        }
        let remaining =
            max_bytes.saturating_sub(json!({"text":lines.join("\n")}).to_string().len() + 128);
        let (updates, ids, token) = subscriptions::take(self, agent, remaining.min(4500))?;
        if !updates.is_empty() {
            lines.push(updates);
        }
        Ok(UpdateBatch {
            text: lines.join("\n"),
            subscriptions: ids,
            ranges,
            token,
        })
    }

    /// Nonzero coordination counts only. Consumed with the turn-start transaction,
    /// so a failed spawn does not acknowledge changes that no agent received.
    pub fn coordination_summary(&self, agent: i64, full: bool) -> R<String> {
        let cursor: i64 = self.db.query_row(
            "SELECT coalesce((SELECT event_id FROM summary_cursors WHERE agent_id=?1),0)",
            [agent],
            |r| r.get(0),
        )?;
        let latest: i64 = self
            .db
            .query_row("SELECT coalesce(max(id),0) FROM events", [], |r| r.get(0))?;
        let changed: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE agent=?1 AND id>?2
            AND (kind IN ('thread.joined','thread.left') OR kind LIKE 'lock.%'))",
            params![agent, cursor],
            |r| r.get(0),
        )?;
        if !full && !changed {
            return Ok(String::new());
        }
        let count = |sql: &str| -> R<i64> {
            Ok(self
                .db
                .query_row(sql, params![agent, cursor], |r| r.get(0))?)
        };
        let mut parts = Vec::new();
        for (label, n) in [
            ("threads", count("SELECT count(*) FROM members WHERE agent_id=?1 AND ?2>=0")?),
            ("joined", count("SELECT count(*) FROM events WHERE agent=?1 AND id>?2 AND kind='thread.joined'")?),
            ("left", count("SELECT count(*) FROM events WHERE agent=?1 AND id>?2 AND kind='thread.left'")?),
            ("pending", count("SELECT count(*) FROM messages m
                LEFT JOIN marks k ON k.agent_id=?1 AND k.message_id=m.id WHERE m.sender<>?1 AND coalesce(k.mark,'new')='new'
                AND (NOT EXISTS(SELECT 1 FROM thread_access p WHERE p.thread_id=m.thread_id AND p.private=1) OR EXISTS(SELECT 1 FROM members b WHERE b.thread_id=m.thread_id AND b.agent_id=?1))
                AND ?2>=0 AND EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=m.thread_id AND i.agent_id=?1
                  AND m.id>i.start_after AND (i.end_after IS NULL OR m.id<=i.end_after))")?),
            ("locks", self.db.query_row(
                "SELECT (SELECT count(*) FROM locks WHERE holder=?1) +
                        (SELECT count(*) FROM global.shared_locks WHERE holder_project=?2 AND holder=?1)",
                params![agent,self.project_key], |r|r.get(0))?),
        ] {
            if n>0 { parts.push(format!("{label} {n}")); }
        }
        self.db.execute(
            "INSERT INTO summary_cursors(agent_id,event_id) VALUES(?1,?2)
            ON CONFLICT(agent_id) DO UPDATE SET event_id=excluded.event_id",
            params![agent, latest],
        )?;
        Ok(if parts.is_empty() {
            String::new()
        } else {
            format!(
                "[acom] Coordination: {}. Details: `acom history` / `acom inbox`.",
                parts.join("; ")
            )
        })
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

    // ---------- launching and turns ----------

    /// Validate and commit identity before spawning. A refused launch records
    /// nothing; a failed spawn leaves a visible crashed row and restores handoff state.
    #[cfg(test)]
    pub fn launch(
        self: &Arc<Self>,
        by: i64,
        via: Option<i64>,
        project: Option<i64>,
        req: LaunchReq,
    ) -> R<(i64, Vec<String>)> {
        self.launch_with_grants(by, via, project, req, None)
    }

    #[cfg(test)]
    pub fn launch_with_grants(
        self: &Arc<Self>,
        by: i64,
        via: Option<i64>,
        project: Option<i64>,
        req: LaunchReq,
        grants: Option<Vec<PermissionGrant>>,
    ) -> R<(i64, Vec<String>)> {
        self.launch_with_guidance(
            by,
            via,
            project,
            req,
            LaunchOptions {
                grants,
                ..Default::default()
            },
        )
    }
    pub fn launch_with_guidance(
        self: &Arc<Self>,
        by: i64,
        via: Option<i64>,
        project: Option<i64>,
        req: LaunchReq,
        options: LaunchOptions,
    ) -> R<(i64, Vec<String>)> {
        let mut st = self.lock();
        options.authorize(by, via)?;
        let handoff = req.done;
        let was_done = if by > 0 {
            st.agent(by)?.done_req
        } else {
            false
        };
        let (id, warnings) = st.atomic(|st| {
            let result = self.prepare_launch(st, by, via, project, req, LaunchMode::Now)?;
            options.install(st, result.0, by, via)?;
            if handoff {
                // The launch preview excluded this caller from the active count.
                // Save its finishing request only with a committed child start.
                st.db.execute(
                    "UPDATE agents SET done_req=?2 WHERE id=?1",
                    params![by, was_done],
                )?;
            }
            Ok(result)
        })?;
        self.start_launch(&mut st, id, handoff.then_some(by))?;
        Ok((id, warnings))
    }

    fn start_launch(self: &Arc<Self>, st: &mut St, id: i64, handoff: Option<i64>) -> R<()> {
        let started = self.briefing(st, id).and_then(|prompt| {
            st.atomic(|st| {
                let turn = run::prepare_turn(self, st, id, &prompt, None)?;
                if let Some(by) = handoff {
                    Self::cancel_followups(st, by, "work was handed off with done")?;
                    st.db
                        .execute("UPDATE agents SET done_req=1 WHERE id=?1", [by])?;
                }
                Ok(turn)
            })
        });
        let turn = match started {
            Ok(turn) => turn,
            Err(e) => {
                st.atomic(|st| {
                let a=st.agent(id)?;
                st.save_failure(id, &crate::harness::Failure {
                    message: e.1.clone(), kind: crate::harness::FailureKind::Startup,
                    code: None, source: Some("launch".into()),
                })?;
                st.remember_crash(id,&a)?;
                st.set_state(id, "crashed")?;
                st.db.execute("DELETE FROM agent_starts WHERE agent_id=?1 AND predecessor<=0",[id])?;
                st.db.execute("UPDATE agents SET problem=?2 WHERE id=?1",params![id,e.1])?;
                st.event(a.project,Some(id),None,"agent.failed","acom",json!({"reason":e.1,"harness":a.harness,"model":a.model,"effort":a.effort,"phase":"launch"}))?;
                Ok(())
            })?;
                self.issue(crate::issues::START, Some(id))
                    .record(json!({"phase":"launch","status":e.0}));
                return Err(e);
            }
        };
        run::activate_turn(self, st, id, turn);
        Ok(())
    }

    fn prepare_launch(
        self: &Arc<Self>,
        st: &mut St,
        by: i64,
        via: Option<i64>,
        project: Option<i64>,
        req: LaunchReq,
        mode: LaunchMode,
    ) -> R<(i64, Vec<String>)> {
        st.require_starts_allowed()?;
        // An agent's helpers join its project; the user picks one.
        let project = if by > 0 {
            let a = st.agent(by)?;
            if a.state != "working" && !(mode == LaunchMode::Scheduled && a.state == "idle") {
                return Err(conflict("only a working agent can launch others"));
            }
            a.project
        } else {
            if req.done {
                return Err(bad("only an agent can mark itself done"));
            }
            let p = project.ok_or_else(|| bad("choose a project to launch the agent in"))?;
            st.project(p)?;
            p
        };
        let s = st.settings_for(Some(project));
        let harness = req.harness.unwrap_or_else(|| {
            s.harnesses
                .iter()
                .find(|(_, h)| h.enabled)
                .map(|(k, _)| k.clone())
                .unwrap_or_default()
        });
        let h = s
            .harnesses
            .get(&harness)
            .filter(|h| h.enabled)
            .ok_or_else(|| {
                let ok: Vec<&String> = s
                    .harnesses
                    .iter()
                    .filter(|(_, h)| h.enabled)
                    .map(|(k, _)| k)
                    .collect();
                bad(format!(
                    "harness {harness:?} isn't enabled (enabled: {ok:?})"
                ))
            })?;
        // The allowed lists restrict agents; the user can launch any model.
        let model = req.model.unwrap_or_else(|| h.model.clone());
        if model.trim().is_empty() || model.contains(char::is_whitespace) {
            return Err(bad(format!("{model:?} isn't a model ID")));
        }
        if by > 0 && !h.models.contains(&model) {
            return Err(bad(format!(
                "model {model} isn't allowed for {harness} (allowed: {})",
                h.models.join(", ")
            )));
        }
        let effort = req.effort.unwrap_or_else(|| h.effort.clone());
        check_choice(&harness, &model, &effort)?;
        if by > 0 && !h.efforts.contains(&effort) {
            return Err(bad(format!(
                "effort {effort} isn't allowed for {harness} (allowed: {})",
                h.efforts.join(", ")
            )));
        }
        if req.task.trim().is_empty() {
            return Err(bad("the task is empty"));
        }
        // Limits: soft warns, hard refuses agents and needs confirming for the user.
        // An agent handing over with `done` no longer counts.
        if req.done {
            st.db
                .execute("UPDATE agents SET done_req=1 WHERE id=?1", [by])?;
        }
        let mut warnings = Vec::new();
        let mut checks = st.limit_checks(project, &harness)?;
        if is_fable(&model) {
            checks.extend(
                st.usage_checks(&s.limits, &harness, Some(&model))?
                    .into_iter()
                    .filter(|c| c.what.contains("weekly Fable")),
            );
        }
        for c in checks {
            if c.over(c.lim.hard) {
                if mode == LaunchMode::Preview {
                    continue;
                }
                let msg = c.line("Hard");
                if by > 0 {
                    return Err(conflict(format!("{msg}. Launch refused.")));
                }
                if !req.force {
                    return Err(conflict(format!(
                        "{msg}. Confirm to launch anyway (--force)."
                    )));
                }
                warnings.push(format!("{msg}; launched anyway."));
            } else if c.over(c.lim.soft) {
                warnings.push(c.line("Soft"));
            }
        }

        let id = Self::create_agent(
            st,
            by,
            via,
            project,
            LaunchReq {
                task: req.task,
                harness: Some(harness),
                model: Some(model),
                effort: Some(effort),
                name: req.name,
                group: req.group,
                force: req.force && by == 0 && via.is_none_or(|id| id <= 0),
                done: false,
                ack_crashes: true,
            },
            "idle",
        )?;
        if mode != LaunchMode::Preview {
            // Commit the attempt with the identity, including for scheduled starts.
            // A restart can then report interruption without replaying a launch
            // or applying a --done request to a later turn of the same caller.
            st.db.execute(
                "INSERT INTO agent_starts(agent_id,predecessor,attempted) VALUES(?1,0,1)",
                [id],
            )?;
        }
        Ok((id, warnings))
    }

    /// Persist a resolved choice. Waiting successors are created as done, never
    /// briefly active or members of active-only threads.
    fn create_agent(
        st: &St,
        by: i64,
        via: Option<i64>,
        project: i64,
        req: LaunchReq,
        state: &str,
    ) -> R<i64> {
        let harness = req
            .harness
            .as_deref()
            .ok_or_else(|| bad("missing resolved harness"))?;
        let model = req
            .model
            .as_deref()
            .ok_or_else(|| bad("missing resolved model"))?;
        let effort = req
            .effort
            .as_deref()
            .ok_or_else(|| bad("missing resolved effort"))?;
        let limits = st.settings_for(Some(project)).limits;
        if let Some(reason) = safeguards::creation_hold(st, project, &limits)? {
            return Err(conflict(reason));
        }
        let provider_hold = safeguards::provider_hold(st, project, harness, &limits)?;
        if let Some(reason) = &provider_hold {
            if by != 0 || via.is_some_and(|id| id > 0) {
                return Err(conflict(reason.clone()));
            }
            if !req.force {
                return Err(conflict(format!(
                    "{reason} Confirm once to launch anyway (--force)."
                )));
            }
        }
        accounts::catch_up(st)?;
        let session = if harness == "claude" {
            Some(crate::harness::new_uuid())
        } else {
            None
        };
        st.db.execute(
            "INSERT INTO agents(project,name,grp,task,harness,model,effort,state,session_id,launched_by,launched_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![project, req.name.clone().unwrap_or_default(), req.group, req.task, harness, model, effort, state, session, by, now()],
        )?;
        let id = st.db.last_insert_rowid();
        if let Some(reason) = provider_hold {
            st.event(
                project,
                Some(id),
                None,
                "agent.launch-confirmed",
                "user",
                json!({"reason":reason}),
            )?;
        }
        if req.name.as_deref().unwrap_or("").is_empty() {
            st.db.execute(
                "UPDATE agents SET name=?2 WHERE id=?1",
                params![id, format!("agent {id}")],
            )?;
        }
        st.log(
            Some(project),
            &actor(by, via),
            &format!(
                "{} agent {id} ({harness} / {model} / {effort})",
                if state == "done" {
                    "created waiting replacement"
                } else {
                    "launched"
                }
            ),
        )?;
        Ok(id)
    }

    /// Something arrived for an agent. An idle agent is woken at once. A done agent
    /// isn't counted as active, so it joins the wake line instead, which `drain_wakes` serves
    /// oldest first whenever there's room under the hard limits.
    pub fn maybe_wake(self: &Arc<Self>, st: &mut St, id: i64) -> R<()> {
        if st.shutting_down || st.starts_held {
            return Ok(());
        }
        st.atomic(|st| {
            accounts::sync(st)?;
            subscriptions::process(st)
        })?;
        if st.procs.contains_key(&id) || st.stopping_agents.contains(&id) {
            return Ok(()); // still stopping; turn_ended wakes it if needed
        }
        let a = st.agent(id)?;
        if !matches!(a.state.as_str(), "idle" | "done") {
            return Ok(());
        }
        if Self::has_start(st, id)? {
            return self.start_pending(st, id);
        }
        let attempted: bool = st.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_continuations WHERE agent_id=?1 AND attempted=1)",
            [id],
            |r| r.get(0),
        )?;
        if attempted {
            Self::failed_followup(
                st,
                id,
                "Continuation",
                "a previous start attempt did not commit; it will not be relaunched automatically",
            )?;
            return Ok(());
        }
        if Self::has_handoff(st, id)? {
            return self.commit_handoff(st, id);
        }
        if a.state == "idle" && self.continue_queued(st, id)? {
            return Ok(());
        }
        if !st.has_pending_messages(id)? && (a.state != "idle" || !subscriptions::pending(st, id)?)
        {
            return Ok(());
        }
        if a.state == "idle" {
            if st
                .usage_checks(
                    &st.settings_for(Some(a.project)).limits,
                    &a.harness,
                    Some(&a.model),
                )?
                .iter()
                .any(|c| c.over(c.lim.hard))
            {
                return self.pause_locked(st, id, "limit", "acom");
            }
            if subscriptions::pending(st, id)? {
                let previous:Option<String>=st.db.query_row("SELECT coalesce(error,'Subscription wake startup was interrupted before it committed') FROM subscription_starts WHERE agent=?1",[id],|r|r.get(0)).optional()?;
                let result = if let Some(error) = previous {
                    Err(conflict(error))
                } else {
                    st.db.execute(
                        "INSERT INTO subscription_starts(agent,at) VALUES(?1,?2)",
                        params![id, now()],
                    )?;
                    self.wake(st, id, "idle")
                };
                if let Err(error) = result {
                    st.atomic(|st| {
                        st.db.execute("UPDATE subscription_starts SET error=?2 WHERE agent=?1",params![id,error.1])?;
                        st.save_failure(id, &crate::harness::Failure {
                            message: error.1.clone(), kind: crate::harness::FailureKind::Startup,
                            code: None, source: Some("subscription_wake".into()),
                        })?;
                        st.remember_crash(id,&a)?;
                        st.set_state(id,"crashed")?;
                        st.db.execute("UPDATE agents SET problem=?2 WHERE id=?1",params![id,error.1])?;
                        st.release_all(id,"subscription wake startup failed")?;
                        st.event(a.project,Some(id),None,"agent.failed","acom",json!({"reason":error.1,"phase":"subscription-wake","harness":a.harness,"model":a.model,"effort":a.effort}))?;
                        st.log_for(id,"acom",&format!("subscription wake for agent {id} failed: {}",error.1))
                    })?;
                    return Err(error);
                }
                return Ok(());
            }
            return self.message_wake(st, id, "idle");
        }
        st.db.execute(
            "UPDATE agents SET wake_queued_at=?2 WHERE id=?1 AND wake_queued_at IS NULL",
            params![id, now()],
        )?;
        self.drain_wakes(st)?;
        Ok(())
    }

    fn wake(self: &Arc<Self>, st: &mut St, id: i64, rest: &str) -> R<()> {
        let mut prompt = guidance::compose(st, id, Occasion::Wake, String::new())?;
        let never_started: bool = st.db.query_row(
            "SELECT turns=0 AND session_started=0 FROM agents WHERE id=?1",
            [id],
            |r| r.get(0),
        )?;
        if never_started {
            prompt = format!("{}\n{prompt}", self.briefing(st, id)?);
        }
        let turn = st.atomic(|st| {
            st.db.execute(
                "UPDATE agents SET rest=?2,wake_queued_at=NULL,wake_why=NULL WHERE id=?1",
                params![id, rest],
            )?;
            run::prepare_turn(self, st, id, &prompt, None)
        })?;
        run::activate_turn(self, st, id, turn);
        Ok(())
    }

    fn message_wake(self: &Arc<Self>, st: &mut St, id: i64, rest: &str) -> R<()> {
        let Err(error) = self.wake(st, id, rest) else {
            return Ok(());
        };
        // The sender keeps its saved message and receives a truthful wake error.
        // Record the failed start for both direct and queued wakes; otherwise a
        // direct idle wake has no later executor after its sender returns.
        st.atomic(|st| {
            Self::failed_start(st, id, &error.1)?;
            st.db.execute(
                "UPDATE agents SET wake_queued_at=NULL,wake_why=NULL WHERE id=?1",
                [id],
            )?;
            Ok(())
        })?;
        self.issue(crate::issues::START, Some(id))
            .record(json!({"phase":"message","status":error.0}));
        Err(error)
    }

    /// Wake agents in the wake line, oldest first, while there's room. Returns whether any woke.
    fn drain_wakes(self: &Arc<Self>, st: &mut St) -> R<bool> {
        if st.shutting_down || st.starts_held {
            return Ok(false);
        }
        let queued = rows(
            &st.db,
            "SELECT id, wake_why FROM agents WHERE wake_queued_at IS NOT NULL ORDER BY wake_queued_at, id",
            [],
        )?;
        let mut woke = false;
        for r in queued {
            let id = r["id"].as_i64().unwrap();
            if st.procs.contains_key(&id) || st.stopping_agents.contains(&id) {
                continue;
            }
            let a = st.agent(id)?;
            if a.state == "idle" && st.has_pending_messages(id)? {
                // Messages saved during a startup hold can queue idle agents too.
                // Idle agents already occupy an active slot and use the normal wake checks.
                self.maybe_wake(st, id)?;
                woke |= st.procs.contains_key(&id);
                continue;
            }
            if a.state != "done"
                || Self::has_handoff(st, id)?
                || Self::has_start(st, id)?
                || !st.has_pending_messages(id)?
            {
                // Reopened, paused, or nothing left to hear about: it leaves the line.
                st.db.execute(
                    "UPDATE agents SET wake_queued_at=NULL, wake_why=NULL WHERE id=?1",
                    [id],
                )?;
                continue;
            }
            match st.model_no_room(a.project, &a.harness, &a.model)? {
                Some(why) => {
                    if r["wake_why"].is_null() {
                        st.db.execute(
                            "UPDATE agents SET wake_why=?2 WHERE id=?1",
                            params![id, why],
                        )?;
                        st.log_for(
                            id,
                            "acom",
                            &format!("agent {id} is waiting to be woken: {why}"),
                        )?;
                    }
                }
                None => {
                    if !r["wake_why"].is_null() {
                        st.log_for(
                            id,
                            "acom",
                            &format!("woke agent {id} (it was waiting for room under the limits)"),
                        )?;
                    }
                    self.message_wake(st, id, &a.state)?;
                    woke = true;
                }
            }
        }
        Ok(woke)
    }

    /// Called when an agent's process exits. `error` explains a failed exit, if known.
    pub fn turn_ended(self: &Arc<Self>, id: i64, pid: u32, ok: bool, error: Option<&str>) -> R<()> {
        let mut st = self.lock();
        while !st.shutting_down
            && st.stopping_agents.contains(&id)
            && st.procs.get(&id).is_some_and(|p| p.pid == pid)
        {
            st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        if st.procs.get(&id).is_some_and(|p| p.pid != pid) {
            return Ok(()); // not this process's entry; never happens since turns don't overlap
        }
        let mut a = st.agent(id)?;
        if st.shutting_down && a.state == "working" {
            // A shutdown save may have failed. Once persistence recovers, the
            // exit must still become a restart pause, not idle or a crash.
            st.atomic(|st| {
                Self::cancel_followups(st, id, "the server stopped during the turn")?;
                st.db.execute("UPDATE agents SET state='paused',paused_by=NULL,pause_reason='restart',pause_from='working',paused_at=?2,pid=NULL WHERE id=?1",params![id,now()])?;
                tokens::finish(st, id)?;
                st.log_for(id,"acom",&format!("paused agent {id}: the server stopped during its turn"))?;
                Ok(())
            })?;
            st.procs.remove(&id);
            st.reaped.remove(&id);
            self.cv.notify_all();
            return Ok(());
        }
        if a.state == "working"
            && st.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_quota_blocks WHERE agent_id=?1)",
                [id],
                |r| r.get::<_, bool>(0),
            )?
        {
            self.pause_locked(&mut st, id, "limit", "acom")?;
            a = st.agent(id)?;
        }
        let failure = st.procs.get(&id).and_then(|p| p.failure_detail().cloned());
        let stopping = st.procs.get(&id).is_some_and(|p| p.stopping);
        let failed = (!ok || failure.is_some()) && !stopping && a.state == "working";
        if a.state != "working" {
            // Paused or closed by someone: they already set the state.
            st.atomic(|st| {
                tokens::finish(st, id)?;
                st.db.execute(
                    "UPDATE agents SET pid=NULL WHERE id=?1 AND pid=?2",
                    params![id, pid],
                )?;
                Ok(())
            })?;
            st.procs.remove(&id);
            st.reaped.remove(&id);
            if let Err(e) = self.maybe_wake(&mut st, id) {
                let _ = st.log_for(id, "acom", &format!("couldn't start agent {id}: {}", e.1));
            }
            self.cv.notify_all();
            return Ok(());
        }
        let s = st.settings_for(Some(a.project));
        let next = if failed {
            "crashed"
        } else if Self::has_handoff(&st, id)? {
            "done"
        } else if a.done_req {
            if s.done_closes { "closed" } else { "done" }
        } else if st.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_continuations WHERE agent_id=?1)",
            [id],
            |r| r.get::<_, bool>(0),
        )? {
            "idle"
        } else {
            a.rest.as_str()
        };
        st.atomic(|st| {
            tokens::finish(st, id)?;
            if failed {
                // Retain the actual running model/effort until all exit writes
                // commit. A transient database failure can safely be retried.
                st.remember_crash(id, &a)?;
                Self::cancel_followups(st, id, "the current turn failed")?;
            }
            st.db.execute(
                "UPDATE agents SET pid=NULL WHERE id=?1 AND pid=?2",
                params![id, pid],
            )?;
            st.db.execute(
                "UPDATE agents SET done_req=0, rest='idle' WHERE id=?1",
                [id],
            )?;
            let next=if matches!(next,"closed"|"done") && !Self::has_handoff(st,id)? && Self::finish_reopen(st,&a)? {"done"}else{next};
            st.set_state(id, next)?;
            if next != "idle" {
                st.release_all(id, &format!("you became {next}"))?;
            }
            if next == "crashed" {
                let failure = failure.clone().unwrap_or_else(|| crate::harness::Failure {
                    message: error.unwrap_or("its process exited with an error").into(),
                    kind: crate::harness::FailureKind::ProcessExit,
                    code: None,
                    source: Some("process_exit".into()),
                });
                let why = &failure.message;
                st.save_failure(id, &failure)?;
                st.db
                    .execute("UPDATE agents SET problem=?2 WHERE id=?1", params![id, why])?;
                st.log_for(id, "acom", &format!("agent {id} crashed: {why}"))?;
                st.event(
                    a.project,
                    Some(id),
                    None,
                    "agent.failed",
                    "acom",
                    json!({"reason":why,"failure":failure,"harness":a.harness,"model":st.procs.get(&id).map_or(a.model.as_str(),|p|p.model.as_str()),"effort":st.procs.get(&id).map_or(a.effort.as_str(),|p|p.effort.as_str())}),
                )?;
            } else {
                st.db
                    .execute("DELETE FROM agent_retries WHERE agent_id=?1", [id])?;
                st.db.execute("DELETE FROM worker_crashes WHERE agent=?1", [id])?;
                if a.done_req {
                    st.log_for(id, &who(id), &format!("finished: {next}"))?;
                }
            }
            Ok(())
        })?;
        let incident = self
            .issue(crate::issues::TURN, Some(id))
            .session(a.session.as_deref())
            .turn(a.turns);
        if failed {
            let cause = failure
                .as_ref()
                .map_or(crate::harness::FailureKind::ProcessExit, |failure| {
                    failure.kind
                });
            incident.record(json!({"provider":a.harness,"cause":cause}));
        } else {
            incident.resolved();
            self.issue(crate::issues::START, Some(id)).resolved();
        }
        st.procs.remove(&id);
        st.reaped.remove(&id);
        if let Err(e) = self.maybe_wake(&mut st, id) {
            let _ = st.log_for(id, "acom", &format!("couldn't start agent {id}: {}", e.1));
        }
        self.cv.notify_all();
        Ok(())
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
        let mut start_failed = false;
        let result = st.atomic(|st| {
            controls::check(st, guard, id, "resume")?;
            let before = st.agent(id)?.state;
            controls::charge_recovery(st, guard, id)?;
            let turn = match self.prepare_resume(st, id, by)? {
                Some(prompt) => run::prepare_turn(self, st, id, &prompt, None)
                    .map(Some)
                    .inspect_err(|_| start_failed = true),
                None => Ok(None),
            }?;
            controls::audit(st, guard, id, "resume", &before)?;
            Ok(turn)
        });
        // A failed startup rolls back prompts, receipts and lifecycle state. The
        // authorized attempt still spends its allowance while this mutex is held.
        if start_failed && guard.is_some() {
            st.atomic(|st| controls::charge_recovery(st, guard, id))?;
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
            Self::failed_followup(
                st,
                id,
                "Continuation",
                "the harness did not record a native session; refusing to silently start a fresh conversation",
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
            Self::failed_followup(st, id, "Continuation", &e.1)?;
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
            self.issue(crate::issues::START, Some(id))
                .record(json!({"phase":"interrupted"}));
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
        }
        Ok(())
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

    fn failed_followup(st: &mut St, id: i64, kind: &str, reason: &str) -> R<()> {
        st.atomic(|st| {
            Self::cancel_followups(st,id,&format!("{kind} could not start"))?;
            st.set_state(id,"idle")?;
            st.db.execute("UPDATE agents SET problem=?2 WHERE id=?1",params![id,reason])?;
            let message=format!("{kind} could not start: {reason}. Request cancelled; no automatic retry. You were not replaced.");
            st.notice(id,&message)?;
            st.log_for(id,"acom",&message)?;
            Ok(())
        })?;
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

    // ---------- threads and messages ----------

    /// Agents named by IDs or selectors, all within one project.
    fn resolve(st: &St, project: i64, sel: &[String]) -> R<Vec<i64>> {
        let mut ids = Vec::new();
        for s in sel.iter().flat_map(|s| s.split(',')).map(str::trim) {
            if s.is_empty() {
                return Err(bad("member selectors must not contain empty entries"));
            }
            let found: Vec<i64> = if s == "user" || s == "0" {
                vec![0]
            } else if let Ok(id) = s.parse::<i64>() {
                if id < 0 {
                    return Err(bad("member IDs must be positive, or 0 for the user"));
                }
                if st.agent(id)?.project != project {
                    return Err(bad(format!("agent {id} is in another project")));
                }
                vec![id]
            } else {
                let (cond, arg) = if let Some(g) = s.strip_prefix("group:") {
                    if g.trim().is_empty() {
                        return Err(bad("group selectors need a group name"));
                    }
                    ("grp=?1", g.to_string())
                } else if s == "active" {
                    ("state IN ('working','idle') AND ?1=?1", String::new())
                } else if STATES.contains(&s) {
                    ("state=?1", s.to_string())
                } else {
                    return Err(bad(format!(
                        "unknown member {s:?}: use agent IDs, active, {}, or group:<name>",
                        STATES.join(", ")
                    )));
                };
                let sql = format!("SELECT id FROM agents WHERE {cond} AND project=?2 ORDER BY id");
                rows(&st.db, &sql, params![arg, project])?
                    .iter()
                    .map(|r| r["id"].as_i64().unwrap())
                    .collect()
            };
            for id in found {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        Ok(ids)
    }

    #[cfg(test)]
    fn new_thread(
        self: &Arc<Self>,
        by: i64,
        project: Option<i64>,
        title: &str,
        members: &[String],
        include_user: bool,
        watch: &[String],
    ) -> R<(i64, Vec<i64>)> {
        self.create_thread(
            by,
            project,
            ThreadReq {
                title: title.into(),
                members: members.to_vec(),
                include_user,
                watch: watch.to_vec(),
                private: false,
                joinable: true,
            },
        )
    }

    pub fn create_thread(
        self: &Arc<Self>,
        by: i64,
        project: Option<i64>,
        req: ThreadReq,
    ) -> R<(i64, Vec<i64>)> {
        let ThreadReq {
            title,
            members,
            include_user,
            watch,
            private,
            joinable,
        } = req;
        let joinable = joinable && !private;
        let mut st = self.lock();
        if by < 0 {
            return Err(bad("agent must be 0 (user) or a positive agent ID"));
        }
        if title.trim().is_empty() {
            return Err(bad("the thread needs a title"));
        }
        let project = if by > 0 {
            st.agent(by)?.project
        } else {
            let p = project.ok_or_else(|| bad("choose a project for the thread"))?;
            st.project(p)?;
            p
        };
        let (states, groups, watch) = Self::watch_filters(&watch)?;
        if !joinable && !watch.is_empty() {
            return Err(bad(
                "private and no-self-join threads need fixed members, not live filters",
            ));
        }
        if !watch.is_empty() && !members.is_empty() {
            return Err(bad("choose fixed members or live filters, not both"));
        }
        let mut ids = if watch.is_empty() {
            Self::resolve(&st, project, &members)?
        } else {
            rows(&st.db, "SELECT id FROM agents WHERE project=?1
                AND EXISTS(SELECT 1 FROM json_each(?2) WHERE value=agents.state)
                AND (json_array_length(?3)=0 OR EXISTS(SELECT 1 FROM json_each(?3) WHERE value=agents.grp)) ORDER BY id",
                params![project,json!(states).to_string(),json!(groups).to_string()])?
                .iter().map(|r|r["id"].as_i64().unwrap()).collect()
        };
        if watch.is_empty() && by > 0 && !ids.contains(&by) {
            ids.insert(0, by);
        }
        if include_user && !ids.contains(&0) {
            ids.insert(0, 0);
        }
        if ids.is_empty() && watch.is_empty() {
            return Err(bad("the thread has no members"));
        }
        let tid = st.atomic(|st| {
            st.db.execute(
                "INSERT INTO threads(id,project,title,created_by,created_at) VALUES((SELECT max((SELECT id FROM view_ids WHERE name='threads'),coalesce(max(id),0))+1 FROM threads),?1,?2,?3,?4)",
                params![project, title.trim(), by, now()],
            )?;
            let tid = st.db.last_insert_rowid();
            st.db.execute("INSERT INTO thread_access(thread_id,private,joinable) VALUES(?1,?2,?3)", params![tid,private,joinable])?;
            if !watch.is_empty() {
                st.db.execute(
                    "INSERT INTO thread_filters(thread_id,states,groups,watch) VALUES(?1,?2,?3,?4)",
                    params![
                        tid,
                        json!(states).to_string(),
                        json!(groups).to_string(),
                        json!(watch).to_string()
                    ],
                )?;
            }
            st.event(
                project,
                Some(by),
                Some(tid),
                "thread.created",
                &who(by),
                json!({"title":title.trim(),"watch":watch,"private":private,"joinable":joinable}),
            )?;
            for id in &ids {
                Self::join_member(st, tid, *id, if watch.is_empty() || *id==0 {Some((by, "at creation"))} else {None})?;
            }
            Ok(tid)
        })?;
        Ok((tid, ids))
    }

    fn watch_filters(watch: &[String]) -> R<(Vec<String>, Vec<String>, Vec<String>)> {
        let mut states = Vec::new();
        let mut groups = Vec::new();
        for s in watch.iter().flat_map(|s| s.split(',')).map(str::trim) {
            if s == "active" {
                for s in ["working", "idle"] {
                    if !states.iter().any(|x| x == s) {
                        states.push(s.to_string());
                    }
                }
            } else if STATES.contains(&s) {
                if !states.iter().any(|x| x == s) {
                    states.push(s.to_string());
                }
            } else if let Some(g) = s.strip_prefix("group:").filter(|g| !g.trim().is_empty()) {
                if !groups.iter().any(|x| x == g.trim()) {
                    groups.push(g.trim().to_string());
                }
            } else {
                return Err(bad(format!(
                    "invalid live filter {s:?}; use states, active, or group:<name> (not IDs or user)"
                )));
            }
        }
        if !groups.is_empty() && states.is_empty() {
            states.extend(["working".into(), "idle".into()]);
        }
        let mut normalized = states.clone();
        normalized.extend(groups.iter().map(|g| format!("group:{g}")));
        Ok((states, groups, normalized))
    }

    fn is_live(st: &St, tid: i64) -> R<bool> {
        Ok(st.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM thread_filters WHERE thread_id=?1)",
            [tid],
            |r| r.get(0),
        )?)
    }

    fn join_member(st: &St, tid: i64, agent: i64, attribution: Option<(i64, &str)>) -> R<()> {
        // Historical messages remain catch-up, never a new notification on join.
        let changed = st.db.execute(
            "INSERT OR IGNORE INTO members(thread_id,agent_id,last_notified)
            VALUES(?1,?2,(SELECT coalesce(max(id),0) FROM messages WHERE thread_id=?1))",
            params![tid, agent],
        )?;
        if changed != 0
            && let Some((by, reason)) = attribution
        {
            Self::attribute_membership(st, tid, agent, "thread.joined", by, reason)?;
        }
        Ok(())
    }

    fn attribute_membership(
        st: &St,
        tid: i64,
        agent: i64,
        kind: &str,
        by: i64,
        reason: &str,
    ) -> R<()> {
        st.db.execute(
            "UPDATE events SET actor=?4,details=json_object('reason',?5) WHERE id=(
                SELECT id FROM events WHERE thread=?1 AND agent=?2 AND kind=?3 ORDER BY id DESC LIMIT 1)",
            params![tid, agent, kind, who(by), reason],
        )?;
        Ok(())
    }

    pub fn add_members(self: &Arc<Self>, tid: i64, members: &[String], by: i64) -> R<Vec<i64>> {
        let mut st = self.lock();
        let project = Self::thread_scope(&st, tid, by)?;
        let owner = Self::thread_owner(&st, tid)?;
        if by != owner {
            Self::require_thread_read(&st, tid, by)?;
        }
        let ids = Self::resolve(&st, project, members)?;
        let (_, joinable) = Self::thread_access(&st, tid)?;
        let live = Self::is_live(&st, tid)?;
        if by > 0 && by != owner && (!joinable || live) {
            return Err(Fail(
                403,
                "only the user or thread owner can add members to this thread".into(),
            ));
        }
        if live {
            for id in ids.iter().copied().filter(|id| *id > 0) {
                if !Self::matches_thread_filters(&st, tid, id)? {
                    return Err(conflict(format!(
                        "agent {id} does not match this thread's live filters"
                    )));
                }
            }
        }
        st.atomic(|st| {
            for id in &ids {
                st.db.execute(
                    "DELETE FROM thread_exclusions WHERE thread_id=?1 AND agent_id=?2",
                    params![tid, id],
                )?;
                Self::join_member(
                    st,
                    tid,
                    *id,
                    Some((
                        by,
                        if live {
                            "restored to live filters"
                        } else {
                            "member added"
                        },
                    )),
                )?;
            }
            Ok(())
        })?;
        Ok(ids)
    }

    pub fn transfer_thread_owner(&self, tid: i64, owner: i64, by: i64) -> R<()> {
        let mut st = self.lock();
        let project = Self::thread_scope(&st, tid, by)?;
        if by > 0 && by != Self::thread_owner(&st, tid)? {
            return Err(Fail(
                403,
                "only the user or current thread owner can transfer ownership".into(),
            ));
        }
        if owner <= 0 {
            return Err(bad("owner must be a positive agent ID, not the user"));
        }
        let target = st.agent(owner)?;
        if target.project != project {
            return Err(bad("owner is in another project"));
        }
        if target.state == "replaced" {
            return Err(conflict(
                "a replaced agent is read-only; choose its replacement",
            ));
        }
        st.atomic(|st| Self::set_thread_owner(st, tid, owner, &who(by)))
    }

    fn set_thread_owner(st: &St, tid: i64, owner: i64, actor: &str) -> R<()> {
        let old = Self::thread_owner(st, tid)?;
        if old == owner {
            return Ok(());
        }
        st.db.execute(
            "INSERT INTO thread_owners(thread_id,agent_id) VALUES(?1,?2) ON CONFLICT(thread_id) DO UPDATE SET agent_id=excluded.agent_id",
            params![tid, owner],
        )?;
        st.event(
            Self::thread_project(st, tid)?,
            Some(owner),
            Some(tid),
            "thread.owner-changed",
            actor,
            json!({"from":old,"to":owner}),
        )?;
        st.notice(owner, &format!("You now own thread #{tid}. Membership is unchanged; rejoin if needed with `acom thread add {tid} {owner}`."))?;
        if old > 0 {
            st.notice(old, &format!("Thread #{tid} ownership transferred to agent {owner}; your owner permissions ended. Membership is unchanged."))?;
        }
        Ok(())
    }

    pub fn remove_members(&self, tid: i64, members: &[String], by: i64) -> R<Vec<i64>> {
        let mut st = self.lock();
        let project = Self::thread_scope(&st, tid, by)?;
        let owner = Self::thread_owner(&st, tid)?;
        if by != owner {
            Self::require_thread_read(&st, tid, by)?;
        }
        if members
            .iter()
            .flat_map(|s| s.split(','))
            .any(|s| s.trim() != "user" && s.trim().parse::<i64>().is_err())
        {
            return Err(bad("remove members by ID or user, not selectors"));
        }
        let ids = Self::resolve(&st, project, members)?;
        if by > 0 && (ids.contains(&0) || by != owner && ids.iter().any(|id| *id != by)) {
            return Err(Fail(
                403,
                "agents may leave themselves; only the user or thread owner may remove other agents, and only the user may remove the user".into(),
            ));
        }
        let live = Self::is_live(&st, tid)?;
        st.atomic(|st| {
            for id in &ids {
                if live && *id > 0 {
                    st.db.execute(
                        "INSERT OR IGNORE INTO thread_exclusions(thread_id,agent_id) VALUES(?1,?2)",
                        params![tid, id],
                    )?;
                }
                let changed = st.db.execute(
                    "DELETE FROM members WHERE thread_id=?1 AND agent_id=?2",
                    params![tid, id],
                )?;
                if changed != 0 {
                    Self::attribute_membership(
                        st,
                        tid,
                        *id,
                        "thread.left",
                        by,
                        if live {
                            "removed; excluded from live filters"
                        } else {
                            "member removed"
                        },
                    )?;
                }
            }
            Ok(())
        })?;
        Ok(ids)
    }

    pub fn user_membership(&self, tid: i64, joined: bool) -> R<()> {
        self.lock().atomic(|st| {
            Self::thread_project(st, tid)?;
            if joined {
                Self::join_member(st, tid, 0, Some((0, "member added")))?;
            } else if st.db.execute(
                "DELETE FROM members WHERE thread_id=?1 AND agent_id=0",
                [tid],
            )? != 0
            {
                Self::attribute_membership(st, tid, 0, "thread.left", 0, "member removed")?;
            }
            Ok(())
        })
    }

    fn thread_project(st: &St, tid: i64) -> R<i64> {
        st.db
            .query_row("SELECT project FROM threads WHERE id=?1", [tid], |r| {
                r.get(0)
            })
            .optional()?
            .ok_or_else(|| not_found(format!("no thread {tid}")))
    }

    fn thread_owner(st: &St, tid: i64) -> R<i64> {
        st.db.query_row(
            "SELECT coalesce(o.agent_id,t.created_by) FROM threads t LEFT JOIN thread_owners o ON o.thread_id=t.id WHERE t.id=?1",
            [tid],
            |r| r.get(0),
        ).optional()?.ok_or_else(|| not_found(format!("no thread {tid}")))
    }

    fn require_thread_manager(st: &St, tid: i64, by: i64) -> R<i64> {
        let project = Self::thread_scope(st, tid, by)?;
        if by != 0 && by != Self::thread_owner(st, tid)? {
            Self::require_thread_read(st, tid, by)?;
            return Err(Fail(
                403,
                "only the user or thread owner can manage this thread".into(),
            ));
        }
        Ok(project)
    }

    pub fn set_thread_access(
        &self,
        tid: i64,
        by: i64,
        access: &str,
        if_access: Option<&str>,
    ) -> R<()> {
        self.lock().atomic(|st| {
            let project = Self::require_thread_manager(st, tid, by)?;
            let (private, joinable) = match access {
                "public-open" => (false, true),
                "public-no-join" => (false, false),
                "private" => (true, false),
                _ => return Err(bad("access must be public-open, public-no-join or private")),
            };
            let (was_private, was_joinable) = Self::thread_access(st, tid)?;
            let previous = if was_private { "private" } else if was_joinable { "public-open" } else { "public-no-join" };
            if let Some(observed) = if_access {
                if !matches!(observed, "public-open" | "public-no-join" | "private") { return Err(bad("invalid if_access")); }
                if observed != previous { return Err(conflict("thread access changed; refresh before applying changes")); }
            }
            if (was_private, was_joinable) == (private, joinable) { return Ok(()); }
            if was_private && by != 0 {
                return Err(Fail(403, "only the user can make a private thread public".into()));
            }
            if Self::is_live(st, tid)? {
                return Err(conflict("live threads must stay public and use their live filters"));
            }
            st.db.execute("INSERT INTO thread_access(thread_id,private,joinable) VALUES(?1,?2,?3)
                ON CONFLICT(thread_id) DO UPDATE SET private=excluded.private,joinable=excluded.joinable",
                params![tid,private,joinable])?;
            st.event(project, Some(by), Some(tid), "thread.access-changed", &who(by), json!({"from":previous,"to":access}))?;
            Ok(())
        })
    }

    fn thread_closed(st: &St, tid: i64) -> R<bool> {
        Ok(st.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM closed_threads WHERE thread_id=?1)",
            [tid],
            |r| r.get(0),
        )?)
    }

    pub fn set_thread_closed(&self, tid: i64, by: i64, closed: bool) -> R<()> {
        self.lock().atomic(|st| {
            let project = Self::require_thread_manager(st, tid, by)?;
            let changed = st.db.execute(
                if closed {
                    "INSERT OR IGNORE INTO closed_threads(thread_id) VALUES(?1)"
                } else {
                    "DELETE FROM closed_threads WHERE thread_id=?1"
                },
                [tid],
            )?;
            if changed != 0 {
                st.event(
                    project,
                    Some(by),
                    Some(tid),
                    if closed {
                        "thread.closed"
                    } else {
                        "thread.reopened"
                    },
                    &who(by),
                    json!({}),
                )?;
            }
            Ok(())
        })
    }

    fn thread_access(st: &St, tid: i64) -> R<(bool, bool)> {
        Ok(st
            .db
            .query_row(
                "SELECT private,joinable FROM thread_access WHERE thread_id=?1",
                [tid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or((false, true)))
    }

    fn thread_visible_sql(thread: &str, viewer: &str) -> String {
        format!(
            "({viewer}=0 OR (EXISTS(SELECT 1 FROM threads readable WHERE readable.id={thread} AND readable.project=(SELECT project FROM agents WHERE id={viewer})) AND (NOT EXISTS(SELECT 1 FROM thread_access policy WHERE policy.thread_id={thread} AND policy.private=1) OR EXISTS(SELECT 1 FROM members allowed WHERE allowed.thread_id={thread} AND allowed.agent_id={viewer}))))"
        )
    }

    fn viewer_project(st: &St, project: Option<i64>, viewer: Option<i64>) -> R<Option<i64>> {
        let viewer = viewer.unwrap_or(0);
        if viewer < 0 {
            return Err(bad("viewer must be 0 (user) or a positive agent ID"));
        }
        if viewer == 0 {
            return Ok(project);
        }
        let own = st.agent(viewer)?.project;
        if project.is_some_and(|p| p != own) {
            return Err(bad("viewer is in another project"));
        }
        Ok(Some(own))
    }

    fn attach_thread_access(st: &St, thread: &mut Value) -> R<()> {
        let tid = thread["id"].as_i64().unwrap();
        let (private, joinable, owner, closed): (bool, bool, i64, bool) = st.db.query_row(
            "SELECT coalesce(a.private,0),coalesce(a.joinable,1),coalesce(o.agent_id,t.created_by),c.thread_id IS NOT NULL
             FROM threads t LEFT JOIN thread_access a ON a.thread_id=t.id
             LEFT JOIN thread_owners o ON o.thread_id=t.id LEFT JOIN closed_threads c ON c.thread_id=t.id WHERE t.id=?1",
            [tid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        thread["private"] = json!(private);
        thread["joinable"] = json!(joinable);
        thread["owner"] = json!(owner);
        thread["closed"] = json!(closed);
        Ok(())
    }

    fn thread_scope(st: &St, tid: i64, by: i64) -> R<i64> {
        let project = Self::thread_project(st, tid)?;
        if by < 0 {
            return Err(bad("agent must be 0 (user) or a positive agent ID"));
        }
        if by > 0 && st.agent(by)?.project != project {
            return Err(bad("thread is in another project"));
        }
        Ok(project)
    }

    fn require_thread_read(st: &St, tid: i64, by: i64) -> R<i64> {
        let project = Self::thread_scope(st, tid, by)?;
        let visible: bool = st.db.query_row(
            &format!("SELECT {}", Self::thread_visible_sql("?1", "?2")),
            params![tid, by],
            |r| r.get(0),
        )?;
        if !visible {
            return Err(not_found(format!("no accessible thread {tid}")));
        }
        Ok(project)
    }

    fn matches_thread_filters(st: &St, tid: i64, agent: i64) -> R<bool> {
        Ok(st.db.query_row("SELECT EXISTS(SELECT 1 FROM agents a JOIN thread_filters f ON f.thread_id=?1 WHERE a.id=?2 AND EXISTS(SELECT 1 FROM json_each(f.states) WHERE value=a.state) AND (json_array_length(f.groups)=0 OR EXISTS(SELECT 1 FROM json_each(f.groups) WHERE value=a.grp)))",params![tid,agent],|r|r.get(0))?)
    }

    /// Post a message. Returns its ID and the members it couldn't wake (and why).
    #[cfg(test)]
    pub fn post(
        self: &Arc<Self>,
        sender: i64,
        tid: i64,
        text: &str,
    ) -> R<(i64, Vec<(i64, String)>)> {
        self.post_message(sender, tid, text, &[], None)
    }

    fn request_reopen(st: &mut St, sender: i64, target: i64, thread: i64, message: i64) -> R<()> {
        if target <= 0
            || !st.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM members WHERE thread_id=?1 AND agent_id=?2)",
                params![thread, target],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(bad("reopen requires a current agent member of this thread"));
        }
        if sender != 0 && st.agent(sender)?.state != "working" {
            return Err(Fail(403, "the sender must be working".into()));
        }
        controls::authorize(st, sender, target, "reopen", "closed")?;
        let agent = st.agent(target)?;
        match agent.state.as_str() {
            "closed" => {
                st.require_starts_allowed()?;
                if st.procs.contains_key(&target) || st.stopping_agents.contains(&target) {
                    return Err(conflict("agent is still stopping"));
                }
                if sender != 0 {
                    safeguards::delegated_recovery(st, target)?;
                }
                accounts::catch_up(st)?;
                st.set_state(
                    target,
                    if Self::has_start(st, target)? {
                        "done"
                    } else {
                        "idle"
                    },
                )?;
                st.db
                    .execute("UPDATE agents SET problem=NULL WHERE id=?1", [target])?;
                st.log_for(
                    target,
                    &who(sender),
                    &format!("reopened agent {target} for message #{message}"),
                )?;
            }
            "working" => {
                st.db.execute(
                    "INSERT INTO reopen_requests(agent,message) VALUES(?1,?2)",
                    params![target, message],
                )?;
            }
            "idle" | "done" => {}
            _ => return Err(conflict(format!("cannot reopen a {} agent", agent.state))),
        }
        st.event(
            agent.project,
            Some(target),
            Some(thread),
            "message.reopen",
            &who(sender),
            json!({"message":message,"before":agent.state}),
        )?;
        Ok(())
    }

    fn finish_reopen(st: &St, agent: &Agent) -> R<bool> {
        let mut requests=st.db.prepare("SELECT m.id,m.sender,m.thread_id FROM reopen_requests q
            JOIN messages m ON m.id=q.message JOIN members b ON b.agent_id=q.agent AND b.thread_id=m.thread_id
            LEFT JOIN message_receipts r ON r.message_id=q.message AND r.agent_id=q.agent
            LEFT JOIN marks k ON k.message_id=q.message AND k.agent_id=q.agent
            WHERE q.agent=?1 AND r.fetched_at IS NULL AND coalesce(k.mark,'new')='new' ORDER BY m.id")?;
        let mut list = requests.query([agent.id])?;
        while let Some(row) = list.next()? {
            let (mid, sender, thread): (i64, i64, i64) = (row.get(0)?, row.get(1)?, row.get(2)?);
            match controls::authorize(st, sender, agent.id, "reopen", "closed") {
                Err(Fail(403, _)) => continue,
                Err(e) => return Err(e),
                Ok(()) => {}
            }
            st.notify_change(agent.id,&format!("Follow-up #{mid} in thread #{thread} arrived before you finished. Read acom inbox."),"followup")?;
            st.event(
                agent.project,
                Some(agent.id),
                Some(thread),
                "message.followup",
                &who(sender),
                json!({"message":mid}),
            )?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn post_message(
        self: &Arc<Self>,
        sender: i64,
        tid: i64,
        text: &str,
        tags: &[String],
        reopen: Option<i64>,
    ) -> R<(i64, Vec<(i64, String)>)> {
        message_search::validate_tags(tags)?;
        let mut st = self.lock();
        let (mid, members, mut wake_errors) = st.atomic(|st| {
            let project = Self::require_thread_read(st, tid, sender)?;
            if text.trim().is_empty() { return Err(bad("the message is empty")); }
            if Self::thread_closed(st, tid)? { return Err(conflict("this thread is closed to new messages")); }
            if sender == 0 {
                Self::join_member(st, tid, 0, Some((0, "posted")))?;
            } else {
                let member: bool = st.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM members WHERE thread_id=?1 AND agent_id=?2)",
                    params![tid,sender], |r| r.get(0))?;
                if !member {
                    let can_add = !Self::is_live(st, tid)? && (Self::thread_access(st, tid)?.1 || Self::thread_owner(st, tid)? == sender);
                    let message = if can_add {
                        format!("join before posting: acom thread add {tid} {sender}")
                    } else { "only current members can post; ask the user or thread owner about membership".into() };
                    return Err(Fail(403, message));
                }
            }
            st.db.execute("INSERT INTO messages(id,thread_id,sender,text,at) VALUES((SELECT max((SELECT id FROM view_ids WHERE name='messages'),coalesce(max(id),0))+1 FROM messages),?1,?2,?3,?4)", params![tid, sender, text, now()])?;
            let mid=st.db.last_insert_rowid();
            preferences::route(st,tid,mid,sender,tags,reopen)?;
            if let Some(target)=reopen {
                Self::request_reopen(st,sender,target,tid,mid)?;
            }
            for tag in tags {
                st.db.execute("INSERT INTO message_tags(message_id,tag) VALUES(?1,?2)",params![mid,tag])?;
            }
            if st.starts_held {
                st.db.execute(
                    "UPDATE agents SET wake_queued_at=?1 WHERE wake_queued_at IS NULL AND state IN ('idle','done')
                     AND id IN (SELECT agent_id FROM members WHERE thread_id=?2 AND agent_id<>?3)
                     AND id NOT IN (SELECT agent FROM quiet_messages WHERE message=?4)",
                    params![now(),tid,sender,mid],
                )?;
            }
            if sender>0 { st.db.execute("INSERT OR REPLACE INTO marks(agent_id,message_id,mark) VALUES(?1,?2,'handled')",params![sender,mid])?; }
            st.event(project,Some(sender),Some(tid),"message.sent",&who(sender),json!({"message":mid}))?;
            // Resolve the audience and quiet routing before committing the send.
            // A later read error must not turn a durable message into a failed POST.
            let members: Vec<i64> = rows(
                &st.db,
                "SELECT agent_id a FROM members WHERE thread_id=?1 AND agent_id!=?2 AND agent_id>0 ORDER BY agent_id",
                params![tid, sender],
            )?
            .iter()
            .map(|r| r["a"].as_i64().unwrap())
            .collect();
            let mut wake_errors = HashMap::new();
            for muted in rows(
                &st.db,
                "SELECT agent,source FROM quiet_messages WHERE message=?1",
                [mid],
            )? {
                wake_errors.insert(
                    muted["agent"].as_i64().unwrap(),
                    format!(
                        "quiet by {} preference. Available in inbox",
                        muted["source"].as_str().unwrap()
                    ),
                );
            }
            Ok((mid, members, wake_errors))
        })?;
        for &m in &members {
            if wake_errors.contains_key(&m) {
                continue;
            }
            if let Err(e) = self.maybe_wake(&mut st, m) {
                wake_errors.insert(
                    m,
                    format!("message saved; couldn't start its turn: {}", e.1),
                );
                let _ = st.log_for(
                    m,
                    "acom",
                    &format!(
                        "message {mid} saved, but agent {m} could not start: {}",
                        e.1
                    ),
                );
            }
        }
        // Tell the sender who won't see it yet, and why.
        let mut not_woken = Vec::new();
        for m in members {
            if let Some(error) = wake_errors.remove(&m) {
                not_woken.push((m, error));
                continue;
            }
            let state = match st.agent(m) {
                Ok(agent) => agent.state,
                Err(error) => {
                    not_woken.push((
                        m,
                        format!("message saved; recipient status unavailable: {}", error.1),
                    ));
                    continue;
                }
            };
            let why: Option<String> =
                match st
                    .db
                    .query_row("SELECT wake_why FROM agents WHERE id=?1", [m], |r| r.get(0))
                {
                    Ok(why) => why,
                    Err(error) => {
                        not_woken.push((
                            m,
                            format!("message saved; recipient status unavailable: {error}"),
                        ));
                        continue;
                    }
                };
            let reason = match state.as_str() {
                "closed" => Some("closed. Messages wait until it is reopened".into()),
                "paused" => Some("paused. Messages wait until it resumes".into()),
                "crashed" => Some("crashed. Messages wait for recovery".into()),
                "replaced" => Some(
                    "it's replaced and won't resume; its replacement continues the work".into(),
                ),
                "idle" | "done" if st.starts_held => {
                    Some("automatic starts are held for this project".into())
                }
                _ => why.map(|w| format!("{w}; it will be woken when there's room")),
            };
            if let Some(reason) = reason {
                not_woken.push((m, reason));
            }
        }
        self.cv.notify_all();
        Ok((mid, not_woken))
    }

    #[cfg(test)]
    pub fn inbox(&self, agent: i64, mark: &str) -> R<Vec<Value>> {
        let st = self.lock();
        st.agent(agent)?;
        let mark = parse_mark(mark)?;
        let mut v = rows(
            &st.db,
            "SELECT m.id, m.thread_id thread, t.title, m.sender, m.text, m.at, coalesce(k.mark,'new') mark
             FROM messages m
             JOIN threads t ON t.id=m.thread_id
             LEFT JOIN marks k ON k.agent_id=?1 AND k.message_id=m.id
             WHERE EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=m.thread_id AND i.agent_id=?1)
               AND (NOT EXISTS(SELECT 1 FROM thread_access p WHERE p.thread_id=t.id AND p.private=1) OR EXISTS(SELECT 1 FROM members b WHERE b.thread_id=t.id AND b.agent_id=?1))
               AND m.sender != ?1 AND coalesce(k.mark,'new')=?2 ORDER BY m.id",
            params![agent, mark],
        )?;
        for m in &mut v {
            Self::message_context(&st, m, Some(agent))?;
        }
        if mark == "new" {
            st.mark_notified(agent)?;
        }
        Ok(v)
    }

    pub fn set_marks(&self, agent: i64, ids: &[i64], mark: &str) -> R<Value> {
        let mark = parse_mark(mark)?;
        let ids: BTreeSet<_> = ids.iter().copied().collect();
        let mut st = self.lock();
        st.agent(agent)?;
        st.atomic(|st| {
            let mut changed = 0;
            let mut own = 0;
            let mut lookup = st.db.prepare_cached(
                "SELECT m.thread_id, m.sender, coalesce(k.mark,'new') FROM messages m
                 JOIN threads t ON t.id=m.thread_id JOIN agents a ON a.project=t.project
                 LEFT JOIN marks k ON k.agent_id=a.id AND k.message_id=m.id
                 WHERE m.id=?1 AND a.id=?2",
            )?;
            let mut write = st.db.prepare_cached(
                "INSERT OR REPLACE INTO marks(agent_id,message_id,mark) VALUES(?1,?2,?3)",
            )?;
            for id in &ids {
                let (tid, sender, previous): (i64, i64, String) = lookup
                    .query_row(params![id, agent], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })
                    .optional()?
                    .ok_or_else(|| not_found(format!("no message {id} in your project")))?;
                Self::require_thread_read(st, tid, agent)?;
                own += usize::from(sender == agent);
                if previous != mark {
                    changed += write.execute(params![agent, id, mark])?;
                }
            }
            Ok(json!({"count": ids.len(), "mark": mark, "changed": changed, "own": own}))
        })
    }

    // ---------- locks ----------

    pub fn new_lock(&self, project: i64, name: &str, about: &str) -> R<()> {
        let st = self.lock();
        st.project(project)?;
        if name.trim().is_empty() || name.contains('\n') {
            return Err(bad("a lock name is non-empty text on one line"));
        }
        let n = st.db.execute(
            "INSERT OR IGNORE INTO locks(rowid,project,name,about,created_at) VALUES((SELECT max((SELECT id FROM view_ids WHERE name='locks'),coalesce(max(rowid),0))+1 FROM locks),?1,?2,?3,?4)",
            params![project, name, about, now()],
        )?;
        if n == 0 {
            return Err(conflict(format!("lock {name} already exists")));
        }
        Ok(())
    }

    fn lock_row(st: &St, project: i64, name: &str) -> R<LocalLock> {
        st.db
            .query_row(
                "SELECT l.holder,coalesce(l.acquired_at,0),coalesce(c.disabled,0),coalesce(c.generation,0),l.run_id
                 FROM locks l LEFT JOIN lock_controls c USING(project,name) WHERE l.project=?1 AND l.name=?2",
                params![project, name],
                |r| Ok(LocalLock {holder:r.get(0)?, acquired_at:r.get(1)?, disabled:r.get(2)?, generation:r.get(3)?,run_id:r.get(4)?}),
            )
            .optional()?
            .ok_or_else(|| {
                not_found(format!(
                    "no lock {name}; create it first with `acom lock new`"
                ))
            })
    }

    pub fn set_lock_enabled(
        &self,
        project: i64,
        name: &str,
        enabled: bool,
        caller: Option<i64>,
    ) -> R<bool> {
        let changed = self
            .lock()
            .set_local_lock_enabled(project, name, enabled, caller)?;
        if changed {
            self.cv.notify_all();
        }
        Ok(changed)
    }

    /// Take a lock in the agent's project, waiting in a first-come-first-served queue
    /// for up to `wait` seconds.
    #[cfg(test)]
    pub fn acquire(&self, agent: i64, name: &str, wait: u64, ttl: Option<u64>) -> R<String> {
        self.acquire_lease(agent, name, wait, ttl, &LeaseRequest::default())
            .map(|v| v.0)
    }
    pub fn acquire_lease(
        &self,
        agent: i64,
        name: &str,
        wait: u64,
        ttl: Option<u64>,
        request: &LeaseRequest,
    ) -> R<(String, i64)> {
        let deadline = Instant::now()
            .checked_add(Duration::from_secs(wait))
            .ok_or_else(|| bad("lock wait is too long"))?;
        let mut st = self.lock();
        let project = st.agent(agent)?.project;
        let turn: (i64, Option<i64>) =
            st.db
                .query_row("SELECT turns,pid FROM agents WHERE id=?1", [agent], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
        let key = (project, name.to_string());
        let leave = |st: &mut St| {
            if let Some(q) = st.queues.get_mut(&key) {
                q.retain(|&a| a != agent);
            }
        };
        let mut queued_generation = None;
        loop {
            let ready = (|| -> R<Option<(String, i64)>> {
                let mut lease = Self::lock_row(&st, project, name)?;
                if queued_generation.is_some_and(|generation| generation != lease.generation) {
                    // Disable removed this queue. A later request by the same agent can
                    // already be in a new queue, so do not remove its entry on return.
                    queued_generation = None;
                    return Err(conflict(format!(
                        "lock {name} was disabled while you were waiting"
                    )));
                }
                if lease.disabled {
                    return Err(conflict(format!("lock {name} is disabled")));
                }
                if st.shutting_down || st.stopping_agents.contains(&agent) {
                    return Err(conflict(
                        "the server or your worker is stopping, so you left the queue",
                    ));
                }
                let current: (String, i64, Option<i64>) = st.db.query_row(
                    "SELECT state,turns,pid FROM agents WHERE id=?1",
                    [agent],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?;
                if current.0 != "working" || (current.1, current.2) != turn {
                    return Err(conflict(
                        "your working turn changed or stopped, so you left the queue",
                    ));
                }
                // Recheck after each wait: the user may lower the ceiling while queued.
                let max = st.settings_for(Some(project)).max_lock_ttl_secs;
                let ttl = request.ttl(ttl, max.into())?;
                if queued_generation.is_some() && Instant::now() >= deadline {
                    return Err(conflict(format!("the wait for lock {name} timed out")));
                }
                if st.expire_locks()? {
                    lease = Self::lock_row(&st, project, name)?;
                }
                let holder = lease.holder;
                request.check(holder == Some(agent), lease.run_id.as_deref())?;
                let expiry = now() + ttl as i64;
                let expires = Some(expiry);
                let until = |e: Option<i64>| {
                    e.map(|e| format!(", expires {}", hhmm(e)))
                        .unwrap_or_default()
                };
                if holder == Some(agent) {
                    st.db.execute(
                        "UPDATE locks SET expires_at=?3 WHERE project=?1 AND name=?2",
                        params![project, name, expires],
                    )?;
                    return Ok(Some((format!("renewed {name}{}", until(expires)), expiry)));
                }
                let first = st.queues.get(&key).and_then(|q| q.first().copied());
                if holder.is_none() && (first.is_none() || first == Some(agent)) {
                    st.db.execute(
                        "UPDATE locks SET holder=?3, acquired_at=?4, expires_at=?5, run_id=?6
                         WHERE project=?1 AND name=?2",
                        params![project, name, agent, now(), expires, request.run_id],
                    )?;
                    return Ok(Some((format!("acquired {name}{}", until(expires)), expiry)));
                }
                if deadline.saturating_duration_since(Instant::now()).is_zero() {
                    let by = match holder {
                        Some(h) => {
                            let n = st.agent(h).map(|a| a.name).unwrap_or_default();
                            format!(
                                "held by agent {h} \"{n}\" since {}",
                                hhmm(lease.acquired_at)
                            )
                        }
                        None => format!(
                            "free, but agent {} is ahead of you in the queue",
                            first.unwrap_or(0)
                        ),
                    };
                    return Err(conflict(format!("{name} is {by}")));
                }
                queued_generation = Some(lease.generation);
                Ok(None)
            })();
            match ready {
                Ok(None) => {}
                Ok(Some(text)) => {
                    if queued_generation.is_some() {
                        leave(&mut st);
                    }
                    self.cv.notify_all();
                    return Ok(text);
                }
                Err(error) => {
                    if queued_generation.is_some() {
                        leave(&mut st);
                    }
                    self.cv.notify_all();
                    return Err(error);
                }
            }
            let q = st.queues.entry(key.clone()).or_default();
            if !q.contains(&agent) {
                q.push(agent);
            }
            st = self
                .cv
                .wait_timeout(
                    st,
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_secs(1)),
                )
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    #[cfg(test)]
    pub fn release(&self, agent: i64, name: &str) -> R<()> {
        self.release_lease(agent, name, None)
    }
    pub fn release_lease(&self, agent: i64, name: &str, run_id: Option<&str>) -> R<()> {
        let mut st = self.lock();
        if st.stopping_agents.contains(&agent) {
            return Err(conflict(
                "the old worker is still stopping; its locks release after cleanup",
            ));
        }
        st.expire_locks()?;
        let project = st.agent(agent)?.project;
        let lock = Self::lock_row(&st, project, name)?;
        if lock.run_id.as_deref() != run_id {
            return Err(conflict("cannot release a different command's lease"));
        }
        if lock.holder != Some(agent) {
            return Err(conflict(format!("you don't hold {name}")));
        }
        st.release_lock(project, name, None)?;
        self.cv.notify_all();
        Ok(())
    }

    pub fn free(&self, project: i64, name: &str, by: &str) -> R<()> {
        let mut st = self.lock();
        let lease = Self::lock_row(&st, project, name)?;
        if lease.run_id.is_some() {
            return Err(conflict(
                "lock run is active; pause the holder before freeing its resource",
            ));
        }
        let Some(holder) = lease.holder else {
            return Err(conflict(format!("{name} isn't held")));
        };
        if st.stopping_agents.contains(&holder) {
            return Err(conflict(
                "the old worker is still stopping; its locks release after cleanup",
            ));
        }
        st.atomic(|st| {
            st.release_lock(project, name, Some("the user freed it"))?;
            st.log(
                Some(project),
                by,
                &format!("freed lock {name} (held by agent {holder})"),
            )
        })?;
        self.cv.notify_all();
        Ok(())
    }

    #[cfg(test)]
    pub fn locks(&self, project: Option<i64>) -> R<Vec<Value>> {
        let st = self.lock();
        let mut v = rows(
            &st.db,
            &format!(
                "{} WHERE ?1 IS NULL OR l.project=?1 ORDER BY l.project,l.name",
                Self::lock_sql()
            ),
            [project],
        )?;
        for l in &mut v {
            Self::attach_queue(&st, l);
        }
        Ok(v)
    }

    // ---------- usage and limits ----------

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
                        return Ok(false);
                    }
                    st.log_for(
                        id,
                        "acom",
                        &format!("agent {id} crash recovery failed: {}", e.1),
                    )?;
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

    // ---------- bounded views ----------

    fn view_revision(&self, st: &St, tables: &[&str], scope: &str) -> R<String> {
        let mut parts = vec![self.home.to_string_lossy().into_owned(), scope.to_string()];
        for name in std::iter::once(&"epoch").chain(tables.iter()) {
            let revisions = if accounts::TABLES.contains(name) {
                "global.view_revisions"
            } else {
                "view_revisions"
            };
            let value: i64 = st.db.query_row(
                &format!("SELECT value FROM {revisions} WHERE name=?1"),
                [name],
                |r| r.get(0),
            )?;
            parts.push(format!("{name}:{value}"));
        }
        Ok(fingerprint(parts))
    }

    #[allow(clippy::too_many_arguments)] // SQL bindings and snapshot scope stay explicit.
    fn select_page(
        &self,
        st: &St,
        q: &PageQuery,
        tables: &[&str],
        scope: &str,
        sql: &str,
        args: &[rusqlite::types::Value],
        snapshot: bool,
    ) -> R<SelectedPage> {
        q.validate()?;
        let revision = self.view_revision(st, tables, scope)?;
        let unchanged = if snapshot {
            q.snapshot(&revision)?
        } else {
            q.since
                .as_deref()
                .filter(|v| *v == revision)
                .map(|_| json!({"unchanged":true,"revision":revision}))
        };
        if let Some(value) = unchanged {
            return Ok(SelectedPage {
                project_key: self.project_key().map(str::to_owned),
                unchanged: Some(value),
                items: vec![],
                through: 0,
                total: 0,
                revision,
            });
        }
        let ceiling = q
            .through
            .map(|id| format!("WHERE id<={id}"))
            .unwrap_or_default();
        let (latest, total): (i64, i64) = st.db.query_row(
            &format!("SELECT coalesce(max(id),0),count(*) FROM ({sql}) {ceiling}"),
            rusqlite::params_from_iter(args),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let through = q.through.unwrap_or(latest);
        let before = q
            .before
            .map(|id| format!(" AND id<{id}"))
            .unwrap_or_default();
        let after = q
            .after
            .map(|id| format!(" AND id>{id}"))
            .unwrap_or_default();
        let order = if q.ascending() { "ASC" } else { "DESC" };
        let items = rows(
            &st.db,
            &format!(
                "SELECT * FROM ({sql}) WHERE id<={through}{before}{after} ORDER BY id {order} LIMIT {}",
                q.limit + 1
            ),
            rusqlite::params_from_iter(args),
        )?;
        Ok(SelectedPage {
            project_key: self.project_key().map(str::to_owned),
            unchanged: None,
            items,
            through,
            total,
            revision,
        })
    }

    const OWNER_RECEIVED_MESSAGES: &str =
        "SELECT t.project,m.thread_id,m.id FROM threads t JOIN members b ON b.thread_id=t.id AND b.agent_id=0
         JOIN messages m ON m.thread_id=t.id WHERE m.sender<>0
         AND EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=t.id AND i.agent_id=0
           AND m.id>i.start_after AND (i.end_after IS NULL OR m.id<=i.end_after))";

    const CONFIG_NAME_SQL: &str = "CASE WHEN p.custom IS NOT NULL THEN 'Custom' WHEN p.config=1 THEN 'Default' ELSE c.name END";

    fn project_sql() -> String {
        format!("SELECT p.id,p.name,p.path,CASE WHEN p.custom IS NULL THEN p.config END config,
          {} config_name,
          (SELECT count(*) FROM agents a WHERE a.project=p.id) agents,
          (SELECT count(*) FROM agents a WHERE a.project=p.id AND a.state IN ('working','idle')) active,
          (SELECT count(*) FROM ({}) m LEFT JOIN user_reads r ON r.thread_id=m.thread_id
           WHERE m.project=p.id AND m.id>coalesce(r.message_id,0)) unread
         FROM projects p LEFT JOIN global.configs c ON c.id=p.config", Self::CONFIG_NAME_SQL, Self::OWNER_RECEIVED_MESSAGES)
    }

    pub(crate) fn workspace_config(st: &St) -> R<(Option<String>, Option<String>)> {
        let sql = format!(
            "SELECT CASE WHEN p.custom IS NOT NULL THEN NULL
                         WHEN p.config=1 THEN 'default' ELSE c.uuid END, {}
             FROM projects p LEFT JOIN global.configs c ON c.id=p.config
             WHERE p.id=1 AND (p.custom IS NOT NULL OR p.config IS NULL OR p.config=1 OR c.id IS NOT NULL)",
            Self::CONFIG_NAME_SQL
        );
        st.db
            .prepare_cached(&sql)?
            .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?
            .ok_or_else(|| not_found("no saved configuration"))
    }

    /// Each workspace engine contains one project. Polls read revision counters;
    /// a message never forces a rescan of agents, or vice versa.
    pub(crate) fn dashboard_counts(&self) -> R<(Value, i64, bool)> {
        self.dashboard_counts_locked(&self.lock())
    }

    pub(crate) fn dashboard_counts_locked(&self, st: &St) -> R<(Value, i64, bool)> {
        let (agents_version, unread_version): (i64, i64) = st.db.prepare_cached(
            "SELECT (SELECT value FROM view_revisions WHERE name='agents'), sum(value)
             FROM view_revisions WHERE name IN ('threads','messages','members','member_intervals','user_reads')",
        )?.query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut cache = self
            .dashboard_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if cache.agents.as_ref().map(|(version, _)| *version) != Some(agents_version) {
            let counts = rows(&st.db, &format!(
                "SELECT count(*) agents, count(*) FILTER (WHERE state='working') working,
                 count(*) FILTER (WHERE state='idle') idle, count(*) FILTER (WHERE state='paused') paused,
                 count(*) FILTER (WHERE state='crashed') crashed,
                 count(*) FILTER (WHERE {PAUSE_ELIGIBLE}) pause_eligible,
                 count(*) FILTER (WHERE {RESUME_ELIGIBLE}) resume_eligible,
                 count(*) FILTER (WHERE {RESTART_PAUSED}) restart_paused FROM agents"
            ), [])?.pop().unwrap();
            cache.agents = Some((agents_version, counts));
        }
        if cache.unread.map(|(version, _)| version) != Some(unread_version) {
            let unread = st.db.query_row(
                &format!("SELECT unread FROM ({}) WHERE id=1", Self::project_sql()),
                [],
                |r| r.get(0),
            )?;
            cache.unread = Some((unread_version, unread));
        }
        Ok((
            cache.agents.as_ref().unwrap().1.clone(),
            cache.unread.unwrap().1,
            st.starts_held,
        ))
    }

    pub fn project_view(&self, id: i64) -> R<Value> {
        rows(
            &self.lock().db,
            &format!("{} WHERE p.id=?1", Self::project_sql()),
            [id],
        )?
        .pop()
        .ok_or_else(|| not_found(format!("no project {id}")))
    }

    pub(crate) fn project_revision(&self) -> R<String> {
        let st = self.lock();
        self.view_revision(
            &st,
            &[
                "projects",
                "configs",
                "project_counts",
                "threads",
                "messages",
                "members",
                "member_intervals",
                "user_reads",
            ],
            "project-summary",
        )
    }

    pub fn projects_page(&self, q: PageQuery) -> R<Value> {
        let st = self.lock();
        self.select_page(
            &st,
            &q,
            &[
                "projects",
                "configs",
                "agents",
                "threads",
                "messages",
                "members",
                "member_intervals",
                "user_reads",
            ],
            "projects",
            &Self::project_sql(),
            &[],
            true,
        )?
        .finish(&q)
    }

    #[cfg(test)]
    pub fn agents_page(&self, project: Option<i64>, group: Option<&str>, q: PageQuery) -> R<Value> {
        self.filtered_agents_page(
            project,
            AgentFilter {
                group,
                ..AgentFilter::default()
            },
            q,
        )
    }

    fn agent_runtime_revision(st: &St) -> String {
        let mut stopping: Vec<i64> = st
            .stopping_agents
            .iter()
            .copied()
            .chain(
                st.procs
                    .iter()
                    .filter(|(_, p)| p.stopping)
                    .map(|(id, _)| *id),
            )
            .collect();
        stopping.sort_unstable();
        stopping.dedup();
        let mut waiting: Vec<_> = st
            .waiting_updates
            .iter()
            .map(|(id, wait)| (*id, format!("{wait:?}")))
            .collect();
        waiting.sort_unstable();
        fingerprint(format!("{stopping:?}:{waiting:?}"))
    }

    fn agent_scope(
        st: &St,
        project: Option<i64>,
        category: &str,
        query: &ParsedAgentQuery,
    ) -> String {
        format!(
            "agents:{project:?}:{category}:{}:{}",
            query.scope(),
            Self::agent_runtime_revision(st)
        )
    }

    fn agent_source(st: &St, predicate: &str) -> String {
        let mut stopping: Vec<i64> = st
            .stopping_agents
            .iter()
            .copied()
            .chain(
                st.procs
                    .iter()
                    .filter(|(_, p)| p.stopping)
                    .map(|(id, _)| *id),
            )
            .collect();
        stopping.sort_unstable();
        stopping.dedup();
        let stopping = if stopping.is_empty() {
            "0".into()
        } else {
            format!(
                "a.id IN ({})",
                stopping
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            )
        };
        format!("SELECT a.*,{stopping} stopping,
          a.state IN ('working','idle') is_active,
          (a.state IN ('paused','crashed') OR {stopping} OR a.wake_queued_at IS NOT NULL OR EXISTS(SELECT 1 FROM agent_starts s WHERE s.agent_id=a.id)) needs_attention,
          a.state IN ('done','closed','replaced') is_finished
          FROM agents a WHERE (?1 IS NULL OR a.project=?1) AND ({predicate})")
    }

    fn agent_counts(st: &St, project: Option<i64>, query: &ParsedAgentQuery) -> R<Value> {
        let (predicate, params) = query.compile(project);
        let states = STATES
            .iter()
            .map(|state| format!("coalesce(sum(state='{state}'),0) \"{state}\""))
            .collect::<Vec<_>>()
            .join(",");
        Ok(rows(&st.db, &format!("SELECT count(*) \"all\",coalesce(sum(is_active),0) active,coalesce(sum(needs_attention),0) attention,coalesce(sum(is_finished),0) finished,{states} FROM ({})", Self::agent_source(st, &predicate)), rusqlite::params_from_iter(params))?.remove(0))
    }

    pub fn filtered_agents_page(
        &self,
        project: Option<i64>,
        filters: AgentFilter<'_>,
        q: PageQuery,
    ) -> R<Value> {
        let query = filters.normalized()?;
        let predicate = match filters.category {
            "all" => "1",
            "active" => "is_active",
            "attention" => "needs_attention",
            "finished" => "is_finished",
            "working" => "state='working'",
            "idle" => "state='idle'",
            "paused" => "state='paused'",
            "crashed" => "state='crashed'",
            "done" => "state='done'",
            "closed" => "state='closed'",
            "replaced" => "state='replaced'",
            _ => unreachable!(),
        };
        let mut st = self.lock();
        st.atomic(|st| {
        let (condition, args) = query.compile(project);
        let sql=format!("SELECT id,project,name,grp \"group\",harness,model,effort,state,status_text status,substr(task,1,400) task_preview,
          substr(problem,1,400) problem_preview,problem IS NOT NULL has_problem,
          (state='crashed' AND EXISTS(SELECT 1 FROM agent_failures f WHERE f.agent_id=id AND json_extract(f.details,'$.kind')='model_unavailable')) model_unavailable,launched_by,launched_at,
          pause_reason,paused_by,paused_at,done_req,turns,ended_at,wake_queued_at,wake_why wake_reason
          FROM ({}) WHERE {predicate}", Self::agent_source(st, &condition));
        let mut page = self.select_page(
            st,
            &q,
            &[
                "agents",
                "agent_token_usage",
                "context_observations",
                "locks",
                "agent_handoffs",
                "agent_starts",
                "agent_failures",
                "events",
            ],
            &Self::agent_scope(st, project, filters.category, &query),
            &sql,
            &args,
            true,
        )?;
        for item in &mut page.items {
            tokens::attach(st, item)?;
            item["locks"] = json!(st.held_by(item["id"].as_i64().unwrap())?);
            Self::replacement_fields(st, item)?;
            let waiting = st.waiting_updates.get(&item["id"].as_i64().unwrap());
            item["is_waiting"] = json!(waiting.is_some());
            item["waiting"] = waiting.map(Waiting::view).unwrap_or(Value::Null);
        }
        let counts = Self::agent_counts(st, project, &query)?;
        let project_total: i64 = st.db.query_row("SELECT count(*) FROM agents WHERE ?1 IS NULL OR project=?1", [project], |r| r.get(0))?;
        let event_cursor: i64 = st.db.query_row("SELECT coalesce(max(id),0) FROM events", [], |r| r.get(0))?;
        page.finish_with(&q, &json!({"counts":counts,"project_total":project_total,"event_cursor":event_cursor}))
        })
    }

    #[cfg(test)]
    pub fn threads_page(
        &self,
        project: Option<i64>,
        agent: Option<i64>,
        viewer: Option<i64>,
        q: PageQuery,
    ) -> R<Value> {
        let st = self.lock();
        let project = Self::viewer_project(&st, project, viewer)?;
        if agent.is_some_and(|id| id < 0) {
            return Err(bad("agent must be 0 (user) or a positive agent ID"));
        }
        if let Some(id) = agent.filter(|id| *id > 0) {
            let member_project = st.agent(id)?.project;
            if project.is_some_and(|project| project != member_project) {
                return Err(bad("agent is in another project"));
            }
        }
        let sql=format!("SELECT t.id,t.project,t.title,t.created_by,t.created_at,
          (SELECT count(*) FROM messages m WHERE m.thread_id=t.id) messages,
          (SELECT max(at) FROM messages m WHERE m.thread_id=t.id) last_at
          FROM threads t WHERE (?1 IS NULL OR t.project=?1) AND (?2 IS NULL OR EXISTS(SELECT 1 FROM members b WHERE b.thread_id=t.id AND b.agent_id=?2)) AND {}",Self::thread_visible_sql("t.id","?3"));
        let mut page = self.select_page(
            &st,
            &q,
            &[
                "threads",
                "messages",
                "members",
                "thread_filters",
                "thread_access",
                "closed_threads",
                "thread_owners",
                "thread_exclusions",
                "user_reads",
                "member_intervals",
            ],
            &format!("threads:{project:?}:{agent:?}:{}", viewer.unwrap_or(0)),
            &sql,
            &[project.into(), agent.into(), viewer.unwrap_or(0).into()],
            true,
        )?;
        for item in &mut page.items {
            let tid = item["id"].as_i64().unwrap();
            item["unread"] = json!(Self::user_unread(&st, tid)?);
            let ids = rows(
                &st.db,
                "SELECT agent_id id FROM members WHERE thread_id=?1 ORDER BY agent_id",
                [tid],
            )?;
            item["members"] = json!(ids.iter().map(|v| v["id"].clone()).collect::<Vec<_>>());
            item["user_member"] = json!(ids.iter().any(|v| v["id"] == 0));
            item["watch"] = Self::thread_watch(&st, tid)?;
            Self::attach_thread_access(&st, item)?;
        }
        page.finish(&q)
    }

    fn lock_sql() -> &'static str {
        "SELECT l.rowid id,l.project,l.name,l.about,l.holder,a.name holder_name,a.state holder_state,
         l.acquired_at,l.expires_at,coalesce(c.disabled,0) disabled,d.actor disabled_by,d.at disabled_at
         FROM locks l LEFT JOIN agents a ON a.id=l.holder LEFT JOIN lock_controls c ON c.project=l.project AND c.name=l.name
         LEFT JOIN events d ON c.disabled=1 AND d.id=c.generation AND d.project=l.project AND d.lock=l.name
            AND d.kind='lock.disabled' AND json_extract(d.details,'$.global')=0"
    }

    fn attach_queue(st: &St, item: &mut Value) {
        item["disabled"] = json!(item["disabled"] == 1);
        let key = (
            item["project"].as_i64().unwrap(),
            item["name"].as_str().unwrap().to_string(),
        );
        item["queue"] = json!(st.queues.get(&key).cloned().unwrap_or_default());
        item["holder_stopping"] = json!(
            item["holder"]
                .as_i64()
                .is_some_and(|id| st.stopping_agents.contains(&id)
                    || st.procs.get(&id).is_some_and(|p| p.stopping))
        );
    }

    pub fn lock_view(&self, lookup: LockLookup, project: Option<i64>) -> R<Value> {
        let st = self.lock();
        let (column, key) = lookup.sql_key();
        let mut item = rows(
            &st.db,
            &format!(
                "{} WHERE {column}=?1 AND (?2 IS NULL OR l.project=?2)",
                Self::lock_sql()
            ),
            params![key, project],
        )?
        .pop()
        .ok_or_else(|| not_found("no such lock in this project"))?;
        Self::attach_queue(&st, &mut item);
        Ok(item)
    }

    pub fn locks_page(&self, project: Option<i64>, q: PageQuery) -> R<Value> {
        let st = self.lock();
        let mut page = self.select_page(
            &st,
            &q,
            &["locks", "lock_controls", "agents"],
            &format!(
                "locks:{project:?}:{}",
                fingerprint(format!("{:?}", st.queues))
            ),
            &format!("{} WHERE ?1 IS NULL OR l.project=?1", Self::lock_sql()),
            &[project.into()],
            true,
        )?;
        for item in &mut page.items {
            Self::attach_queue(&st, item);
        }
        page.finish(&q)
    }

    fn config_locked(st: &St, id: i64) -> R<Value> {
        let mut c = if id == 1 {
            json!({"id":1,"name":"Default","settings":Settings::default()})
        } else {
            let mut c = rows(
                &st.db,
                "SELECT id,name,settings FROM global.configs WHERE id=?1",
                [id],
            )?
            .pop()
            .ok_or_else(|| not_found(format!("no config {id}")))?;
            c["settings"] = serde_json::from_str(c["settings"].as_str().unwrap())
                .map_err(|_| bad("invalid saved settings"))?;
            c
        };
        c["projects"] = json!(
            rows(
                &st.db,
                "SELECT id FROM projects WHERE config=?1 AND custom IS NULL ORDER BY id",
                [id]
            )?
            .iter()
            .map(|r| r["id"].clone())
            .collect::<Vec<_>>()
        );
        Ok(c)
    }

    pub fn config_view(&self, id: i64) -> R<Value> {
        Self::config_locked(&self.lock(), id)
    }

    pub fn configs_page(&self, q: PageQuery) -> R<Value> {
        let st = self.lock();
        let sql = "SELECT 1 id,'Default' name UNION ALL SELECT id,name FROM global.configs";
        let mut page =
            self.select_page(&st, &q, &["configs", "projects"], "configs", sql, &[], true)?;
        for item in &mut page.items {
            *item = Self::config_locked(&st, item["id"].as_i64().unwrap())?;
        }
        page.finish(&q)
    }

    pub fn activity_page(
        &self,
        project: Option<i64>,
        q: PageQuery,
        viewer: Option<i64>,
    ) -> R<Value> {
        let st = self.lock();
        let project = Self::viewer_project(&st, project, viewer)?;
        let mut page = self.select_page(
            &st,
            &q,
            &["activity"],
            &format!("activity:{project:?}"),
            "SELECT id,project,at,actor,CASE WHEN length(CAST(what AS BLOB))>?2 THEN NULL ELSE what END what,
             length(CAST(what AS BLOB))>?2 truncated FROM activity WHERE ?1 IS NULL OR project IS NULL OR project=?1",
            &[project.into(), q.max_bytes.into()],
            false,
        )?;
        for item in &mut page.items {
            if item["truncated"] == 0 {
                item.as_object_mut().unwrap().remove("truncated");
            } else {
                item["truncated"] = json!(true);
            }
        }
        page.finish(&q)
    }

    pub fn activity_view(&self, id: i64, project: Option<i64>, viewer: Option<i64>) -> R<Value> {
        let st = self.lock();
        let project = Self::viewer_project(&st, project, viewer)?;
        rows(&st.db,"SELECT id,project,at,actor,what FROM activity WHERE id=?1 AND (?2 IS NULL OR project IS NULL OR project=?2)",params![id,project])?.pop().ok_or_else(||not_found(format!("no activity {id}")))
    }

    pub fn notices_page(&self, agent: i64, q: PageQuery) -> R<Value> {
        let st = self.lock();
        st.agent(agent)?;
        let mut page = self.select_page(
            &st,
            &q,
            &["notices"],
            &format!("notices:{agent}"),
            "SELECT id,CASE WHEN length(CAST(text AS BLOB))>?2 THEN NULL ELSE text END text,
             shown,length(CAST(text AS BLOB))>?2 truncated FROM notices WHERE agent_id=?1",
            &[agent.into(), q.max_bytes.into()],
            false,
        )?;
        for item in &mut page.items {
            if item["truncated"] == 0 {
                item.as_object_mut().unwrap().remove("truncated");
            } else {
                item["truncated"] = json!(true);
            }
        }
        page.finish(&q)
    }

    pub fn notice_view(&self, agent: i64, id: i64) -> R<Value> {
        let st = self.lock();
        st.agent(agent)?;
        rows(
            &st.db,
            "SELECT id,text,shown FROM notices WHERE agent_id=?1 AND id=?2",
            params![agent, id],
        )?
        .pop()
        .ok_or_else(|| not_found(format!("no notice {id} for agent {agent}")))
    }

    pub fn receipt_view(&self, id: i64, agent: Option<i64>) -> R<Value> {
        let st = self.lock();
        let project = agent
            .filter(|a| *a > 0)
            .map(|a| st.agent(a).map(|a| a.project))
            .transpose()?;
        Self::event_rows(&st,&format!("SELECT * FROM events WHERE id=?1 AND kind='command.receipt' AND (?2 IS NULL OR project=?2) AND (thread IS NULL OR {})",Self::thread_visible_sql("events.thread","?3")),params![id,project,agent.unwrap_or(0)])?.pop().ok_or_else(||not_found(format!("no receipt {id}")))
    }

    /// A large mutation result is retained, not truncated into a receipt that
    /// encourages replaying a successful command. Only reads retrieve details.
    pub fn compact_receipt(
        &self,
        value: Value,
        agent: Option<i64>,
        project: Option<i64>,
        thread: Option<i64>,
    ) -> Value {
        if value.to_string().len() <= 16000 {
            return value;
        }
        let st = self.lock();
        let project = project
            .or_else(|| {
                agent
                    .filter(|a| *a > 0)
                    .and_then(|a| st.agent(a).ok().map(|a| a.project))
            })
            .or_else(|| thread.and_then(|t| Self::thread_project(&st, t).ok()));
        let mut result = json!({"result_truncated":true,"counts":{}});
        for (key, item) in value.as_object().into_iter().flatten() {
            if let Some(items) = item.as_array() {
                result["counts"][key] = json!(items.len());
                // Samples are explicit; complete warnings and recipient results
                // remain in the immutable event, even if one item alone is huge.
                let mut sample = Vec::new();
                for item in items.iter().take(10) {
                    sample.push(item.clone());
                    if json!(sample).to_string().len() > 1024 {
                        sample.pop();
                        break;
                    }
                }
                result[key] = json!(sample);
            } else if item.to_string().len() < 1024 {
                result[key] = item.clone();
            }
        }
        let global = project.is_none();
        let project = project.or_else(|| {
            st.db
                .query_row("SELECT id FROM projects ORDER BY id LIMIT 1", [], |r| {
                    r.get(0)
                })
                .ok()
        });
        let stored = project
            .ok_or_else(|| bad("receipt project unavailable"))
            .and_then(|p| {
                st.event(
                    p,
                    agent,
                    thread,
                    "command.receipt",
                    &who(agent.unwrap_or(0)),
                    json!({"response":value,"global":global}),
                )?;
                Ok(st.db.last_insert_rowid())
            });
        match stored {
            Ok(id) => {
                result["receipt_event"] = json!(id);
                if let Some(project) = self.project_key() {
                    result["receipt_path"] = json!(format!("/p/{project}/receipts/{id}"));
                }
            }
            Err(error) => {
                result["receipt_error"] = json!(format!(
                    "Action completed, but its full receipt could not be saved: {}. Inspect current state before any retry.",
                    error.1.chars().take(300).collect::<String>()
                ))
            }
        }
        result
    }

    fn project_resource_counts(st: &St, project: i64) -> R<Value> {
        let (held, locks): (i64, i64) = st.db.query_row(
            "SELECT count(holder), count(*) FROM locks WHERE project=?1",
            [project],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(json!({"locks":{"held":held,"total":locks}}))
    }

    pub fn overview(&self, project: Option<i64>, since: Option<&str>) -> R<Value> {
        let st = self.lock();
        let current = if let Some(id) = project {
            rows(
                &st.db,
                &format!("{} WHERE p.id=?1", Self::project_sql()),
                [id],
            )?
            .pop()
        } else {
            None
        };
        let current = match current {
            Some(p) => Some(p),
            None => rows(
                &st.db,
                &format!("{} ORDER BY p.name,p.id LIMIT 1", Self::project_sql()),
                [],
            )?
            .pop(),
        };
        let pid = current.as_ref().and_then(|p| p["id"].as_i64());
        let mut revisions = serde_json::Map::new();
        for (name, tables) in [
            (
                "projects",
                vec![
                    "projects",
                    "configs",
                    "agents",
                    "threads",
                    "messages",
                    "members",
                    "member_intervals",
                    "user_reads",
                ],
            ),
            ("configs", vec!["configs", "projects"]),
            ("settings", vec!["configs", "projects"]),
            ("global_settings", vec!["global_settings"]),
            (
                "agents",
                vec![
                    "agents",
                    "agent_token_usage",
                    "context_observations",
                    "locks",
                    "agent_handoffs",
                    "agent_starts",
                    "agent_failures",
                    "events",
                ],
            ),
            (
                "threads",
                vec![
                    "threads",
                    "messages",
                    "members",
                    "thread_filters",
                    "thread_access",
                    "closed_threads",
                    "thread_owners",
                    "thread_exclusions",
                    "user_reads",
                    "member_intervals",
                ],
            ),
            ("locks", vec!["locks", "lock_controls", "agents"]),
            ("activity", vec!["activity"]),
        ] {
            let scope = match name {
                "projects" | "configs" => name.to_string(),
                "agents" => Self::agent_scope(&st, pid, "all", &ParsedAgentQuery::default()),
                "threads" => format!("threads:{pid:?}:None:0"),
                "locks" => format!("locks:{pid:?}:{}", fingerprint(format!("{:?}", st.queues))),
                "activity" => format!("activity:{pid:?}"),
                _ => format!("{name}:{pid:?}"),
            };
            revisions.insert(
                name.into(),
                json!(self.view_revision(&st, &tables, &scope)?),
            );
        }
        let revision = self.view_revision(
            &st,
            &[
                "projects",
                "configs",
                "global_settings",
                "agents",
                "agent_token_usage",
                "context_observations",
                "agent_failures",
                "threads",
                "messages",
                "members",
                "member_intervals",
                "user_reads",
                "locks",
                "lock_controls",
                "thread_access",
                "closed_threads",
                "thread_owners",
                "thread_exclusions",
                "activity",
                "usage",
                "usage_checks",
                "agent_handoffs",
                "agent_starts",
            ],
            &format!(
                "overview:{project:?}:{}:{}",
                fingerprint(format!("{:?}", st.queues)),
                Self::agent_runtime_revision(&st)
            ),
        )?;
        if since == Some(revision.as_str()) {
            return Ok(json!({"unchanged":true,"revision":revision}));
        }
        let unread_total: i64 = st.db.query_row(
            &format!("SELECT count(*) FROM ({}) m LEFT JOIN user_reads r ON r.thread_id=m.thread_id WHERE m.id>coalesce(r.message_id,0)", Self::OWNER_RECEIVED_MESSAGES),
            [], |r| r.get(0),
        )?;
        let s = st.settings_for(pid);
        let global_actions = Self::action_counts(&st, None)?;
        let project_actions = match pid {
            Some(pid) => Self::action_counts(&st, Some(pid))?,
            None => json!({"pause_eligible":0,"resume_eligible":0,"restart_paused":0}),
        };
        let agent_counts = Self::agent_counts(&st, pid, &ParsedAgentQuery::default())?;
        let resources = pid
            .map(|id| Self::project_resource_counts(&st, id))
            .transpose()?;
        let (total, per) = st.active_counts(pid)?;
        let mut limits = Self::account_readings(&st)?;
        limits["limits"] = json!(s.limits);
        limits["active"] = json!({"total":total,"per_harness":per});
        limits["text"] = json!(st.limits_text(pid)?);
        Ok(
            json!({"url":self.url,"project":current,"unread_total":unread_total,"restart_paused":global_actions["restart_paused"],"resume_eligible":global_actions["resume_eligible"],"pause_eligible":global_actions["pause_eligible"],"project_actions":project_actions,"agent_counts":agent_counts,"resource_counts":resources,"limits":limits,"revisions":revisions,"revision":revision}),
        )
    }

    pub fn thread_page(&self, tid: i64, agent: Option<i64>, mut q: PageQuery) -> R<Value> {
        q.validate()?;
        let st = self.lock();
        let actor = agent.unwrap_or(0);
        Self::require_thread_read(&st, tid, actor)?;
        let mut t = rows(
            &st.db,
            "SELECT id,project,title,created_by,created_at FROM threads WHERE id=?1",
            [tid],
        )?
        .remove(0);
        Self::attach_thread_access(&st, &mut t)?;
        t["members"] = json!(
            rows(
                &st.db,
                "SELECT agent_id id FROM members WHERE thread_id=?1 ORDER BY agent_id",
                [tid]
            )?
            .iter()
            .map(|v| v["id"].clone())
            .collect::<Vec<_>>()
        );
        t["watch"] = Self::thread_watch(&st, tid)?;
        let read = Self::user_read_cursor(&st, tid)?;
        let latest: i64 = st.db.query_row(
            "SELECT coalesce(max(id),0) FROM messages WHERE thread_id=?1",
            [tid],
            |r| r.get(0),
        )?;
        t["latest_message"] = json!(latest);
        t["last_read"] = json!(read);
        t["unread"] = json!(Self::user_unread(&st, tid)?);
        let first_unread: Option<i64> = if actor == 0 {
            st.db.query_row("SELECT min(m.id) FROM messages m JOIN members b ON b.thread_id=m.thread_id AND b.agent_id=0 WHERE m.thread_id=?1 AND m.sender<>0 AND m.id>?2 AND EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=m.thread_id AND i.agent_id=0 AND m.id>i.start_after AND (i.end_after IS NULL OR m.id<=i.end_after))",params![tid,read],|r|r.get(0))?
        } else {
            None
        };
        let catchup = q.before.is_none() && q.after.is_none() && first_unread.is_some();
        let since = q.since.take();
        if catchup {
            q.after = Some(first_unread.unwrap() - 1);
        }
        let sql = format!(
            "SELECT id,thread_id thread,sender,at,CASE WHEN length(CAST(text AS BLOB))>{} THEN NULL ELSE text END text,length(CAST(text AS BLOB))>{} truncated FROM messages WHERE thread_id=?1",
            q.max_bytes, q.max_bytes
        );
        let mut page = self.select_page(
            &st,
            &q,
            Self::message_page_tables(actor),
            &format!("messages:{tid}:{actor}"),
            &sql,
            &[tid.into()],
            false,
        )?;
        if since.as_deref() == Some(page.revision.as_str()) {
            page.unchanged = Some(json!({"unchanged":true,"revision":page.revision}));
            page.items.clear();
        }
        for item in &mut page.items {
            if item["truncated"] == 0 {
                item.as_object_mut().unwrap().remove("truncated");
            } else {
                item["truncated"] = json!(true);
            }
            Self::message_context(&st, item, Some(actor))?;
        }
        t["catchup"] = json!(catchup);
        Self::attach_thread_history(&st, tid, &mut t)?;
        t = self.public_value(t);
        // Reserve the serialized outer fields. Trim optional history before
        // allowing it to crowd the first message off a normal page.
        let overhead = |v: &Value| v.to_string().len() + r#","messages":"#.len();
        let first_size = page.items.first().map_or(0, |v| v.to_string().len());
        let mut available = (q.max_bytes as usize).saturating_sub(overhead(&t));
        if available < first_size + 256 && t["events"].as_array().is_some_and(|v| !v.is_empty()) {
            t["events"] = json!([]);
            t["events_more"] = json!(true);
            available = (q.max_bytes as usize).saturating_sub(overhead(&t));
        }
        // If metadata alone overflows, retain versioned chunk access.
        if available >= 512 {
            q.max_bytes = available as i64;
        }
        t["messages"] = page.finish(&q)?;
        Ok(t)
    }

    pub fn messages_page(&self, tid: i64, agent: Option<i64>, q: PageQuery) -> R<Value> {
        q.validate()?;
        let st = self.lock();
        let actor = agent.unwrap_or(0);
        Self::require_thread_read(&st, tid, actor)?;
        let sql = format!(
            "SELECT id,thread_id thread,sender,at,CASE WHEN length(CAST(text AS BLOB))>{} THEN NULL ELSE text END text,length(CAST(text AS BLOB))>{} truncated FROM messages WHERE thread_id=?1",
            q.max_bytes, q.max_bytes
        );
        let mut page = self.select_page(
            &st,
            &q,
            Self::message_page_tables(actor),
            &format!("messages:{tid}:{actor}"),
            &sql,
            &[tid.into()],
            false,
        )?;
        for item in &mut page.items {
            if item["truncated"] == 0 {
                item.as_object_mut().unwrap().remove("truncated");
            } else {
                item["truncated"] = json!(true);
            }
            Self::message_context(&st, item, Some(actor))?;
        }
        page.finish(&q)
    }

    pub fn thread_metadata(&self, tid: i64, agent: Option<i64>) -> R<Value> {
        let st = self.lock();
        Self::require_thread_read(&st, tid, agent.unwrap_or(0))?;
        let mut t = rows(
            &st.db,
            "SELECT id,project,title,created_by,created_at FROM threads WHERE id=?1",
            [tid],
        )?
        .remove(0);
        Self::attach_thread_access(&st, &mut t)?;
        t["members"] = json!(
            rows(
                &st.db,
                "SELECT agent_id id FROM members WHERE thread_id=?1 ORDER BY agent_id",
                [tid]
            )?
            .iter()
            .map(|v| v["id"].clone())
            .collect::<Vec<_>>()
        );
        t["watch"] = Self::thread_watch(&st, tid)?;
        t["excluded_members"] = json!(
            rows(
                &st.db,
                "SELECT agent_id id FROM thread_exclusions WHERE thread_id=?1 ORDER BY agent_id",
                [tid]
            )?
            .iter()
            .map(|v| v["id"].clone())
            .collect::<Vec<_>>()
        );
        Self::attach_thread_history(&st, tid, &mut t)?;
        let read = Self::user_read_cursor(&st, tid)?;
        t["last_read"] = json!(read);
        t["unread"] = json!(Self::user_unread(&st, tid)?);
        t["latest_message"] = json!(st.db.query_row(
            "SELECT coalesce(max(id),0) FROM messages WHERE thread_id=?1",
            [tid],
            |r| r.get::<_, i64>(0)
        )?);
        t["first_unread"]=json!(st.db.query_row("SELECT min(m.id) FROM messages m JOIN members b ON b.thread_id=m.thread_id AND b.agent_id=0 WHERE m.thread_id=?1 AND m.sender<>0 AND m.id>?2 AND EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=m.thread_id AND i.agent_id=0 AND m.id>i.start_after AND (i.end_after IS NULL OR m.id<=i.end_after))",params![tid,read],|r|r.get::<_,Option<i64>>(0))?);
        Ok(t)
    }

    pub fn inbox_page(&self, agent: i64, mark: &str, mut q: PageQuery) -> R<Value> {
        q.validate()?;
        let st = self.lock();
        st.agent(agent)?;
        let mark = parse_mark(mark)?;
        let revision = self.view_revision(
            &st,
            &["messages", "marks", "member_intervals", "thread_access"],
            &format!("inbox:{agent}:{mark}"),
        )?;
        if let Some(unchanged) = q.snapshot(&revision)? {
            return Ok(unchanged);
        }
        q.since = None;
        // Inbox starts at the oldest item so a bounded default cannot hide an
        // earlier outstanding task. Zero is an internal initial cursor only.
        if q.before.is_none() && q.after.is_none() {
            q.after = Some(0);
        }
        let sql=format!("SELECT m.id,m.thread_id thread,t.title,m.sender,m.at,coalesce(k.mark,'new') mark,
            CASE WHEN length(CAST(m.text AS BLOB))>{} THEN NULL ELSE m.text END text,length(CAST(m.text AS BLOB))>{} truncated
            FROM messages m JOIN threads t ON t.id=m.thread_id LEFT JOIN marks k ON k.agent_id=?1 AND k.message_id=m.id
            WHERE EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=m.thread_id AND i.agent_id=?1)
              AND (NOT EXISTS(SELECT 1 FROM thread_access p WHERE p.thread_id=t.id AND p.private=1) OR EXISTS(SELECT 1 FROM members b WHERE b.thread_id=t.id AND b.agent_id=?1))
              AND m.sender<>?1 AND coalesce(k.mark,'new')=?2",q.max_bytes,q.max_bytes);
        let mut page = self.select_page(
            &st,
            &q,
            &["messages", "marks", "member_intervals", "thread_access"],
            &format!("inbox:{agent}:{mark}"),
            &sql,
            &[agent.into(), mark.to_string().into()],
            true,
        )?;
        for item in &mut page.items {
            if item["truncated"] == 0 {
                item.as_object_mut().unwrap().remove("truncated");
            } else {
                item["truncated"] = json!(true);
            }
            Self::message_context(&st, item, Some(agent))?;
        }
        page.finish(&q)
    }

    /// Confirm only complete inbox bodies after the HTTP response was written.
    pub(crate) fn confirm_inbox_read(&self, agent: i64, delivered: &[(i64, i64)]) -> R<()> {
        if delivered.is_empty() {
            return Ok(());
        }
        let mut st = self.lock();
        st.atomic(|st| {
            let ids = delivered.iter().map(|(_,mid)|mid.to_string()).collect::<Vec<_>>().join(",");
            let mut throughs = BTreeMap::new();
            for &(tid, mid) in delivered {
                throughs.entry(tid).and_modify(|v: &mut i64| *v=(*v).max(mid)).or_insert(mid);
            }
            for (tid, through) in throughs {
                let gap: Option<i64> = st.db.query_row(&format!("SELECT min(m.id) FROM messages m JOIN members b ON b.thread_id=m.thread_id AND b.agent_id=?1 WHERE m.thread_id=?2 AND m.sender<>?1 AND m.id>b.last_notified AND m.id<=?3 AND m.id NOT IN ({ids}) AND EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=m.thread_id AND i.agent_id=?1 AND m.id>i.start_after AND (i.end_after IS NULL OR m.id<=i.end_after))"),params![agent,tid,through],|r|r.get(0))?;
                st.db.execute("UPDATE members SET last_notified=max(last_notified,?3) WHERE agent_id=?1 AND thread_id=?2",params![agent,tid,gap.map_or(through,|id|id-1)])?;
            }
            Ok(())
        })
    }

    // ---------- views ----------

    #[cfg(test)]
    pub fn agents(&self, project: Option<i64>, group: Option<&str>) -> R<Vec<Value>> {
        let st = self.lock();
        Self::agents_locked(&st, project, group)
    }

    #[cfg(test)]
    fn agents_locked(st: &St, project: Option<i64>, group: Option<&str>) -> R<Vec<Value>> {
        let mut v = rows(
            &st.db,
            "SELECT id, project, name, grp \"group\", task, harness, model, effort, state, status_text status,
                    session_id session, launched_by, launched_at, pause_reason, paused_by, paused_at, done_req,
                    turns, ended_at, wake_queued_at,
                    wake_why wake_reason, problem
             FROM agents WHERE (?1 IS NULL OR project=?1) AND (?2 IS NULL OR grp=?2) ORDER BY id",
            params![project, group],
        )?;
        for a in &mut v {
            let id = a["id"].as_i64().unwrap();
            tokens::attach(st, a)?;
            a["locks"] = json!(st.held_by(id)?);
        }
        Ok(v)
    }

    #[cfg(test)]
    pub fn agent_view(&self, id: i64) -> R<Value> {
        self.agent_view_for(id, None)
    }

    pub fn agent_view_for(&self, id: i64, agent: Option<i64>) -> R<Value> {
        let st = self.lock();
        let project = st.agent(id)?.project;
        if let Some(a) = agent.filter(|a| *a > 0)
            && st.agent(a)?.project != project
        {
            return Err(bad("agent is in another project"));
        }
        let mut a = rows(&st.db,"SELECT id,project,name,grp \"group\",task,harness,model,effort,state,status_text status,
            session_id session,launched_by,launched_at,pause_reason,paused_by,paused_at,done_req,
            turns,ended_at,wake_queued_at,wake_why wake_reason,problem FROM agents WHERE id=?1",[id])?.remove(0);
        let (launch_count, predecessor): (i64, Option<i64>) = st.db.query_row(
            "SELECT (SELECT count(*) FROM agents WHERE launched_by=?1),
                    (SELECT json_extract(details,'$.predecessor') FROM events
                     WHERE agent=?1 AND kind='agent.replacement' ORDER BY id DESC LIMIT 1)",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        a["launch_count"] = json!(launch_count);
        a["predecessor"] = json!(predecessor);
        tokens::attach(&st, &mut a)?;
        a["failure"] = if a["state"] == "crashed" || a["state"] == "replaced" {
            st.failure_details(id)?
        } else {
            Value::Null
        };
        a["last_output_at"] = json!(
            st.db
                .query_row(
                    "SELECT last_output_at FROM agent_log_state WHERE agent_id=?1",
                    [id],
                    |r| r.get::<_, i64>(0)
                )
                .optional()?
        );
        a["locks"] = json!(st.held_by(id)?);
        let (name, path) = st.project(project)?;
        a["project_name"] = json!(name);
        a["project_path"] = json!(path);
        a["running_configuration"] = json!(
            st.procs
                .get(&id)
                .map(|p| json!({"model":p.model,"effort":p.effort}))
        );
        a["waiting"] = st
            .waiting_updates
            .get(&id)
            .filter(|_| a["state"] == "working")
            .map(Waiting::detail_view)
            .unwrap_or(Value::Null);
        a["subscriptions"] = subscriptions::summaries(&st, id, agent.unwrap_or(0))?;
        let diagnostic_items = Self::event_rows(
            &st,
            "SELECT id,at,kind,details FROM events WHERE agent=?1 AND kind='coordination.suspected-loop' ORDER BY id DESC LIMIT 3",
            [id],
        )?;
        a["diagnostics"] =
            json!({"suspected_loop":!diagnostic_items.is_empty(),"items":diagnostic_items});
        a["subscription_start_error"]=json!(st.db.query_row("SELECT coalesce(error,'Subscription wake startup did not commit') FROM subscription_starts WHERE agent=?1",[id],|r|r.get::<_,String>(0)).optional()?);
        if let Some(max) = st
            .settings_for(Some(project))
            .limits
            .delegated_crash_retries
            && let Some(used) = safeguards::attempts(&st, id)?
        {
            a["delegated_crash_retries"] = json!({"used":used,"limit":max});
        }
        a["retry"] = json!(
            rows(
                &st.db,
                "SELECT source,effort,same_model_attempts,eligible_at,handled,replacement,blocked FROM agent_retries WHERE agent_id=?1",
                [id]
            )?
            .pop()
        );
        a["continuation"] = json!(
            rows(
                &st.db,
                "SELECT text,CASE WHEN attempted=1 THEN 'Start attempt interrupted; waiting to save cancellation' ELSE blocked END blocked FROM agent_continuations WHERE agent_id=?1",
                [id]
            )?
            .pop()
        );
        Self::replacement_fields(&st, &mut a)?;
        a["limits"] = json!(st.limits_text(Some(project))?);
        a["threads"] = json!(rows(
            &st.db,
            &format!(
                "SELECT t.id,t.title FROM threads t JOIN members b ON b.thread_id=t.id WHERE b.agent_id=?1 AND {} ORDER BY t.id",
                Self::thread_visible_sql("t.id", "?2")
            ),
            params![id, agent.unwrap_or(0)]
        )?);
        a["lost_locks"] = json!(rows(
            &st.db,
            "SELECT at, text FROM notices WHERE agent_id=?1 AND text LIKE 'You no longer hold lock %' ORDER BY id DESC LIMIT 20",
            [id],
        )?);
        drop(st);
        // Provider directories can be large. Resolve private paths only for their readers,
        // after releasing the project lock needed by workers and other requests.
        let private = agent.is_none_or(|viewer| viewer == 0 || viewer == id);
        a["activity_command"] = json!(private.then(|| format!("acom log {id}")));
        a["conversation_history"] = if private {
            json!(a["session"].as_str().and_then(|session| {
                crate::harness::history_file(a["harness"].as_str().unwrap(), session)
            }))
        } else {
            Value::Null
        };
        Ok(a)
    }

    fn replacement_fields(st: &St, a: &mut Value) -> R<()> {
        let id = a["id"].as_i64().unwrap();
        a["has_diagnostics"]=json!(st.db.query_row("SELECT EXISTS(SELECT 1 FROM events WHERE agent=?1 AND kind='coordination.suspected-loop')",[id],|r|r.get::<_,bool>(0))?);
        a["stopping"] = json!(
            st.stopping_agents.contains(&id) || st.procs.get(&id).is_some_and(|p| p.stopping)
        );
        a["replacement_request"]=json!(rows(&st.db,"SELECT json_extract(request,'$.harness') harness,json_extract(request,'$.model') model,blocked FROM agent_handoffs WHERE agent_id=?1",[id])?.pop());
        a["replacement_start"]=json!(rows(&st.db,"SELECT predecessor,attempted,CASE WHEN attempted=1 THEN coalesce(blocked,'Startup attempt interrupted; waiting to record failure') ELSE blocked END blocked FROM agent_starts WHERE agent_id=?1 AND predecessor>0",[id])?.pop());
        a["initial_start"]=json!(rows(&st.db,"SELECT attempted,CASE WHEN attempted=1 THEN coalesce(blocked,'Startup attempt interrupted; waiting to record failure') ELSE blocked END blocked FROM agent_starts WHERE agent_id=?1 AND predecessor<=0",[id])?.pop());
        a["replacement"]=json!(rows(&st.db,"SELECT json_extract(details,'$.replacement') id FROM events WHERE agent=?1 AND kind='agent.replaced' ORDER BY id DESC LIMIT 1",[id])?.pop().map(|v|v["id"].clone()));
        a["replacement_pending"] = json!(!a["replacement_request"].is_null());
        a["replacement_start_pending"] = json!(!a["replacement_start"].is_null());
        Ok(())
    }

    #[cfg(test)]
    pub fn threads(&self, project: Option<i64>, agent: Option<i64>) -> R<Vec<Value>> {
        let st = self.lock();
        let mut v = rows(
            &st.db,
            "SELECT t.id, t.project, t.title, t.created_by, t.created_at,
                    (SELECT count(*) FROM messages m WHERE m.thread_id=t.id) messages,
                    (SELECT max(at) FROM messages m WHERE m.thread_id=t.id) last_at
             FROM threads t
             WHERE (?1 IS NULL OR t.project=?1)
               AND (?2 IS NULL OR EXISTS (SELECT 1 FROM members b WHERE b.thread_id=t.id AND b.agent_id=?2))
             ORDER BY coalesce(last_at, t.created_at) DESC",
            params![project, agent],
        )?;
        for t in &mut v {
            Self::attach_thread_access(&st, t)?;
            t["unread"] = json!(Self::user_unread(&st, t["id"].as_i64().unwrap())?);
            let ids = rows(
                &st.db,
                "SELECT agent_id a FROM members WHERE thread_id=?1 ORDER BY agent_id",
                [t["id"].as_i64()],
            )?;
            t["members"] = json!(ids.iter().map(|r| r["a"].clone()).collect::<Vec<_>>());
            t["watch"] = Self::thread_watch(&st, t["id"].as_i64().unwrap())?;
        }
        Ok(v)
    }

    #[cfg(test)]
    pub fn thread(&self, tid: i64) -> R<Value> {
        self.thread_for(tid, Some(0))
    }

    #[cfg(test)]
    pub fn thread_for(&self, tid: i64, agent: Option<i64>) -> R<Value> {
        let st = self.lock();
        let project = Self::thread_project(&st, tid)?;
        if let Some(a) = agent.filter(|a| *a > 0)
            && st.agent(a)?.project != project
        {
            return Err(bad("thread is in another project"));
        }
        let mut t = rows(
            &st.db,
            "SELECT id, project, title, created_by, created_at FROM threads WHERE id=?1",
            [tid],
        )?
        .remove(0);
        Self::attach_thread_access(&st, &mut t)?;
        let ids = rows(
            &st.db,
            "SELECT agent_id a FROM members WHERE thread_id=?1 ORDER BY agent_id",
            [tid],
        )?;
        t["members"] = json!(ids.iter().map(|r| r["a"].clone()).collect::<Vec<_>>());
        let mut messages = rows(
            &st.db,
            "SELECT id,thread_id thread, sender, text, at FROM messages WHERE thread_id=?1 ORDER BY id",
            [tid],
        )?;
        for m in &mut messages {
            Self::message_context(&st, m, agent)?;
        }
        t["messages"] = json!(messages);
        t["watch"] = Self::thread_watch(&st, tid)?;
        Self::attach_thread_history(&st, tid, &mut t)?;
        t["last_read"] = json!(Self::user_read_cursor(&st, tid)?);
        t["unread"] = json!(Self::user_unread(&st, tid)?);
        Ok(t)
    }

    fn user_read_cursor(st: &St, tid: i64) -> R<i64> {
        Ok(st.db.query_row(
            "SELECT coalesce((SELECT message_id FROM user_reads WHERE thread_id=?1),0)",
            [tid],
            |r| r.get(0),
        )?)
    }

    fn user_unread(st: &St, tid: i64) -> R<i64> {
        Ok(st.db.query_row(
            "SELECT count(*) FROM messages m JOIN members b ON b.thread_id=m.thread_id AND b.agent_id=0
             LEFT JOIN user_reads r ON r.thread_id=m.thread_id
             WHERE m.thread_id=?1 AND m.sender<>0 AND m.id>coalesce(r.message_id,0)
               AND EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=m.thread_id AND i.agent_id=0
                 AND m.id>i.start_after AND (i.end_after IS NULL OR m.id<=i.end_after))",
            [tid],
            |r| r.get(0),
        )?)
    }

    /// Acknowledge only the messages actually shown, never a later arrival.
    pub fn read_thread(&self, tid: i64, through: i64) -> R<Value> {
        let st = self.lock();
        Self::thread_project(&st, tid)?;
        let valid: bool = st.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE thread_id=?1 AND id=?2)",
            params![tid, through],
            |r| r.get(0),
        )?;
        if through < 0 || (through != 0 && !valid) {
            return Err(bad("message must be 0 or a message in this thread"));
        }
        st.db.execute(
            "INSERT INTO user_reads(thread_id,message_id) VALUES(?1,?2)
             ON CONFLICT(thread_id) DO UPDATE SET message_id=max(message_id,excluded.message_id)",
            params![tid, through],
        )?;
        Ok(
            json!({ "last_read": Self::user_read_cursor(&st, tid)?, "unread": Self::user_unread(&st, tid)? }),
        )
    }

    #[cfg(test)]
    pub fn message_for(&self, id: i64, agent: Option<i64>) -> R<Value> {
        self.message_for_thread(id, agent, None)
    }

    pub fn message_for_thread(&self, id: i64, agent: Option<i64>, thread: Option<i64>) -> R<Value> {
        let st = self.lock();
        if let Some(thread) = thread {
            if thread <= 0 {
                return Err(bad("thread must be a positive thread ID"));
            }
            Self::require_thread_read(&st, thread, agent.unwrap_or(0))?;
        }
        let mut m=rows(
            &st.db,
            "SELECT m.id, m.thread_id thread, t.title, m.sender, m.text, m.at FROM messages m JOIN threads t ON t.id=m.thread_id WHERE m.id=?1",
            [id],
        )?
        .pop()
        .ok_or_else(|| not_found(format!("no message {id}")))?;
        Self::require_thread_read(&st, m["thread"].as_i64().unwrap(), agent.unwrap_or(0))?;
        if thread.is_some_and(|thread| m["thread"].as_i64() != Some(thread)) {
            return Err(not_found(format!(
                "message {id} is not in thread {}",
                thread.unwrap()
            )));
        }
        Self::message_context(&st, &mut m, Some(agent.unwrap_or(0)))?;
        Ok(m)
    }

    fn thread_watch(st: &St, tid: i64) -> R<Value> {
        let watch: Option<String> = st
            .db
            .query_row(
                "SELECT watch FROM thread_filters WHERE thread_id=?1",
                [tid],
                |r| r.get(0),
            )
            .optional()?;
        Ok(watch
            .map(|s| serde_json::from_str(&s).unwrap_or(json!([])))
            .unwrap_or(json!([])))
    }

    fn message_context(st: &St, m: &mut Value, agent: Option<i64>) -> R<()> {
        let tags = st
            .db
            .prepare_cached("SELECT tag FROM message_tags WHERE message_id=?1 ORDER BY tag")?
            .query_map([m["id"].as_i64().unwrap()], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        if !tags.is_empty() {
            m["tags"] = json!(tags);
        }
        if let Some(a) = agent {
            let mid = m["id"].as_i64().unwrap();
            let tid = m["thread"].as_i64().unwrap();
            let inside: bool = st.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM member_intervals WHERE thread_id=?1 AND agent_id=?2
                AND ?3>start_after AND (end_after IS NULL OR ?3<=end_after))",
                params![tid, a, mid],
                |r| r.get(0),
            )?;
            m["outside_membership"] = json!(!inside);
            if a == 0 && m.get("text").is_some() {
                m["receipts"] = st.receipt_summary(mid, tid, m["sender"].as_i64().unwrap())?;
            }
            if a > 0 {
                let mark: Option<String> = st
                    .db
                    .query_row(
                        "SELECT mark FROM marks WHERE agent_id=?1 AND message_id=?2",
                        params![a, mid],
                        |r| r.get(0),
                    )
                    .optional()?;
                m["mark"] = json!(mark.unwrap_or_else(|| "new".into()));
            }
        }
        Ok(())
    }

    fn event_rows(st: &St, sql: &str, p: impl rusqlite::Params) -> R<Vec<Value>> {
        let mut events = rows(&st.db, sql, p)?;
        for e in &mut events {
            if let Some(s) = e["details"].as_str() {
                e["details"] =
                    serde_json::from_str(s).map_err(|_| bad("invalid saved history details"))?;
            }
        }
        Ok(events)
    }

    pub fn history_event(&self, project: Option<i64>, id: i64, viewer: Option<i64>) -> R<Value> {
        let st = self.lock();
        let project = Self::viewer_project(&st, project, viewer)?;
        Self::event_rows(
            &st,
            &format!("SELECT * FROM events WHERE id=?1 AND (?2 IS NULL OR project=?2) AND (thread IS NULL OR {})",Self::thread_visible_sql("events.thread","?3")),
            params![id, project,viewer.unwrap_or(0)],
        )?
        .pop()
        .ok_or_else(|| not_found(format!("no history event {id}")))
    }

    pub fn history(&self, project: Option<i64>, viewer: Option<i64>, q: HistoryQuery) -> R<Value> {
        if !(1..=200).contains(&q.limit) || !(512..=65536).contains(&q.max_bytes) {
            return Err(bad("history limit must be 1–200 and max_bytes 512–65536"));
        }
        if q.before.is_some() && q.after.is_some()
            || q.before.is_some_and(|x| x <= 0)
            || q.after.is_some_and(|x| x <= 0)
        {
            return Err(bad("use one positive before or after event ID"));
        }
        if q.agent.is_some_and(|id| id < 0) {
            return Err(bad("agent must be 0 (user) or a positive agent ID"));
        }
        let st = self.lock();
        let project = Self::viewer_project(&st, project, viewer)?;
        if let Some(a) = q.agent.filter(|a| *a > 0) {
            let p = st.agent(a)?.project;
            if project.is_some_and(|project| project != p) {
                return Err(bad("agent is in another project"));
            }
        }
        if let Some(t) = q.thread {
            let p = Self::require_thread_read(&st, t, viewer.unwrap_or(0))?;
            if project.is_some_and(|project| project != p) {
                return Err(bad("thread is in another project"));
            }
        }
        let order = if q.after.is_some() { "ASC" } else { "DESC" };
        let sql = format!(
            "SELECT * FROM events WHERE (?1 IS NULL OR project=?1) AND (?2 IS NULL OR agent=?2)
            AND (?3 IS NULL OR thread=?3) AND (?4 IS NULL OR lock=?4) AND (?5 IS NULL OR kind=?5)
            AND (?6 IS NULL OR id<?6) AND (?7 IS NULL OR id>?7)
            AND (thread IS NULL OR {}) ORDER BY id {order} LIMIT ?8",
            Self::thread_visible_sql("events.thread", "?9")
        );
        let candidates = Self::event_rows(
            &st,
            &sql,
            params![
                project,
                q.agent,
                q.thread,
                q.lock,
                q.kind,
                q.before,
                q.after,
                q.limit + 1,
                viewer.unwrap_or(0)
            ],
        )?;
        let envelope = |events: &Vec<Value>, has_more: bool| {
            let last = events.last().and_then(|e| e["id"].as_i64());
            json!({"events":events,"has_more":has_more,"next_before":if q.after.is_none(){last}else{None},"next_after":if q.after.is_some(){last}else{None}})
        };
        let total = candidates.len();
        let mut events = Vec::new();
        for mut e in candidates.into_iter().take(q.limit as usize) {
            e = self.public_value(e);
            events.push(e.clone());
            if envelope(&events, true).to_string().len() > q.max_bytes as usize {
                events.pop();
                if !events.is_empty() {
                    break;
                }
                // A compact stub always advances the cursor; its full record is
                // available by ID rather than silently skipped or endlessly retried.
                e = json!({"id":e["id"],"at":e["at"],"kind":e["kind"],"agent":e["agent"],"thread":e["thread"],"truncated":true});
                events.push(e);
                break;
            }
        }
        let response = envelope(&events, events.len() < total);
        if response.to_string().len() > q.max_bytes as usize {
            return Err(bad("max_bytes too small for history metadata"));
        }
        Ok(response)
    }

    fn account_readings(st: &St) -> R<Value> {
        Ok(json!({
            "usage": rows(&st.db,"SELECT provider,win,used_pct,resets_at,at FROM global.usage ORDER BY provider,win",[])?,
            "checks": rows(&st.db,"SELECT provider,checked_at,attempted_at,next_check,error FROM global.usage_checks ORDER BY provider",[])?,
        }))
    }

    pub fn dashboard_usage(&self, since: Option<&str>) -> R<Value> {
        let st = self.lock();
        let snapshot = st.db.unchecked_transaction()?;
        let revision = self.view_revision(&st, &["usage", "usage_checks"], "account-usage")?;
        let mut result = if since == Some(&revision) {
            json!({"unchanged":true})
        } else {
            Self::account_readings(&st)?
        };
        result["revision"] = json!(revision);
        snapshot.commit()?;
        Ok(result)
    }

    /// A project's limits (the Default config's without one), active counts and usage.
    pub fn limits(&self, project: Option<i64>) -> R<Value> {
        let st = self.lock();
        let s = st.settings_for(project);
        let (total, per) = st.active_counts(project)?;
        let usage_windows: BTreeMap<&str, Vec<String>> = crate::harness::KNOWN
            .iter()
            .map(|provider| Ok((*provider, subscriptions::known_windows(&st, provider)?)))
            .collect::<R<_>>()?;
        let mut result = Self::account_readings(&st)?;
        result["limits"] = json!(s.limits);
        result["auto_resume"] = json!(s.auto_resume);
        result["crash_retries"] = json!(s.crash_retries);
        result["active"] = json!({"total":total,"per_harness":per});
        result["usage_windows"] = json!(usage_windows);
        let safeguards = safeguards::summary(&st, project, &s.limits)?;
        result["text"] = json!(st.limits_text_with(project, &s, &safeguards)?);
        result["safeguards"] = json!(safeguards);
        Ok(result)
    }

    pub fn settings(&self, project: Option<i64>) -> Settings {
        self.lock().settings_for(project)
    }
}

#[cfg(test)]
mod tests;
