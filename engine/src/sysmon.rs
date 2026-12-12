//! Host resource sampling (CPU, memory, disk I/O, network) for the console's
//! "Resource usage" panel. Samples every 2s on a dedicated thread and keeps
//! the last 2 minutes as sparkline history.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use sysinfo::{Disks, Networks, System};

const INTERVAL: Duration = Duration::from_secs(2);
const HISTORY: usize = 60;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Sample {
    pub cpu_percent: f32,
    pub cores: usize,
    pub mem_used: u64,
    pub mem_total: u64,
    pub disk_bytes_per_sec: f64,
    pub net_bytes_per_sec: f64,
}

#[derive(Default)]
pub struct Sysmon {
    history: Mutex<VecDeque<Sample>>,
}

impl Sysmon {
    pub fn start() -> Arc<Self> {
        let me = Arc::new(Self::default());
        let m = me.clone();
        std::thread::Builder::new()
            .name("sysmon".into())
            .spawn(move || m.run())
            .expect("spawn sysmon thread");
        me
    }

    fn run(&self) {
        let mut sys = System::new();
        let mut disks = Disks::new_with_refreshed_list();
        let mut nets = Networks::new_with_refreshed_list();
        sys.refresh_cpu_usage();
        let mut last = Instant::now();
        loop {
            std::thread::sleep(INTERVAL);
            let secs = last.elapsed().as_secs_f64().max(0.001);
            last = Instant::now();

            sys.refresh_cpu_usage();
            sys.refresh_memory();
            disks.refresh(true);
            nets.refresh(true);

            // Several mounts can sit on the same device: count each device once.
            let mut seen = std::collections::HashSet::new();
            let disk_bytes: u64 = disks
                .list()
                .iter()
                .filter(|d| seen.insert(d.name().to_os_string()))
                .map(|d| {
                    let u = d.usage();
                    u.read_bytes + u.written_bytes
                })
                .sum();
            let net_bytes: u64 = nets
                .iter()
                .filter(|(name, _)| !name.starts_with("lo"))
                .map(|(_, n)| n.received() + n.transmitted())
                .sum();

            let s = Sample {
                cpu_percent: sys.global_cpu_usage(),
                cores: sys.cpus().len().max(1),
                mem_used: sys.used_memory(),
                mem_total: sys.total_memory(),
                disk_bytes_per_sec: disk_bytes as f64 / secs,
                net_bytes_per_sec: net_bytes as f64 / secs,
            };
            let mut h = self.history.lock().unwrap();
            if h.len() >= HISTORY {
                h.pop_front();
            }
            h.push_back(s);
        }
    }

    pub fn history(&self) -> Vec<Sample> {
        self.history.lock().unwrap().iter().cloned().collect()
    }
}

/// Fixed-size ring of recent measurements, for percentiles shown in the console.
pub struct Ring {
    cap: usize,
    vals: Mutex<VecDeque<f64>>,
}

impl Ring {
    pub fn new(cap: usize) -> Self {
        Self { cap, vals: Mutex::new(VecDeque::with_capacity(cap)) }
    }

    pub fn push(&self, v: f64) {
        let mut q = self.vals.lock().unwrap();
        if q.len() >= self.cap {
            q.pop_front();
        }
        q.push_back(v);
    }

    /// Percentile (0..=1) of recorded values, or None if empty.
    pub fn percentile(&self, p: f64) -> Option<f64> {
        let mut v: Vec<f64> = self.vals.lock().unwrap().iter().copied().collect();
        if v.is_empty() {
            return None;
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let i = ((v.len() - 1) as f64 * p).round() as usize;
        Some(v[i])
    }
}
