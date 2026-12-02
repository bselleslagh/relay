//! The device API over HTTP, MCP authentication and the optional tailnet identity allowlist.

mod common;

use common::{Env, MCP_TOKEN, TestResult, bearer, uid};
use relay_hub::app::Hub;
use relay_hub::store::CodeKind;
use serde_json::{Value, json};

const ACCEPT: (&str, &str) = ("accept", "application/json, text/event-stream");

fn initialize() -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}},
    })
}

#[tokio::test]
async fn health_check_needs_no_credentials() -> TestResult {
    let env = Env::new();
    let mut client = env.client("http://127.0.0.1:8787");
    let response = client.get("/healthz").await;
    assert_eq!(response.json(), json!({"status": "ok"}));
    assert_eq!(response.header("content-type"), "application/json");
    assert_eq!(response.header("server"), "", "no Server header");
    assert_eq!(client.post_json("/healthz", json!({}), &[]).await.code(), 405);
    assert_eq!(client.get("/nope").await.code(), 404);
    Ok(())
}

#[tokio::test]
async fn pairing_returns_a_device_token() -> TestResult {
    let env = Env::new();
    let mut client = env.client("http://127.0.0.1:8787");
    let (code, _) = env.store.create_pairing_code("iPhone", 10, CodeKind::Device)?;
    let response = client
        .post_json("/v1/pair", json!({"code": code, "device_name": "Ben's iPhone"}), &[])
        .await;
    assert_eq!(response.code(), 201);
    let body = response.json();
    assert!(body["token"].as_str().is_some_and(|token| token.starts_with("rh_")));
    assert_eq!(body["name"], "Ben's iPhone");
    assert_eq!(body["time_zone"], "Europe/Brussels");
    assert!(body["device_id"].is_string());
    let again = client.post_json("/v1/pair", json!({"code": code}), &[]).await;
    assert_eq!(again.code(), 403);
    assert_eq!(
        again.json()["error"],
        "This pairing code is invalid, expired or already used."
    );
    assert_eq!(
        client.post_raw("/v1/pair", b"{", "application/json", &[]).await.code(),
        400
    );
    assert_eq!(client.post_json("/v1/pair", json!({"code": 12}), &[]).await.code(), 400);
    assert_eq!(
        client
            .post_json("/v1/pair", json!({"code": "x", "device_name": 5}), &[])
            .await
            .code(),
        400
    );
    assert_eq!(
        client.post_json("/v1/pair", json!([1]), &[]).await.json()["error"],
        "Send a pairing code."
    );
    Ok(())
}

#[tokio::test]
async fn too_many_wrong_codes_answer_429() -> TestResult {
    let env = Env::new();
    let mut client = env.client("http://127.0.0.1:8787");
    let mut statuses = Vec::new();
    for _ in 0..10 {
        statuses.push(
            client
                .post_json("/v1/pair", json!({"code": "WRONG-CODE"}), &[])
                .await
                .code(),
        );
    }
    assert_eq!(statuses[9], 429);
    assert!(statuses[..9].iter().all(|status| *status == 403));
    Ok(())
}

#[tokio::test]
async fn device_routes_require_a_device_token() -> TestResult {
    let env = Env::new();
    let token = env.device_token();
    let mut client = env.client("http://127.0.0.1:8787");
    for header in [
        None,
        Some(bearer("wrong")),
        Some(bearer(MCP_TOKEN)),
        Some(format!("bearer {token}")),
    ] {
        let headers: Vec<(&str, &str)> = header.iter().map(|value| ("authorization", value.as_str())).collect();
        let response = client
            .post_json("/v1/writes/pull", json!({"kinds": ["meal"]}), &headers)
            .await;
        assert_eq!(response.code(), 401);
        assert_eq!(response.header("www-authenticate"), "Bearer");
        assert_eq!(response.json(), json!({"error": "Pair this iPhone again."}));
    }
    let auth = bearer(&token);
    let status = client
        .get_with("/v1/device", &[("authorization", auth.as_str())])
        .await
        .json();
    assert_eq!(status["name"], "Test iPhone");
    assert_eq!(status["actionable_writes"], 0);
    assert_eq!(status["time_zone"], "Europe/Brussels");
    assert_eq!(status["server_time"], "2026-10-21T10:30:00+00:00");
    Ok(())
}

#[tokio::test]
async fn pull_and_acknowledge_over_http() -> TestResult {
    let env = Env::new();
    let token = env.device_token();
    let mut client = env.client("http://127.0.0.1:8787");
    let (entry, _) = env
        .store
        .create_write("meal", &json!({"nutrients": {}}), "M", "f", None)?;
    let auth = bearer(&token);
    let headers = [("authorization", auth.as_str())];
    let pulled = client
        .post_json(
            "/v1/writes/pull",
            json!({"kinds": ["meal", "future-kind"], "write_access": {"meal": "authorized"}, "app_version": "1.1"}),
            &headers,
        )
        .await
        .json();
    assert_eq!(
        pulled["writes"]
            .as_array()
            .map(|w| w.iter().map(|w| w["id"].clone()).collect::<Vec<_>>()),
        Some(vec![json!(entry.id)])
    );
    let url = format!("/v1/writes/{}/ack", entry.id);
    assert_eq!(
        client
            .post_json(&url, json!({"result": "maybe"}), &headers)
            .await
            .code(),
        400
    );
    assert_eq!(
        client
            .post_json(&url, json!({"result": "written", "healthkit_ids": "x"}), &headers)
            .await
            .code(),
        400
    );
    assert_eq!(
        client
            .post_json(&url, json!({"result": "written", "error": 5}), &headers)
            .await
            .code(),
        400
    );
    assert_eq!(
        client
            .post_json(&url, json!({"result": "deleted"}), &headers)
            .await
            .code(),
        409
    );
    assert_eq!(
        client
            .post_json("/v1/writes/nope/ack", json!({"result": "written"}), &headers)
            .await
            .code(),
        404
    );
    assert_eq!(
        client
            .post_json("/v1/writes/pull", json!({"kinds": "meal"}), &headers)
            .await
            .code(),
        400
    );
    assert_eq!(
        client.post_json("/v1/writes/pull", json!([]), &headers).await.code(),
        400
    );
    let done = client
        .post_json(
            &url,
            json!({"result": "written", "healthkit_ids": ["A", "B"]}),
            &headers,
        )
        .await;
    assert_eq!(done.json(), json!({"id": entry.id, "status": "written"}));
    let status = client.get_with("/v1/device", &headers).await.json();
    assert_eq!(status["actionable_writes"], 0);
    Ok(())
}

#[tokio::test]
async fn nutrition_upload_reports_accepted_and_rejected() -> TestResult {
    let env = Env::new();
    let token = env.device_token();
    let mut client = env.client("http://127.0.0.1:8787");
    let auth = bearer(&token);
    let headers = [("authorization", auth.as_str())];
    let sample = json!({
        "uuid": uid(1),
        "type": "HKQuantityTypeIdentifierDietaryEnergyConsumed",
        "value": 610,
        "unit": "kcal",
        "start": "2026-10-21T10:00:00Z",
        "end": "2026-10-21T10:00:00Z",
    });
    let mut wrong_unit = sample.clone();
    wrong_unit["unit"] = json!("kJ");
    let body = json!({"batch_id": "b1", "quantities": [sample, wrong_unit], "meals": [], "deleted": []});
    let response = client.post_json("/v1/health", body, &headers).await;
    assert_eq!(response.code(), 200);
    let result = response.json();
    assert_eq!(result["accepted"]["quantities"], 1);
    assert_eq!(result["accepted"]["rejected"], 1);
    assert_eq!(result["rejected"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        result["rejected"][0]["reason"],
        "unit: HKQuantityTypeIdentifierDietaryEnergyConsumed must be sent in kcal"
    );
    assert_eq!(result["batch_id"], "b1");
    assert_eq!(result["deleted_days"], json!({}));
    assert_eq!(
        result["accepted"]
            .as_object()
            .map(|counts| counts.keys().cloned().collect::<Vec<_>>()),
        Some(
            [
                "quantities",
                "categories",
                "workouts",
                "meals",
                "deleted",
                "daily",
                "rejected"
            ]
            .map(String::from)
            .to_vec()
        )
    );
    assert_eq!(
        client
            .post_json("/v1/health", json!({"quantities": []}), &headers)
            .await
            .code(),
        422
    );
    let caught_up = client
        .post_json("/v1/health", json!({"batch_id": "b2", "complete": true}), &headers)
        .await;
    assert_eq!(caught_up.code(), 200);
    assert!(env.store.last_upload()?.is_some());
    let mut huge = b"{\"batch_id\": \"b\", \"pad\": \"".to_vec();
    huge.extend(std::iter::repeat_n(b'x', 8 * 1024 * 1024));
    huge.extend_from_slice(b"\"}");
    let too_big = client.post_raw("/v1/health", &huge, "application/json", &headers).await;
    assert_eq!(too_big.code(), 400);
    assert_eq!(too_big.json()["error"], "Request body is too large");
    Ok(())
}

#[tokio::test]
async fn types_are_registered_before_their_samples() -> TestResult {
    let env = Env::new();
    let token = env.device_token();
    let mut client = env.client("http://127.0.0.1:8787");
    let auth = bearer(&token);
    let headers = [("authorization", auth.as_str())];
    let types = json!({"types": [
        {"id": "HKQuantityTypeIdentifierVO2Max", "kind": "quantity", "title": "VO2 Max", "group": "vitals", "unit": "ml/kg*min", "aggregation": "discrete"},
        {"id": "not a type", "kind": "quantity", "title": "x", "group": "x"},
    ]});
    let response = client.post_json("/v1/types", types.clone(), &headers).await.json();
    assert_eq!(response["registered"], 1);
    assert_eq!(response["rejected"].as_array().map(Vec::len), Some(1));
    assert_eq!(response["rejected"][0]["collection"], "types");
    assert_eq!(
        env.store
            .types()?
            .get("HKQuantityTypeIdentifierVO2Max")
            .and_then(|t| t.unit.clone())
            .as_deref(),
        Some("ml/kg*min")
    );
    assert_eq!(
        client
            .post_json("/v1/types", json!({"types": "x"}), &headers)
            .await
            .code(),
        422
    );
    assert_eq!(client.post_json("/v1/types", types, &[]).await.code(), 401);
    Ok(())
}

#[tokio::test]
async fn mcp_endpoint_requires_the_mcp_token() -> TestResult {
    let env = Env::new();
    let token = env.device_token();
    let mut client = env.client("http://127.0.0.1:8787");
    let missing = client.post_json("/mcp", initialize(), &[ACCEPT]).await;
    assert_eq!(
        (missing.code(), missing.header("www-authenticate")),
        (401, "Bearer".into())
    );
    let device = bearer(&token);
    let wrong = client
        .post_json("/mcp", initialize(), &[ACCEPT, ("authorization", device.as_str())])
        .await;
    assert_eq!(wrong.code(), 401);
    assert!(
        wrong
            .header("www-authenticate")
            .starts_with("Bearer error=\"invalid_token\"")
    );
    assert_eq!(wrong.json()["error"], "invalid_token");
    let auth = bearer(MCP_TOKEN);
    let response = client
        .post_json("/mcp", initialize(), &[ACCEPT, ("authorization", auth.as_str())])
        .await;
    assert_eq!(response.code(), 200);
    assert_eq!(response.json()["result"]["serverInfo"]["name"], "relay-hub");
    let listing = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
    let tools = client
        .post_json("/mcp", listing, &[ACCEPT, ("authorization", auth.as_str())])
        .await
        .json();
    let names: std::collections::BTreeSet<String> = tools["result"]["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let expected: std::collections::BTreeSet<String> = relay_hub::tools::TOOL_NAMES
        .iter()
        .map(|name| name.to_string())
        .collect();
    assert_eq!(names, expected);
    Ok(())
}

#[tokio::test]
async fn optional_tailnet_identity_allowlist() -> TestResult {
    let env = Env::new();
    let token = env.device_token();
    let locked = env.settings.clone().with_tailscale_logins(["ben@github"]);
    let mut client = common::Client::new(Hub::new(locked, env.store.clone()).router(), "http://testserver");
    assert_eq!(client.get("/healthz").await.code(), 200);
    let auth = bearer(&token);
    let denied = client.get_with("/v1/device", &[("authorization", auth.as_str())]).await;
    assert_eq!(denied.code(), 403);
    assert_eq!(
        denied.json()["error"],
        "This Relay Hub only accepts requests from allowed tailnet users."
    );
    let spoofed = client
        .get_with(
            "/v1/device",
            &[
                ("authorization", auth.as_str()),
                ("tailscale-user-login", "someone@github"),
            ],
        )
        .await;
    assert_eq!(spoofed.code(), 403);
    let allowed = client
        .get_with(
            "/v1/device",
            &[("authorization", auth.as_str()), ("tailscale-user-login", "Ben@GitHub")],
        )
        .await;
    assert_eq!(allowed.code(), 200);
    let mcp = bearer(MCP_TOKEN);
    assert_eq!(
        client
            .post_json("/mcp", initialize(), &[ACCEPT, ("authorization", mcp.as_str())])
            .await
            .code(),
        403
    );
    assert_eq!(client.get("/").await.code(), 403);
    Ok(())
}
