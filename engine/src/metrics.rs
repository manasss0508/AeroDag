//! Prometheus metrics (exposed at GET /metrics).

use prometheus::{
    Encoder, Histogram, HistogramOpts, HistogramVec, IntCounter, IntCounterVec, IntGauge, Opts,
    Registry, TextEncoder,
};

pub struct Metrics {
    registry: Registry,
    pub workflows_started: IntCounter,
    pub workflows_finished: IntCounterVec, // status
    pub workflow_duration: HistogramVec,   // status
    pub tasks_dispatched: IntCounter,
    pub tasks_finished: IntCounterVec, // outcome
    pub task_retries: IntCounter,
    pub task_duration: HistogramVec, // handler
    pub scheduler_lag: Histogram,
    pub inflight_tasks: IntGauge,
    pub active_workers: IntGauge,
    pub grpc_requests: IntCounterVec, // method, code
}

const LATENCY_BUCKETS: &[f64] = &[
    0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0,
];

impl Metrics {
    pub fn new() -> Self {
        let registry = Registry::new_custom(Some("workflow".into()), None).unwrap();

        let workflows_started =
            IntCounter::new("workflows_started_total", "Workflow instances started").unwrap();
        let workflows_finished = IntCounterVec::new(
            Opts::new("workflows_finished_total", "Workflow instances finished"),
            &["status"],
        )
        .unwrap();
        let workflow_duration = HistogramVec::new(
            HistogramOpts::new(
                "workflow_duration_seconds",
                "Workflow start to completion latency",
            )
            .buckets(LATENCY_BUCKETS.to_vec()),
            &["status"],
        )
        .unwrap();
        let tasks_dispatched =
            IntCounter::new("tasks_dispatched_total", "Task attempts sent to workers").unwrap();
        let tasks_finished = IntCounterVec::new(
            Opts::new("task_attempts_finished_total", "Task attempts by outcome"),
            &["outcome"],
        )
        .unwrap();
        let task_retries =
            IntCounter::new("task_retries_total", "Task attempts scheduled for retry").unwrap();
        let task_duration = HistogramVec::new(
            HistogramOpts::new("task_duration_seconds", "Task attempt execution latency")
                .buckets(LATENCY_BUCKETS.to_vec()),
            &["handler"],
        )
        .unwrap();
        let scheduler_lag = Histogram::with_opts(
            HistogramOpts::new(
                "scheduler_lag_seconds",
                "Delay between a task becoming due and being dispatched",
            )
            .buckets(LATENCY_BUCKETS.to_vec()),
        )
        .unwrap();
        let inflight_tasks =
            IntGauge::new("inflight_tasks", "Tasks currently executing on workers").unwrap();
        let active_workers = IntGauge::new("active_workers", "Workers in ACTIVE state").unwrap();
        let grpc_requests = IntCounterVec::new(
            Opts::new("grpc_requests_total", "gRPC requests served by the engine"),
            &["method", "code"],
        )
        .unwrap();

        for c in [
            Box::new(workflows_started.clone()) as Box<dyn prometheus::core::Collector>,
            Box::new(workflows_finished.clone()),
            Box::new(workflow_duration.clone()),
            Box::new(tasks_dispatched.clone()),
            Box::new(tasks_finished.clone()),
            Box::new(task_retries.clone()),
            Box::new(task_duration.clone()),
            Box::new(scheduler_lag.clone()),
            Box::new(inflight_tasks.clone()),
            Box::new(active_workers.clone()),
            Box::new(grpc_requests.clone()),
        ] {
            registry.register(c).unwrap();
        }

        Self {
            registry,
            workflows_started,
            workflows_finished,
            workflow_duration,
            tasks_dispatched,
            tasks_finished,
            task_retries,
            task_duration,
            scheduler_lag,
            inflight_tasks,
            active_workers,
            grpc_requests,
        }
    }

    pub fn grpc<T>(&self, method: &str, result: &Result<T, tonic::Status>) {
        let code = match result {
            Ok(_) => "OK".to_string(),
            Err(s) => format!("{:?}", s.code()),
        };
        self.grpc_requests.with_label_values(&[method, &code]).inc();
    }

    pub fn render(&self) -> String {
        let mut buf = Vec::new();
        TextEncoder::new()
            .encode(&self.registry.gather(), &mut buf)
            .unwrap();
        String::from_utf8(buf).unwrap()
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}
