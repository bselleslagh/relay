//! HTTP API for the Relay iPhone app: pairing, the write queue and Apple Health uploads.

use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, ETAG, IF_NONE_MATCH, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::app::{AppState, blocking};
use crate::http::{error, header, json_response, read_json};
use crate::ingest;
use crate::store::{AckResult, AuthenticatedDevice, StoreError};
use crate::time::Moment;

/// Write kinds this hub queues for the iPhone.
pub const SUPPORTED_KINDS: [&str; 1] = ["meal"];

fn internal(problem: impl std::fmt::Display) -> Response {
    tracing::error!("device API failed: {problem}");
    error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error")
}

/// Optionally require a Tailscale Serve identity. Serve strips client-supplied copies of this header.
pub async fn tailnet_identity(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let logins = &state.settings.tailscale_logins;
    if logins.is_empty()
        || request.uri().path() == "/healthz"
        || state.is_authenticated_desktop(request.headers())
        || (request.uri().path() == "/desktop/bootstrap" && state.is_local_desktop(request.headers()))
    {
        return next.run(request).await;
    }
    let login = header(request.headers(), "tailscale-user-login")
        .unwrap_or_default()
        .to_lowercase();
    if !logins.contains(&login) {
        return error(
            StatusCode::FORBIDDEN,
            "This Relay Hub only accepts requests from allowed tailnet users.",
        );
    }
    next.run(request).await
}

pub async fn healthz() -> Response {
    json_response(StatusCode::OK, &json!({"status": "ok"}))
}

pub async fn pair(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let body = match read_json(&headers, body).await {
        Ok(body) => body,
        Err(message) => return error(StatusCode::BAD_REQUEST, &message),
    };
    let code = body.get("code").and_then(Value::as_str).map(str::to_string);
    let name = body.get("device_name");
    let Some(code) = code else {
        return error(StatusCode::BAD_REQUEST, "Send a pairing code.");
    };
    let name = match name {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) => Some(name.clone()),
        Some(_) => return error(StatusCode::BAD_REQUEST, "Send a pairing code."),
    };
    let store = state.store.clone();
    match blocking(move || store.redeem_pairing_code(&code, name.as_deref())).await {
        Ok(Ok(device)) => json_response(
            StatusCode::CREATED,
            &json!({
                "device_id": device.device_id,
                "token": device.token,
                "name": device.name,
                "time_zone": state.settings.timezone,
            }),
        ),
        Ok(Err(StoreError::RateLimited(message))) => error(StatusCode::TOO_MANY_REQUESTS, &message),
        Ok(Err(StoreError::NotFound(message))) => error(StatusCode::FORBIDDEN, &message),
        Ok(Err(other)) => internal(other),
        Err(join) => internal(join),
    }
}

/// The paired device behind the request's bearer token, or the 401 that tells Relay to pair again.
async fn device(state: &AppState, headers: &HeaderMap) -> Result<AuthenticatedDevice, Response> {
    let value = header(headers, AUTHORIZATION.as_str()).unwrap_or_default();
    let (scheme, token) = value.split_once(' ').unwrap_or((value, ""));
    let unauthorized = || {
        let mut response = error(StatusCode::UNAUTHORIZED, "Pair this iPhone again.");
        response
            .headers_mut()
            .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        response
    };
    if scheme != "Bearer" {
        return Err(unauthorized());
    }
    let token = token.trim().to_string();
    let store = state.store.clone();
    match blocking(move || store.authenticate_device(&token)).await {
        Ok(Ok(Some(device))) => Ok(device),
        Ok(Ok(None)) => Err(unauthorized()),
        Ok(Err(problem)) => Err(internal(problem)),
        Err(join) => Err(internal(join)),
    }
}

pub async fn status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let device = match device(&state, &headers).await {
        Ok(device) => device,
        Err(response) => return response,
    };
    let store = state.store.clone();
    let (counts, dashboards_rev) = match blocking(move || {
        let counts = store.queue_counts()?;
        let rev = crate::dashboards::dashboards_revision(&store)?;
        Ok::<_, StoreError>((counts, rev))
    })
    .await
    {
        Ok(Ok(data)) => data,
        Ok(Err(problem)) => return internal(problem),
        Err(join) => return internal(join),
    };
    let count = |status: &str| counts.get(status).copied().unwrap_or(0);
    json_response(
        StatusCode::OK,
        &json!({
            "device_id": device.id,
            "name": device.name,
            "time_zone": state.settings.timezone,
            "server_time": Moment::utc(state.store.now()).iso_seconds(),
            "actionable_writes": count("pending") + count("delete_requested"),
            "dashboards_revision": dashboards_rev,
            "capabilities": ["dashboards"],
        }),
    )
}

pub async fn pull(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let device = match device(&state, &headers).await {
        Ok(device) => device,
        Err(response) => return response,
    };
    let body = match read_json(&headers, body).await {
        Ok(Value::Object(body)) => body,
        Ok(_) => return error(StatusCode::BAD_REQUEST, "Expected a JSON object"),
        Err(message) => return error(StatusCode::BAD_REQUEST, &message),
    };
    let kinds = match body.get("kinds") {
        None => Vec::new(),
        Some(Value::Array(kinds)) if kinds.iter().all(Value::is_string) => {
            kinds.iter().filter_map(Value::as_str).map(str::to_string).collect()
        }
        Some(_) => return error(StatusCode::BAD_REQUEST, "kinds must be an array of strings"),
    };
    let mut supported: Vec<String> = SUPPORTED_KINDS
        .iter()
        .filter(|kind| kinds.iter().any(|wanted| wanted == *kind))
        .map(|kind| kind.to_string())
        .collect();
    supported.sort();
    let write_access = body.get("write_access").cloned();
    let app_version = body.get("app_version").and_then(Value::as_str).map(str::to_string);
    let store = state.store.clone();
    match blocking(move || store.pull_writes(&device.id, &supported, write_access.as_ref(), app_version.as_deref()))
        .await
    {
        Ok(Ok(writes)) => json_response(StatusCode::OK, &json!({"writes": writes})),
        Ok(Err(problem)) => internal(problem),
        Err(join) => internal(join),
    }
}

pub async fn ack(
    State(state): State<AppState>,
    Path(write_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let device = match device(&state, &headers).await {
        Ok(device) => device,
        Err(response) => return response,
    };
    let body = match read_json(&headers, body).await {
        Ok(Value::Object(body)) => body,
        Ok(_) => return error(StatusCode::BAD_REQUEST, "Expected a JSON object"),
        Err(message) => return error(StatusCode::BAD_REQUEST, &message),
    };
    let Some(result) = body.get("result").and_then(Value::as_str).and_then(AckResult::parse) else {
        return error(StatusCode::BAD_REQUEST, "result must be written, failed or deleted");
    };
    let ids: Vec<String> = match body.get("healthkit_ids") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) if items.iter().all(Value::is_string) && items.len() <= 50 => {
            items.iter().filter_map(Value::as_str).map(str::to_string).collect()
        }
        // Python treats any empty value as no ids.
        Some(Value::String(text)) if text.is_empty() => Vec::new(),
        Some(Value::Bool(false)) => Vec::new(),
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => Vec::new(),
        Some(Value::Object(object)) if object.is_empty() => Vec::new(),
        Some(_) => {
            return error(
                StatusCode::BAD_REQUEST,
                "healthkit_ids must be an array of at most 50 strings",
            );
        }
    };
    let message = match body.get("error") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(crate::pyjson::clip(text, 500)).filter(|text| !text.is_empty()),
        Some(_) => return error(StatusCode::BAD_REQUEST, "error must be a string"),
    };
    let store = state.store.clone();
    match blocking(move || store.ack_write(&write_id, &device.id, result, &ids, message.as_deref())).await {
        Ok(Ok(entry)) => json_response(StatusCode::OK, &json!({"id": entry.id, "status": entry.status})),
        Ok(Err(StoreError::NotFound(message))) => error(StatusCode::NOT_FOUND, &message),
        Ok(Err(StoreError::Conflict(message))) => error(StatusCode::CONFLICT, &message),
        Ok(Err(problem)) => internal(problem),
        Err(join) => internal(join),
    }
}

pub async fn register_types(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    if let Err(response) = device(&state, &headers).await {
        return response;
    }
    let body = match read_json(&headers, body).await {
        Ok(body) => body,
        Err(message) => return error(StatusCode::BAD_REQUEST, &message),
    };
    let (types, rejected) = match ingest::parse_types(&body) {
        Ok(parsed) => parsed,
        Err(problem) => return error(StatusCode::UNPROCESSABLE_ENTITY, &problem.0),
    };
    let count = types.len();
    let store = state.store.clone();
    match blocking(move || store.register_types(&types)).await {
        Ok(Ok(())) => json_response(
            StatusCode::OK,
            &json!({"registered": count, "rejected": rejected.iter().map(ingest::Rejection::to_json).collect::<Vec<_>>()}),
        ),
        Ok(Err(problem)) => internal(problem),
        Err(join) => internal(join),
    }
}

pub async fn upload(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let device = match device(&state, &headers).await {
        Ok(device) => device,
        Err(response) => return response,
    };
    let body = match read_json(&headers, body).await {
        Ok(body) => body,
        Err(message) => return error(StatusCode::BAD_REQUEST, &message),
    };
    let store = state.store.clone();
    let zone = state.settings.zone().clone();
    let outcome = blocking(
        move || -> Result<Result<(ingest::Batch, crate::store::IngestResult), ingest::InvalidBatch>, StoreError> {
            let registry = store.types()?;
            let batch = match ingest::parse_batch(&body, &zone, &registry) {
                Ok(batch) => batch,
                Err(invalid) => return Ok(Err(invalid)),
            };
            let accepted = store.ingest(
                &device.id,
                &batch.batch_id,
                &batch.records,
                &batch.deleted,
                &batch.daily,
                batch.rejected.len(),
                batch.complete,
            )?;
            Ok(Ok((batch, accepted)))
        },
    )
    .await;
    match outcome {
        Ok(Ok(Ok((batch, accepted)))) => json_response(
            StatusCode::OK,
            &json!({
                "batch_id": batch.batch_id,
                "accepted": accepted.counts,
                "rejected": batch.rejected.iter().map(ingest::Rejection::to_json).collect::<Vec<_>>(),
                "deleted_days": accepted.deleted_days,
            }),
        ),
        Ok(Ok(Err(invalid))) => error(StatusCode::UNPROCESSABLE_ENTITY, &invalid.0),
        Ok(Err(problem)) => internal(problem),
        Err(join) => internal(join),
    }
    .into_response()
}

pub async fn list_dashboards(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = device(&state, &headers).await {
        return response;
    }
    let store = state.store.clone();
    match blocking(move || {
        let items = crate::dashboards::list_dashboards(&store, false)?;
        let rev = crate::dashboards::dashboards_revision(&store)?;
        Ok::<_, StoreError>((items, rev))
    })
    .await
    {
        Ok(Ok((items, rev))) => {
            let mut response = json_response(
                StatusCode::OK,
                &json!({
                    "dashboards_revision": rev,
                    "snapshot_version": crate::dashboards::SNAPSHOT_VERSION,
                    "dashboards": items,
                }),
            );
            response
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Ok(Err(problem)) => internal(problem),
        Err(join) => internal(join),
    }
}

pub async fn get_dashboard(
    State(state): State<AppState>,
    Path(dashboard_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = device(&state, &headers).await {
        return response;
    }
    let if_none_match = header(&headers, IF_NONE_MATCH.as_str()).map(str::to_string);
    let context = state.tools.clone();
    match blocking(move || crate::dashboards::evaluate_saved(&context, &dashboard_id)).await {
        Ok(Ok(snapshot)) => {
            let etag = snapshot
                .get("etag")
                .and_then(Value::as_str)
                .unwrap_or("\"\"")
                .to_string();
            let etag_header = HeaderValue::from_str(&etag).unwrap_or_else(|_| HeaderValue::from_static("\"\""));
            if if_none_match.as_deref() == Some(etag.as_str()) {
                let mut response = StatusCode::NOT_MODIFIED.into_response();
                response.headers_mut().insert(ETAG, etag_header);
                response
                    .headers_mut()
                    .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
                return response;
            }
            let mut response = json_response(StatusCode::OK, &snapshot);
            response.headers_mut().insert(ETAG, etag_header);
            response
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            response
        }
        Ok(Err(crate::tools::ToolError::Failed(message))) => error(StatusCode::NOT_FOUND, &message),
        Ok(Err(problem)) => internal(problem),
        Err(join) => internal(join),
    }
}
