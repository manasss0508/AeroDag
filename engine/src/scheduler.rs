//! The scheduler: claims READY tasks, dispatches them to workers, records
//! results, unlocks dependents, applies retries/timeouts, and finishes workflows.
//!
//! Loop:
//!   1. wait for a wake-up (new workflow, task finished, worker joined) or the poll tick
//!   2. claim due READY tasks (READY -> RUNNING) up to the free in-flight capacity
//!   3. for each: render input, pick a worker for its handler, call ExecuteTask
//!   4. persist the outcome in one transaction (see `on_success` / `on_failure`)

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::{json, Map, Value};
use tokio::sync::Semaphore;
use tonic::Code;

use crate::definition::template::{render, RenderContext};
use crate::definition::{TaskDefinition, WorkflowDefinition};
use crate::engine::Engine;
use crate::proto::ExecuteTaskRequest;
use crate::store::{self, status::*, ClaimedTask};

pub fn spawn(engine: Arc<Engine>) {
    let e = engine.clone();
    tokio::spawn(async move { dispatch_loop(e).await });
    let e = engine.clone();
    tokio::spawn(async move { heartbeat_monitor(e).await });
    let e = engine.clone();
    tokio::spawn(async move { db_latency_sampler(e).await });
}

/// Measures database round-trip time for the console's "State store" health check.
async fn db_latency_sampler(engine: Arc<Engine>) {
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    loop {
        tick.tick().await;
        let t = Instant::now();
        if engine.store.ping().await {
            engine.db_latency.push(t.elapsed().as_secs_f64());
        }
    }
}

/// Engine startup: tasks that were RUNNING when the engine stopped are made READY again.
pub async fn recover(engine: &Engine) -> anyhow::Result<()> {
    let recovered = engine.store.recover_running_tasks().await?;
    if !recovered.is_empty() {
        tracing::warn!(count = recovered.len(), "recovered tasks that were running when the engine stopped");
    }
    Ok(())
}

async fn dispatch_loop(engine: Arc<Engine>) {
    let permits = Arc::new(Semaphore::new(engine.cfg.max_inflight_tasks));
    loop {
        let free = permits.available_permits();
        if free > 0 {
            match engine.store.claim_ready_tasks(free as i64).await {
                Ok(tasks) => {
                    let claimed = tasks.len();
                    for t in tasks {
                        let permit = permits.clone().acquire_owned().await.expect("semaphore closed");
                        let e = engine.clone();
                        let lag = (Utc::now() - t.available_at).num_milliseconds().max(0) as f64 / 1000.0;
                        e.metrics.scheduler_lag.observe(lag);
                        e.lag.push(lag);
                        tokio::spawn(async move {
                            e.metrics.inflight_tasks.inc();
                            if let Err(err) = run_task(&e, &t).await {
                                tracing::error!(workflow_id = %t.workflow_id, task = %t.task_id, error = %err, "task handling failed; will be recovered on restart");
                            }
                            e.metrics.inflight_tasks.dec();
                            drop(permit);
                            e.wake.notify_one();
                        });
                    }
                    // A full batch means more work is probably waiting: loop again immediately.
                    if claimed == free {
                        tokio::task::yield_now().await;
                        continue;
                    }
                }
                Err(e) => {
                    tracing::error!(error = %e, "failed to claim tasks");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
        tokio::select! {
            _ = engine.wake.notified() => {}
            _ = tokio::time::sleep(engine.cfg.poll_interval) => {}
        }
    }
}

async fn heartbeat_monitor(engine: Arc<Engine>) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tick.tick().await;
        for id in engine.registry.expired(engine.cfg.heartbeat_timeout) {
            engine.mark_worker_unavailable(&id, "missed heartbeats").await;
        }
    }
}

enum Outcome {
    Success(Value),
    Failure { error: String, retryable: bool, kind: &'static str },
    /// The worker could not be reached: re-dispatch later without using an attempt.
    WorkerUnavailable(String),
}

async fn run_task(engine: &Engine, t: &ClaimedTask) -> anyhow::Result<()> {
    let def = engine.definition(&t.workflow_name, t.workflow_version as u32).await?;
    let Some(task_def) = def.task(&t.task_id) else {
        anyhow::bail!("task '{}' not in definition", t.task_id);
    };

    let wf = engine
        .store
        .get_workflow(t.workflow_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("workflow vanished"))?;
    if wf.status != WF_RUNNING {
        return Ok(()); // cancelled in between; the task row was cancelled too
    }

    let outputs = engine.store.task_outputs(t.workflow_id).await?;
    let input = resolve_input(task_def, &def, &t.workflow_id.to_string(), &wf.input, &outputs);

    let Some(worker) = engine.registry.pick(&t.handler) else {
        engine.store.set_task_dispatch(t, &input, None).await?;
        let msg = format!("no ACTIVE worker serves handler '{}'", t.handler);
        tracing::debug!(workflow_id = %t.workflow_id, task = %t.task_id, "{msg}");
        return record(engine, t, task_def, &def, None, Outcome::WorkerUnavailable(msg), Instant::now()).await;
    };
    engine.store.set_task_dispatch(t, &input, Some(&worker.id)).await?;

    let timeout = Duration::from_millis(task_def.timeout_ms);
    let req = ExecuteTaskRequest {
        workflow_id: t.workflow_id.to_string(),
        workflow_name: t.workflow_name.clone(),
        workflow_version: t.workflow_version as u32,
        task_id: t.task_id.clone(),
        handler: t.handler.clone(),
        attempt: t.attempt as u32,
        max_attempts: t.max_attempts as u32,
        input_json: serde_json::to_vec(&input)?,
        deadline_unix_ms: Utc::now().timestamp_millis() + timeout.as_millis() as i64,
    };

    tracing::debug!(workflow_id = %t.workflow_id, task = %t.task_id, attempt = t.attempt, worker = %worker.id, "dispatching");
    engine.metrics.tasks_dispatched.inc();
    let started = Instant::now();

    let outcome = match engine.registry.client(&worker.address) {
        Err(e) => Outcome::WorkerUnavailable(format!("bad worker address '{}': {e}", worker.address)),
        Ok(mut client) => {
            let mut request = tonic::Request::new(req);
            request.set_timeout(timeout);
            match tokio::time::timeout(timeout + Duration::from_millis(500), client.execute_task(request)).await {
                Err(_) => Outcome::Failure {
                    error: format!("timed out after {}ms", task_def.timeout_ms),
                    retryable: true,
                    kind: "TIMED_OUT",
                },
                Ok(Ok(resp)) => {
                    let r = resp.into_inner();
                    if r.success {
                        let output = if r.output_json.is_empty() {
                            Value::Null
                        } else {
                            match serde_json::from_slice(&r.output_json) {
                                Ok(v) => v,
                                Err(e) => {
                                    return record(engine, t, task_def, &def, Some(&worker.id), Outcome::Failure {
                                        error: format!("worker returned invalid JSON output: {e}"),
                                        retryable: false,
                                        kind: "FAILED",
                                    }, started).await;
                                }
                            }
                        };
                        Outcome::Success(output)
                    } else {
                        Outcome::Failure {
                            error: if r.error_message.is_empty() { "task failed".into() } else { r.error_message },
                            retryable: r.retryable,
                            kind: "FAILED",
                        }
                    }
                }
                Ok(Err(status)) => match status.code() {
                    Code::DeadlineExceeded => Outcome::Failure {
                        error: format!("timed out after {}ms", task_def.timeout_ms),
                        retryable: true,
                        kind: "TIMED_OUT",
                    },
                    Code::Unavailable => {
                        engine.mark_worker_unavailable(&worker.id, status.message()).await;
                        Outcome::WorkerUnavailable(format!("worker {} unreachable: {}", worker.id, status.message()))
                    }
                    Code::Unimplemented | Code::NotFound => Outcome::Failure {
                        error: format!("worker {} cannot run handler '{}': {}", worker.id, t.handler, status.message()),
                        retryable: true,
                        kind: "FAILED",
                    },
                    _ => Outcome::Failure {
                        error: format!("gRPC error from worker {}: {:?}: {}", worker.id, status.code(), status.message()),
                        retryable: true,
                        kind: "FAILED",
                    },
                },
            }
        }
    };

    engine
        .metrics
        .task_duration
        .with_label_values(&[&t.handler])
        .observe(started.elapsed().as_secs_f64());

    record(engine, t, task_def, &def, Some(&worker.id), outcome, started).await
}

/// Default input when a task has no `input:` template.
fn resolve_input(
    task: &TaskDefinition,
    def: &WorkflowDefinition,
    workflow_id: &str,
    wf_input: &Value,
    outputs: &std::collections::HashMap<String, Value>,
) -> Value {
    match &task.input {
        Some(tpl) => render(
            tpl,
            &RenderContext {
                workflow_id,
                workflow_name: &def.name,
                input: wf_input,
                outputs,
            },
        ),
        None => {
            let deps: Map<String, Value> = task
                .depends_on
                .iter()
                .map(|d| (d.clone(), outputs.get(d).cloned().unwrap_or(Value::Null)))
                .collect();
            json!({ "input": wf_input, "deps": deps })
        }
    }
}

async fn record(
    engine: &Engine,
    t: &ClaimedTask,
    task_def: &TaskDefinition,
    def: &WorkflowDefinition,
    worker_id: Option<&str>,
    outcome: Outcome,
    _started: Instant,
) -> anyhow::Result<()> {
    match outcome {
        Outcome::Success(output) => on_success(engine, t, task_def, def, worker_id, output).await,
        Outcome::Failure { error, retryable, kind } => {
            on_failure(engine, t, task_def, worker_id, &error, retryable, kind).await
        }
        Outcome::WorkerUnavailable(msg) => {
            let mut tx = engine.store.begin().await?;
            let delay = engine.cfg.worker_unavailable_retry.as_millis() as i64;
            let ok = store::finish_running_task(
                &mut tx, t.workflow_id, &t.task_id, t.attempt, T_READY, None, Some(&msg), Some(delay), true,
            )
            .await?;
            if ok && worker_id.is_some() {
                store::insert_attempt(&mut tx, t.workflow_id, &t.task_id, t.attempt, worker_id, "WORKER_UNAVAILABLE", Some(&msg), t.started_at).await?;
            }
            tx.commit().await?;
            engine.metrics.tasks_finished.with_label_values(&["worker_unavailable"]).inc();
            Ok(())
        }
    }
}

async fn on_success(
    engine: &Engine,
    t: &ClaimedTask,
    task_def: &TaskDefinition,
    def: &WorkflowDefinition,
    worker_id: Option<&str>,
    output: Value,
) -> anyhow::Result<()> {
    let mut tx = engine.store.begin().await?;
    let ok = store::finish_running_task(
        &mut tx, t.workflow_id, &t.task_id, t.attempt, T_COMPLETED, Some(&output), None, None, false,
    )
    .await?;
    if !ok {
        tx.rollback().await?;
        tracing::debug!(workflow_id = %t.workflow_id, task = %t.task_id, "stale result ignored");
        return Ok(());
    }
    store::insert_attempt(&mut tx, t.workflow_id, &t.task_id, t.attempt, worker_id, "COMPLETED", None, t.started_at).await?;
    store::release_dependents(&mut tx, t.workflow_id, &task_def.dependents).await?;

    let mut finished = None;
    if store::count_unfinished_tasks(&mut tx, t.workflow_id).await? == 0 {
        let outputs = store::outputs_tx(&mut tx, t.workflow_id).await?;
        let wf_output = workflow_output(def, &t.workflow_id.to_string(), &outputs, &mut tx, t).await?;
        finished = store::finish_workflow(&mut tx, t.workflow_id, WF_COMPLETED, Some(&wf_output), None).await?;
    }
    tx.commit().await?;

    engine.metrics.tasks_finished.with_label_values(&["completed"]).inc();
    tracing::info!(workflow_id = %t.workflow_id, task = %t.task_id, attempt = t.attempt, "task completed");
    if let Some(created) = finished {
        let secs = (Utc::now() - created).num_milliseconds() as f64 / 1000.0;
        engine.metrics.workflows_finished.with_label_values(&[WF_COMPLETED]).inc();
        engine.metrics.workflow_duration.with_label_values(&[WF_COMPLETED]).observe(secs);
        tracing::info!(workflow_id = %t.workflow_id, workflow = %t.workflow_name, duration_s = secs, "workflow COMPLETED");
    }
    Ok(())
}

async fn workflow_output(
    def: &WorkflowDefinition,
    workflow_id: &str,
    outputs: &std::collections::HashMap<String, Value>,
    tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    t: &ClaimedTask,
) -> anyhow::Result<Value> {
    Ok(match &def.output {
        Some(tpl) => {
            let input: Value = sqlx::query_scalar("SELECT input FROM workflow_instances WHERE id = $1")
                .bind(t.workflow_id)
                .fetch_one(&mut **tx)
                .await?;
            render(
                tpl,
                &RenderContext { workflow_id, workflow_name: &def.name, input: &input, outputs },
            )
        }
        None if def.leaves.len() == 1 => outputs.get(&def.leaves[0]).cloned().unwrap_or(Value::Null),
        None => Value::Object(
            def.leaves
                .iter()
                .map(|l| (l.clone(), outputs.get(l).cloned().unwrap_or(Value::Null)))
                .collect(),
        ),
    })
}

async fn on_failure(
    engine: &Engine,
    t: &ClaimedTask,
    task_def: &TaskDefinition,
    worker_id: Option<&str>,
    error: &str,
    retryable: bool,
    kind: &'static str,
) -> anyhow::Result<()> {
    let attempt = t.attempt as u32;
    let can_retry = retryable && attempt < task_def.retry.max_attempts;
    let mut tx = engine.store.begin().await?;

    if can_retry {
        let delay = task_def.retry.delay_after(attempt);
        let ok = store::finish_running_task(
            &mut tx, t.workflow_id, &t.task_id, t.attempt, T_READY, None, Some(error),
            Some(delay.as_millis() as i64), false,
        )
        .await?;
        if !ok {
            tx.rollback().await?;
            return Ok(());
        }
        store::insert_attempt(&mut tx, t.workflow_id, &t.task_id, t.attempt, worker_id, kind, Some(error), t.started_at).await?;
        tx.commit().await?;
        engine.metrics.tasks_finished.with_label_values(&[&kind.to_lowercase()]).inc();
        engine.metrics.task_retries.inc();
        tracing::warn!(workflow_id = %t.workflow_id, task = %t.task_id, attempt, max = task_def.retry.max_attempts,
            retry_in_ms = delay.as_millis() as u64, %error, "task failed, will retry");
        return Ok(());
    }

    let ok = store::finish_running_task(
        &mut tx, t.workflow_id, &t.task_id, t.attempt, T_FAILED, None, Some(error), None, false,
    )
    .await?;
    if !ok {
        tx.rollback().await?;
        return Ok(());
    }
    store::insert_attempt(&mut tx, t.workflow_id, &t.task_id, t.attempt, worker_id, kind, Some(error), t.started_at).await?;
    let reason = if retryable {
        format!("task '{}' failed after {} attempt(s): {error}", t.task_id, attempt)
    } else {
        format!("task '{}' failed (non-retryable): {error}", t.task_id)
    };
    let finished = store::finish_workflow(&mut tx, t.workflow_id, WF_FAILED, None, Some(&reason)).await?;
    store::cancel_open_tasks(&mut tx, t.workflow_id).await?;
    tx.commit().await?;

    engine.metrics.tasks_finished.with_label_values(&[&kind.to_lowercase()]).inc();
    tracing::warn!(workflow_id = %t.workflow_id, task = %t.task_id, attempt, %error, "task FAILED");
    if let Some(created) = finished {
        let secs = (Utc::now() - created).num_milliseconds() as f64 / 1000.0;
        engine.metrics.workflows_finished.with_label_values(&[WF_FAILED]).inc();
        engine.metrics.workflow_duration.with_label_values(&[WF_FAILED]).observe(secs);
        tracing::warn!(workflow_id = %t.workflow_id, workflow = %t.workflow_name, %reason, "workflow FAILED");
    }
    Ok(())
}
