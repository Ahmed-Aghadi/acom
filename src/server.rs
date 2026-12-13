// The HTTP API. Thin: it parses requests and calls into App.

use crate::app::{
    AgentFilter, App, Fail, GlobalSettings, HistoryQuery, LaunchReq, MessageSearch, PageQuery,
    ParsedAgentQuery, R, Settings, ThreadFilter, ThreadReq, UsageWatch, WaitAgents, WaitOptions,
    acom_home, actor, bad, bounded_record, not_found,
};
use crate::harness::catalog;
use crate::workspace::Workspace;
use serde_json::{Value, json};
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

const UI: &str = include_str!("ui.html");
const MARKDOWN: &str = include_str!("vendor/markdown-it-15.0.3.min.js");
const DASHBOARD_SCRIPT: &str = include_str!("dashboard.js");
const PERMISSION_REVIEW: &str = include_str!("permission-review.js");
const PERMISSION_OPTIONS: &str = include_str!("permission-options.js");
const NAVIGATION: &str = include_str!("ui-navigation.js");
const CHARTS: &str = include_str!("charts.js");
const PROJECT_DATA: &str = include_str!("project-data.js");
const ISSUES: &str = include_str!("issues.js");
const BACKUP_HISTORY: &str = include_str!("backup-history.js");
const MARKDOWN_NOTICES: &str = include_str!("vendor/NOTICES.txt");
pub(crate) const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
mod metrics_api;
mod workspace_api;
static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn request_stop(_: libc::c_int) {
    STOP_REQUESTED.store(true, Ordering::Relaxed);
}

fn install_stop_handlers() -> std::io::Result<()> {
    // The handler only sets a flag; persistence and process cleanup happen in
    // the normal server thread, never inside the signal handler.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = request_stop as *const () as usize;
    unsafe { libc::sigemptyset(&mut action.sa_mask) };
    for sig in [libc::SIGINT, libc::SIGTERM] {
        if unsafe { libc::sigaction(sig, &action, std::ptr::null_mut()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

pub fn serve(port: u16, hold: bool) {
    if let Err(e) = install_stop_handlers() {
        eprintln!("can't install shutdown handlers: {e}");
        std::process::exit(1);
    }
    let home = acom_home();
    if let Err(e) = crate::app::private_directory(&home) {
        eprintln!("can't create {}: {e}", home.display());
        std::process::exit(1);
    }
    // One server per machine: it owns every project's agents.
    let lock = std::fs::File::create(home.join("serve.lock")).expect("serve.lock");
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let port = std::fs::read_to_string(home.join("port")).unwrap_or_default();
        eprintln!(
            "acom is already running (port {}). One server handles every project.",
            port.trim()
        );
        std::process::exit(1);
    }
    let url = format!("http://127.0.0.1:{port}");
    let server = match tiny_http::Server::http(("127.0.0.1", port)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("can't listen on 127.0.0.1:{port}: {e}. Use --port to pick another.");
            std::process::exit(1);
        }
    };
    let app = match Workspace::open_with_hold(home.clone(), url.clone(), hold) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("can't start: {}", e.1);
            std::process::exit(1);
        }
    };
    let _ = std::fs::write(home.join("port"), port.to_string());
    println!("acom is running at {url} (data in {})", home.display());
    match app.startup_hold(None) {
        Ok(status) if status.active => println!(
            "Startup hold is active. Allow starts for one project or all projects in the UI."
        ),
        Err(e) => eprintln!("couldn't read startup hold status: {}", e.1),
        _ => {}
    }
    {
        let app = app.clone();
        thread::spawn(move || {
            loop {
                thread::sleep(Duration::from_secs(1));
                if STOP_REQUESTED.load(Ordering::Relaxed) {
                    break;
                }
                if let Err(e) = app.tick() {
                    e.report("tick");
                }
                let issue = app
                    .global
                    .issue(crate::issues::USAGE_SAVE, None)
                    .subject("schedule");
                if let Err(e) = crate::usage::schedule(&app.global) {
                    issue.record(json!({"operation":"schedule","status":e.0}));
                    e.report("schedule usage checks");
                } else {
                    issue.resolved();
                }
            }
        });
    }
    while !STOP_REQUESTED.load(Ordering::Relaxed) {
        match server.recv_timeout(Duration::from_millis(100)) {
            Ok(Some(req)) => {
                let app = app.clone();
                thread::spawn(move || handle(&app, req));
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("server stopped accepting requests: {e}");
                break;
            }
        }
    }
    if let Err(e) = app.shutdown() {
        eprintln!(
            "couldn't save shutdown state: {}. Interrupted agents will be reconciled on restart.",
            e.1
        );
    }
    drop(lock);
}

fn handle(app: &Arc<Workspace>, mut req: tiny_http::Request) {
    let method = req.method().as_str().to_string();
    let url = req.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let res = request_body(&app.global, &mut req, &method).and_then(|b| {
        let segs: Vec<&str> = path
            .trim_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        workspace_api::route_workspace(app, &method, &segs, &Query(query), &b)
    });
    let mut confirm = None;
    let (code, body, ctype) = match res {
        Ok(Reply::Delivered(value, after)) => {
            confirm = Some(after);
            (200, value.to_string(), "application/json")
        }
        Ok(Reply::Html(h)) => (200, h.to_string(), "text/html; charset=utf-8"),
        Ok(Reply::Text(t)) => (200, t.to_string(), "text/plain; charset=utf-8"),
        Ok(Reply::Script(s)) => (200, s.to_string(), "text/javascript; charset=utf-8"),
        Ok(Reply::Json(v)) => (200, v.to_string(), "application/json"),
        Err(Fail(code, msg)) => {
            if code >= 500 {
                record_request_error(app, &method, path, code);
            }
            (code, error_body(&msg), "application/json")
        }
    };
    let header = tiny_http::Header::from_bytes("Content-Type", ctype).unwrap();
    let response = tiny_http::Response::from_string(body)
        .with_status_code(code)
        .with_header(header)
        .with_header(tiny_http::Header::from_bytes("X-Content-Type-Options", "nosniff").unwrap());
    if let Some(confirm) = confirm {
        // Request::respond deliberately suppresses client disconnect errors.
        // Receipt evidence needs the result of both the write and its flush.
        let version = req.http_version().clone();
        let headers = req.headers().to_vec();
        let mut writer = req.into_writer();
        let written = response
            .raw_print(&mut writer, version, &headers, false, None)
            .and_then(|()| std::io::Write::flush(&mut writer));
        if let Err(error) = confirm(written.is_ok()) {
            app.global
                .issue(crate::issues::RECEIPTS, None)
                .record(json!({"status":error.0}));
            error.report("record delivered message receipts");
        }
    } else {
        let _ = req.respond(response);
    }
}

// Paths, parameters and arbitrary errors can all contain private project data.
// Store only the known route family and the owner-visible result.
fn record_request_error(ws: &Workspace, method: &str, path: &str, status: u16) {
    let mut segments = path.split('/').filter(|v| !v.is_empty());
    let mut family = segments.next().unwrap_or("");
    let engine = if family == "p" {
        let Some(id) = segments.next() else {
            return;
        };
        let Ok(engine) = ws.lookup(id) else {
            return;
        };
        family = segments.next().unwrap_or("");
        engine
    } else {
        ws.global.clone()
    };
    let family = match family {
        "issues" => return,
        "projects" | "agents" | "threads" | "messages" | "settings" | "usage" | "storage"
        | "activity" | "metrics" | "locks" | "history" | "overview" | "dashboard" | "configs"
        | "global-settings" | "subscriptions" | "inbox" => family,
        _ => "other",
    };
    let kind = if method == "GET" {
        crate::issues::HTTP_READ
    } else {
        crate::issues::HTTP_WRITE
    };
    engine
        .issue(kind, None)
        .subject(family)
        .record(json!({"resource":family,"status":status}));
}

fn request_body(app: &App, req: &mut tiny_http::Request, method: &str) -> R<Value> {
    if !same_origin(app, req, method) {
        return Err(Fail(
            403,
            "requests must come from this server's own page or the acom command".into(),
        ));
    }
    let too_large = || Fail(413, "request body exceeds 16 MiB (16777216 bytes)".into());
    let expected = req.body_length();
    if expected.is_some_and(|bytes| bytes > MAX_REQUEST_BYTES) {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    req.as_reader()
        .take((MAX_REQUEST_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| bad(format!("cannot read request body: {error}")))?;
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err(too_large());
    }
    if expected.is_some_and(|length| length != bytes.len()) {
        return Err(bad(
            "incomplete request body: Content-Length does not match",
        ));
    }
    let body = std::str::from_utf8(&bytes).map_err(|_| bad("request body must be valid UTF-8"))?;
    if body.trim().is_empty() {
        Ok(json!({}))
    } else {
        parse_body(body)
    }
}

fn error_body(msg: &str) -> String {
    const BUDGET: usize = 16000;
    let full = json!({"error":msg}).to_string();
    if full.len() <= BUDGET {
        return full;
    }
    let envelope = |end: usize| {
        json!({"error":format!("{} … (error text truncated)",&msg[..end]),"truncated":true})
            .to_string()
    };
    let mut boundaries: Vec<usize> = msg
        .char_indices()
        .map(|(n, _)| n)
        .take_while(|n| *n <= BUDGET)
        .collect();
    boundaries.push(msg.len().min(BUDGET));
    while boundaries
        .last()
        .is_some_and(|end| !msg.is_char_boundary(*end))
    {
        boundaries.pop();
    }
    let (mut low, mut high) = (0, boundaries.len() - 1);
    while low < high {
        let mid = (low + high).div_ceil(2);
        if envelope(boundaries[mid]).len() <= BUDGET {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    envelope(boundaries[low])
}

pub(crate) fn parse_json(body: &str) -> R<Value> {
    serde_json::from_str::<UniqueJson>(body)
        .map(|value| value.0)
        .map_err(|error| bad(format!("bad JSON: {error}")))
}

fn parse_body(body: &str) -> R<Value> {
    let value = parse_json(body)?;
    if !value.is_object() {
        return Err(bad("request body must be a JSON object"));
    }
    Ok(value)
}

struct UniqueJson(Value);

impl<'de> serde::Deserialize<'de> for UniqueJson {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = UniqueJson;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("JSON without duplicate object fields")
            }
            fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(UniqueJson(json!(value)))
            }
            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(UniqueJson(json!(value)))
            }
            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(UniqueJson(json!(value)))
            }
            fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Self::Value, E> {
                Ok(UniqueJson(json!(value)))
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(UniqueJson(json!(value)))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Null))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(UniqueJson(value)) = seq.next_element()? {
                    values.push(value);
                }
                Ok(UniqueJson(Value::Array(values)))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = serde_json::Map::new();
                while let Some((key, UniqueJson(value))) = map.next_entry::<String, UniqueJson>()? {
                    if values.insert(key.clone(), value).is_some() {
                        return Err(serde::de::Error::custom(format!("duplicate field {key:?}")));
                    }
                }
                Ok(UniqueJson(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// No auth, but a web page elsewhere mustn't be able to drive the server: the Host and
/// Origin must be this server, and writes must be JSON, which browsers won't send
/// cross-origin without a preflight we never answer.
fn same_origin(app: &App, req: &tiny_http::Request, method: &str) -> bool {
    let header = |name: &'static str| {
        req.headers()
            .iter()
            .find(|h| h.field.equiv(name))
            .map(|h| h.value.as_str().to_string())
    };
    let local = app.url.replace("127.0.0.1", "localhost");
    let host_ok = header("Host").is_some_and(|h| {
        app.url.ends_with(&format!("//{h}")) || local.ends_with(&format!("//{h}"))
    });
    let origin_ok = header("Origin").is_none_or(|o| o == app.url || o == local);
    let json_ok = method == "GET"
        || header("Content-Type").is_some_and(|c| {
            c.split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
        });
    host_ok && origin_ok && json_ok
}

enum Reply {
    Json(Value),
    Delivered(Value, Box<dyn FnOnce(bool) -> R<()>>),
    Html(&'static str),
    Text(&'static str),
    Script(&'static str),
}

struct Query<'a>(&'a str);

impl Query<'_> {
    fn get(&self, key: &str) -> Option<String> {
        self.0
            .split('&')
            .filter_map(|kv| kv.split_once('='))
            .find(|(k, _)| decode(k) == key)
            .map(|(_, v)| decode(v))
    }
    fn int(&self, key: &str) -> R<Option<i64>> {
        self.get(key)
            .map(|v| {
                v.parse()
                    .map_err(|_| bad(format!("{key} must be a number")))
            })
            .transpose()
    }
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn permission_grants(value: &Value) -> R<Vec<crate::app::PermissionGrant>> {
    serde_json::from_value(value.clone()).map_err(|e| bad(format!("invalid grants: {e}")))
}

fn int(b: &Value, key: &str) -> R<i64> {
    b[key]
        .as_i64()
        .ok_or_else(|| bad(format!("{key} is required and must be a number")))
}
fn opt_int(b: &Value, key: &str) -> Option<i64> {
    b[key].as_i64()
}
fn text(b: &Value, key: &str) -> R<String> {
    b[key]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| bad(format!("{key} is required")))
}
fn opt_text(b: &Value, key: &str) -> Option<String> {
    b[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}
fn list(b: &Value, key: &str) -> Vec<String> {
    match &b[key] {
        Value::Array(a) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| v.to_string())
            })
            .collect(),
        Value::String(s) => vec![s.clone()],
        _ => vec![],
    }
}

fn boolean(b: &Value, key: &str, default: bool) -> R<bool> {
    match b.get(key) {
        None => Ok(default),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| bad(format!("{key} must be true or false"))),
    }
}

fn identity(b: &Value, key: &str) -> R<i64> {
    match b.get(key) {
        None => Ok(0),
        Some(value) => value
            .as_i64()
            .filter(|id| *id >= 0)
            .ok_or_else(|| bad(format!("{key} must be 0 (user) or a positive agent ID"))),
    }
}

fn wait_options(b: &Value) -> R<WaitOptions> {
    let agents = match b.get("agents") {
        None => None,
        Some(Value::String(value)) if value == "all" => Some(WaitAgents::All(value.clone())),
        Some(Value::Array(values)) => Some(WaitAgents::Selected(
            values
                .iter()
                .map(|value| {
                    value
                        .as_i64()
                        .filter(|id| *id > 0)
                        .ok_or_else(|| bad("watched agent IDs must be positive integers"))
                })
                .collect::<R<Vec<_>>>()?,
        )),
        _ => return Err(bad("agents must be all or an array of agent IDs")),
    };
    let states = match b.get("states") {
        None => None,
        Some(Value::Array(values)) => Some(
            values
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .map(str::to_string)
                        .ok_or_else(|| bad("states must be an array of lifecycle states"))
                })
                .collect::<R<Vec<_>>>()?,
        ),
        _ => return Err(bad("states must be an array of lifecycle states")),
    };
    let after = b
        .get("after")
        .map(|value| {
            value
                .as_i64()
                .filter(|value| *value >= 0)
                .ok_or_else(|| bad("after must be a nonnegative event ID"))
        })
        .transpose()?;
    Ok(WaitOptions {
        context_above: opt_int(b, "context_above"),
        message_tag: opt_text(b, "message_tag"),
        lock: b
            .get("lock")
            .map(|v| {
                serde_json::from_value(v.clone())
                    .map_err(|_| bad("lock requires a name and optional boolean global"))
            })
            .transpose()?,
        agents,
        states,
        status_text: boolean(b, "status_text", false)?,
        after,
        usage: b
            .get("usage")
            .map(|value| {
                serde_json::from_value::<UsageWatch>(value.clone())
                    .map_err(|error| bad(format!("bad usage watch: {error}")))
            })
            .transpose()?,
    })
}

fn subscription_timeout(b: &Value) -> R<Option<u64>> {
    b.get("timeout")
        .map(|value| {
            let seconds = value.as_u64().ok_or_else(|| {
                bad("deferred wait timeout must be a positive whole number of seconds")
            })?;
            crate::app::validate_wait_timeout(seconds, true)?;
            Ok(seconds)
        })
        .transpose()
}
fn settings(b: &Value, key: &str) -> R<Settings> {
    serde_json::from_value(b[key].clone()).map_err(|e| bad(format!("bad settings: {e}")))
}
fn id(seg: &str) -> R<i64> {
    seg.parse()
        .ok()
        .filter(|id| *id > 0)
        .ok_or_else(|| bad(format!("{seg} must be a positive integer ID")))
}

/// Route contracts live beside routing so unsupported inputs cannot silently become defaults.
fn validate_request(method: &str, p: &[&str], q: &Query, b: &Value) -> R<()> {
    const PAGE: &str = "before after through revision since limit max_bytes";
    const RECORD: &str = "offset version max_bytes";
    const WATCH: &str = "agents states status_text after usage lock message_tag";
    const LAUNCH: &str = "task harness model effort name group force done ack_crashes";
    let (body, query, extra) = match (method, p) {
        ("GET", []) => ("", "project thread message", ""),
        (
            "GET",
            [
                "assets",
                "markdown-it-15.0.3.min.js"
                | "markdown-NOTICES.txt"
                | "charts.js"
                | "project-data.js"
                | "issues.js"
                | "backup-history.js"
                | "permission-review.js"
                | "permission-options.js"
                | "ui-navigation.js"
                | "dashboard.js",
            ],
        ) => ("", "", ""),
        ("GET", ["guide"] | ["models"] | ["catalog"] | ["agents", _, "project"]) => ("", "", ""),
        ("GET", ["hook", _, "compact"]) => ("", "", ""),
        ("GET", ["overview"]) => ("", "project since", RECORD),
        ("GET", ["locks" | "global-locks", "by-name"]) => ("", "project name", RECORD),
        ("GET", ["settings"] | ["limits"] | ["locks", _] | ["global-locks", _]) => {
            ("", "project", RECORD)
        }
        ("GET", ["global-settings"]) => ("", "", RECORD),
        ("PUT", ["global-settings"]) => ("settings if_settings via", "", ""),
        ("GET", ["storage"]) => ("", "project", ""),
        ("GET", ["projects"]) if q.get("path").is_some() => ("", "path", RECORD),
        ("GET", ["projects"] | ["configs"] | ["notices", _]) => ("", "", PAGE),
        ("GET", ["projects", _] | ["configs", _] | ["notices", _, _]) => ("", "", RECORD),
        ("GET", ["agents"]) => (
            "",
            "project group category search state pause_reason provider model effort",
            PAGE,
        ),
        ("GET", ["agent-query"]) => ("", "search", RECORD),
        ("GET", ["messages", _, "receipts"]) => ("", "", PAGE),
        ("GET", ["threads", _, "message-receipts"]) => ("", "ids since", ""),
        ("GET", ["cost"]) => ("", "by agent group model from to", PAGE),
        ("GET", ["model-notes"]) => ("", "", PAGE),
        ("GET", ["launches"]) => ("", "agent", PAGE),
        ("POST", ["launches", _, "cancel"]) => ("agent", "", ""),
        ("POST", ["model-notes"]) => ("entry", "", ""),
        ("GET", ["tags"]) => ("", "project viewer", PAGE),
        ("GET", ["messages", "search"]) => (
            "",
            "project viewer text tag id thread threads sender from to",
            PAGE,
        ),
        ("GET", ["messages", _]) => ("", "agent thread", RECORD),
        ("GET", ["agents", _] | ["receipts", _]) => ("", "agent", RECORD),
        ("GET", ["agents", _, "backups"]) => ("", "after limit max_bytes", ""),
        ("GET", ["agents", _, "backups", _, "revisions" | "changes"]) => {
            ("", "after limit max_bytes", "")
        }
        ("GET", ["agents", _, "backups", _, "compare"]) => ("", "revision path before after", ""),
        ("POST", ["agents", _, "backups", "recover"]) => ("session destination revision", "", ""),
        ("POST", ["agents", _, "backups", _, "prune"]) => ("through confirm preview_token", "", ""),
        ("GET", ["prompt-rules"]) => ("", "", RECORD),
        ("PUT", ["prompt-rules"]) => ("rules version", "", ""),
        ("GET", ["prompt-preview"]) => ("", "occasion id", RECORD),
        ("GET", ["agents", _, "preferences"]) => ("", "viewer", RECORD),
        ("POST", ["agents", _, "preferences"]) => ("agent preferences version notify", "", ""),
        ("GET", ["wake-rule"]) => ("", "group", RECORD),
        ("POST", ["wake-rule"]) => ("group version rule", "", ""),
        ("GET", ["permission-rules"]) => ("", "", RECORD),
        ("POST", ["permission-rules", "validate"]) => ("preset recipient", RECORD, ""),
        ("POST", ["permission-rules", "preview"]) => ("change notify after limit", RECORD, ""),
        ("POST", ["permission-rules"]) => ("change notify version", "", ""),
        ("GET", ["agents", _, "permissions"]) => ("", "viewer", RECORD),
        ("PUT", ["agents", _, "permissions"]) => ("grants version via notify keep", "", ""),
        ("POST", ["agents", _, "permissions", "preview"]) => {
            ("grants version notify keep", RECORD, "")
        }
        ("POST", ["agents", _, "permissions", "issue"]) => ("grants agent", "", ""),
        ("POST", ["controls", "delegations", _, "withdraw"]) => ("agent", "", ""),
        ("POST", ["controls"]) => ("agent action agents if_states limit after through", "", ""),
        ("GET", ["agents", _, "log"]) => ("", "agent before after limit max_bytes generation", ""),
        ("GET", ["agents", _, "log", _]) => ("", "agent offset revision max_bytes generation", ""),
        ("GET", ["subscriptions"]) => ("", "agent viewer", PAGE),
        ("GET", ["subscriptions", _]) => ("", "viewer", RECORD),
        ("GET", ["threads"]) => (
            "",
            "project agent viewer sort cursor search id members member_match category",
            PAGE,
        ),
        ("GET", ["threads", _]) => ("", "agent offset version", PAGE),
        ("GET", ["threads", _, "events"]) => ("", "agent before after limit max_bytes", ""),
        ("GET", ["threads", _, "metadata"]) => ("", "agent", RECORD),
        ("GET", ["threads", _, "draft"]) => ("", "", RECORD),
        ("PUT", ["threads", _, "draft"]) => ("text version via", "", ""),
        ("GET", ["threads", _, "messages"]) => ("", "agent", PAGE),
        ("GET", ["threads", _, "messages", "context"]) => ("", "agent message limit max_bytes", ""),
        ("GET", ["folders"]) => (
            "",
            "path hidden before after revision since limit max_bytes",
            "",
        ),
        ("GET", ["inbox", _]) => ("", "mark", PAGE),
        ("GET", ["locks"] | ["global-locks"]) => ("", "project", PAGE),
        ("GET", ["activity"]) => ("", "project agent", PAGE),
        ("GET", ["activity", _]) => ("", "project agent", RECORD),
        ("GET", ["history"]) => (
            "",
            "project viewer agent thread lock kind before after limit max_bytes",
            "",
        ),
        ("GET", ["history", _]) => ("", "project viewer", RECORD),
        ("GET", ["watch"]) => (
            "",
            "project viewer agents states lifecycle status_text messages thread after limit max_bytes lock global",
            "",
        ),
        ("POST", ["agent-config"]) => (
            "id agent model effort continuation ack_crashes if_config",
            "",
            "",
        ),
        ("POST", ["projects"]) => ("path via", "", ""),
        (
            "POST",
            ["projects", _, "remove"]
            | ["configs", _, "remove"]
            | [
                "agents",
                _,
                "pause" | "keep-paused" | "resume" | "close" | "reopen",
            ],
        ) => ("via", "", ""),
        ("POST", ["pause-all"] | ["resume-all"] | ["resume-restart"]) => ("project via", "", ""),
        ("POST", ["release-hold"]) => ("project", "", ""),
        ("POST", ["agents"]) => (
            LAUNCH,
            "",
            "agent via project grants launch_guidance preferences not_before at_reset",
        ),
        ("POST", ["agents", _, "replacement"]) => (LAUNCH, "", ""),
        ("POST", ["agents", _, "status"]) => ("text", "", ""),
        ("POST", ["agents", _, "group"]) => ("group", "", ""),
        ("POST", ["agents", _, "done"] | ["hook", _]) => ("", "", ""),
        ("POST", ["wait", _]) => (WATCH, "", "timeout"),
        ("POST", ["wait", _, "ack"]) => ("delivery_id", "", ""),
        ("POST", ["subscriptions"]) => (WATCH, "", "agent timeout context_above"),
        ("POST", ["subscriptions", _, "cancel"]) => ("agent", "", ""),
        ("POST", ["threads"]) => (
            "agent project title members include_user watch private joinable",
            "",
            "",
        ),
        ("POST", ["threads", _, "read"]) => ("agent message", "", ""),
        ("POST", ["threads", _, "members"] | ["threads", _, "members", "remove"]) => {
            ("agent members", "", "")
        }
        ("POST", ["threads", _, "access"]) => ("agent access if_access", "", ""),
        ("POST", ["threads", _, "close" | "reopen"]) => ("agent", "", ""),
        ("POST", ["threads", _, "owner"]) => ("agent owner", "", ""),
        ("POST", ["threads", _, "user"]) => ("agent joined", "", ""),
        ("POST", ["folders"]) => ("parent name", "", ""),
        ("POST", ["usage", "check"]) => ("provider", "", ""),
        ("POST", ["messages"]) => ("agent thread text tags reopen", "", ""),
        ("POST", ["marks"]) => ("agent ids mark", "", ""),
        ("POST", ["locks"]) => ("agent project name about", "", ""),
        ("POST", ["locks", "acquire"]) => ("agent name wait ttl global run renew", "", ""),
        ("POST", ["locks", "release"]) => ("agent name global run_id", "", ""),
        ("POST", ["locks", "enable" | "disable"]) => ("project name global", "", ""),
        ("POST", ["agents", _, "locks", "enable" | "disable"]) => ("name", "", ""),
        ("POST", ["locks", "free"]) => ("project name via", "", ""),
        ("POST", ["configs"]) | ("PUT", ["configs", _]) => ("name settings via", "", ""),
        ("PUT", ["projects", _, "config"]) => ("config custom via", "", ""),
        _ => return Err(not_found(format!("no route {method} /{}", p.join("/")))),
    };
    let allowed = |key: &str, fields: &str| fields.split_ascii_whitespace().any(|f| f == key);
    let body_extra = if method == "GET" { "" } else { extra };
    match b.as_object() {
        Some(fields) => {
            for (key, value) in fields {
                if !(allowed(key, body)
                    || allowed(key, body_extra)
                    || key == "via_project" && allowed("via", body))
                {
                    return Err(bad(format!("unknown request field {key:?}")));
                }
                validate_body_value(method, p, key, value)?;
            }
        }
        None if method == "GET" && b.is_null() => {}
        None => return Err(bad("request body must be a JSON object")),
    }
    if b.get("via_project").is_some() && b["via"].as_i64().is_none_or(|id| id <= 0) {
        return Err(bad("via_project requires a positive via agent ID"));
    }
    let mut seen = std::collections::HashSet::new();
    for part in q.0.split('&').filter(|part| !part.is_empty()) {
        let (key, value) = part
            .split_once('=')
            .ok_or_else(|| bad("query parameters must use name=value"))?;
        let key = strict_decode(key)?;
        let value = strict_decode(value)?;
        if !(allowed(&key, query) || method == "GET" && allowed(&key, extra)) {
            return Err(bad(format!("unknown query parameter {key:?}")));
        }
        if !seen.insert(key.clone()) {
            return Err(bad(format!("query parameter {key:?} must not be repeated")));
        }
        validate_query_value(p, &key, &value)?;
    }
    if method == "GET" && p == ["agents"] {
        AgentFilter {
            group: q.get("group").as_deref(),
            category: q.get("category").as_deref().unwrap_or("all"),
            search: q.get("search").as_deref().unwrap_or(""),
            state: q.get("state").as_deref(),
            pause_reason: q.get("pause_reason").as_deref(),
            provider: q.get("provider").as_deref(),
            model: q.get("model").as_deref(),
            effort: q.get("effort").as_deref(),
        }
        .normalized()?;
    }
    if method == "GET" && p == ["agent-query"] {
        ParsedAgentQuery::parse(q.get("search").as_deref().unwrap_or(""))?;
    }
    if method == "GET" && extra == PAGE {
        page(q)?.validate()?;
    }
    if method == "GET"
        && (extra == RECORD || allowed("offset", query))
        && q.get("version").is_some()
        && q.get("offset").is_none()
    {
        return Err(bad("version requires an explicit record offset"));
    }
    if method == "POST"
        && matches!(
            p,
            ["threads", _, "members"] | ["threads", _, "members", "remove"]
        )
        && list(b, "members").is_empty()
    {
        return Err(bad("members must contain at least one selector"));
    }
    if method == "POST"
        && matches!(p, ["agents"] | ["threads"] | ["locks"])
        && b["agent"].as_i64().is_some_and(|agent| agent > 0)
        && b.get("project").is_some()
    {
        return Err(bad("agents use their own project; omit project"));
    }
    if method == "POST"
        && matches!(p, ["agents", _, "backups", "recover"])
        && b.get("revision")
            .is_some_and(|v| v.as_i64().is_none_or(|n| n <= 0))
    {
        return Err(bad("revision must be a positive integer"));
    }
    if method == "POST" && matches!(p, ["agents", _, "backups", _, "prune"]) {
        if b["through"].as_i64().is_none_or(|n| n <= 0) {
            return Err(bad("through must be an existing positive revision ID"));
        }
        if b["confirm"] == true && b["preview_token"].as_str().is_none_or(str::is_empty) {
            return Err(bad(
                "confirm requires the preview_token from a current preview",
            ));
        }
        if b["confirm"] != true && b.get("preview_token").is_some() {
            return Err(bad("preview_token is only valid with confirm"));
        }
    }
    if method == "GET" && matches!(p, ["agents", _, "backups", _, "compare"]) {
        if q.int("revision")?.is_none_or(|n| n <= 0) || q.get("path").is_none_or(|s| s.is_empty()) {
            return Err(bad("compare requires a positive revision and a file path"));
        }
        for key in ["before", "after"] {
            if q.int(key)?.is_some_and(|n| n > 4096) {
                return Err(bad(format!("{key} must be at most 4096 bytes")));
            }
        }
    }
    Ok(())
}

fn validate_body_value(method: &str, p: &[&str], key: &str, value: &Value) -> R<()> {
    let launch = method == "POST" && matches!(p, ["agents"] | ["agents", _, "replacement"]);
    let nullable = (launch && matches!(key, "harness" | "model" | "effort" | "name" | "group"))
        || (p == ["agent-config"] && matches!(key, "model" | "effort" | "continuation"))
        || (method == "PUT"
            && matches!(p, ["projects", _, "config"])
            && matches!(key, "config" | "custom"))
        || (key == "ttl" && p == ["locks", "acquire"]);
    if nullable && value.is_null() {
        return Ok(());
    }
    let valid = match key {
        "via_project" => value
            .as_str()
            .is_some_and(|s| crate::workspace::validate_uuid(s).is_ok()),
        "agent" | "via" | "message" | "after" => value.as_i64().is_some_and(|n| n >= 0),
        "limit" => value.as_i64().is_some_and(|n| (1..=200).contains(&n)),
        "tags" => value.as_array().is_some_and(|a| !a.is_empty()),
        "rules" | "grants" | "keep" | "if_states" => value.is_array(),
        "id" | "project" | "thread" | "reopen" | "owner" | "recipient" | "delivery_id"
        | "config" => value.as_i64().is_some_and(|n| n > 0),
        "lock" if matches!(p, ["wait", _] | ["subscriptions"]) => value.is_object(),
        "rule" if p == ["wake-rule"] => value.is_object() || value.is_null(),
        "preferences" | "change" | "entry" => value.is_object(),
        "global" | "run" | "notify" => value.is_boolean(),
        "renew" | "run_id" => value
            .as_str()
            .is_some_and(|s| crate::workspace::validate_uuid(s).is_ok()),
        "context_above" | "not_before" => value.as_i64().is_some_and(|v| v > 0),
        "timeout" | "wait" => value.as_u64().is_some(),
        "ttl" => value.as_u64().is_some_and(|n| n > 0),
        "force" | "done" | "ack_crashes" | "private" | "joinable" | "include_user" | "joined"
        | "confirm" | "status_text" => value.is_boolean(),
        "revision" if matches!(p, ["agents", _, "backups", "recover"]) => {
            value.as_i64().is_some_and(|n| n > 0)
        }
        "through" if matches!(p, ["agents", _, "backups", _, "prune"]) => {
            value.as_i64().is_some_and(|n| n > 0)
        }
        "through" => value.as_i64().is_some_and(|n| n >= 0),
        "ids" => value.as_array().is_some_and(|ids| {
            !ids.is_empty() && ids.iter().all(|id| id.as_i64().is_some_and(|n| n > 0))
        }),
        "members" | "watch" => {
            let selector = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
            selector(value)
                || value.as_array().is_some_and(|items| {
                    items.iter().all(|item| {
                        selector(item)
                            || (key == "members" && item.as_i64().is_some_and(|id| id >= 0))
                    })
                })
        }
        "agents" | "states" | "usage" => return Ok(()), // Parsed by wait_options before application calls.
        "settings" | "custom" | "if_settings" | "if_config" => value.is_object(),
        _ => value.as_str().is_some_and(|text| {
            !(matches!(key, "harness" | "model" | "effort" | "continuation")
                || (key == "name" && method == "PUT" && matches!(p, ["configs", _])))
                || !text.trim().is_empty()
        }),
    };
    if valid {
        Ok(())
    } else {
        if key == "wait" {
            return Err(bad(
                "lock wait must be a nonnegative whole number of seconds",
            ));
        }
        if key == "ttl" {
            return Err(bad("lock TTL must be a positive whole number of seconds"));
        }
        Err(bad(format!(
            "invalid {key}: wrong type, empty value or out of range"
        )))
    }
}

fn validate_query_value(p: &[&str], key: &str, value: &str) -> R<()> {
    let number = || {
        value
            .parse::<i64>()
            .map_err(|_| bad(format!("{key} must be an integer")))
    };
    let valid = match key {
        "agent" | "viewer" | "offset" | "through" | "sender" | "from" | "to" => number()? >= 0,
        "project" | "thread" | "id" | "message" => number()? > 0,
        "limit" | "lines" => (1..=200).contains(&number()?),
        "max_bytes" => (512..=65536).contains(&number()?),
        "before" | "after" if p != ["folders"] => number()? >= 0,
        "hidden" => matches!(value, "0" | "1"),
        "global" | "lifecycle" | "status_text" | "messages" if p == ["watch"] => {
            matches!(value, "0" | "1")
        }
        "category" if p == ["threads"] => matches!(value, "all" | "mine" | "unread" | "agents"),
        "category" => {
            matches!(value, "all" | "active" | "attention" | "finished")
                || crate::app::STATES.contains(&value)
        }
        "mark" => crate::app::MARKS.contains(&value),
        "group" | "search" | "state" | "pause_reason" | "provider" | "model" | "effort" => true,
        _ => !value.is_empty(),
    };
    if valid {
        Ok(())
    } else {
        Err(bad(format!("invalid query parameter {key}")))
    }
}

fn strict_decode(value: &str) -> R<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = bytes
                    .get(i + 1..i + 3)
                    .and_then(|hex| std::str::from_utf8(hex).ok())
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                    .ok_or_else(|| bad("invalid percent encoding in query parameter"))?;
                out.push(hex);
                i += 3;
            }
            byte => {
                out.push(if byte == b'+' { b' ' } else { byte });
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| bad("query parameters must be valid UTF-8"))
}

/// Who a user command came from: "user", or "user (via agent 7)".
fn user(b: &Value) -> String {
    match (b["via_project"].as_str(), opt_int(b, "via")) {
        (Some(project), Some(agent)) => format!("user (via project {project} agent {agent})"),
        _ => actor(0, opt_int(b, "via")),
    }
}

fn page(q: &Query) -> R<PageQuery> {
    Ok(PageQuery {
        before: q.int("before")?,
        after: q.int("after")?,
        through: q.int("through")?,
        revision: q.get("revision"),
        since: q.get("since"),
        limit: q.int("limit")?.unwrap_or(50),
        max_bytes: q.int("max_bytes")?.unwrap_or(16000),
    })
}

fn record(app: &App, value: Value, q: &Query) -> R<Value> {
    bounded_record(
        app.public_value(value),
        q.int("offset")?,
        q.int("max_bytes")?.unwrap_or(16000),
        q.get("version").as_deref(),
    )
}

fn message_reply(
    app: &Arc<App>,
    actor: Option<i64>,
    source: Value,
    bounds: Option<(String, &Query)>,
    inbox: bool,
) -> R<Reply> {
    let delivered: Vec<(i64, i64)> = if inbox {
        source["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| {
                m["text"].is_string() && m["truncated"] != true && m["outside_membership"] != true
            })
            .filter_map(|m| Some((m["thread"].as_i64()?, m["id"].as_i64()?)))
            .collect()
    } else {
        Vec::new()
    };
    let evidence = crate::app::FetchEvidence::from_source(actor.unwrap_or(0), &source);
    let (response, evidence) = if let Some((resource, q)) = bounds {
        let response = record(app, source, q)?;
        let evidence = evidence.and_then(|e| e.bounded(&response, resource));
        (response, evidence)
    } else {
        (source, evidence)
    };
    Ok(if evidence.is_some() || !delivered.is_empty() {
        let app = Arc::clone(app);
        Reply::Delivered(
            response,
            Box::new(move |ok| {
                if ok {
                    let fetched = match evidence {
                        Some(evidence) => app.confirm_fetch(evidence),
                        None => Ok(()),
                    };
                    let notified = if inbox {
                        app.confirm_inbox_read(actor.unwrap_or(0), &delivered)
                    } else {
                        Ok(())
                    };
                    fetched.and(notified)
                } else {
                    Ok(())
                }
            }),
        )
    } else {
        Reply::Json(response)
    })
}

fn route(app: &Arc<App>, method: &str, p: &[&str], q: &Query, b: &Value) -> R<Reply> {
    use Reply::Json as J;
    if let Some(reply) = metrics_api::route_metrics(app, method, p, q, b) {
        return reply;
    }
    validate_request(method, p, q, b)?;
    if app.lock().shutting_down {
        return Err(Fail(503, "the server is stopping".into()));
    }
    // On the HTML shell, project is a client selection hint, not a resource read.
    if !p.is_empty()
        && let Some(project) = q.int("project")?.or_else(|| opt_int(b, "project"))
    {
        app.lock().project(project)?;
    }
    let reply = match (method, p) {
        ("GET", []) => Reply::Html(UI),
        ("GET", ["assets", "markdown-it-15.0.3.min.js"]) => Reply::Script(MARKDOWN),
        ("GET", ["assets", "dashboard.js"]) => Reply::Script(DASHBOARD_SCRIPT),
        ("GET", ["assets", "permission-review.js"]) => Reply::Script(PERMISSION_REVIEW),
        ("GET", ["assets", "permission-options.js"]) => Reply::Script(PERMISSION_OPTIONS),
        ("GET", ["assets", "ui-navigation.js"]) => Reply::Script(NAVIGATION),
        ("GET", ["assets", "charts.js"]) => Reply::Script(CHARTS),
        ("GET", ["assets", "project-data.js"]) => Reply::Script(PROJECT_DATA),
        ("GET", ["assets", "issues.js"]) => Reply::Script(ISSUES),
        ("GET", ["assets", "backup-history.js"]) => Reply::Script(BACKUP_HISTORY),
        ("GET", ["assets", "markdown-NOTICES.txt"]) => Reply::Text(MARKDOWN_NOTICES),
        ("GET", ["models"]) => Reply::Text(crate::app::MODELS),
        ("GET", ["guide"]) => Reply::Text(crate::app::GUIDE),
        ("GET", ["prompt-rules"]) => J(record(app, app.prompt_rules(1)?, q)?),
        ("GET", ["prompt-preview"]) => J(record(
            app,
            app.guidance_preview(
                1,
                q.int("id")?,
                crate::app::Occasion::parse(&q.get("occasion").unwrap_or_default())?,
            )?,
            q,
        )?),
        ("PUT", ["prompt-rules"]) => {
            let rules = serde_json::from_value::<Vec<crate::app::PromptRule>>(b["rules"].clone())
                .map_err(|e| bad(format!("invalid guidance rules: {e}")))?;
            app.set_prompt_rules(1, &text(b, "version")?, rules)?;
            J(json!({"saved":true}))
        }
        ("POST", ["agent-config"]) => {
            let edit = serde_json::from_value(b.clone())
                .map_err(|e| bad(format!("invalid agent configuration: {e}")))?;
            app.apply_agent_config(int(b, "id")?, opt_int(b, "agent").unwrap_or(0), edit)?;
            J(json!({}))
        }
        ("GET", ["overview"]) => J(record(
            app,
            app.overview(q.int("project")?, q.get("since").as_deref())?,
            q,
        )?),
        ("GET", ["settings"]) => J(record(app, json!(app.settings(q.int("project")?)), q)?),
        ("GET", ["global-settings"]) => J(record(app, json!(app.global_settings()?), q)?),
        ("PUT", ["global-settings"]) => {
            let settings = serde_json::from_value::<GlobalSettings>(b["settings"].clone())
                .map_err(|e| bad(format!("invalid global settings: {e}")))?;
            let expected = b
                .get("if_settings")
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()
                .map_err(|e| bad(format!("invalid expected global settings: {e}")))?;
            J(json!(app.put_global_settings(
                settings,
                expected,
                &user(b)
            )?))
        }
        ("GET", ["catalog"]) => {
            J(json!({ "claude": catalog("claude"), "codex": catalog("codex") }))
        }

        // projects
        ("GET", ["projects"]) => match q.get("path") {
            Some(path) => J(record(app, app.project_at(&path)?, q)?),
            None => J(app.projects_page(page(q)?)?),
        },
        ("GET", ["projects", p]) => J(record(app, app.project_view(id(p)?)?, q)?),
        ("POST", ["projects"]) => J(app.add_project(&text(b, "path")?, &user(b))?),
        ("POST", ["projects", p, "remove"]) => {
            app.remove_project(id(p)?, &user(b))?;
            J(json!({}))
        }

        // agents
        ("GET", ["agent-query"]) => J(record(
            app,
            ParsedAgentQuery::parse(q.get("search").as_deref().unwrap_or(""))?.view(),
            q,
        )?),
        ("GET", ["agents"]) => J(app.filtered_agents_page(
            q.int("project")?,
            AgentFilter {
                group: q.get("group").as_deref(),
                category: q.get("category").as_deref().unwrap_or("all"),
                search: q.get("search").as_deref().unwrap_or(""),
                state: q.get("state").as_deref(),
                pause_reason: q.get("pause_reason").as_deref(),
                provider: q.get("provider").as_deref(),
                model: q.get("model").as_deref(),
                effort: q.get("effort").as_deref(),
            },
            page(q)?,
        )?),
        ("GET", ["agents", a]) => J(record(
            app,
            app.agent_view_for(id(a)?, q.int("agent")?)?,
            q,
        )?),
        ("GET", ["agents", a, "backups"]) => {
            let agent = id(a)?;
            app.agent_project(agent)?;
            J(crate::native_backup::list(
                &app.home,
                agent,
                q.int("after")?.unwrap_or(0),
                usize::try_from(q.int("limit")?.unwrap_or(20)).map_err(|_| bad("invalid limit"))?,
                usize::try_from(q.int("max_bytes")?.unwrap_or(16000))
                    .map_err(|_| bad("invalid max_bytes"))?,
            )?)
        }
        ("GET", ["agents", a, "backups", session, "revisions"]) => {
            let agent = id(a)?;
            app.agent_project(agent)?;
            J(crate::native_backup::list_revisions(
                &app.home,
                agent,
                session,
                q.int("after")?.unwrap_or(0),
                usize::try_from(q.int("limit")?.unwrap_or(20)).map_err(|_| bad("invalid limit"))?,
                usize::try_from(q.int("max_bytes")?.unwrap_or(16000))
                    .map_err(|_| bad("invalid max_bytes"))?,
            )?)
        }
        ("GET", ["agents", a, "backups", session, "changes"]) => {
            let agent = id(a)?;
            app.agent_project(agent)?;
            J(crate::native_backup::list_changes(
                &app.home,
                agent,
                session,
                q.int("after")?.unwrap_or(0),
                usize::try_from(q.int("limit")?.unwrap_or(20)).map_err(|_| bad("invalid limit"))?,
                usize::try_from(q.int("max_bytes")?.unwrap_or(16000))
                    .map_err(|_| bad("invalid max_bytes"))?,
            )?)
        }
        ("GET", ["agents", a, "backups", session, "compare"]) => {
            let agent = id(a)?;
            app.agent_project(agent)?;
            J(crate::native_backup::compare_window(
                &app.home,
                agent,
                session,
                q.int("revision")?
                    .ok_or_else(|| bad("revision is required"))?,
                &q.get("path").ok_or_else(|| bad("path is required"))?,
                usize::try_from(q.int("before")?.unwrap_or(64))
                    .map_err(|_| bad("invalid before"))?,
                usize::try_from(q.int("after")?.unwrap_or(64)).map_err(|_| bad("invalid after"))?,
            )?)
        }
        ("POST", ["agents", a, "backups", "recover"]) => {
            let agent = id(a)?;
            app.agent_project(agent)?;
            let session = text(b, "session")?;
            let mut result = crate::native_backup::recover_revision(
                &app.home,
                agent,
                &session,
                opt_int(b, "revision").unwrap_or(0),
                std::path::Path::new(&text(b, "destination")?),
            )?;
            if let Err(error) = app.lock().log_for(
                agent,
                "user",
                &format!("recovered native session {session} for agent {agent}"),
            ) {
                result["audit_warning"] = json!(error.1);
            }
            J(result)
        }
        ("POST", ["agents", a, "backups", session, "prune"]) => {
            let agent = id(a)?;
            app.agent_project(agent)?;
            let confirm = b["confirm"] == true;
            let mut result = crate::native_backup::cleanup_revisions(
                &app.home,
                agent,
                session,
                int(b, "through")?,
                b["preview_token"].as_str(),
                confirm,
            )?;
            if confirm
                && let Err(error) = app.lock().log_for(
                    agent,
                    "user",
                    &format!(
                        "pruned native revisions through {} for agent {agent}",
                        b["through"]
                    ),
                )
            {
                result["audit_warning"] = json!(error.1);
            }
            J(result)
        }
        ("GET", ["agents", a, "preferences"]) => J(record(
            app,
            app.preferences(id(a)?, q.int("viewer")?.unwrap_or(0))?,
            q,
        )?),
        ("POST", ["agents", a, "preferences"]) => J(app.set_preferences(
            id(a)?,
            opt_int(b, "agent").unwrap_or(0),
            &text(b, "version")?,
            &b["preferences"],
            b["notify"] == true,
        )?),
        ("GET", ["wake-rule"]) => J(record(
            app,
            app.wake_rule(1, &q.get("group").unwrap_or_default(), None)?,
            q,
        )?),
        ("POST", ["wake-rule"]) => {
            let rule = b.get("rule").ok_or_else(|| bad("rule is required"))?;
            J(app.wake_rule(
                1,
                &opt_text(b, "group").unwrap_or_default(),
                Some((&text(b, "version")?, rule)),
            )?)
        }
        ("GET", ["permission-rules"]) => J(record(app, app.permission_rules()?, q)?),
        ("POST", ["permission-rules", "validate"]) => {
            let preset = text(b, "preset")?;
            if preset.len() > 1048576 {
                return Err(bad("permission preset files must fit in 1 MiB"));
            }
            let grants = permission_grants(&parse_json(&preset)?)?;
            J(record(
                app,
                app.validate_permission_preset(opt_int(b, "recipient"), grants)?,
                q,
            )?)
        }
        ("POST", ["permission-rules", "preview"]) => J(record(
            app,
            app.change_permissions(
                &b["change"],
                b["notify"] == true,
                None,
                opt_int(b, "after").unwrap_or(0),
                opt_int(b, "limit").unwrap_or(20).min(20) as usize,
            )?,
            q,
        )?),
        ("POST", ["permission-rules"]) => J(app.change_permissions(
            &b["change"],
            b["notify"] == true,
            Some(&text(b, "version")?),
            0,
            0,
        )?),
        ("GET", ["agents", a, "permissions"]) => {
            J(record(app, app.permissions(id(a)?, q.int("viewer")?)?, q)?)
        }
        ("PUT", ["agents", a, "permissions"])
        | ("POST", ["agents", a, "permissions", "preview"]) => {
            if opt_int(b, "via").is_some_and(|id| id > 0) {
                return Err(Fail(403, "only the user can grant permissions".into()));
            }
            let grants = permission_grants(&b["grants"])?;
            let keep = b
                .get("keep")
                .map(|v| serde_json::from_value::<Vec<i64>>(v.clone()))
                .transpose()
                .map_err(|_| bad("keep requires an array of issued grant IDs"))?
                .unwrap_or_default();
            let version = text(b, "version")?;
            let notify = b["notify"] == true;
            if method == "POST" {
                J(record(
                    app,
                    app.preview_permissions(id(a)?, grants, &keep, &version, notify)?,
                    q,
                )?)
            } else {
                J(app.save_permissions(id(a)?, grants, &keep, &version, &user(b), notify)?)
            }
        }
        ("POST", ["agents", a, "permissions", "issue"]) => {
            J(app.issue_permissions(int(b, "agent")?, id(a)?, permission_grants(&b["grants"])?)?)
        }
        ("POST", ["controls", "delegations", entry, "withdraw"]) => {
            J(app.withdraw_permission(int(b, "agent")?, id(entry)?)?)
        }
        ("POST", ["controls"]) => {
            let request = serde_json::from_value::<crate::app::ControlRequest>(b.clone())
                .map_err(|e| bad(format!("invalid control request: {e}")))?;
            J(app.controls(request, &user(b))?)
        }
        ("GET", ["threads", thread, "draft"]) => J(record(app, app.user_draft(id(thread)?)?, q)?),
        ("PUT", ["threads", thread, "draft"]) => {
            J(app.save_user_draft(id(thread)?, &text(b, "text")?, &text(b, "version")?)?)
        }
        ("GET", ["agents", a, "project"]) => J(json!({"project":app.agent_project(id(a)?)?})),
        ("GET", ["agents", a, "log"] | ["agents", a, "log", _]) => {
            let aid = id(a)?;
            let viewer = q.int("agent")?.unwrap_or(0);
            app.require_activity_reader(aid, viewer)?;
            let path = crate::activity::path(&app.home, aid);
            let (limit, budget) = response_bounds(q, 50)?;
            if let Some(entry) = p.get(3) {
                J(crate::activity::detail_for(
                    &path,
                    id(entry)?,
                    q.int("offset")?.unwrap_or(0),
                    q.int("revision")?,
                    budget,
                    q.get("generation").as_deref(),
                    viewer == 0,
                )?)
            } else {
                let (working, pending) = app.activity_context(aid)?;
                let mut result = crate::activity::page(
                    &path,
                    q.int("before")?,
                    q.int("after")?,
                    limit,
                    budget.saturating_sub(32),
                    working,
                    q.get("generation").as_deref(),
                )?;
                if viewer != 0 {
                    for row in result["items"].as_array_mut().into_iter().flatten() {
                        if row["kind"] == "input" {
                            row["has_detail"] = json!(false);
                        }
                    }
                }
                result["summary"]["pending_messages"] = json!(pending);
                J(result)
            }
        }
        ("GET", ["launches"]) => J(app.launches(q.int("agent")?.unwrap_or(0), page(q)?)?),
        ("POST", ["launches", a, "cancel"]) => {
            J(app.cancel_launch(id(a)?, opt_int(b, "agent").unwrap_or(0))?)
        }
        ("POST", ["agents"]) => {
            let by = opt_int(b, "agent").unwrap_or(0);
            let req = LaunchReq {
                task: text(b, "task")?,
                harness: opt_text(b, "harness"),
                model: opt_text(b, "model"),
                effort: opt_text(b, "effort"),
                name: opt_text(b, "name"),
                group: opt_text(b, "group"),
                force: b["force"].as_bool().unwrap_or(false),
                done: b["done"].as_bool().unwrap_or(false),
                ack_crashes: b["ack_crashes"].as_bool().unwrap_or(false),
            };
            let grants = b.get("grants").map(permission_grants).transpose()?;
            let options = crate::app::LaunchOptions {
                grants,
                launch_guidance: opt_text(b, "launch_guidance"),
                preferences: b.get("preferences").cloned(),
            };
            let project = opt_int(b, "project");
            let via = opt_int(b, "via");
            if b.get("not_before").is_some() || b.get("at_reset").is_some() {
                if via.is_some_and(|v| v > 0) {
                    return Err(bad("schedule as the actual launcher"));
                }
                return Ok(J(app.schedule(
                    by,
                    project,
                    req,
                    options,
                    opt_int(b, "not_before"),
                    opt_text(b, "at_reset"),
                )?));
            }
            let (new, warnings) = app.launch_with_guidance(by, via, project, req, options)?;
            J(json!({ "id": new, "warnings": warnings }))
        }
        ("POST", ["agents", a, "status"]) => {
            app.set_status(id(a)?, &text(b, "text")?)?;
            J(json!({}))
        }
        ("POST", ["agents", a, "group"]) => {
            app.set_group(id(a)?, &text(b, "group")?)?;
            J(json!({}))
        }
        ("POST", ["agents", a, "done"]) => {
            app.mark_done(id(a)?)?;
            J(json!({}))
        }
        ("POST", ["agents", a, "replacement"]) => {
            let warnings = app.queue_replacement(
                id(a)?,
                LaunchReq {
                    task: text(b, "task")?,
                    harness: opt_text(b, "harness"),
                    model: opt_text(b, "model"),
                    effort: opt_text(b, "effort"),
                    name: opt_text(b, "name"),
                    group: opt_text(b, "group"),
                    force: b["force"].as_bool().unwrap_or(false),
                    done: b["done"].as_bool().unwrap_or(false),
                    ack_crashes: b["ack_crashes"].as_bool().unwrap_or(false),
                },
            )?;
            J(json!({"queued":true,"warnings":warnings}))
        }
        ("POST", ["agents", a, "pause"]) => {
            if b.get("locks").is_some() {
                return Err(bad(
                    "pause releases locks automatically; the locks option is unsupported",
                ));
            }
            app.pause(id(a)?, &user(b))?;
            J(json!({}))
        }
        ("POST", ["agents", a, "keep-paused"]) => {
            let id = id(a)?;
            app.keep_paused(id, &user(b))?;
            J(json!({"id":id,"state":"paused","pause_reason":"user"}))
        }
        ("POST", ["agents", a, "resume"]) => {
            J(json!({ "warnings": app.resume(id(a)?, &user(b))? }))
        }
        ("POST", ["agents", a, "close"]) => {
            app.close(id(a)?, &user(b))?;
            J(json!({}))
        }
        ("POST", ["agents", a, "reopen"]) => {
            app.reopen(id(a)?, &user(b))?;
            J(json!({}))
        }
        ("POST", ["pause-all"]) => J(app.pause_all(opt_int(b, "project"), &user(b))?),
        ("POST", ["resume-all"]) => J(app.resume_all(opt_int(b, "project"), &user(b))?),
        ("POST", ["resume-restart"]) => J(app.resume_restart(opt_int(b, "project"), &user(b))?),
        ("GET", ["hook", a, "compact"]) | ("POST", ["hook", a]) => {
            let agent = id(a)?;
            let compact = p.len() == 3;
            let turn = app.lock().procs.get(&agent).map(|proc| proc.pid);
            let (text, ranges, delivery) = if compact {
                (
                    app.compaction_guidance(agent)?,
                    vec![],
                    crate::app::UpdateDelivery::default(),
                )
            } else {
                app.hook_delivery(agent)?
            };
            let response = json!({"text":text});
            if text.is_empty() {
                J(response)
            } else {
                let app = app.clone();
                Reply::Delivered(
                    response,
                    Box::new(move |ok| {
                        if let Some(pid) = turn
                            && app
                                .lock()
                                .procs
                                .get(&agent)
                                .is_some_and(|proc| proc.pid == pid)
                        {
                            crate::run::record_input(
                                &app,
                                agent,
                                if compact {
                                    "After compaction"
                                } else {
                                    "Tool update"
                                },
                                if ok { "returned" } else { "failed" },
                                &text,
                            );
                        }
                        app.finish_delivery(agent, &ranges, &delivery, ok)
                    }),
                )
            }
        }
        ("POST", ["wait", a]) => {
            let timeout = u64::try_from(int(b, "timeout")?)
                .map_err(|_| bad("wait timeout must be 1–3600 seconds"))?;
            J(app.wait_for(id(a)?, timeout, wait_options(b)?)?)
        }
        ("POST", ["wait", a, "ack"]) => {
            app.ack_updates(id(a)?, int(b, "delivery_id")?)?;
            J(json!({"acknowledged":true}))
        }
        ("GET", ["subscriptions"]) => J(app.subscriptions_page(
            q.int("agent")?.ok_or_else(|| bad("agent is required"))?,
            q.int("viewer")?,
            page(q)?,
        )?),
        ("GET", ["subscriptions", subscription]) => J(record(
            app,
            app.subscription_view(id(subscription)?, q.int("viewer")?)?,
            q,
        )?),
        ("POST", ["subscriptions"]) => J(app.subscribe(
            identity(b, "agent")?,
            subscription_timeout(b)?,
            wait_options(b)?,
        )?),
        ("POST", ["subscriptions", subscription, "cancel"]) => {
            J(app.cancel_subscription(id(subscription)?, identity(b, "agent")?)?)
        }

        // threads and messages
        ("GET", ["threads"]) => J(app.filtered_threads_page(
            q.int("project")?,
            q.int("agent")?,
            q.int("viewer")?,
            ThreadFilter {
                search: q.get("search"),
                id: q.int("id")?,
                members: q.get("members"),
                member_match: q.get("member_match"),
                category: q.get("category"),
            },
            q.get("sort").as_deref().unwrap_or("latest_message"),
            q.get("cursor").as_deref(),
            page(q)?,
        )?),
        ("POST", ["threads"]) => {
            let by = opt_int(b, "agent").unwrap_or(0);
            let private = boolean(b, "private", false)?;
            let joinable = boolean(b, "joinable", true)? && !private;
            let (tid, members) = app.create_thread(
                by,
                opt_int(b, "project"),
                ThreadReq {
                    title: text(b, "title")?,
                    members: list(b, "members"),
                    include_user: boolean(b, "include_user", by == 0)?,
                    watch: list(b, "watch"),
                    private,
                    joinable,
                },
            )?;
            J(json!({ "id": tid, "members": members, "private": private, "joinable": joinable }))
        }
        ("GET", ["threads", t]) => {
            let actor = q.int("agent")?;
            let tid = id(t)?;
            let source = app.thread_page(tid, actor, page(q)?)?;
            message_reply(
                app,
                actor,
                source,
                Some((format!("thread:{tid}"), q)),
                false,
            )?
        }
        ("GET", ["threads", t, "events"]) => {
            let (limit, bytes) = response_bounds(q, 50)?;
            J(app.thread_changes_page(
                id(t)?,
                q.int("agent")?.unwrap_or(0),
                q.int("before")?,
                q.int("after")?,
                limit,
                bytes,
            )?)
        }
        ("GET", ["threads", t, "metadata"]) => J(record(
            app,
            app.thread_metadata(id(t)?, q.int("agent")?)?,
            q,
        )?),
        ("GET", ["threads", t, "messages"]) => {
            let actor = q.int("agent")?;
            message_reply(
                app,
                actor,
                app.messages_page(id(t)?, actor, page(q)?)?,
                None,
                false,
            )?
        }
        ("GET", ["threads", t, "messages", "context"]) => J(app.message_context_page(
            id(t)?,
            q.int("message")?
                .ok_or_else(|| bad("message is required"))?,
            q.int("agent")?,
            q.int("limit")?.unwrap_or(50),
            q.int("max_bytes")?.unwrap_or(16000),
        )?),
        ("POST", ["threads", t, "read"]) => {
            if b.get("agent").is_some_and(|a| a.as_i64() != Some(0)) {
                return Err(bad("only the user can mark a thread read"));
            }
            J(app.read_thread(
                id(t)?,
                b["message"]
                    .as_i64()
                    .ok_or_else(|| bad("message must be an integer"))?,
            )?)
        }
        ("POST", ["threads", t, "members"]) => J(
            json!({ "members": app.add_members(id(t)?, &list(b, "members"), opt_int(b, "agent").unwrap_or(0))? }),
        ),
        ("POST", ["threads", t, "members", "remove"]) => J(
            json!({ "members": app.remove_members(id(t)?, &list(b, "members"), opt_int(b, "agent").unwrap_or(0))? }),
        ),
        ("POST", ["threads", t, "access"]) => {
            let access = text(b, "access")?;
            app.set_thread_access(
                id(t)?,
                identity(b, "agent")?,
                &access,
                b.get("if_access").and_then(Value::as_str),
            )?;
            J(json!({"access":access}))
        }
        ("POST", ["threads", t, action @ ("close" | "reopen")]) => {
            let closed = *action == "close";
            app.set_thread_closed(id(t)?, identity(b, "agent")?, closed)?;
            J(json!({"closed":closed}))
        }
        ("POST", ["threads", t, "owner"]) => {
            let owner = int(b, "owner")?;
            app.transfer_thread_owner(id(t)?, owner, identity(b, "agent")?)?;
            J(json!({"owner":owner}))
        }
        ("POST", ["threads", t, "user"]) => {
            if b.get("agent").is_some_and(|a| a.as_i64() != Some(0)) {
                return Err(bad("only the user can change user membership"));
            }
            app.user_membership(
                id(t)?,
                b["joined"]
                    .as_bool()
                    .ok_or_else(|| bad("joined must be true or false"))?,
            )?;
            J(json!({}))
        }
        ("GET", ["folders"]) => J(folders(
            q.get("path").as_deref(),
            q.get("hidden").as_deref() == Some("1"),
            q,
        )?),
        ("POST", ["folders"]) => {
            let parent =
                std::fs::canonicalize(text(b, "parent")?).map_err(|e| bad(e.to_string()))?;
            if parent.to_str().is_none() {
                return Err(bad("folder path is not valid UTF-8"));
            }
            let name = text(b, "name")?;
            if name.is_empty()
                || name == "."
                || name == ".."
                || name.contains(['/', '\\'])
                || name.contains('\0')
            {
                return Err(bad("give a folder name, not a path"));
            }
            let path = parent.join(name);
            std::fs::create_dir(&path).map_err(|e| bad(format!("cannot create folder: {e}")))?;
            J(json!({"path":path}))
        }
        ("POST", ["usage", "check"]) => {
            let provider = text(b, "provider")?;
            if !crate::harness::KNOWN.contains(&provider.as_str()) {
                return Err(bad("unknown provider"));
            }
            app.lock().db.execute("INSERT INTO global.usage_checks(provider,next_check) VALUES(?1,?2) ON CONFLICT(provider) DO UPDATE SET next_check=?2", rusqlite::params![provider,crate::app::now()])?;
            J(json!({}))
        }
        ("POST", ["messages"]) => {
            let tags: Vec<String> =
                serde_json::from_value(b.get("tags").cloned().unwrap_or_else(|| json!([])))
                    .map_err(|_| bad("tags must be strings"))?;
            let (mid, not_woken) = app.post_message(
                opt_int(b, "agent").unwrap_or(0),
                int(b, "thread")?,
                &text(b, "text")?,
                &tags,
                opt_int(b, "reopen"),
            )?;
            let not_woken: Vec<Value> = not_woken
                .into_iter()
                .map(|(agent, reason)| json!({ "agent": agent, "reason": reason }))
                .collect();
            J(json!({ "id": mid, "not_woken": not_woken }))
        }
        ("GET", ["cost"]) => J(app.cost(
            crate::app::cost::CostQuery {
                agent: q.int("agent")?,
                group: q.get("group"),
                model: q.get("model"),
                from: q.int("from")?,
                to: q.int("to")?,
                by: q.get("by"),
            },
            page(q)?,
        )?),
        ("GET", ["model-notes"]) => J(app.model_notes(page(q)?)?),
        ("POST", ["model-notes"]) => J(app.add_model_note(
            serde_json::from_value(b["entry"].clone())
                .map_err(|e| bad(format!("invalid model notes: {e}")))?,
        )?),
        ("GET", ["tags"]) => J(app.tags_page(q.int("project")?, q.int("viewer")?, page(q)?)?),
        ("GET", ["messages", "search"]) => J(app.search_messages(
            q.int("project")?,
            q.int("viewer")?,
            MessageSearch {
                tag: q.get("tag"),
                text: q.get("text"),
                id: q.int("id")?,
                thread: q.int("thread")?,
                threads: q.get("threads"),
                sender: q.int("sender")?,
                from: q.int("from")?,
                to: q.int("to")?,
            },
            page(q)?,
        )?),
        ("GET", ["threads", t, "message-receipts"]) => J(app.thread_receipts(
            id(t)?,
            &q.get("ids").ok_or_else(|| bad("ids is required"))?,
            q.get("since").as_deref(),
        )?),
        ("GET", ["messages", m, "receipts"]) => J(app.message_receipts(id(m)?, page(q)?)?),
        ("GET", ["messages", m]) => {
            let actor = q.int("agent")?;
            let mid = id(m)?;
            message_reply(
                app,
                actor,
                app.message_for_thread(mid, actor, q.int("thread")?)?,
                Some((format!("message:{mid}"), q)),
                false,
            )?
        }
        ("GET", ["inbox", a]) => {
            let agent = id(a)?;
            message_reply(
                app,
                Some(agent),
                app.inbox_page(agent, q.get("mark").as_deref().unwrap_or("new"), page(q)?)?,
                None,
                q.get("mark").as_deref().unwrap_or("new") == "new",
            )?
        }
        ("POST", ["marks"]) => {
            let ids: Vec<i64> = b["ids"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default();
            if ids.is_empty() {
                return Err(bad("ids is required"));
            }
            J(app.set_marks(int(b, "agent")?, &ids, &text(b, "mark")?)?)
        }

        // locks
        ("GET", ["global-locks"]) => J(app.shared_locks_page(page(q)?)?),
        ("GET", ["locks"]) => J(app.locks_page(q.int("project")?, page(q)?)?),
        ("GET", [resource @ ("locks" | "global-locks"), selector]) => {
            let lookup = if *selector == "by-name" {
                let name = q
                    .get("name")
                    .filter(|s| !s.trim().is_empty() && !s.contains('\n'))
                    .ok_or_else(|| bad("a nonempty, single-line lock name is required"))?;
                crate::app::LockLookup::Name(name)
            } else {
                crate::app::LockLookup::Id(id(selector)?)
            };
            let lock = if *resource == "global-locks" {
                app.shared_lock_view(lookup)?
            } else {
                app.lock_view(lookup, q.int("project")?)?
            };
            J(record(app, lock, q)?)
        }
        ("POST", ["locks"]) => {
            // An agent's lock goes in its own project.
            let project = match opt_int(b, "agent").filter(|agent| *agent > 0) {
                Some(a) => app.agent_project(a)?,
                None => int(b, "project")?,
            };
            app.new_lock(project, &text(b, "name")?, &text(b, "about")?)?;
            J(json!({}))
        }
        ("POST", ["locks", "acquire"]) => {
            let ttl =
                match b.get("ttl") {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(value.as_u64().ok_or_else(|| {
                        bad("lock TTL must be a positive whole number of seconds")
                    })?),
                };
            let wait = b
                .get("wait")
                .map(|value| {
                    value.as_u64().ok_or_else(|| {
                        bad("lock wait must be a nonnegative whole number of seconds")
                    })
                })
                .transpose()?
                .unwrap_or(0);
            let agent = int(b, "agent")?;
            let name = text(b, "name")?;
            let run = boolean(b, "run", false)?;
            let renewing = b.get("renew").is_some();
            if renewing && (run || wait != 0) {
                return Err(bad("renew cannot start or wait for a lease"));
            }
            let run_id = if run {
                Some(crate::harness::try_new_uuid().map_err(|e| bad(e.to_string()))?)
            } else {
                opt_text(b, "renew")
            };
            let lease = crate::app::LeaseRequest { run_id, renewing };
            let (result, expires) = if boolean(b, "global", false)? {
                app.acquire_shared_lease(agent, &name, wait, ttl, &lease)?
            } else {
                app.acquire_lease(agent, &name, wait, ttl, &lease)?
            };
            let mut reply = json!({"result":result,"expires_at":expires});
            if let Some(id) = lease.run_id {
                reply["run_id"] = json!(id);
            }
            J(reply)
        }
        ("POST", ["locks", "release"]) => {
            if boolean(b, "global", false)? {
                app.release_shared(int(b, "agent")?, &text(b, "name")?, b["run_id"].as_str())?;
            } else {
                app.release_lease(int(b, "agent")?, &text(b, "name")?, b["run_id"].as_str())?;
            }
            J(json!({}))
        }
        ("POST", ["agents", caller, "locks", action @ ("enable" | "disable")]) => {
            let enabled = *action == "enable";
            let changed = app.set_lock_enabled(1, &text(b, "name")?, enabled, Some(id(caller)?))?;
            J(json!({"disabled":!enabled,"changed":changed}))
        }
        ("POST", ["locks", action @ ("enable" | "disable")]) => {
            let enabled = *action == "enable";
            let changed =
                app.set_lock_enabled(int(b, "project")?, &text(b, "name")?, enabled, None)?;
            J(json!({"disabled":!enabled,"changed":changed}))
        }
        ("POST", ["locks", "free"]) => {
            let project = int(b, "project")?;
            let name = text(b, "name")?;
            if b.get("expected_holder").is_some() {
                return Err(bad(
                    "expected_holder is unsupported; paused agents release their locks automatically",
                ));
            }
            app.free(project, &name, &user(b))?;
            J(json!({}))
        }

        // limits, activity, settings
        ("GET", ["limits"]) => J(record(app, app.limits(q.int("project")?)?, q)?),
        ("GET", ["activity"]) => {
            J(app.activity_page(q.int("project")?, page(q)?, q.int("agent")?)?)
        }
        ("GET", ["activity", a]) => J(record(
            app,
            app.activity_view(id(a)?, q.int("project")?, q.int("agent")?)?,
            q,
        )?),
        ("GET", ["watch"]) => {
            if q.int("viewer")?.unwrap_or(0) != 0 {
                return Err(Fail(
                    403,
                    "watch is an owner read; agents use wait or subscribe".into(),
                ));
            }
            if q.get("global").is_some() && q.get("lock").is_none() {
                return Err(bad("global requires a lock"));
            }
            let lock = q.get("lock");
            let lifecycle_default = lock.is_none()
                || ["agents", "states", "status_text"]
                    .iter()
                    .any(|key| q.get(key).is_some());
            let messages_default = lock.is_none() || q.get("thread").is_some();
            J(app.owner_watch(
                q.int("project")?
                    .ok_or_else(|| bad("choose a project to watch"))?,
                crate::app::OwnerWatch {
                    lock: lock.map(|name| crate::app::LockWatch {
                        name,
                        global: q.get("global").as_deref() == Some("1"),
                    }),
                    after: q.int("after")?,
                    agents: q.get("agents"),
                    states: q.get("states"),
                    lifecycle: q.get("lifecycle").map_or(lifecycle_default, |v| v == "1"),
                    status_text: q.get("status_text").as_deref().unwrap_or("0") == "1",
                    messages: q.get("messages").map_or(messages_default, |v| v == "1"),
                    thread: q.int("thread")?,
                    limit: q.int("limit")?.unwrap_or(50),
                    max_bytes: q.int("max_bytes")?.unwrap_or(16000),
                },
            )?)
        }
        ("GET", ["history"]) => J(app.history(
            q.int("project")?,
            q.int("viewer")?,
            HistoryQuery {
                agent: q.int("agent")?,
                thread: q.int("thread")?,
                lock: q.get("lock"),
                kind: q.get("kind"),
                before: q.int("before")?,
                after: q.int("after")?,
                limit: q.int("limit")?.unwrap_or(50),
                max_bytes: q.int("max_bytes")?.unwrap_or(16000),
            },
        )?),
        ("GET", ["history", event]) => J(record(
            app,
            app.history_event(q.int("project")?, id(event)?, q.int("viewer")?)?,
            q,
        )?),
        ("GET", ["receipts", event]) => J(record(
            app,
            app.receipt_view(id(event)?, q.int("agent")?)?,
            q,
        )?),
        ("GET", ["notices", agent]) => J(app.notices_page(id(agent)?, page(q)?)?),
        ("GET", ["notices", agent, notice]) => {
            J(record(app, app.notice_view(id(agent)?, id(notice)?)?, q)?)
        }

        // configs: Default (id 1), saved ones, and each project's choice
        ("GET", ["configs"]) => J(app.configs_page(page(q)?)?),
        ("GET", ["configs", c]) => J(record(app, app.config_view(id(c)?)?, q)?),
        ("POST", ["configs"]) => {
            let id = app.add_config(&text(b, "name")?, settings(b, "settings")?, &user(b))?;
            J(json!({ "id": id }))
        }
        ("PUT", ["configs", c]) => {
            let name = opt_text(b, "name");
            app.patch_config(
                id(c)?,
                name.as_deref(),
                b.get("settings")
                    .map(|_| settings(b, "settings"))
                    .transpose()?,
                &user(b),
            )?;
            J(json!({}))
        }
        ("POST", ["configs", c, "remove"]) => {
            app.remove_config(id(c)?, &user(b))?;
            J(json!({}))
        }
        ("PUT", ["projects", p, "config"]) => {
            let custom = if b["custom"].is_null() {
                None
            } else {
                Some(settings(b, "custom")?)
            };
            app.set_project_config(id(p)?, opt_int(b, "config"), custom, &user(b))?;
            J(json!({}))
        }
        _ => return Err(not_found(format!("no route {method} /{}", p.join("/")))),
    };
    if method != "GET"
        && !matches!(p, ["hook", _] | ["wait", ..])
        && let Reply::Json(value) = reply
    {
        let agent = opt_int(b, "agent");
        let thread = opt_int(b, "thread").or_else(|| match p {
            ["threads", t, ..] => t.parse().ok(),
            ["threads"] => value["id"].as_i64(),
            _ => None,
        });
        let project = opt_int(b, "project").or_else(|| match p {
            ["projects", id, ..] => id.parse().ok(),
            ["projects"] => value["id"].as_i64(),
            ["agents", id, ..] => id.parse().ok().and_then(|id| app.agent_project(id).ok()),
            ["agents"] => value["id"]
                .as_i64()
                .and_then(|id| app.agent_project(id).ok()),
            _ => None,
        });
        return Ok(J(app.compact_receipt(value, agent, project, thread)));
    }
    Ok(reply)
}

fn response_bounds(q: &Query, default_limit: i64) -> R<(usize, usize)> {
    let limit = q.int("limit")?.unwrap_or(default_limit);
    let bytes = q.int("max_bytes")?.unwrap_or(16000);
    if !(1..=200).contains(&limit) || !(512..=65536).contains(&bytes) {
        return Err(bad("limit must be 1–200 and max_bytes 512–65536"));
    }
    Ok((limit as usize, bytes as usize))
}

fn fingerprint(value: &str) -> String {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hash);
    format!("{:016x}", hash.finish())
}

fn folders(path: Option<&str>, hidden: bool, q: &Query) -> R<Value> {
    let (limit, budget) = response_bounds(q, 50)?;
    let before = q.get("before");
    let after = q.get("after");
    if q.get("since").is_some()
        && (before.is_some() || after.is_some() || q.get("revision").is_some())
    {
        return Err(bad(
            "since is only for a fresh folder listing, without a revision cursor",
        ));
    }
    if before.is_some() && after.is_some() {
        return Err(bad("use one before or after folder cursor"));
    }
    if (before.is_some() || after.is_some()) && q.get("revision").is_none() {
        return Err(bad("revision is required to continue a folder listing"));
    }
    for cursor in before.iter().chain(after.iter()) {
        if !cursor.starts_with("d:") && !cursor.starts_with("f:") {
            return Err(bad("folder cursor must begin with d: or f:"));
        }
    }
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| bad("home folder unavailable"))?;
    let path = path
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.clone());
    let path = std::fs::canonicalize(path).map_err(|e| bad(format!("cannot open folder: {e}")))?;
    if path.to_str().is_none() || home.to_str().is_none() {
        return Err(bad(
            "folder path is not valid UTF-8; use a UTF-8 folder name",
        ));
    }
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(&path).map_err(|e| bad(format!("cannot list folder: {e}")))? {
        let entry = entry.map_err(|e| bad(e.to_string()))?;
        if entry.path().to_str().is_none() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !hidden && name.starts_with('.') {
            continue;
        }
        entries.push(json!({"name":name,"path":entry.path(),"directory":entry.path().is_dir()}));
    }
    entries.sort_by(|a, b| {
        b["directory"]
            .as_bool()
            .cmp(&a["directory"].as_bool())
            .then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
    });
    let revision = fingerprint(&json!([path, hidden, entries]).to_string());
    if q.get("revision").is_some_and(|v| v != revision) {
        return Err(Fail(
            409,
            "folder listing changed; restart its first page".into(),
        ));
    }
    if q.get("since").as_deref() == Some(&revision) {
        return Ok(json!({"unchanged":true,"revision":revision}));
    }
    let key = |entry: &Value| {
        format!(
            "{}:{}",
            if entry["directory"] == true { "d" } else { "f" },
            entry["name"].as_str().unwrap()
        )
    };
    let total = entries.len();
    entries.retain(|entry| {
        before.as_ref().is_none_or(|c| key(entry) < *c)
            && after.as_ref().is_none_or(|c| key(entry) > *c)
    });
    if before.is_some() {
        entries.reverse();
    }
    let count = entries.len();
    let envelope = |items: &Vec<Value>, more: bool| {
        let cursor = items.last().map(&key);
        json!({"path":path,"parent":path.parent(),"home":home,"entries":items,"has_more":more,"truncated":more,
            "next_before":if before.is_some(){cursor.clone()}else{None},"next_after":if before.is_none(){cursor}else{None},"revision":revision,"total":total})
    };
    let mut result = Vec::new();
    for entry in entries.into_iter().take(limit) {
        result.push(entry);
        if envelope(&result, true).to_string().len() > budget {
            result.pop();
            if result.is_empty() {
                return Err(bad(
                    "max_bytes too small for this folder entry; increase max_bytes",
                ));
            }
            break;
        }
    }
    let response = envelope(&result, result.len() < count);
    if response.to_string().len() > budget {
        return Err(bad("max_bytes too small for folder metadata"));
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn failed_inbox_response_does_not_consume_message_notification() {
        let home = std::env::temp_dir().join(format!(
            "acom-inbox-delivery-{}",
            crate::harness::new_uuid()
        ));
        let app = App::open(home.clone(), "http://127.0.0.1:0".into()).unwrap();
        app.lock().db.execute_batch("INSERT INTO projects(id,path,name,created_at) VALUES(1,'/fixture','fixture',0);
            INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
                VALUES(1,1,'reader','fixture','codex','gpt-6-sol','medium','closed',0,0);
            INSERT INTO threads(id,project,title,created_by,created_at) VALUES(1,1,'fixture',0,0);
            INSERT INTO members(thread_id,agent_id) VALUES(1,1);
            INSERT INTO messages(id,thread_id,sender,text,at) VALUES(1,1,0,'message body',1);").unwrap();
        let notified = || {
            app.lock()
                .db
                .query_row(
                    "SELECT last_notified FROM members WHERE thread_id=1 AND agent_id=1",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap()
        };
        let read =
            || match route(&app, "GET", &["inbox", "1"], &Query("mark=new"), &json!({})).unwrap() {
                Reply::Delivered(value, after) => {
                    assert_eq!(value["items"][0]["text"], "message body");
                    after
                }
                _ => panic!("inbox with a complete body must confirm delivery"),
            };
        read()(false).unwrap();
        assert_eq!(
            notified(),
            0,
            "a failed response must leave the message pending"
        );
        read()(true).unwrap();
        assert_eq!(notified(), 1);
        drop(app);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn route_contracts_reject_unknown_and_malformed_values() {
        let bad = [
            (
                "POST",
                vec!["subscriptions"],
                "",
                json!({"agent":1,"agents":"all","state":["idle"]}),
            ),
            (
                "POST",
                vec!["wait", "1"],
                "",
                json!({"timeout":1,"agents":"all","state":["idle"]}),
            ),
            (
                "POST",
                vec!["agents"],
                "",
                json!({"task":"test","project":1,"force":"false"}),
            ),
            (
                "POST",
                vec!["agents"],
                "",
                json!({"task":"test","project":1,"model":""}),
            ),
            (
                "POST",
                vec!["agents"],
                "",
                json!({"task":"test","project":"1"}),
            ),
            (
                "POST",
                vec!["agent-config"],
                "",
                json!({"id":1,"ack_crashes":null}),
            ),
            (
                "POST",
                vec!["threads"],
                "",
                json!({"project":1,"title":"test","members":[true]}),
            ),
            (
                "POST",
                vec!["threads"],
                "",
                json!({"project":1,"title":"test","watch":{}}),
            ),
            (
                "POST",
                vec!["threads", "1", "members"],
                "",
                json!({"members":null}),
            ),
            (
                "POST",
                vec!["threads", "1", "members"],
                "",
                json!({"members":[]}),
            ),
            (
                "POST",
                vec!["marks"],
                "",
                json!({"agent":1,"ids":[1,"2"],"mark":"read"}),
            ),
            (
                "POST",
                vec!["projects"],
                "",
                json!({"path":"/unused","via":"1"}),
            ),
            (
                "POST",
                vec!["projects"],
                "ignored=1",
                json!({"path":"/unused"}),
            ),
            ("POST", vec!["pause-all"], "", Value::Null),
            ("POST", vec!["pause-all"], "", json!([])),
            ("GET", vec!["agents"], "project=1&projects=2", Value::Null),
            ("GET", vec!["agents"], "project=1&project=2", Value::Null),
            ("GET", vec!["agents"], "project=1&%70roject=2", Value::Null),
            ("GET", vec!["agents"], "project", Value::Null),
            ("GET", vec!["agents"], "project=", Value::Null),
            ("GET", vec!["agents"], "search=%FF", Value::Null),
            ("GET", vec!["agents"], "search=%2", Value::Null),
            ("GET", vec!["agents"], "before=1&after=0", Value::Null),
            ("GET", vec!["agents"], "category=workng", Value::Null),
            ("GET", vec!["agents"], "max_bytes=1", Value::Null),
            ("GET", vec!["folders"], "hidden=true", Value::Null),
            (
                "GET",
                vec!["threads", "1"],
                "agent=1&version=v",
                Value::Null,
            ),
            ("GET", vec!["agents", "1"], "version=v", Value::Null),
            ("GET", vec!["catalog"], "", json!({"ignored":true})),
        ];
        for (method, path, query, body) in bad {
            let error = super::validate_request(method, &path, &super::Query(query), &body)
                .expect_err(&format!("{method} {path:?}?{query} {body}"));
            assert_eq!(error.0, 400, "{error:?}");
        }
    }

    #[test]
    fn bulk_routes_reject_invalid_scope_instead_of_becoming_global() {
        for route in ["pause-all", "resume-all", "resume-restart"] {
            for value in [
                Value::Null,
                json!(0),
                json!(-1),
                json!(1.5),
                json!("1"),
                json!(true),
                json!([]),
                json!({}),
            ] {
                let error = super::validate_request(
                    "POST",
                    &[route],
                    &super::Query(""),
                    &json!({"project":value}),
                )
                .unwrap_err();
                assert_eq!(error.0, 400, "{route}: {value}");
            }
            assert!(
                super::validate_request("POST", &[route], &super::Query("project=1"), &json!({}))
                    .is_err()
            );
        }
    }

    #[test]
    fn route_contracts_keep_explicit_client_nulls_and_query_filters() {
        for (method, path, query, body) in [
            ("GET", vec![], "project=1", Value::Null),
            ("POST", vec!["pause-all"], "", json!({"project":1})),
            ("POST", vec!["resume-all"], "", json!({"project":1})),
            ("POST", vec!["resume-restart"], "", json!({"project":1})),
            (
                "POST",
                vec!["threads"],
                "",
                json!({"project":1,"title":"test","private":true,"joinable":true}),
            ),
            (
                "POST",
                vec!["agents"],
                "",
                json!({"project":1,"task":"test","harness":null,"model":null,"effort":null,"name":"","group":""}),
            ),
            (
                "POST",
                vec!["threads"],
                "",
                json!({"project":1,"title":"test","members":[1,0,"2"]}),
            ),
            (
                "POST",
                vec!["agent-config"],
                "",
                json!({"id":1,"agent":1,"model":null,"effort":"high","continuation":null,"ack_crashes":false}),
            ),
            (
                "POST",
                vec!["locks", "acquire"],
                "",
                json!({"agent":1,"name":"test","ttl":null,"wait":0}),
            ),
            (
                "PUT",
                vec!["projects", "1", "config"],
                "",
                json!({"config":1,"custom":null}),
            ),
            (
                "GET",
                vec!["agents"],
                "&%70roject=1&group=&search=&limit=50&max_bytes=16000",
                Value::Null,
            ),
            (
                "GET",
                vec!["agents", "1", "log"],
                "after=0&limit=100",
                Value::Null,
            ),
            (
                "GET",
                vec!["threads", "1"],
                "agent=1&after=0&offset=0&version=abc&max_bytes=512",
                Value::Null,
            ),
            (
                "GET",
                vec!["folders"],
                "path=%2F&hidden=0&after=d%3Atest&revision=abc",
                Value::Null,
            ),
        ] {
            super::validate_request(method, &path, &super::Query(query), &body)
                .unwrap_or_else(|error| panic!("{method} {path:?}?{query} {body}: {error:?}"));
        }
        assert_eq!(super::Query("%70roject=2").get("project"), Some("2".into()));
        assert_eq!(super::id("0").unwrap_err().0, 400);
        assert_eq!(super::id("-1").unwrap_err().0, 400);
    }

    #[test]
    fn rejected_route_inputs_leave_business_state_unchanged() {
        let home = std::env::temp_dir().join(format!(
            "acom-request-validation-{}",
            crate::harness::new_uuid()
        ));
        let app = crate::app::App::open(home.clone(), "http://127.0.0.1:0".into()).unwrap();
        app.lock().db.execute_batch("INSERT INTO projects(id,path,name,created_at) VALUES(1,'/validation','validation',0);
            INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
            VALUES(1,1,'watcher','test','codex','gpt-6-sol','medium','working',0,0);").unwrap();
        let before = app.lock().db.total_changes();
        for (path, body) in [
            (
                vec!["subscriptions"],
                json!({"agent":1,"agents":"all","state":["idle"]}),
            ),
            (
                vec!["wait", "1"],
                json!({"timeout":1,"agents":"all","state":["idle"]}),
            ),
            (
                vec!["threads"],
                json!({"title":"must not create","project":1,"members":[true]}),
            ),
            (
                vec!["agents"],
                json!({"task":"must not launch","project":1,"force":"false"}),
            ),
            (
                vec!["agents"],
                json!({"task":"must not launch","project":1,"grants":null}),
            ),
            (
                vec!["agents"],
                json!({"task":"must not launch","project":1,"grants":[{"action":"close","scope":"project","states":["idle"],"typo":true}]}),
            ),
            (
                vec!["agents", "1", "replacement"],
                json!({"task":"must not launch","grants":[]}),
            ),
            (
                vec!["agent-config"],
                json!({"id":1,"effort":"high","ack_crashes":"false"}),
            ),
        ] {
            let error = super::route(&app, "POST", &path, &super::Query(""), &body)
                .err()
                .unwrap();
            assert_eq!(error.0, 400, "{error:?}");
            assert_eq!(app.lock().db.total_changes(), before);
        }
        let version = app.permissions(1, None).unwrap()["version"].clone();
        for via in [1, 999] {
            let error = super::route(&app, "PUT", &["agents", "1", "permissions"], &super::Query(""),
                &json!({"version":version,"via":via,"grants":[{"action":"close","scope":"project","states":["idle"]}]}))
                .err().expect("agents cannot grant themselves owner controls");
            assert_eq!(error.0, 403);
            assert_eq!(app.lock().db.total_changes(), before);
        }
        for body in [
            json!({"version":version,"grants":null}),
            json!({"version":version,"via":null,"grants":[]}),
        ] {
            let error = super::route(
                &app,
                "PUT",
                &["agents", "1", "permissions"],
                &super::Query(""),
                &body,
            )
            .err()
            .unwrap();
            assert_eq!(error.0, 400);
            assert_eq!(app.lock().db.total_changes(), before);
        }
        assert_eq!(
            super::route(
                &app,
                "POST",
                &["not-a-route"],
                &super::Query("unknown=1"),
                &json!({"typo":true})
            )
            .err()
            .unwrap()
            .0,
            404
        );
        for path in ["overview", "settings", "limits", "agents"] {
            assert_eq!(
                super::route(
                    &app,
                    "GET",
                    &[path],
                    &super::Query("project=999"),
                    &Value::Null
                )
                .err()
                .unwrap()
                .0,
                404,
                "{path} must not silently fall back to another project"
            );
        }
        for query in [
            "state=",
            "state=Paused",
            "state=active",
            "state=idle,paused",
            "pause_reason=",
            "pause_reason=user",
            "pause_reason=all",
            "pause_reason=unknown",
        ] {
            let error = super::route(&app, "GET", &["agents"], &super::Query(query), &Value::Null)
                .err()
                .unwrap();
            assert_eq!(error.0, 400, "{query}: {error:?}");
            assert!(error.1.contains("must be"), "{error:?}");
            assert_eq!(app.lock().db.total_changes(), before);
        }
        for query in [
            "state=idle",
            "state=paused&pause_reason=manual",
            "pause_reason=limit",
            "pause_reason=restart",
            "state=working&pause_reason=limit",
            "state=closed&pause_reason=manual",
        ] {
            super::route(&app, "GET", &["agents"], &super::Query(query), &Value::Null)
                .unwrap_or_else(|error| panic!("{query}: {error:?}"));
            assert_eq!(app.lock().db.total_changes(), before);
        }
        assert!(matches!(
            super::route(&app, "GET", &[], &super::Query("project=999"), &Value::Null).unwrap(),
            super::Reply::Html(_)
        ));
        assert!(matches!(
            super::route(
                &app,
                "GET",
                &[],
                &super::Query("project=999&thread=12&message=83"),
                &Value::Null
            )
            .unwrap(),
            super::Reply::Html(_)
        ));
        for query in [
            "thread=0",
            "thread=-1",
            "message=bad",
            "message=0",
            "thread=1&thread=2",
            "message=1&message=2",
            "thread=1&unknown=2",
        ] {
            assert_eq!(
                super::route(&app, "GET", &[], &super::Query(query), &Value::Null)
                    .err()
                    .unwrap()
                    .0,
                400,
                "{query}"
            );
        }
        assert_eq!(app.lock().db.total_changes(), before);
        drop(app);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn nonobject_bodies_and_conflicting_folder_poll_cursors_are_rejected() {
        for body in ["null", "[]", "true", "1", "\"text\""] {
            assert_eq!(super::parse_body(body).unwrap_err().0, 400);
        }
        for query in [
            "since=r&after=d:a&revision=r",
            "since=r&revision=r",
            "since=r&before=f:a&revision=r",
        ] {
            assert_eq!(
                super::folders(None, false, &super::Query(query))
                    .unwrap_err()
                    .0,
                400
            );
        }
    }

    #[test]
    fn duplicate_json_fields_are_rejected_at_every_depth() {
        for body in [
            r#"{"agent":1,"agent":0}"#,
            r#"{"agent":1,"\u0061gent":0}"#,
            r#"{"settings":{"limits":{"max_active":1,"max_active":2}}}"#,
            r#"{"items":[{"state":"idle","state":"working"}]}"#,
        ] {
            let error = super::parse_body(body).expect_err(body);
            assert_eq!(error.0, 400);
            assert!(error.1.contains("duplicate field"), "{error:?}");
        }
        assert_eq!(
            super::parse_body(r#"{"items":[1,2.5,null,true,"text"],"task":"λ"}"#).unwrap(),
            json!({"items":[1,2.5,null,true,"text"],"task":"λ"})
        );
    }

    #[test]
    fn wait_watch_options_are_strictly_typed() {
        let options = super::wait_options(
            &serde_json::json!({"agents":[3,1],"states":["crashed"],"status_text":true,"after":0}),
        )
        .unwrap();
        assert!(
            matches!(options.agents,Some(crate::app::WaitAgents::Selected(ids)) if ids==vec![3,1])
        );
        assert_eq!(options.states, Some(vec!["crashed".into()]));
        assert!(options.status_text);
        assert_eq!(options.after, Some(0));
        assert!(options.usage.is_none());
        for body in [
            serde_json::json!({"agents":null}),
            serde_json::json!({"agents":"1,2"}),
            serde_json::json!({"agents":["1"]}),
            serde_json::json!({"agents":[1.0]}),
            serde_json::json!({"agents":[0]}),
            serde_json::json!({"states":"crashed"}),
            serde_json::json!({"states":[1]}),
            serde_json::json!({"status_text":null}),
            serde_json::json!({"status_text":"false"}),
            serde_json::json!({"after":-1}),
            serde_json::json!({"after":1.0}),
        ] {
            assert!(super::wait_options(&body).is_err(), "{body}");
        }
    }

    #[test]
    fn usage_watch_shape_and_deferred_timeout_are_strict() {
        let options = super::wait_options(&serde_json::json!({"usage":{
            "provider":"claude","window":"five_hour","condition":"above","percent":80.5
        }}))
        .unwrap();
        let usage = options.usage.unwrap();
        assert_eq!(usage.provider, "claude");
        assert_eq!(usage.window, "five_hour");
        assert_eq!(usage.condition, "above");
        assert_eq!(usage.percent, Some(80.5));
        for usage in [
            serde_json::Value::Null,
            serde_json::json!("claude"),
            serde_json::json!({"provider":1,"window":"five_hour","condition":"reset"}),
            serde_json::json!({"provider":"claude","window":"five_hour"}),
            serde_json::json!({"provider":"claude","window":"five_hour","condition":"above","percent":"80"}),
            serde_json::json!({"provider":"claude","window":"five_hour","condition":"reset","unknown":true}),
        ] {
            assert!(super::wait_options(&serde_json::json!({"usage":usage})).is_err());
        }
        assert_eq!(
            super::subscription_timeout(&serde_json::json!({})).unwrap(),
            None
        );
        for timeout in [1, 60, 3600, 7900, 604800] {
            assert_eq!(
                super::subscription_timeout(&serde_json::json!({"timeout":timeout})).unwrap(),
                Some(timeout)
            );
        }
        for timeout in [
            serde_json::Value::Null,
            serde_json::json!(0),
            serde_json::json!(-1),
            serde_json::json!(604801),
            serde_json::json!(1.0),
            serde_json::json!("60"),
        ] {
            assert!(super::subscription_timeout(&serde_json::json!({"timeout":timeout})).is_err());
        }
    }

    #[test]
    fn malformed_agent_identity_cannot_default_to_the_user() {
        assert_eq!(super::identity(&serde_json::json!({}), "agent").unwrap(), 0);
        for id in [0, 1, i64::MAX] {
            assert_eq!(
                super::identity(&serde_json::json!({"agent":id}), "agent").unwrap(),
                id
            );
        }
        for value in [
            serde_json::Value::Null,
            serde_json::json!("1"),
            serde_json::json!(-1),
            serde_json::json!(1.0),
            serde_json::json!(true),
            serde_json::json!([]),
        ] {
            let error = super::identity(&serde_json::json!({"agent":value}), "agent").unwrap_err();
            assert_eq!(error.0, 400);
            assert_eq!(error.1, "agent must be 0 (user) or a positive agent ID");
        }
    }

    #[test]
    fn thread_access_booleans_only_default_when_absent() {
        for key in ["private", "joinable", "include_user"] {
            assert!(super::boolean(&serde_json::json!({}), key, true).unwrap());
            assert!(!super::boolean(&serde_json::json!({}), key, false).unwrap());
            for value in [true, false] {
                assert_eq!(
                    super::boolean(&serde_json::json!({ key: value }), key, !value).unwrap(),
                    value
                );
            }
            for value in [
                serde_json::Value::Null,
                serde_json::json!("false"),
                serde_json::json!(0),
                serde_json::json!([]),
            ] {
                let error =
                    super::boolean(&serde_json::json!({ key: value }), key, true).unwrap_err();
                assert_eq!(error.0, 400);
                assert_eq!(error.1, format!("{key} must be true or false"));
            }
        }
    }

    #[test]
    fn error_text_is_explicitly_bounded_without_splitting_utf8() {
        let body = super::error_body(&"\"\\漢🙂".repeat(10000));
        assert!(body.len() <= 16000);
        let value: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["truncated"], true);
        assert!(
            value["error"]
                .as_str()
                .unwrap()
                .ends_with("(error text truncated)")
        );
        assert_eq!(
            super::error_body("small error"),
            r#"{"error":"small error"}"#
        );
    }

    #[test]
    fn decodes_query_values() {
        assert_eq!(super::decode("group%3Aparser+team"), "group:parser team");
        assert_eq!(super::decode("100%"), "100%");
    }
}
