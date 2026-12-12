//! HTTP/JSON API for the UI, plus /healthz and /metrics.
//! See docs/http-api.md for the endpoint reference.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use tower_http::cors::CorsLayer;

use crate::engine::{parse_uuid, Engine};
use crate::error::{EngineError, Result};

pub fn router(engine: Arc<Engine>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/metrics", get(metrics))
        .route("/api/stats", get(stats))
        .route("/api/workers", get(workers))
        .route("/api/definitions", get(definitions))
        .route("/api/definitions/{name}/{version}", get(definition))
        .route("/api/workflows", get(list_workflows).post(start_workflow))
        .route("/api/workflows/{id}", get(get_workflow))
        .route("/api/workflows/{id}/cancel", post(cancel_workflow))
        .merge(crate::console::router())
        .layer(axum::middleware::from_fn_with_state(engine.clone(), crate::console::require_session))
        .layer(CorsLayer::permissive())
        .with_state(engine)
}

async fn healthz(State(e): State<Arc<Engine>>) -> impl IntoResponse {
    let db = e.store.ping().await;
    let code = if db { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE };
    (
        code,
        Json(json!({
            "status": if db { "ok" } else { "degraded" },
            "database": db,
            "active_workers": e.registry.active_count(),
        })),
    )
}

async fn metrics(State(e): State<Arc<Engine>>) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
        e.metrics.render(),
    )
}

async fn stats(State(e): State<Arc<Engine>>) -> Result<Json<Value>> {
    let counts = e.store.workflow_counts().await?;
    Ok(Json(json!({
        "workflows": counts,
        "active_workers": e.registry.active_count(),
        "inflight_tasks": e.metrics.inflight_tasks.get(),
    })))
}

async fn workers(State(e): State<Arc<Engine>>) -> Result<Json<Value>> {
    Ok(Json(json!({ "workers": e.store.list_workers().await? })))
}

async fn definitions(State(e): State<Arc<Engine>>) -> Result<Json<Value>> {
    Ok(Json(json!({ "definitions": e.store.list_definitions().await? })))
}

async fn definition(
    State(e): State<Arc<Engine>>,
    Path((name, version)): Path<(String, u32)>,
) -> Result<Json<Value>> {
    let row = e
        .store
        .get_definition(&name, version as i32)
        .await?
        .ok_or_else(|| EngineError::NotFound(format!("workflow '{name}' version {version} not found")))?;
    Ok(Json(json!(row)))
}

#[derive(Deserialize)]
struct ListQuery {
    name: Option<String>,
    status: Option<String>,
    q: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

async fn list_workflows(State(e): State<Arc<Engine>>, Query(q): Query<ListQuery>) -> Result<Json<Value>> {
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);
    let status = q.status.map(|s| s.to_uppercase()).filter(|s| !s.is_empty());
    let search = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let (rows, total) = e
        .store
        .list_workflow_summaries(q.name.as_deref().filter(|s| !s.is_empty()), status.as_deref(), search, limit, offset)
        .await?;
    Ok(Json(json!({ "workflows": rows, "total": total, "limit": limit, "offset": offset })))
}

#[derive(Deserialize)]
struct StartBody {
    name: String,
    #[serde(default)]
    version: u32,
    #[serde(default)]
    input: Value,
    #[serde(default)]
    idempotency_key: Option<String>,
}

async fn start_workflow(State(e): State<Arc<Engine>>, Json(b): Json<StartBody>) -> Result<impl IntoResponse> {
    let input = if b.input.is_null() { json!({}) } else { b.input };
    let s = e.execute_workflow(&b.name, b.version, input, b.idempotency_key).await?;
    Ok((StatusCode::ACCEPTED, Json(json!(s))))
}

async fn get_workflow(State(e): State<Arc<Engine>>, Path(id): Path<String>) -> Result<Json<Value>> {
    let d = e.get_workflow(parse_uuid(&id)?, true).await?;
    Ok(Json(json!(d)))
}

#[derive(Deserialize, Default)]
struct CancelBody {
    #[serde(default)]
    reason: String,
}

async fn cancel_workflow(
    State(e): State<Arc<Engine>>,
    Path(id): Path<String>,
    body: Option<Json<CancelBody>>,
) -> Result<Json<Value>> {
    let reason = body.map(|b| b.0.reason).unwrap_or_default();
    let status = e.cancel_workflow(parse_uuid(&id)?, &reason).await?;
    Ok(Json(json!({ "status": status })))
}
