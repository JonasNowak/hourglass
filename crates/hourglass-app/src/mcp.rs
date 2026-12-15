//! Model Context Protocol (MCP) stdio server (`hourglass mcp`).
//!
//! Speaks newline-delimited JSON-RPC 2.0 over stdin/stdout so AI agents and
//! MCP clients (Claude Desktop, Claude Code, Cursor, Antigravity, VS Code,
//! OpenCode, etc.) can inspect and control the running Hourglass daemon over
//! session D-Bus (`dev.hourglass.Timer`).

use std::io::{self, BufRead, Write};

use serde_json::{json, Value};
use zbus::blocking::Connection;

use crate::cli;

const SUPPORTED_PROTOCOLS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const DEFAULT_PROTOCOL: &str = "2025-03-26";

/// Backend abstraction over Hourglass's D-Bus IPC so protocol handling can be
/// unit-tested deterministically without a live session bus.
pub trait McpBackend {
    fn simple(&mut self, method: &str) -> Result<String, String>;
    fn set_title(&mut self, title: &str) -> Result<String, String>;
    fn set_tag(&mut self, tag: &str) -> Result<String, String>;
    fn set_duration(&mut self, minutes: u32, phase: &str) -> Result<String, String>;
    fn set_settings(&mut self, json: &str) -> Result<String, String>;
}

struct DbusBackend {
    conn: Connection,
}

impl DbusBackend {
    fn connect() -> Result<Self, String> {
        let conn = Connection::session().map_err(|e| format!("session bus unavailable: {e}"))?;
        Ok(Self { conn })
    }
}

impl McpBackend for DbusBackend {
    fn simple(&mut self, method: &str) -> Result<String, String> {
        cli::ensure_daemon(&self.conn);
        cli::call(&self.conn, method, &())
    }

    fn set_title(&mut self, title: &str) -> Result<String, String> {
        cli::ensure_daemon(&self.conn);
        cli::call(&self.conn, "SetTitle", &(title,))
    }

    fn set_tag(&mut self, tag: &str) -> Result<String, String> {
        cli::ensure_daemon(&self.conn);
        cli::call(&self.conn, "SetTag", &(tag,))
    }

    fn set_duration(&mut self, minutes: u32, phase: &str) -> Result<String, String> {
        cli::ensure_daemon(&self.conn);
        cli::call(&self.conn, "SetDuration", &(minutes, phase))
    }

    fn set_settings(&mut self, json: &str) -> Result<String, String> {
        cli::ensure_daemon(&self.conn);
        cli::call(&self.conn, "SetSettings", &(json,))
    }
}

/// Entry point for `hourglass mcp`. Runs the stdio JSON-RPC 2.0 loop until EOF.
pub fn run() -> ! {
    let mut backend = match DbusBackend::connect() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("hourglass mcp: {e}");
            std::process::exit(1);
        }
    };

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                eprintln!("hourglass mcp: read error: {e}");
                break;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(resp) = handle_line(trimmed, &mut backend) {
            if serde_json::to_writer(&mut out, &resp).is_err()
                || out.write_all(b"\n").is_err()
                || out.flush().is_err()
            {
                break;
            }
        }
    }
    std::process::exit(0);
}

fn ok_response(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn err_response(id: Value, code: i32, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        },
    })
}

fn tool_ok(text: String) -> Value {
    let mut result = json!({
        "content": [
            {
                "type": "text",
                "text": text,
            }
        ],
        "isError": false,
    });
    if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
        if parsed.is_object() {
            result["structuredContent"] = parsed;
        }
    }
    result
}

fn tool_err(message: impl Into<String>) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": message.into(),
            }
        ],
        "isError": true,
    })
}

/// Deep-merge `patch` into `base` (RFC 7396 JSON Merge Patch semantics for nested objects).
fn merge_json(base: &mut Value, patch: Value) {
    match (base, patch) {
        (Value::Object(b), Value::Object(p)) => {
            for (k, v) in p {
                merge_json(b.entry(k).or_insert(Value::Null), v);
            }
        }
        (b, p) => *b = p,
    }
}

/// Process a single JSON-RPC line. Returns `None` for notifications (no `id`).
pub fn handle_line(line: &str, backend: &mut impl McpBackend) -> Option<Value> {
    let req: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return Some(err_response(Value::Null, -32700, format!("parse error: {e}"))),
    };

    let Some(obj) = req.as_object() else {
        return Some(err_response(Value::Null, -32600, "invalid request: expected JSON object"));
    };

    let id = obj.get("id").cloned();
    let method = match obj.get("method").and_then(Value::as_str) {
        Some(m) => m,
        None => {
            return id.map(|i| err_response(i, -32600, "invalid request: missing method"));
        }
    };
    let params = obj.get("params").cloned().unwrap_or(Value::Null);

    // Notifications carry no `id` and must not receive a JSON-RPC reply.
    let id = id?;

    match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_PROTOCOL);
            let protocol = if SUPPORTED_PROTOCOLS.contains(&requested) {
                requested
            } else {
                DEFAULT_PROTOCOL
            };
            Some(ok_response(
                id,
                json!({
                    "protocolVersion": protocol,
                    "capabilities": {
                        "tools": {},
                        "resources": {}
                    },
                    "serverInfo": {
                        "name": "hourglass",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": "Local-only Pomodoro focus timer (Hourglass). Use tools to inspect status, start/pause/skip/reset focus intervals, manage tags and presets, adjust durations or settings, and query daily focus statistics and streaks."
                }),
            ))
        }
        "ping" => Some(ok_response(id, json!({}))),
        "tools/list" => Some(ok_response(id, json!({ "tools": tool_definitions() }))),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(err_response(id, -32602, "tools/call: missing tool name"));
            };
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            Some(ok_response(id, dispatch_tool(name, &args, backend)))
        }
        "resources/list" => Some(ok_response(id, json!({ "resources": resource_definitions() }))),
        "resources/read" => {
            let Some(uri) = params.get("uri").and_then(Value::as_str) else {
                return Some(err_response(id, -32602, "resources/read: missing uri"));
            };
            match read_resource(uri, backend) {
                Ok(text) => Some(ok_response(
                    id,
                    json!({
                        "contents": [
                            {
                                "uri": uri,
                                "mimeType": "application/json",
                                "text": text,
                            }
                        ]
                    }),
                )),
                Err(msg) => Some(err_response(id, -32602, msg)),
            }
        }
        other => Some(err_response(id, -32601, format!("method not found: {other}"))),
    }
}

fn dispatch_tool(name: &str, args: &Value, backend: &mut impl McpBackend) -> Value {
    let result: Result<String, String> = match name {
        "hourglass_status" => backend.simple("GetTimerStatus"),
        "hourglass_start" => (|| {
            if let Some(title) = args.get("title").and_then(Value::as_str) {
                backend.set_title(title)?;
            }
            if let Some(tag) = args.get("tag").and_then(Value::as_str) {
                backend.set_tag(tag)?;
            }
            backend.simple("Start")
        })(),
        "hourglass_pause" => backend.simple("Pause"),
        "hourglass_toggle" => backend.simple("Toggle"),
        "hourglass_skip" => backend.simple("Skip"),
        "hourglass_previous" => backend.simple("Previous"),
        "hourglass_next" => backend.simple("Next"),
        "hourglass_reset" => backend.simple("Reset"),
        "hourglass_set_session" => (|| {
            let title = args.get("title").and_then(Value::as_str);
            let tag = args.get("tag").and_then(Value::as_str);
            if title.is_none() && tag.is_none() {
                return Err("provide at least one of `title` or `tag`".into());
            }
            if let Some(t) = title {
                backend.set_title(t)?;
            }
            if let Some(t) = tag {
                backend.set_tag(t)?;
            }
            backend.simple("GetTimerStatus")
        })(),
        "hourglass_set_duration" => (|| {
            let Some(mins) = args.get("minutes").and_then(Value::as_u64) else {
                return Err("missing integer `minutes` (1..=90)".into());
            };
            let mins = u32::try_from(mins).map_err(|_| "minutes out of range".to_string())?;
            let phase = args.get("phase").and_then(Value::as_str).unwrap_or("");
            backend.set_duration(mins, phase)
        })(),
        "hourglass_today_stats" => backend.simple("TodayStats"),
        "hourglass_tags" => backend.simple("GetAllTags"),
        "hourglass_settings" => backend.simple("GetSettings"),
        "hourglass_update_settings" => (|| {
            let patch = args.get("settings").cloned().unwrap_or_else(|| args.clone());
            if !patch.is_object() {
                return Err("settings patch must be a JSON object".into());
            }
            let current_raw = backend.simple("GetSettings")?;
            let mut merged: Value = serde_json::from_str(&current_raw)
                .map_err(|e| format!("failed to parse current settings: {e}"))?;
            merge_json(&mut merged, patch);
            let encoded = serde_json::to_string(&merged)
                .map_err(|e| format!("failed to serialize merged settings: {e}"))?;
            backend.set_settings(&encoded)
        })(),
        "hourglass_quote" => backend.simple("QuoteOfDay"),
        "hourglass_window" => (|| {
            let Some(action) = args.get("action").and_then(Value::as_str) else {
                return Err("missing `action` (show | hide | mini | stats)".into());
            };
            let method = match action {
                "show" | "open" => "Show",
                "hide" => "Hide",
                "mini" => "ShowMini",
                "stats" => "ShowStats",
                other => return Err(format!("unknown window action: {other}")),
            };
            backend.simple(method)
        })(),
        other => return tool_err(format!("unknown tool: {other}")),
    };

    match result {
        Ok(text) => tool_ok(text),
        Err(msg) => tool_err(msg),
    }
}

fn read_resource(uri: &str, backend: &mut impl McpBackend) -> Result<String, String> {
    match uri {
        "hourglass://status" => backend.simple("GetTimerStatus"),
        "hourglass://today-stats" => backend.simple("TodayStats"),
        "hourglass://tags" => backend.simple("GetAllTags"),
        "hourglass://settings" => backend.simple("GetSettings"),
        "hourglass://quote" => backend.simple("QuoteOfDay"),
        other => Err(format!("unknown resource URI: {other}")),
    }
}

fn readonly_annotations() -> Value {
    json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    })
}

fn mutating_annotations(destructive: bool) -> Value {
    json!({
        "readOnlyHint": false,
        "destructiveHint": destructive,
        "idempotentHint": false,
        "openWorldHint": false
    })
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "hourglass_status",
            "description": "Get the current Hourglass timer status (phase, state, remainingSeconds, title, tag, cycleProgress, cycleLength, and ISO-8601 willCompleteAt when running).",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": readonly_annotations()
        },
        {
            "name": "hourglass_start",
            "description": "Start a pending session or resume a paused session. Optionally sets the focus session title and/or tag (applying any tag preset) before starting.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "Optional custom title for the Hourglass focus session (empty string clears)."
                    },
                    "tag": {
                        "type": "string",
                        "description": "Optional tag name to assign before starting (empty string clears)."
                    }
                },
                "additionalProperties": false
            },
            "annotations": mutating_annotations(false)
        },
        {
            "name": "hourglass_pause",
            "description": "Pause the currently running timer, preserving remaining time. Rejected on a running Hourglass when Commitment Mode is enabled.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": mutating_annotations(false)
        },
        {
            "name": "hourglass_toggle",
            "description": "Toggle the timer: pause if running, otherwise start or resume.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": mutating_annotations(false)
        },
        {
            "name": "hourglass_skip",
            "description": "Skip the current session and advance to the next phase in the cycle (auto-starting if configured).",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": mutating_annotations(false)
        },
        {
            "name": "hourglass_previous",
            "description": "Move to the previous session in the cycle, or restart the current session if it is already running or paused.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": mutating_annotations(false)
        },
        {
            "name": "hourglass_next",
            "description": "Advance to the next session in the cycle as pending.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": mutating_annotations(false)
        },
        {
            "name": "hourglass_reset",
            "description": "Restart the entire Pomodoro cycle back to pending Hourglass 1.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": mutating_annotations(true)
        },
        {
            "name": "hourglass_set_session",
            "description": "Set or clear the current Hourglass focus session's title and/or tag. Selecting a tag with a preset applies its durations and cycle settings immediately; passing an empty string clears it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "Session title (empty string restores default 'Hourglass')."
                    },
                    "tag": {
                        "type": "string",
                        "description": "Tag name (empty string untags and restores base settings)."
                    }
                },
                "additionalProperties": false
            },
            "annotations": mutating_annotations(false)
        },
        {
            "name": "hourglass_set_duration",
            "description": "Change the duration (1–90 minutes) for a phase (or the current phase when omitted).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "minutes": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 90,
                        "description": "Duration in minutes (1–90)."
                    },
                    "phase": {
                        "type": "string",
                        "enum": ["hourglass", "shortBreak", "longBreak"],
                        "description": "Target phase; omit to update the current phase."
                    }
                },
                "required": ["minutes"],
                "additionalProperties": false
            },
            "annotations": mutating_annotations(false)
        },
        {
            "name": "hourglass_today_stats",
            "description": "Get today's completed hourglass count, total focus seconds, current streak, and longest streak.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": readonly_annotations()
        },
        {
            "name": "hourglass_tags",
            "description": "List all configured tag titles in display order.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": readonly_annotations()
        },
        {
            "name": "hourglass_settings",
            "description": "Read all current Hourglass settings as JSON (durations, cycleLength, auto-start, sounds, notifications, appearance, commitmentMode, blocker, launcher, tray).",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": readonly_annotations()
        },
        {
            "name": "hourglass_update_settings",
            "description": "Partially update Hourglass settings. Pass a JSON object matching the schema returned by `hourglass_settings` (nested objects such as `blocker`, `tray`, `launcher` are merged).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "settings": {
                        "type": "object",
                        "description": "Partial settings object to merge into current settings and persist."
                    }
                },
                "required": ["settings"],
                "additionalProperties": false
            },
            "annotations": mutating_annotations(false)
        },
        {
            "name": "hourglass_quote",
            "description": "Get today's deterministic motivational quote.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": readonly_annotations()
        },
        {
            "name": "hourglass_window",
            "description": "Show or hide the Hourglass desktop windows (main card, compact mini timer, or statistics view).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["show", "hide", "mini", "stats"],
                        "description": "Window action to perform."
                    }
                },
                "required": ["action"],
                "additionalProperties": false
            },
            "annotations": mutating_annotations(false)
        }
    ])
}

fn resource_definitions() -> Value {
    json!([
        {
            "uri": "hourglass://status",
            "name": "Timer Status",
            "description": "Current Hourglass timer phase, state, remaining time, title, tag, and cycle progress.",
            "mimeType": "application/json"
        },
        {
            "uri": "hourglass://today-stats",
            "name": "Today's Focus Statistics",
            "description": "Hourglasses completed today, focus seconds, current streak, and longest streak.",
            "mimeType": "application/json"
        },
        {
            "uri": "hourglass://tags",
            "name": "Tags",
            "description": "Configured Hourglass tag titles in display order.",
            "mimeType": "application/json"
        },
        {
            "uri": "hourglass://settings",
            "name": "Settings",
            "description": "Current persisted Hourglass configuration.",
            "mimeType": "application/json"
        },
        {
            "uri": "hourglass://quote",
            "name": "Quote of the Day",
            "description": "Today's offline motivational quote.",
            "mimeType": "application/json"
        }
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockBackend {
        calls: Vec<String>,
        settings: String,
    }

    impl MockBackend {
        fn new() -> Self {
            Self {
                calls: Vec::new(),
                settings: serde_json::to_string(&hourglass_core::Settings::default()).unwrap(),
            }
        }
    }

    impl McpBackend for MockBackend {
        fn simple(&mut self, method: &str) -> Result<String, String> {
            self.calls.push(method.into());
            match method {
                "GetSettings" => Ok(self.settings.clone()),
                "GetAllTags" => Ok(r#"["Work","Personal","Study"]"#.into()),
                "TodayStats" => Ok(r#"{"hourglasses":2,"focusSeconds":3000,"streak":4}"#.into()),
                "QuoteOfDay" => Ok(r#"{"text":"Focus.","author":"Anon","dayIndex":1}"#.into()),
                _ => Ok(r#"{"phase":"hourglass","state":"running","remainingSeconds":1500}"#.into()),
            }
        }

        fn set_title(&mut self, title: &str) -> Result<String, String> {
            self.calls.push(format!("SetTitle:{title}"));
            Ok(r#"{"phase":"hourglass","state":"pending","remainingSeconds":1500}"#.into())
        }

        fn set_tag(&mut self, tag: &str) -> Result<String, String> {
            self.calls.push(format!("SetTag:{tag}"));
            Ok(r#"{"phase":"hourglass","state":"pending","remainingSeconds":1500}"#.into())
        }

        fn set_duration(&mut self, minutes: u32, phase: &str) -> Result<String, String> {
            self.calls.push(format!("SetDuration:{minutes}:{phase}"));
            Ok(r#"{"phase":"hourglass","state":"pending","remainingSeconds":2700}"#.into())
        }

        fn set_settings(&mut self, json: &str) -> Result<String, String> {
            let parsed: hourglass_core::Settings =
                serde_json::from_str(json).map_err(|e| e.to_string())?;
            parsed.validate().map_err(|e| e.to_string())?;
            self.settings = json.into();
            self.calls.push("SetSettings".into());
            Ok(r#"{"phase":"hourglass","state":"pending","remainingSeconds":1500}"#.into())
        }
    }

    #[test]
    fn initialize_and_notifications_follow_jsonrpc_contract() {
        let mut backend = MockBackend::new();
        let resp = handle_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
            &mut backend,
        )
        .expect("initialize replies");
        assert_eq!(resp["id"], 1);
        assert_eq!(resp["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(resp["result"]["serverInfo"]["name"], "hourglass");

        // Notifications have no id and produce no response.
        assert!(handle_line(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            &mut backend
        )
        .is_none());
    }

    #[test]
    fn tools_list_and_call_work_end_to_end() {
        let mut backend = MockBackend::new();
        let list = handle_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#, &mut backend)
            .unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert!(tools.len() >= 15);
        assert!(tools.iter().any(|t| t["name"] == "hourglass_start"));

        let call = handle_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"hourglass_start","arguments":{"title":"Write MCP","tag":"Work"}}}"#,
            &mut backend,
        )
        .unwrap();
        assert_eq!(call["result"]["isError"], false);
        assert_eq!(backend.calls, vec!["SetTitle:Write MCP", "SetTag:Work", "Start"]);
    }

    #[test]
    fn partial_settings_merge_preserves_unspecified_fields() {
        let mut backend = MockBackend::new();
        let call = handle_line(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"hourglass_update_settings","arguments":{"settings":{"hourglassMinutes":50,"tray":{"showTitleInTray":true}}}}}"#,
            &mut backend,
        )
        .unwrap();
        assert_eq!(call["result"]["isError"], false);
        let updated: hourglass_core::Settings = serde_json::from_str(&backend.settings).unwrap();
        assert_eq!(updated.hourglass_minutes, 50);
        assert_eq!(updated.short_break_minutes, 5);
        assert!(updated.tray.show_title_in_tray);
        assert!(updated.tray.colored_break_icon);
    }

    #[test]
    fn resources_list_and_read_work() {
        let mut backend = MockBackend::new();
        let list =
            handle_line(r#"{"jsonrpc":"2.0","id":5,"method":"resources/list"}"#, &mut backend)
                .unwrap();
        assert_eq!(list["result"]["resources"].as_array().unwrap().len(), 5);

        let read = handle_line(
            r#"{"jsonrpc":"2.0","id":6,"method":"resources/read","params":{"uri":"hourglass://today-stats"}}"#,
            &mut backend,
        )
        .unwrap();
        assert_eq!(read["result"]["contents"][0]["uri"], "hourglass://today-stats");
        assert!(read["result"]["contents"][0]["text"].as_str().unwrap().contains("hourglasses"));
    }
}
