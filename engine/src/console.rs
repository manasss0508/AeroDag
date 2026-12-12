//! AeroDag engine console: the web UI served by the engine on HTTP_ADDR,
//! its login sessions, and the `/api/overview` endpoint behind the dashboard.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use dashmap::DashMap;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::engine::Engine;
use crate::error::Result;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const COOKIE: &str = "aerodag_session";

// --------------------------------------------------------------------- auth

pub struct Auth {
    pub enabled: bool,
    email: String,
    password: String,
    sessions: DashMap<String, Session>,
}

struct Session {
    email: String,
    expires: Instant,
}

impl Auth {
    pub fn from_config(cfg: &crate::config::Config) -> Self {
        let password = cfg.console_password.clone().unwrap_or_else(|| {
            let p: String = rand::rng()
                .sample_iter(&rand::distr::Alphanumeric)
                .take(16)
                .map(char::from)
                .collect();
            if cfg.console_auth {
                tracing::warn!(
                    "CONSOLE_PASSWORD not set; generated console login: {} / {}  (set CONSOLE_PASSWORD to choose one, or CONSOLE_AUTH=off to disable login)",
                    cfg.console_email, p
                );
            }
            p
        });
        Self {
            enabled: cfg.console_auth,
            email: cfg.console_email.clone(),
            password,
            sessions: DashMap::new(),
        }
    }

    fn session_email(&self, headers: &HeaderMap) -> Option<String> {
        let token = cookie(headers, COOKIE)?;
        let s = self.sessions.get(&token)?;
        if s.expires > Instant::now() {
            Some(s.email.clone())
        } else {
            drop(s);
            self.sessions.remove(&token);
            None
        }
    }
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Guards `/api/*` (except `/api/auth/*`) when console auth is enabled.
pub async fn require_session(State(e): State<Arc<Engine>>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if !e.auth.enabled || !path.starts_with("/api/") || path.starts_with("/api/auth/") {
        return next.run(req).await;
    }
    if e.auth.session_email(req.headers()).is_some() {
        return next.run(req).await;
    }
    (StatusCode::UNAUTHORIZED, Json(json!({ "error": "not signed in" }))).into_response()
}

#[derive(Deserialize)]
struct LoginBody {
    email: String,
    password: String,
    #[serde(default)]
    remember: bool,
}

async fn login(State(e): State<Arc<Engine>>, Json(b): Json<LoginBody>) -> Response {
    let a = &e.auth;
    if !a.enabled {
        return Json(json!({ "email": b.email })).into_response();
    }
    let ok = b.email.trim().eq_ignore_ascii_case(&a.email)
        && constant_time_eq(b.password.as_bytes(), a.password.as_bytes());
    if !ok {
        tokio::time::sleep(Duration::from_millis(400)).await; // slow down guessing
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Incorrect email or password." }))).into_response();
    }
    let ttl = if b.remember { Duration::from_secs(30 * 86400) } else { Duration::from_secs(12 * 3600) };
    let token: String = rand::rng()
        .sample_iter(&rand::distr::Alphanumeric)
        .take(48)
        .map(char::from)
        .collect();
    a.sessions.insert(token.clone(), Session { email: a.email.clone(), expires: Instant::now() + ttl });
    let cookie = format!(
        "{COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}",
        ttl.as_secs()
    );
    tracing::info!(email = %a.email, "console sign-in");
    (
        [(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap())],
        Json(json!({ "email": a.email })),
    )
        .into_response()
}

async fn logout(State(e): State<Arc<Engine>>, headers: HeaderMap) -> Response {
    if let Some(t) = cookie(&headers, COOKIE) {
        e.auth.sessions.remove(&t);
    }
    (
        [(header::SET_COOKIE, HeaderValue::from_static("aerodag_session=; Path=/; HttpOnly; Max-Age=0"))],
        Json(json!({ "ok": true })),
    )
        .into_response()
}

async fn me(State(e): State<Arc<Engine>>, headers: HeaderMap) -> Response {
    if !e.auth.enabled {
        return Json(json!({ "email": null, "auth": false })).into_response();
    }
    match e.auth.session_email(&headers) {
        Some(email) => Json(json!({ "email": email, "auth": true })).into_response(),
        None => (StatusCode::UNAUTHORIZED, Json(json!({ "error": "not signed in" }))).into_response(),
    }
}

/// Public info for the sign-in page.
async fn auth_config(State(e): State<Arc<Engine>>) -> Json<Value> {
    Json(json!({
        "auth": e.auth.enabled,
        "sso": false,
        "version": VERSION,
        "node": e.cfg.node_name,
        "database": e.store.ping().await,
    }))
}

// ------------------------------------------------------------- static files

macro_rules! asset {
    ($name:literal, $mime:literal) => {
        ($name, $mime, include_str!(concat!("../ui/", $name)))
    };
}

const ASSETS: &[(&str, &str, &str)] = &[
    asset!("index.html", "text/html; charset=utf-8"),
    asset!("app.css", "text/css; charset=utf-8"),
    asset!("app.js", "text/javascript; charset=utf-8"),
    asset!("logo.svg", "image/svg+xml"),
];

macro_rules! font {
    ($name:literal) => {
        ($name, include_bytes!(concat!("../ui/fonts/", $name)).as_slice())
    };
}

const FONTS: &[(&str, &[u8])] = &[
    font!("space-grotesk-latin-400-normal.woff2"),
    font!("space-grotesk-latin-500-normal.woff2"),
    font!("space-grotesk-latin-600-normal.woff2"),
    font!("space-grotesk-latin-700-normal.woff2"),
    font!("jetbrains-mono-latin-400-normal.woff2"),
    font!("jetbrains-mono-latin-500-normal.woff2"),
    font!("jetbrains-mono-latin-600-normal.woff2"),
    font!("OFL-SpaceGrotesk.txt"),
    font!("OFL-JetBrainsMono.txt"),
];

async fn serve_font(axum::extract::Path(file): axum::extract::Path<String>) -> Response {
    match FONTS.iter().find(|(n, _)| *n == file) {
        Some((n, bytes)) => Response::builder()
            .header(header::CONTENT_TYPE, if n.ends_with(".woff2") { "font/woff2" } else { "text/plain; charset=utf-8" })
            .header(header::CACHE_CONTROL, "public, max-age=604800, immutable")
            .body(Body::from(*bytes))
            .unwrap(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn serve_asset(State(e): State<Arc<Engine>>, req: Request) -> Response {
    let path = req.uri().path().trim_start_matches('/');
    let name = if path.is_empty() { "index.html" } else { path };
    let Some((_, mime, embedded)) = ASSETS.iter().find(|(n, _, _)| *n == name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // UI_DIR: serve from disk so the UI can be edited without recompiling.
    let body = match &e.cfg.ui_dir {
        Some(dir) => match tokio::fs::read_to_string(format!("{dir}/{name}")).await {
            Ok(s) => s,
            Err(_) => embedded.to_string(),
        },
        None => embedded.to_string(),
    };
    Response::builder()
        .header(header::CONTENT_TYPE, *mime)
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(body))
        .unwrap()
}

// ----------------------------------------------------------------- overview

#[derive(Deserialize)]
struct OverviewQuery {
    range: Option<String>,
}

#[derive(Serialize)]
struct Check {
    name: &'static str,
    status: &'static str, // ok | warn | fail
    detail: String,
}

fn range_spec(r: &str) -> (&'static str, i64, usize) {
    // (label, bucket seconds, bucket count)
    match r {
        "15m" => ("15m", 30, 30),
        "24h" => ("24h", 3600, 24),
        "7d" => ("7d", 6 * 3600, 28),
        _ => ("1h", 120, 30),
    }
}

async fn overview(State(e): State<Arc<Engine>>, Query(q): Query<OverviewQuery>) -> Result<Json<Value>> {
    let (label, bucket, n) = range_spec(q.range.as_deref().unwrap_or("1h"));
    let now = Utc::now();
    // Align buckets so the last one is the current (partial) interval.
    let end_aligned = DateTime::<Utc>::from_timestamp((now.timestamp() / bucket + 1) * bucket, 0).unwrap();
    let from = end_aligned - chrono::Duration::seconds(bucket * n as i64);
    let span = chrono::Duration::seconds(bucket * n as i64);
    let window_from = now - span;

    let (counters, cur, prev, buckets) = tokio::try_join!(
        e.store.counters(),
        e.store.window_stats(window_from, now),
        e.store.window_stats(window_from - span, window_from),
        e.store.completion_buckets(from, bucket as f64, n),
    )?;

    let minutes = span.num_seconds() as f64 / 60.0;
    let secs = span.num_seconds() as f64;

    // ---- health checks
    let (active, known) = e.worker_counts();
    let db_ok = e.store.ping().await;
    let db_p99 = e.db_latency.percentile(0.99);
    let lag_p95 = e.lag.percentile(0.95);
    let max_inflight = e.cfg.max_inflight_tasks as i64;
    let fail_rate = if cur.task_attempts_total > 0 {
        cur.task_attempts_failed as f64 / cur.task_attempts_total as f64
    } else {
        0.0
    };

    let mut checks = vec![
        Check {
            name: "Scheduler",
            status: match lag_p95 {
                Some(l) if l > 5.0 => "fail",
                Some(l) if l > 1.0 => "warn",
                _ => "ok",
            },
            detail: match lag_p95 {
                Some(l) => format!("lag p95 {}", fmt_secs(l)),
                None => "idle".into(),
            },
        },
        Check {
            name: "Task queue",
            status: if counters.queue_due > max_inflight * 4 { "warn" } else { "ok" },
            detail: format!("{} pending", counters.queue_due),
        },
        Check {
            name: "Worker pool",
            status: if active == 0 { "fail" } else if active < known { "warn" } else { "ok" },
            detail: format!("{active} / {known}"),
        },
        Check {
            name: "State store",
            status: if !db_ok { "fail" } else if db_p99.unwrap_or(0.0) > 0.1 { "warn" } else { "ok" },
            detail: if !db_ok {
                "unreachable".into()
            } else {
                format!("p99 {}", db_p99.map(fmt_secs).unwrap_or_else(|| "–".into()))
            },
        },
        Check {
            name: "Task failures",
            status: if fail_rate > 0.25 { "fail" } else if fail_rate > 0.05 { "warn" } else { "ok" },
            detail: format!("{:.1}% of attempts", fail_rate * 100.0),
        },
    ];
    if active == 0 && known == 0 {
        checks[2].detail = "no workers".into();
    }
    let warnings = checks.iter().filter(|c| c.status == "warn").count();
    let failures = checks.iter().filter(|c| c.status == "fail").count();
    let score = 100i64 - 8 * warnings as i64 - 30 * failures as i64;
    let status = if failures > 0 { "degraded" } else { "operational" };

    // ---- resources
    let hist = e.sysmon.history();
    let last = hist.last().cloned().unwrap_or_default();
    let disk_cap = e.cfg.disk_capacity_mbps * 1_000_000.0;
    let net_cap = e.cfg.net_capacity_mbps * 1_000_000.0 / 8.0;
    let pct = |v: f64, cap: f64| if cap > 0.0 { (v / cap * 100.0).min(100.0) } else { 0.0 };
    let mem_pct = if last.mem_total > 0 { last.mem_used as f64 / last.mem_total as f64 * 100.0 } else { 0.0 };

    let rate = |c: i64, per: f64| if per > 0.0 { c as f64 / per } else { 0.0 };

    Ok(Json(json!({
        "node": e.cfg.node_name,
        "version": VERSION,
        "uptime_s": e.started_at.elapsed().as_secs(),
        "updated_at": now,
        "health": {
            "score": score.max(0),
            "status": status,
            "warnings": warnings,
            "failures": failures,
            "checks": checks,
        },
        "workers": { "active": active, "total": known },
        "resources": {
            "cpu": {
                "percent": last.cpu_percent,
                "cores": last.cores,
                "used_cores": last.cpu_percent as f64 / 100.0 * last.cores as f64,
                "history": hist.iter().map(|s| s.cpu_percent as f64).collect::<Vec<_>>(),
            },
            "memory": {
                "percent": mem_pct,
                "used_bytes": last.mem_used,
                "total_bytes": last.mem_total,
                "history": hist.iter().map(|s| if s.mem_total > 0 { s.mem_used as f64 / s.mem_total as f64 * 100.0 } else { 0.0 }).collect::<Vec<_>>(),
            },
            "disk": {
                "percent": pct(last.disk_bytes_per_sec, disk_cap),
                "bytes_per_sec": last.disk_bytes_per_sec,
                "capacity_bytes_per_sec": disk_cap,
                "history": hist.iter().map(|s| pct(s.disk_bytes_per_sec, disk_cap)).collect::<Vec<_>>(),
            },
            "network": {
                "percent": pct(last.net_bytes_per_sec, net_cap),
                "bytes_per_sec": last.net_bytes_per_sec,
                "capacity_bytes_per_sec": net_cap,
                "history": hist.iter().map(|s| pct(s.net_bytes_per_sec, net_cap)).collect::<Vec<_>>(),
            },
        },
        "throughput": {
            "range": label,
            "bucket_seconds": bucket,
            "buckets": buckets.iter().enumerate().map(|(i, (c, f))| json!({
                "start": from + chrono::Duration::seconds(bucket * i as i64),
                "completed": c,
                "failed": f,
            })).collect::<Vec<_>>(),
            "workflows_per_min": rate(cur.wf_completed, minutes),
            "workflows_per_min_prev": rate(prev.wf_completed, minutes),
            "tasks_per_sec": rate(cur.task_attempts_completed, secs),
            "tasks_per_sec_prev": rate(prev.task_attempts_completed, secs),
            "p95_latency_s": cur.p95_latency_s,
            "p95_latency_prev_s": prev.p95_latency_s,
            "queue_depth": counters.queue_due,
            "queue_backoff": counters.queue_backoff,
            "queue_status": if counters.queue_due > max_inflight * 4 { "above normal" } else { "within normal range" },
        },
        "counts": counters,
    })))
}

fn fmt_secs(s: f64) -> String {
    if s < 1.0 {
        format!("{:.0} ms", s * 1000.0)
    } else {
        format!("{s:.1} s")
    }
}

// ------------------------------------------------------------------- router

/// Console routes: UI assets, auth endpoints, overview.
pub fn router() -> Router<Arc<Engine>> {
    Router::new()
        .route("/", get(serve_asset))
        .route("/index.html", get(serve_asset))
        .route("/app.css", get(serve_asset))
        .route("/app.js", get(serve_asset))
        .route("/logo.svg", get(serve_asset))
        .route("/fonts/{file}", get(serve_font))
        .route("/api/auth/config", get(auth_config))
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/me", get(me))
        .route("/api/overview", get(overview))
}
