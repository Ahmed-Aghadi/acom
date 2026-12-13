use super::CLAUDE;
use serde_json::Value;

#[derive(Default)]
pub(super) struct Row {
    pub(super) kind: &'static str,
    pub(super) phase: &'static str,
    pub(super) title: String,
    pub(super) key: Option<String>,
    pub(super) pointers: [Option<String>; 2],
    pub(super) background: bool,
    pub(super) preserve_title: bool,
}
fn preview(s: &str) -> String {
    let end = s.floor_char_boundary(s.len().min(240));
    if end < s.len() {
        format!("{}…", &s[..end])
    } else {
        s.to_owned()
    }
}
pub(super) fn row(kind: &'static str, phase: &'static str, title: impl AsRef<str>) -> Row {
    Row {
        kind,
        phase,
        title: preview(title.as_ref()),
        ..Row::default()
    }
}
impl Row {
    fn group(mut self, prefix: &str, id: &Value) -> Self {
        if let Some(s) = id.as_str().filter(|s| !s.is_empty() && s.len() <= 256) {
            self.key = Some(format!("{prefix}:{s}"));
        }
        self
    }
    fn detail(mut self, p: impl Into<String>, slot: usize) -> Self {
        self.pointers[slot] = Some(p.into());
        self
    }
}
#[derive(Default)]
pub(super) struct View {
    pub(super) rows: Vec<Row>,
    pub(super) reply: Option<bool>,
    pub(super) tasks: Option<Vec<String>>,
    pub(super) known: bool,
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
fn label(v: &Value, fallback: &str) -> String {
    v.as_str()
        .filter(|s| !s.is_empty())
        .map(preview)
        .unwrap_or_else(|| fallback.to_owned())
}
pub(super) fn kind_name(v: &Value) -> String {
    let head = if v["type"].is_string() {
        text(&v["type"])
    } else {
        text(&v["method"])
    };
    let tail = match head {
        "system" => text(&v["subtype"]),
        "stream_event" => text(&v["event"]["type"]),
        "item.started" | "item.updated" | "item.completed" => text(&v["item"]["type"]),
        "event_msg" => text(&v["payload"]["type"]),
        "native_shape_sample" => text(&v["shape"]),
        _ => "",
    };
    let detail = match (head, tail) {
        ("stream_event", "content_block_start") => text(&v["event"]["content_block"]["type"]),
        ("stream_event", "content_block_delta") => text(&v["event"]["delta"]["type"]),
        _ => "",
    };
    [head, tail, detail]
        .iter()
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s.len() <= 100
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-/".contains(&b))
            {
                *s
            } else {
                "unrecognized"
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn codex_problem(event: &Value, base: &str, terminal: bool) -> Row {
    let pointer = ["/error/message", "/message", "/error"]
        .into_iter()
        .find(|p| event.pointer(p).is_some_and(|v| !v.is_null()))
        .unwrap_or("/message");
    row(
        if terminal { "failure" } else { "status" },
        if terminal { "failed" } else { "info" },
        label(
            event.pointer(pointer).unwrap_or(&Value::Null),
            "Provider error",
        ),
    )
    .detail(
        format!(
            "{base}{}",
            if event["error"].is_object() {
                "/error"
            } else {
                pointer
            }
        ),
        0,
    )
}

pub(super) fn classify(source: u8, v: &Value) -> View {
    let mut out = View {
        known: true,
        ..View::default()
    };
    let t = text(&v["type"]);
    if source == super::INPUT {
        let phase = match text(&v["state"]) {
            "written" => "written",
            "returned" => "returned",
            _ => "failed",
        };
        out.rows
            .push(row("input", phase, text(&v["title"])).detail("/body", 0));
        return out;
    }
    if source == CLAUDE {
        if !v["parent_tool_use_id"].is_null() && matches!(t, "assistant" | "user" | "stream_event")
        {
            return out;
        }
        match t {
            "user" if v["isCompactSummary"] == true => {
                out.rows.push(
                    row("compaction", "info", "Client-recorded summary")
                        .detail("/message/content", 0),
                );
            }
            "assistant" | "user" => {
                for (i, b) in v["message"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    let base = format!("/message/content/{i}");
                    let r = match text(&b["type"]) {
                        "text" if t == "assistant" => row("message", "info", text(&b["text"]))
                            .group(&format!("message-{i}"), &v["uuid"])
                            .detail(format!("{base}/text"), 0),
                        "tool_use" => {
                            let name = label(&b["name"], "Tool");
                            let arg = ["command", "file_path", "pattern", "query"]
                                .iter()
                                .find_map(|k| b["input"][k].as_str());
                            let title = arg
                                .map(|a| format!("{name}: {}", preview(a)))
                                .unwrap_or(name);
                            row("tool", "started", title)
                                .group("tool", &b["id"])
                                .detail(format!("{base}/input"), 0)
                        }
                        "tool_result" => {
                            let mut r = row(
                                "tool",
                                if b["is_error"] == true {
                                    "failed"
                                } else {
                                    "completed"
                                },
                                "Tool result",
                            )
                            .group("tool", &b["tool_use_id"])
                            .detail(format!("{base}/content"), 1);
                            r.preserve_title = true;
                            r
                        }
                        "thinking" | "redacted_thinking" | "text" | "image" | "document" => {
                            continue;
                        }
                        _ => {
                            out.known = false;
                            continue;
                        }
                    };
                    out.rows.push(r)
                }
                if let Some(error) = v["error"].as_str() {
                    out.rows.push(row("failure", "failed", error));
                }
            }
            "stream_event" => {
                let e = &v["event"];
                match text(&e["type"]) {
                    "message_start" => out.reply = Some(false),
                    "content_block_start"
                        if e["content_block"]["type"] == "thinking" && e["index"].is_u64() =>
                    {
                        let mut r = row("thinking", "started", "Thinking");
                        r.key = Some(format!("thinking:{}", e["index"]));
                        out.rows.push(r)
                    }
                    "content_block_stop" if e["index"].is_u64() => {
                        let mut r = row("thinking", "completed", "Thinking");
                        r.key = Some(format!("thinking:{}", e["index"]));
                        r.preserve_title = true;
                        out.rows.push(r)
                    }
                    "content_block_start" => {
                        out.known = matches!(
                            text(&e["content_block"]["type"]),
                            "text"
                                | "tool_use"
                                | "redacted_thinking"
                                | "server_tool_use"
                                | "tool_result"
                        );
                    }
                    "content_block_delta" => {
                        out.known = matches!(
                            text(&e["delta"]["type"]),
                            "text_delta"
                                | "thinking_delta"
                                | "signature_delta"
                                | "input_json_delta"
                                | "citations_delta"
                        );
                    }
                    "message_delta" | "message_stop" | "ping" => {}
                    _ => out.known = false,
                }
            }
            "system" => match text(&v["subtype"]) {
                "task_started" | "task_updated" | "task_notification" => {
                    let started = v["subtype"] == "task_started";
                    let status = v["status"]
                        .as_str()
                        .or(v["patch"]["status"].as_str())
                        .unwrap_or("");
                    let phase = match status {
                        "completed" | "success" => "completed",
                        "failed" | "killed" | "stopped" => "failed",
                        _ if started => "started",
                        _ => "progress",
                    };
                    let name = v["description"]
                        .as_str()
                        .or(v["summary"].as_str())
                        .or(v["task_type"].as_str())
                        .unwrap_or("Task");
                    let mut r = row("task", phase, name).group("task", &v["task_id"]);
                    r.background = v["is_backgrounded"] == true && r.key.is_some();
                    r.preserve_title = !started;
                    if v["summary"].is_string() {
                        r = r.detail("/summary", 1)
                    }
                    out.rows.push(r);
                }
                "background_tasks_changed" => {
                    if let Some(tasks) = v["tasks"].as_array() {
                        let mut ids = Vec::new();
                        for task in tasks {
                            let id = task.get("id").or_else(|| task.get("task_id"));
                            if let Some(id) = id.filter(|id| {
                                id.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 256)
                            }) {
                                ids.push(format!("task:{}", text(id)));
                                let mut r = row(
                                    "task",
                                    "progress",
                                    label(&task["description"], "Background task"),
                                )
                                .group("task", id);
                                r.background = true;
                                r.preserve_title = true;
                                out.rows.push(r);
                            }
                        }
                        // Only a complete list can tell us which previously observed tasks ended.
                        if ids.len() == tasks.len() {
                            out.tasks = Some(ids);
                        } else {
                            out.known = false;
                        }
                    }
                }
                "permission_denied" => out.rows.push(
                    row(
                        "failure",
                        "failed",
                        format!("Permission denied: {}", label(&v["tool_name"], "tool")),
                    )
                    .detail("/message", 0),
                ),
                "hook_response"
                    if v["outcome"] == "error"
                        || v["outcome"] == "cancelled"
                        || v["exit_code"].as_i64().is_some_and(|n| n != 0) =>
                {
                    out.rows.push(
                        row(
                            "failure",
                            "failed",
                            format!("Hook failed: {}", label(&v["hook_name"], "hook")),
                        )
                        .detail("/stderr", 0),
                    )
                }
                "model_refusal_no_fallback" => out.rows.push(
                    row("failure", "failed", "Model declined the request").detail("/content", 0),
                ),
                "model_refusal_fallback" | "model_fallback" | "model_consent_fallback" => {
                    out.rows.push(
                        row("failure", "failed", "Provider switched the model")
                            .detail("/trigger", 0),
                    )
                }
                "status" => {
                    if let Some(s) = v["status"].as_str() {
                        let mut r = row("status", "info", s);
                        r.key = Some("provider-status".into());
                        out.rows.push(r)
                    }
                }
                "compact_boundary" => out.rows.push(
                    row("status", "info", "Context compacted").detail("/compact_metadata", 0),
                ),
                "api_retry" => out
                    .rows
                    .push(row("status", "progress", "Provider retry").detail("/error", 0)),
                "informational" => out.rows.push(
                    row("status", "info", label(&v["content"], "Provider notice"))
                        .detail("/content", 0),
                ),
                "init" | "hook_started" | "hook_progress" | "hook_response" | "thinking_tokens"
                | "commands_changed" => {}
                _ => out.known = false,
            },
            "tool_progress" => {
                let mut r = row("tool", "progress", label(&v["tool_name"], "Tool"))
                    .group("tool", &v["tool_use_id"]);
                r.preserve_title = true;
                out.rows.push(r)
            }
            "result" => {
                out.reply = Some(true);
                let failed = v["is_error"] == true;
                let mut title = if failed {
                    label(&v["result"], "Provider reply failed")
                } else {
                    "Provider reply finished".into()
                };
                if let Some(ms) = v["duration_ms"].as_u64() {
                    title += &format!(" · {}.{:01}s", ms / 1000, ms % 1000 / 100)
                }
                if let Some(ms) = v["duration_api_ms"].as_u64() {
                    title += &format!(" · API {}.{:01}s", ms / 1000, ms % 1000 / 100)
                }
                if let Some(ms) = v["ttft_ms"].as_u64() {
                    title += &format!(" · first token {}.{:01}s", ms / 1000, ms % 1000 / 100);
                }
                if let Some(reason) = v["stop_reason"].as_str() {
                    title += &format!(" · {}", preview(reason))
                }
                out.rows.push(
                    row(
                        if failed { "failure" } else { "turn" },
                        if failed { "failed" } else { "completed" },
                        title,
                    )
                    .detail(if failed { "/result" } else { "/usage" }, 0),
                )
            }
            "rate_limit_event" => {
                if let Some(s) = v["rate_limit_info"]["status"].as_str() {
                    let mut r = row("usage", "info", format!("Provider usage: {}", preview(s)));
                    r.key = Some("rate-limit".into());
                    out.rows.push(r)
                }
            }
            _ => out.known = false,
        }
    } else {
        let (event, base) = if t == "event_msg" {
            (&v["payload"], "/payload")
        } else if v["method"] == "model/rerouted" {
            (&v["params"], "/params")
        } else {
            (v, "")
        };
        if v["method"] == "model/rerouted"
            || matches!(
                text(&event["type"]),
                "model_reroute" | "model.rerouted" | "model_rerouted"
            )
        {
            let from = event["from_model"]
                .as_str()
                .or(event["fromModel"].as_str())
                .unwrap_or("requested model");
            let to = event["to_model"]
                .as_str()
                .or(event["toModel"].as_str())
                .unwrap_or("another model");
            out.rows.push(
                row(
                    "failure",
                    "failed",
                    format!(
                        "Provider switched model: {} → {}",
                        preview(from),
                        preview(to)
                    ),
                )
                .detail(format!("{base}/reason"), 0),
            );
            return out;
        }
        match t {
            "turn.started" => out.reply = Some(false),
            "turn.completed" => {
                out.reply = Some(true);
                if v["error"].is_null() {
                    out.rows.push(
                        row("turn", "completed", "Provider reply finished").detail("/usage", 0),
                    )
                } else {
                    out.rows.push(codex_problem(v, "", true));
                }
            }
            "item.started" | "item.updated" | "item.completed" => {
                let item = &v["item"];
                let k = text(&item["type"]);
                let phase = if item["status"] == "failed"
                    || item["exit_code"].as_i64().is_some_and(|v| v != 0)
                {
                    "failed"
                } else {
                    match t {
                        "item.started" => "started",
                        "item.updated" => "progress",
                        _ => "completed",
                    }
                };
                let result = match k {
                    "agent_message" => {
                        row("message", "info", text(&item["text"])).detail("/item/text", 0)
                    }
                    "command_execution" => {
                        let mut r = row(
                            "tool",
                            phase,
                            format!("shell: {}", label(&item["command"], "command")),
                        )
                        .detail("/item/command", 0);
                        if item["aggregated_output"]
                            .as_str()
                            .is_some_and(|s| !s.is_empty())
                        {
                            r = r.detail("/item/aggregated_output", 1)
                        }
                        r
                    }
                    "mcp_tool_call" => row("tool", phase, label(&item["tool"], "MCP tool"))
                        .detail("/item/arguments", 0)
                        .detail("/item/result", 1),
                    "web_search" => row("tool", phase, label(&item["query"], "Web search"))
                        .detail("/item/query", 0),
                    "file_change" => row("tool", phase, "Changed files").detail("/item/changes", 0),
                    "reasoning" => row("thinking", phase, "Thinking"),
                    "error" => row("status", "info", label(&item["message"], "Provider notice"))
                        .detail("/item/message", 0),
                    _ => {
                        out.known = false;
                        row(
                            "unknown",
                            "info",
                            format!("Unrecognized event: {}", kind_name(v)),
                        )
                    }
                };
                out.rows.push(result.group("item", &item["id"]));
            }
            "error" | "turn.failed" => {
                let terminal = t == "turn.failed";
                if terminal {
                    out.reply = Some(true);
                }
                out.rows.push(codex_problem(v, "", terminal));
            }
            "event_msg" => match text(&event["type"]) {
                "error" => out.rows.push(codex_problem(event, base, false)),
                "task_complete" if !event["error"].is_null() => {
                    out.reply = Some(true);
                    out.rows.push(codex_problem(event, base, true));
                }
                "task_complete" | "token_count" => {}
                _ => out.known = false,
            },
            "thread.started" | "session_meta" | "response_item" | "turn_context"
            | "response.completed" | "response.created" => {}
            _ => out.known = false,
        }
    }
    if !out.known && out.rows.is_empty() {
        out.rows.push(row(
            "unknown",
            "info",
            format!("Unrecognized event: {}", kind_name(v)),
        ))
    }
    out
}
