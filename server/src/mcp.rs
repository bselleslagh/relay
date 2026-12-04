//! The MCP server: JSON-RPC 2.0 over stateless Streamable HTTP at `POST /mcp` (JSON responses, no SSE streams to
//! keep alive through Tailscale Serve), and the same protocol over stdin/stdout for local clients such as Claude
//! Desktop (`relay-hub mcp-stdio`), with no Node.js bridge.

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::tools::{self, ToolContext, ToolError};

pub const SERVER_NAME: &str = "relay-hub";
pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
pub const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";
/// Assumed when an HTTP client sends no `MCP-Protocol-Version` header.
pub const DEFAULT_NEGOTIATED_VERSION: &str = "2025-03-26";

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;

pub const INSTRUCTIONS: &str = "\
Relay Hub holds the user's Apple Health data, uploaded by the Relay iPhone app, and lets you log meals back into
Apple Health.

Reading: start with list_data_types to see what exists and how fresh it is. get_daily_summary returns HealthKit's own
daily statistics: sums for cumulative types such as steps and active energy, average/min/max for the rest. They merge
overlapping sources such as iPhone and Apple Watch, so prefer them over adding raw samples yourself. get_samples
returns raw readings (for example weight, heart rate variability or blood pressure). get_sleep summarises each night
and get_workouts lists workouts. get_nutrition_totals and list_food_log cover food and drink. Check synced_at (when
Relay last finished uploading) before you call data current, keep units, and distinguish missing data from zero.

Writing: log_meal queues an entry. Relay saves it to Apple Health on its next sync, usually within minutes while the
app is open; otherwise when iOS grants background time. Use one log_meal call per meal or portion, with totals for
the whole portion. Confirm uncertain portions with the user instead of guessing. Give consumed_at in the user's local
time with its UTC offset. After a timeout or error, call list_recent before logging again, or reuse the same
idempotency_key, so nothing is logged twice. To correct an entry, cancel_entry it and log a new one. Entries Relay has
not yet saved and uploaded are listed in get_nutrition_totals as not_in_totals_yet.

Dashboards and custom trackers: you can build custom, modular dashboards that render natively in both the Relay Desktop
app and the Relay iPhone app. Call get_dashboard_capabilities and list_data_types first, draft a declarative spec,
always validate it with preview_dashboard, then commit with save_dashboard or patch_dashboard. For non-HealthKit data
(lifting sets, training plans, race goals, daily habits), define a typed tracker with save_tracker and log rows with
write_tracker_records. Use publish_dashboard_data to push AI coaching briefs or higher-order analyses (correlations,
cohort levers) to dashboard widgets.
";

/// A JSON-RPC message, classified.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Request {
        id: Value,
        method: String,
        params: Map<String, Value>,
    },
    Notification,
    /// A response or error from the client; servers accept and ignore them.
    Response,
}

/// Classify a decoded JSON value, or explain why it is not a JSON-RPC 2.0 message. Batches are not supported.
pub fn classify(value: &Value) -> Result<Message, String> {
    let Value::Object(object) = value else {
        return Err("Expected a single JSON-RPC 2.0 message object".into());
    };
    if object.get("jsonrpc") != Some(&json!("2.0")) {
        return Err("jsonrpc must be \"2.0\"".into());
    }
    let params = match object.get("params") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(params)) => params.clone(),
        Some(_) => return Err("params must be an object".into()),
    };
    match (object.get("method"), object.get("id")) {
        (Some(Value::String(method)), Some(id @ (Value::String(_) | Value::Number(_)))) => Ok(Message::Request {
            id: id.clone(),
            method: method.clone(),
            params,
        }),
        (Some(Value::String(_)), None) => Ok(Message::Notification),
        (Some(_), _) => Err("method must be a string and id a string or number".into()),
        (None, Some(_)) if object.contains_key("result") || object.contains_key("error") => Ok(Message::Response),
        (None, _) => Err("Field required: method".into()),
    }
}

pub fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn result_response(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn initialize_result(params: &Map<String, Value>) -> Value {
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_NEGOTIATED_VERSION);
    let version = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
        requested
    } else {
        LATEST_PROTOCOL_VERSION
    };
    json!({
        "protocolVersion": version,
        "capabilities": {
            "experimental": {},
            "logging": {},
            "prompts": {"listChanged": false},
            "resources": {"subscribe": false, "listChanged": false},
            "tools": {"listChanged": false},
        },
        "serverInfo": {"name": SERVER_NAME, "title": "Relay Hub", "version": crate::VERSION},
        "instructions": INSTRUCTIONS,
    })
}

/// A tool's result as MCP returns it: the JSON as text, and the same JSON as structured content.
pub fn tool_result(result: Result<Value, ToolError>, name: &str) -> Value {
    match result {
        Ok(structured) => json!({
            "content": [{"type": "text", "text": serde_json::to_string(&structured).unwrap_or_default()}],
            "structuredContent": structured,
            "isError": false,
        }),
        Err(error) => {
            if let ToolError::Internal(detail) = &error {
                tracing::error!(tool = name, "tool failed: {detail}");
            }
            json!({"content": [{"type": "text", "text": error.mcp_text(name)}], "isError": true})
        }
    }
}

/// Answer one request. Runs tools synchronously, so call it off the async runtime.
pub fn handle_request(context: &ToolContext, id: Value, method: &str, params: &Map<String, Value>) -> Value {
    match method {
        "initialize" => result_response(id, initialize_result(params)),
        "ping" | "logging/setLevel" => result_response(id, json!({})),
        "tools/list" => result_response(id, json!({"tools": tools::definitions()})),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return error_response(id, INVALID_PARAMS, "Invalid request parameters: name is required");
            };
            let empty = Map::new();
            let arguments = match params.get("arguments") {
                None | Some(Value::Null) => &empty,
                Some(Value::Object(arguments)) => arguments,
                Some(_) => {
                    return error_response(
                        id,
                        INVALID_PARAMS,
                        "Invalid request parameters: arguments must be an object",
                    );
                }
            };
            result_response(id, tool_result(tools::call(context, name, arguments), name))
        }
        "resources/list" => result_response(id, json!({"resources": []})),
        "resources/templates/list" => result_response(id, json!({"resourceTemplates": []})),
        "prompts/list" => result_response(id, json!({"prompts": []})),
        "completion/complete" => result_response(id, json!({"completion": {"values": [], "hasMore": false}})),
        _ => error_response(id, METHOD_NOT_FOUND, "Method not found"),
    }
}

/// Handle one decoded message: a response for requests, nothing for notifications and client responses.
pub fn handle_message(context: &ToolContext, value: &Value) -> Option<Value> {
    match classify(value) {
        Ok(Message::Request { id, method, params }) => Some(handle_request(context, id, &method, &params)),
        Ok(Message::Notification | Message::Response) => None,
        Err(problem) => Some(error_response(
            value
                .get("id")
                .filter(|id| id.is_string() || id.is_number())
                .cloned()
                .unwrap_or(Value::Null),
            INVALID_REQUEST,
            &format!("Invalid request: {problem}"),
        )),
    }
}

/// Serve MCP over stdin/stdout: one JSON-RPC message per line in each direction. Logs go to stderr.
pub async fn run_stdio(context: ToolContext) -> std::io::Result<()> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(line) {
            Err(error) => Some(error_response(
                Value::Null,
                PARSE_ERROR,
                &format!("Parse error: {error}"),
            )),
            Ok(value) => {
                let context = context.clone();
                tokio::task::spawn_blocking(move || handle_message(&context, &value))
                    .await
                    .unwrap_or_else(|_| Some(error_response(Value::Null, INTERNAL_ERROR, "Internal error")))
            }
        };
        if let Some(response) = response {
            let mut text = serde_json::to_string(&response).unwrap_or_default();
            text.push('\n');
            stdout.write_all(text.as_bytes()).await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_classified() {
        assert!(matches!(
            classify(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"})),
            Ok(Message::Request { .. })
        ));
        assert_eq!(
            classify(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})),
            Ok(Message::Notification)
        );
        assert_eq!(
            classify(&json!({"jsonrpc": "2.0", "id": 1, "result": {}})),
            Ok(Message::Response)
        );
        assert!(classify(&json!({"foo": 1})).is_err());
        assert!(classify(&json!([{"jsonrpc": "2.0", "id": 1, "method": "ping"}])).is_err());
        assert!(classify(&json!({"jsonrpc": "2.0", "id": null, "method": "ping"})).is_err());
    }

    #[test]
    fn protocol_versions_are_negotiated() {
        let mut params = Map::new();
        params.insert("protocolVersion".into(), json!("2025-06-18"));
        assert_eq!(initialize_result(&params)["protocolVersion"], "2025-06-18");
        params.insert("protocolVersion".into(), json!("2099-01-01"));
        assert_eq!(initialize_result(&params)["protocolVersion"], LATEST_PROTOCOL_VERSION);
        assert_eq!(initialize_result(&params)["serverInfo"]["name"], "relay-hub");
    }
}
