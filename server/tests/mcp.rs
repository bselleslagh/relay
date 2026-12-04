//! MCP tools for meals and the queue, and the JSON-RPC protocol over HTTP.

mod common;

use common::{Env, MCP_TOKEN, TestResult, as_f64, bearer, lunch, merged, upload};
use relay_hub::store::AckResult;
use relay_hub::tools::ToolError;
use serde_json::{Value, json};

fn failed(result: Result<Value, ToolError>) -> String {
    match result {
        Err(ToolError::Failed(message)) => message,
        other => panic!("expected a tool error, got {other:?}"),
    }
}

#[test]
fn log_meal_queues_a_pending_entry() -> TestResult {
    let env = Env::new();
    let result = env.call(
        "log_meal",
        merged(lunch(), json!({"name": "Chicken salad", "meal_type": "lunch"})),
    )?;
    let entry = &result["entry"];
    assert_eq!(result["created"], true);
    assert!(result.get("warnings").is_none());
    assert_eq!(entry["status"], "pending");
    assert_eq!(entry["consumed_at"], "2026-10-21T12:30:00+02:00");
    for (key, value) in [
        ("energy_kcal", 610.0),
        ("protein_g", 42.0),
        ("carbohydrates_g", 12.0),
        ("fat_g", 44.0),
    ] {
        assert_eq!(as_f64(&entry["nutrients"][key]), value);
    }
    assert_eq!(entry["nutrients"].as_object().map(|n| n.len()), Some(4));
    assert!(
        entry["summary"]
            .as_str()
            .is_some_and(|summary| summary.starts_with("Chicken salad · 610 kcal"))
    );
    let pending = env.call("list_pending", json!({}))?;
    assert_eq!(pending["count"], 1);
    assert_eq!(pending["entries"][0]["id"], entry["id"]);
    Ok(())
}

#[test]
fn log_meal_validates_and_warns() -> TestResult {
    let env = Env::new();
    assert!(
        failed(env.call(
            "log_meal",
            merged(lunch(), json!({"consumed_at": "2026-10-22T12:00:00+02:00"}))
        ))
        .contains("future")
    );
    match env.call("log_meal", merged(lunch(), json!({"meal_type": "brunch"}))) {
        Err(ToolError::Invalid { problems, .. }) => {
            assert_eq!(
                problems,
                vec![(
                    "meal_type".to_string(),
                    "Input should be 'breakfast', 'lunch', 'dinner' or 'snack'".to_string()
                )]
            );
        }
        other => return Err(format!("unexpected {other:?}").into()),
    }
    let result = env.call("log_meal", merged(lunch(), json!({"energy_kcal": 2000})))?;
    assert!(
        result["warnings"][0]
            .as_str()
            .is_some_and(|warning| warning.contains("macro estimate"))
    );
    Ok(())
}

#[test]
fn lax_arguments_from_models_are_accepted() -> TestResult {
    let env = Env::new();
    let result = env.call(
        "log_meal",
        json!({"energy_kcal": "610", "protein_g": 42, "carbohydrates_g": "12.5", "fat_g": 44}),
    )?;
    assert_eq!(
        result["entry"]["summary"],
        "Meal · 610 kcal · P 42 g · C 12.5 g · F 44 g"
    );
    assert_eq!(
        env.call("list_recent", json!({"limit": "5"}))?["entries"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    match env.call("log_meal", json!({"energy_kcal": "lots"})) {
        Err(error @ ToolError::Invalid { .. }) => assert_eq!(
            error.explanation(),
            "energy_kcal: Input should be a valid number, unable to parse string as a number; \
             protein_g: Missing required argument; carbohydrates_g: Missing required argument; fat_g: Missing required argument"
        ),
        other => return Err(format!("unexpected {other:?}").into()),
    }
    match env.call("list_recent", json!({"limit": 0, "status": "x", "extra": 1})) {
        Err(error @ ToolError::Invalid { .. }) => assert_eq!(
            error.explanation(),
            "limit: Input should be greater than or equal to 1; \
             status: Input should be 'pending', 'written', 'failed', 'cancelled', 'delete_requested' or 'deleted'; \
             extra: Unexpected keyword argument"
        ),
        other => return Err(format!("unexpected {other:?}").into()),
    }
    match env.call("log_meal", merged(lunch(), json!({"idempotency_key": "x".repeat(129)}))) {
        Err(error @ ToolError::Invalid { .. }) => {
            assert_eq!(
                error.explanation(),
                "idempotency_key: String should have at most 128 characters"
            );
        }
        other => return Err(format!("unexpected {other:?}").into()),
    }
    Ok(())
}

#[test]
fn retries_with_an_idempotency_key_do_not_duplicate() -> TestResult {
    let env = Env::new();
    let keyed = merged(lunch(), json!({"idempotency_key": "lunch-2026-10-21"}));
    let first = env.call("log_meal", keyed.clone())?;
    let again = env.call("log_meal", keyed.clone())?;
    assert_eq!(again["entry"]["id"], first["entry"]["id"]);
    assert_eq!(again["created"], false);
    assert!(failed(env.call("log_meal", merged(keyed, json!({"fat_g": 10})))).contains("idempotency_key"));
    assert_eq!(env.store.list_writes(None, 50)?.len(), 1);
    Ok(())
}

#[test]
fn cancel_and_recent_history() -> TestResult {
    let env = Env::new();
    let queued = env.call("log_meal", lunch())?["entry"].clone();
    let cancelled = env.call("cancel_entry", json!({"entry_id": queued["id"]}))?;
    assert_eq!(cancelled["entry"]["status"], "cancelled");
    assert!(failed(env.call("cancel_entry", json!({"entry_id": "missing"}))).contains("No entry"));
    let recent = env.call("list_recent", json!({"limit": 5}))?;
    assert_eq!(
        recent["entries"]
            .as_array()
            .map(|e| e.iter().map(|e| e["status"].clone()).collect::<Vec<_>>()),
        Some(vec![json!("cancelled")])
    );
    assert_eq!(
        env.call("list_recent", json!({"status": "written"}))?["entries"],
        json!([])
    );
    Ok(())
}

#[test]
fn totals_include_uploaded_health_data_and_list_queued_entries() -> TestResult {
    let env = Env::new();
    let device = env.device();
    let queued = env.call("log_meal", merged(lunch(), json!({"name": "Soup"})))?["entry"].clone();
    let sample = json!({
        "uuid": "00000000-0000-4000-8000-000000000001",
        "type": "HKQuantityTypeIdentifierDietaryEnergyConsumed",
        "value": 350,
        "unit": "kcal",
        "start": "2026-10-21T06:00:00Z",
        "end": "2026-10-21T06:00:00Z",
        "food_name": "Oatmeal",
    });
    upload(
        &env.store,
        &device,
        json!({"batch_id": "b", "quantities": [sample], "complete": true}),
    );
    let totals = env.call("get_nutrition_totals", json!({"start_date": "2026-10-21"}))?;
    assert_eq!(
        totals["days"],
        json!([{"date": "2026-10-21", "samples": 1, "nutrients": {"energy_kcal": 350.0}}])
    );
    assert_eq!(
        totals["not_in_totals_yet"]
            .as_array()
            .map(|e| e.iter().map(|e| e["id"].clone()).collect::<Vec<_>>()),
        Some(vec![queued["id"].clone()])
    );
    assert_eq!(totals["removal_pending"], json!([]));
    assert_eq!(totals["units"]["energy_kcal"], "kcal");
    assert!(totals["synced_at"].is_string());
    let log = env.call("list_food_log", json!({}))?;
    assert_eq!(log["entries"][0]["name"], "Oatmeal");
    let week = env.call("get_nutrition_totals", json!({}))?;
    assert_eq!(week["days"].as_array().map(Vec::len), Some(7));
    assert_eq!(week["days"][6]["date"], "2026-10-21");
    assert!(failed(env.call("get_nutrition_totals", json!({"start_date": "2026-01-01"}))).contains("92 days"));
    Ok(())
}

#[test]
fn totals_flag_written_entries_until_their_samples_arrive_and_pending_removals() -> TestResult {
    let env = Env::new();
    let device = env.device();
    let entry = env.call("log_meal", merged(lunch(), json!({"name": "Soup"})))?["entry"].clone();
    let id = entry["id"].as_str().ok_or("id")?.to_string();
    env.store.pull_writes(&device, &["meal".into()], None, None)?;
    env.store
        .ack_write(&id, &device, AckResult::Written, &["A".into()], None)?;
    let totals = env.call("get_nutrition_totals", json!({"start_date": "2026-10-21"}))?;
    assert_eq!(totals["not_in_totals_yet"][0]["status"], "written");
    let sample = json!({
        "uuid": "00000000-0000-4000-8000-000000000002",
        "type": "HKQuantityTypeIdentifierDietaryEnergyConsumed",
        "value": 610,
        "unit": "kcal",
        "start": "2026-10-21T10:30:00Z",
        "end": "2026-10-21T10:30:00Z",
        "write_id": id,
    });
    upload(&env.store, &device, json!({"batch_id": "b", "quantities": [sample]}));
    let totals = env.call("get_nutrition_totals", json!({"start_date": "2026-10-21"}))?;
    assert_eq!(totals["not_in_totals_yet"], json!([]));
    assert_eq!(totals["days"][0]["nutrients"]["energy_kcal"], 610.0);
    env.call("cancel_entry", json!({"entry_id": id}))?;
    let totals = env.call("get_nutrition_totals", json!({"start_date": "2026-10-21"}))?;
    assert_eq!(totals["removal_pending"][0]["id"], json!(id));
    Ok(())
}

#[test]
fn sync_status_reports_devices_and_queue() -> TestResult {
    let env = Env::new();
    let (device, _) = env.pair(Some("Ben's iPhone"));
    let entry = env.call("log_meal", lunch())?["entry"].clone();
    env.store.pull_writes(
        &device,
        &["meal".into()],
        Some(&json!({"meal": "authorized"})),
        Some("1.1"),
    )?;
    env.store.ack_write(
        entry["id"].as_str().ok_or("id")?,
        &device,
        AckResult::Written,
        &[],
        None,
    )?;
    let status = env.call("get_sync_status", json!({}))?;
    assert_eq!(status["queue"], json!({"written": 1}));
    assert_eq!(status["devices"][0]["name"], "Ben's iPhone");
    assert_eq!(status["devices"][0]["write_access"], json!({"meal": "authorized"}));
    assert_eq!(status["devices"][0]["app_version"], "1.1");
    assert!(
        status["server_time"]
            .as_str()
            .is_some_and(|time| time.starts_with("2026-10-21T12:30:00"))
    );
    Ok(())
}

// The JSON-RPC protocol over HTTP

const ACCEPT: (&str, &str) = ("accept", "application/json, text/event-stream");

fn rpc(id: i64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

#[tokio::test]
async fn initialize_and_list_tools_like_fastmcp() -> TestResult {
    let env = Env::new();
    let mut client = env.client("http://127.0.0.1:8787");
    let auth = bearer(MCP_TOKEN);
    let headers = [ACCEPT, ("authorization", auth.as_str())];
    let init = client
        .post_json("/mcp", rpc(1, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})), &headers)
        .await;
    assert_eq!(init.code(), 200);
    let result = &init.json()["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert_eq!(result["serverInfo"]["name"], "relay-hub");
    assert!(
        result["instructions"]
            .as_str()
            .is_some_and(|text| text.starts_with("Relay Hub holds the user's Apple Health data"))
    );
    assert!(result["capabilities"]["tools"].is_object());
    let tools = client
        .post_json("/mcp", rpc(2, "tools/list", json!({})), &headers)
        .await
        .json();
    let tools = tools["result"]["tools"].as_array().cloned().unwrap_or_default();
    assert_eq!(tools.len(), relay_hub::tools::TOOL_NAMES.len());
    let log_meal = &tools[0];
    assert_eq!(log_meal["name"], "log_meal");
    assert_eq!(log_meal["title"], "Log a meal");
    assert_eq!(
        log_meal["annotations"],
        json!({"title": "Log a meal", "destructiveHint": false, "openWorldHint": false})
    );
    assert_eq!(
        log_meal["inputSchema"]["required"],
        json!(["energy_kcal", "protein_g", "carbohydrates_g", "fat_g"])
    );
    assert_eq!(log_meal["inputSchema"]["additionalProperties"], false);
    assert_eq!(
        log_meal["outputSchema"],
        json!({"additionalProperties": true, "type": "object"})
    );
    assert_eq!(
        log_meal["inputSchema"]["properties"]["idempotency_key"],
        json!({"anyOf": [{"maxLength": 128, "type": "string"}, {"type": "null"}], "default": null, "description": "Optional key. Retrying with the same key never logs twice."})
    );
    Ok(())
}

#[tokio::test]
async fn tool_calls_return_text_and_structured_content() -> TestResult {
    let env = Env::new();
    let mut client = env.client("http://127.0.0.1:8787");
    let auth = bearer(MCP_TOKEN);
    let headers = [ACCEPT, ("authorization", auth.as_str())];
    let status = client
        .post_json(
            "/mcp",
            rpc(5, "tools/call", json!({"name": "get_sync_status"})),
            &headers,
        )
        .await
        .json();
    let result = &status["result"];
    assert_eq!(status["id"], 5);
    assert_eq!(result["isError"], false);
    assert_eq!(result["structuredContent"]["time_zone"], "Europe/Brussels");
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap_or_default())?;
    assert_eq!(text, result["structuredContent"]);
    let unknown = client
        .post_json(
            "/mcp",
            rpc(6, "tools/call", json!({"name": "nope", "arguments": {}})),
            &headers,
        )
        .await
        .json();
    assert_eq!(
        unknown["result"],
        json!({"content": [{"type": "text", "text": "Unknown tool: 'nope'"}], "isError": true})
    );
    let refused = client
        .post_json(
            "/mcp",
            rpc(
                7,
                "tools/call",
                json!({"name": "get_samples", "arguments": {"type": "x"}}),
            ),
            &headers,
        )
        .await
        .json();
    assert_eq!(
        refused["result"]["content"][0]["text"],
        "Unknown data type 'x'. Call list_data_types for the available types."
    );
    assert_eq!(refused["result"]["isError"], true);
    let invalid = client
        .post_json(
            "/mcp",
            rpc(
                8,
                "tools/call",
                json!({"name": "log_meal", "arguments": {"energy_kcal": "lots"}}),
            ),
            &headers,
        )
        .await
        .json();
    assert!(
        invalid["result"]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.starts_with("4 validation errors for call[log_meal]"))
    );
    Ok(())
}

#[tokio::test]
async fn transport_rules_match_the_streamable_http_spec() -> TestResult {
    let env = Env::new();
    let mut client = env.client("http://127.0.0.1:8787");
    let auth = bearer(MCP_TOKEN);
    let authorized = ("authorization", auth.as_str());
    let ping = rpc(1, "ping", json!({}));
    assert_eq!(
        client
            .post_json("/mcp", ping.clone(), &[ACCEPT, authorized])
            .await
            .json(),
        json!({"jsonrpc": "2.0", "id": 1, "result": {}})
    );
    // Notifications and client responses are accepted without a body.
    let note = client
        .post_json(
            "/mcp",
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            &[ACCEPT, authorized],
        )
        .await;
    assert_eq!(note.code(), 202);
    assert!(note.body.is_empty());
    assert_eq!(client.post_json("/mcp", ping.clone(), &[authorized]).await.code(), 406);
    assert_eq!(
        client
            .post_json("/mcp", ping.clone(), &[("accept", "application/json"), authorized])
            .await
            .code(),
        200
    );
    let wrong_type = client
        .post_raw(
            "/mcp",
            br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
            "text/plain",
            &[ACCEPT, authorized],
        )
        .await;
    assert_eq!(
        (wrong_type.code(), wrong_type.text()),
        (400, "Invalid Content-Type header".into())
    );
    let parse = client
        .post_raw("/mcp", b"{", "application/json", &[ACCEPT, authorized])
        .await;
    assert_eq!(parse.code(), 400);
    assert_eq!(parse.json()["error"]["code"], -32700);
    let batch = client.post_json("/mcp", json!([ping]), &[ACCEPT, authorized]).await;
    assert_eq!(batch.code(), 400);
    assert_eq!(batch.json()["error"]["code"], -32602);
    let unknown = client
        .post_json("/mcp", rpc(4, "bogus/x", json!({})), &[ACCEPT, authorized])
        .await;
    assert_eq!(unknown.json()["error"]["code"], -32601);
    let old = client
        .post_json(
            "/mcp",
            rpc(4, "tools/list", json!({})),
            &[ACCEPT, authorized, ("mcp-protocol-version", "1999-01-01")],
        )
        .await;
    assert_eq!(old.code(), 400);
    assert_eq!(
        client
            .post_json("/mcp", rpc(4, "resources/list", json!({})), &[ACCEPT, authorized])
            .await
            .json()["result"],
        json!({"resources": []})
    );
    let get = client.get_with("/mcp", &[authorized]).await;
    assert_eq!((get.code(), get.header("allow")), (405, "DELETE, POST".into()));
    let delete = client
        .send(axum::http::Method::DELETE, "/mcp", common::Payload::None, &[authorized])
        .await;
    assert_eq!(delete.code(), 405);
    assert_eq!(client.post_json("/mcp/", ping, &[ACCEPT, authorized]).await.code(), 200);
    Ok(())
}
