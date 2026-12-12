use std::net::SocketAddr;
use std::time::Duration;

use anyhow::Context;

/// Engine configuration, read from environment variables.
#[derive(Debug, Clone)]
pub struct Config {
    /// `DATABASE_URL` (default postgres://workflow:workflow@localhost:5432/workflow)
    pub database_url: String,
    /// `DB_MAX_CONNECTIONS` (default 20)
    pub db_max_connections: u32,
    /// `GRPC_ADDR` (default 0.0.0.0:7233) - SDKs connect here.
    pub grpc_addr: SocketAddr,
    /// `HTTP_ADDR` (default 0.0.0.0:8080) - REST API for the UI, /metrics, /healthz.
    pub http_addr: SocketAddr,
    /// `MAX_INFLIGHT_TASKS` (default 256) - tasks dispatched to workers concurrently.
    pub max_inflight_tasks: usize,
    /// `POLL_INTERVAL_MS` (default 250) - scheduler wakes at least this often.
    pub poll_interval: Duration,
    /// `HEARTBEAT_INTERVAL_SECS` (default 5) - told to workers at registration.
    pub heartbeat_interval: Duration,
    /// `HEARTBEAT_TIMEOUT_SECS` (default 15) - worker becomes UNAVAILABLE after this.
    pub heartbeat_timeout: Duration,
    /// `WORKER_UNAVAILABLE_RETRY_MS` (default 2000) - delay before re-dispatching a task
    /// whose worker could not be reached (does not consume a retry attempt).
    pub worker_unavailable_retry: Duration,
    /// `CONSOLE_AUTH` (default on) - set to `off` to open the console without login.
    pub console_auth: bool,
    /// `CONSOLE_EMAIL` (default admin@aerodag.local) - console login.
    pub console_email: String,
    /// `CONSOLE_PASSWORD` - console password. If unset, a random one is generated and logged at startup.
    pub console_password: Option<String>,
    /// `UI_DIR` - serve the console from this directory instead of the copy built into the binary
    /// (for editing the UI without recompiling).
    pub ui_dir: Option<String>,
    /// `NODE_NAME` (default: hostname) - shown in the console header.
    pub node_name: String,
    /// `DISK_CAPACITY_MBPS` (default 500) - 100% mark of the Disk I/O gauge.
    pub disk_capacity_mbps: f64,
    /// `NET_CAPACITY_MBPS` (default 1000, i.e. 1 Gb/s) - 100% mark of the Network gauge.
    pub net_capacity_mbps: f64,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        Ok(Self {
            database_url: env_or(
                "DATABASE_URL",
                "postgres://workflow:workflow@localhost:5432/workflow",
            ),
            db_max_connections: parse("DB_MAX_CONNECTIONS", 20)?,
            grpc_addr: env_or("GRPC_ADDR", "0.0.0.0:7233")
                .parse()
                .context("GRPC_ADDR")?,
            http_addr: env_or("HTTP_ADDR", "0.0.0.0:8080")
                .parse()
                .context("HTTP_ADDR")?,
            max_inflight_tasks: parse("MAX_INFLIGHT_TASKS", 256)?,
            poll_interval: Duration::from_millis(parse("POLL_INTERVAL_MS", 250)?),
            heartbeat_interval: Duration::from_secs(parse("HEARTBEAT_INTERVAL_SECS", 5)?),
            heartbeat_timeout: Duration::from_secs(parse("HEARTBEAT_TIMEOUT_SECS", 15)?),
            worker_unavailable_retry: Duration::from_millis(parse(
                "WORKER_UNAVAILABLE_RETRY_MS",
                2000,
            )?),
            console_auth: !matches!(
                env_or("CONSOLE_AUTH", "on").to_lowercase().as_str(),
                "off" | "false" | "0" | "no"
            ),
            console_email: env_or("CONSOLE_EMAIL", "admin@aerodag.local"),
            console_password: std::env::var("CONSOLE_PASSWORD").ok().filter(|p| !p.is_empty()),
            ui_dir: std::env::var("UI_DIR").ok().filter(|p| !p.is_empty()),
            node_name: std::env::var("NODE_NAME")
                .ok()
                .or_else(sysinfo::System::host_name)
                .unwrap_or_else(|| "engine".into()),
            disk_capacity_mbps: parse("DISK_CAPACITY_MBPS", 500.0)?,
            net_capacity_mbps: parse("NET_CAPACITY_MBPS", 1000.0)?,
        })
    }
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn parse<T: std::str::FromStr>(key: &str, default: T) -> anyhow::Result<T>
where
    T::Err: std::fmt::Display,
{
    match std::env::var(key) {
        Ok(v) => v
            .parse()
            .map_err(|e| anyhow::anyhow!("invalid {key}='{v}': {e}")),
        Err(_) => Ok(default),
    }
}
