//! In-memory view of registered workers (backed by the `workers` table), used
//! for routing tasks by handler name and holding gRPC client connections.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use tonic::transport::{Channel, Endpoint};

use crate::proto::worker_service_client::WorkerServiceClient;
use crate::store::status::*;

#[derive(Debug, Clone)]
pub struct WorkerEntry {
    pub id: String,
    pub address: String,
    pub handlers: HashSet<String>,
    pub status: &'static str,
    pub last_seen: Instant,
}

#[derive(Default)]
pub struct WorkerRegistry {
    workers: DashMap<String, WorkerEntry>,
    channels: DashMap<String, Channel>,
    rr: AtomicUsize,
}

impl WorkerRegistry {
    pub fn upsert(&self, id: &str, address: &str, handlers: HashSet<String>) {
        if let Some(old) = self.workers.get(id) {
            if old.address != address {
                self.channels.remove(&old.address);
            }
        }
        self.workers.insert(
            id.to_string(),
            WorkerEntry {
                id: id.to_string(),
                address: address.to_string(),
                handlers,
                status: W_ACTIVE,
                last_seen: Instant::now(),
            },
        );
    }

    pub fn get(&self, id: &str) -> Option<WorkerEntry> {
        self.workers.get(id).map(|w| w.clone())
    }

    /// Records a heartbeat. Returns (known, became_active).
    pub fn heartbeat(&self, id: &str) -> (bool, bool) {
        match self.workers.get_mut(id) {
            Some(mut w) => {
                w.last_seen = Instant::now();
                let reactivated = w.status == W_UNAVAILABLE;
                if reactivated {
                    w.status = W_ACTIVE;
                }
                (w.status != W_DEREGISTERED || reactivated, reactivated)
            }
            None => (false, false),
        }
    }

    pub fn set_status(&self, id: &str, status: &'static str) -> bool {
        match self.workers.get_mut(id) {
            Some(mut w) if w.status != status => {
                w.status = status;
                true
            }
            _ => false,
        }
    }

    /// Workers whose heartbeat is older than `timeout` and are still ACTIVE.
    pub fn expired(&self, timeout: Duration) -> Vec<String> {
        self.workers
            .iter()
            .filter(|w| w.status == W_ACTIVE && w.last_seen.elapsed() > timeout)
            .map(|w| w.id.clone())
            .collect()
    }

    pub fn active_count(&self) -> i64 {
        self.workers.iter().filter(|w| w.status == W_ACTIVE).count() as i64
    }

    /// (active, known-and-not-deregistered)
    pub fn counts(&self) -> (i64, i64) {
        let mut active = 0;
        let mut total = 0;
        for w in self.workers.iter() {
            if w.status != W_DEREGISTERED {
                total += 1;
            }
            if w.status == W_ACTIVE {
                active += 1;
            }
        }
        (active, total)
    }

    /// Picks an ACTIVE worker serving `handler` (round-robin).
    pub fn pick(&self, handler: &str) -> Option<WorkerEntry> {
        let mut candidates: Vec<WorkerEntry> = self
            .workers
            .iter()
            .filter(|w| w.status == W_ACTIVE && w.handlers.contains(handler))
            .map(|w| w.clone())
            .collect();
        if candidates.is_empty() {
            return None;
        }
        candidates.sort_by(|a, b| a.id.cmp(&b.id));
        let i = self.rr.fetch_add(1, Ordering::Relaxed) % candidates.len();
        Some(candidates.swap_remove(i))
    }

    /// Lazily-connected, cached gRPC client for a worker address.
    pub fn client(&self, address: &str) -> anyhow::Result<WorkerServiceClient<Channel>> {
        if let Some(ch) = self.channels.get(address) {
            return Ok(WorkerServiceClient::new(ch.clone()));
        }
        let uri = if address.starts_with("http://") || address.starts_with("https://") {
            address.to_string()
        } else {
            format!("http://{address}")
        };
        let channel = Endpoint::from_shared(uri)?
            .connect_timeout(Duration::from_secs(3))
            .tcp_nodelay(true)
            .http2_keep_alive_interval(Duration::from_secs(30))
            .connect_lazy();
        self.channels.insert(address.to_string(), channel.clone());
        Ok(WorkerServiceClient::new(channel))
    }

    pub fn drop_client(&self, address: &str) {
        self.channels.remove(address);
    }
}
