//! Postgres persistence. Every state transition is written here before the
//! engine acts on it, which is what makes crash recovery possible.

#![allow(clippy::too_many_arguments, clippy::type_complexity)]

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::postgres::{PgPool, PgPoolOptions};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::definition::WorkflowDefinition;

pub mod status {
    pub const WF_RUNNING: &str = "RUNNING";
    pub const WF_COMPLETED: &str = "COMPLETED";
    pub const WF_FAILED: &str = "FAILED";
    pub const WF_CANCELLED: &str = "CANCELLED";

    pub const T_BLOCKED: &str = "BLOCKED";
    pub const T_READY: &str = "READY";
    pub const T_RUNNING: &str = "RUNNING";
    pub const T_COMPLETED: &str = "COMPLETED";
    pub const T_FAILED: &str = "FAILED";
    pub const T_CANCELLED: &str = "CANCELLED";

    pub const W_ACTIVE: &str = "ACTIVE";
    pub const W_UNAVAILABLE: &str = "UNAVAILABLE";
    pub const W_DEREGISTERED: &str = "DEREGISTERED";
}
use status::*;

#[derive(Clone)]
pub struct Store {
    pub pool: PgPool,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct WorkerRow {
    pub id: String,
    pub address: String,
    pub handlers: Vec<String>,
    pub status: String,
    pub last_heartbeat_at: DateTime<Utc>,
    pub registered_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct DefinitionSummary {
    pub name: String,
    pub version: i32,
    pub description: Option<String>,
    pub task_count: i32,
    pub registered_by: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct DefinitionRow {
    pub name: String,
    pub version: i32,
    pub definition: Value,
    pub yaml: String,
    pub content_hash: String,
    pub registered_by: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct WorkflowRow {
    pub id: Uuid,
    pub name: String,
    pub version: i32,
    pub status: String,
    pub input: Value,
    pub output: Option<Value>,
    pub error: Option<String>,
    pub idempotency_key: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct TaskRow {
    pub workflow_id: Uuid,
    pub task_id: String,
    pub handler: String,
    pub status: String,
    pub pending_deps: i32,
    pub attempt: i32,
    pub max_attempts: i32,
    pub input: Option<Value>,
    pub output: Option<Value>,
    pub error: Option<String>,
    pub worker_id: Option<String>,
    pub available_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AttemptRow {
    pub task_id: String,
    pub attempt: i32,
    pub worker_id: Option<String>,
    pub status: String,
    pub error: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    pub duration_ms: i64,
}

/// Row of the console's workflow table.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct WorkflowSummary {
    pub id: Uuid,
    pub name: String,
    pub version: i32,
    pub status: String,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub tasks_total: i32,
    pub tasks_done: i32,
    /// Running task(s), else the next ready one, else the failed one.
    pub current_step: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, sqlx::FromRow)]
pub struct WindowStats {
    pub wf_completed: i64,
    pub wf_failed: i64,
    pub p95_latency_s: Option<f64>,
    pub task_attempts_completed: i64,
    pub task_attempts_failed: i64,
    pub task_attempts_total: i64,
}

#[derive(Debug, Clone, Default, Serialize, sqlx::FromRow)]
pub struct Counters {
    pub running: i64,
    pub completed_24h: i64,
    pub failed_24h: i64,
    pub cancelled_24h: i64,
    pub queue_due: i64,
    pub queue_backoff: i64,
    pub tasks_running: i64,
}

/// A task the scheduler has just moved from READY to RUNNING.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ClaimedTask {
    pub workflow_id: Uuid,
    pub task_id: String,
    pub handler: String,
    pub attempt: i32,
    pub max_attempts: i32,
    pub available_at: DateTime<Utc>,
    pub started_at: DateTime<Utc>,
    pub workflow_name: String,
    pub workflow_version: i32,
}

const TASK_COLS: &str = "workflow_id, task_id, handler, status, pending_deps, attempt, max_attempts, \
     input, output, error, worker_id, available_at, started_at, completed_at";
const WF_COLS: &str = "id, name, version, status, input, output, error, idempotency_key, \
     created_at, updated_at, completed_at";

impl Store {
    pub async fn connect(url: &str, max_connections: u32) -> anyhow::Result<Self> {
        let pool = PgPoolOptions::new()
            .max_connections(max_connections)
            .acquire_timeout(std::time::Duration::from_secs(10))
            .connect(url)
            .await?;
        Ok(Self { pool })
    }

    pub async fn migrate(&self) -> anyhow::Result<()> {
        sqlx::migrate!("./migrations").run(&self.pool).await?;
        Ok(())
    }

    pub async fn ping(&self) -> bool {
        sqlx::query("SELECT 1").execute(&self.pool).await.is_ok()
    }

    // ---------------------------------------------------------------- workers

    pub async fn upsert_worker(&self, id: &str, address: &str, handlers: &[String]) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO workers (id, address, handlers, status, last_heartbeat_at, registered_at, updated_at)
             VALUES ($1, $2, $3, 'ACTIVE', now(), now(), now())
             ON CONFLICT (id) DO UPDATE SET address = EXCLUDED.address, handlers = EXCLUDED.handlers,
                 status = 'ACTIVE', last_heartbeat_at = now(), updated_at = now()",
        )
        .bind(id)
        .bind(address)
        .bind(handlers)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn touch_worker(&self, id: &str) -> sqlx::Result<()> {
        sqlx::query("UPDATE workers SET last_heartbeat_at = now() WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn set_worker_status(&self, id: &str, status: &str) -> sqlx::Result<()> {
        sqlx::query("UPDATE workers SET status = $2, updated_at = now() WHERE id = $1")
            .bind(id)
            .bind(status)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn list_workers(&self) -> sqlx::Result<Vec<WorkerRow>> {
        sqlx::query_as(
            "SELECT id, address, handlers, status, last_heartbeat_at, registered_at
             FROM workers ORDER BY registered_at",
        )
        .fetch_all(&self.pool)
        .await
    }

    // ------------------------------------------------------------ definitions

    pub async fn get_definition(&self, name: &str, version: i32) -> sqlx::Result<Option<DefinitionRow>> {
        sqlx::query_as(
            "SELECT name, version, definition, yaml, content_hash, registered_by, created_at
             FROM workflow_definitions WHERE name = $1 AND version = $2",
        )
        .bind(name)
        .bind(version)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn latest_version(&self, name: &str) -> sqlx::Result<Option<i32>> {
        sqlx::query_scalar("SELECT max(version) FROM workflow_definitions WHERE name = $1")
            .bind(name)
            .fetch_one(&self.pool)
            .await
    }

    /// Returns false if (name, version) already existed.
    pub async fn insert_definition(
        &self,
        def: &WorkflowDefinition,
        yaml: &str,
        hash: &str,
        registered_by: &str,
    ) -> sqlx::Result<bool> {
        let res = sqlx::query(
            "INSERT INTO workflow_definitions (name, version, description, definition, yaml, content_hash, registered_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (name, version) DO NOTHING",
        )
        .bind(&def.name)
        .bind(def.version as i32)
        .bind(&def.description)
        .bind(serde_json::to_value(def).expect("definition serializes"))
        .bind(yaml)
        .bind(hash)
        .bind(registered_by)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    pub async fn list_definitions(&self) -> sqlx::Result<Vec<DefinitionSummary>> {
        sqlx::query_as(
            "SELECT name, version, description,
                    jsonb_array_length(definition->'tasks')::int AS task_count,
                    registered_by, created_at
             FROM workflow_definitions ORDER BY name, version DESC",
        )
        .fetch_all(&self.pool)
        .await
    }

    // -------------------------------------------------------------- workflows

    /// Creates the workflow instance and all of its task rows in one transaction.
    pub async fn create_workflow(
        &self,
        id: Uuid,
        def: &WorkflowDefinition,
        input: &Value,
        idempotency_key: Option<&str>,
    ) -> sqlx::Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO workflow_instances (id, name, version, status, input, idempotency_key)
             VALUES ($1, $2, $3, 'RUNNING', $4, $5)",
        )
        .bind(id)
        .bind(&def.name)
        .bind(def.version as i32)
        .bind(input)
        .bind(idempotency_key)
        .execute(&mut *tx)
        .await?;

        let n = def.tasks.len();
        let mut ids = Vec::with_capacity(n);
        let mut handlers = Vec::with_capacity(n);
        let mut statuses = Vec::with_capacity(n);
        let mut pending = Vec::with_capacity(n);
        let mut max_attempts = Vec::with_capacity(n);
        for t in &def.tasks {
            ids.push(t.id.clone());
            handlers.push(t.handler.clone());
            statuses.push(if t.depends_on.is_empty() { T_READY } else { T_BLOCKED }.to_string());
            pending.push(t.depends_on.len() as i32);
            max_attempts.push(t.retry.max_attempts as i32);
        }
        sqlx::query(
            "INSERT INTO task_instances (workflow_id, task_id, handler, status, pending_deps, max_attempts, position)
             SELECT $1, u.* FROM UNNEST($2::text[], $3::text[], $4::text[], $5::int[], $6::int[]) WITH ORDINALITY AS u",
        )
        .bind(id)
        .bind(&ids)
        .bind(&handlers)
        .bind(&statuses)
        .bind(&pending)
        .bind(&max_attempts)
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    }

    pub async fn workflow_by_idempotency_key(&self, key: &str) -> sqlx::Result<Option<WorkflowRow>> {
        sqlx::query_as(&format!("SELECT {WF_COLS} FROM workflow_instances WHERE idempotency_key = $1"))
            .bind(key)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn get_workflow(&self, id: Uuid) -> sqlx::Result<Option<WorkflowRow>> {
        sqlx::query_as(&format!("SELECT {WF_COLS} FROM workflow_instances WHERE id = $1"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn list_workflows(
        &self,
        name: Option<&str>,
        status: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> sqlx::Result<Vec<WorkflowRow>> {
        sqlx::query_as(&format!(
            "SELECT {WF_COLS} FROM workflow_instances
             WHERE ($1::text IS NULL OR name = $1) AND ($2::text IS NULL OR status = $2)
             ORDER BY created_at DESC LIMIT $3 OFFSET $4"
        ))
        .bind(name)
        .bind(status)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn list_workflow_summaries(
        &self,
        name: Option<&str>,
        status: Option<&str>,
        q: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> sqlx::Result<(Vec<WorkflowSummary>, i64)> {
        const FILTER: &str = "($1::text IS NULL OR w.name = $1)
             AND ($2::text IS NULL OR w.status = $2)
             AND ($3::text IS NULL OR w.name ILIKE '%' || $3 || '%' OR w.id::text LIKE lower($3) || '%')";
        let rows = sqlx::query_as(&format!(
            "SELECT w.id, w.name, w.version, w.status, w.error, w.created_at, w.completed_at,
                    t.tasks_total, t.tasks_done, t.current_step
             FROM workflow_instances w
             CROSS JOIN LATERAL (
                 SELECT count(*)::int AS tasks_total,
                        (count(*) FILTER (WHERE status = 'COMPLETED'))::int AS tasks_done,
                        COALESCE(
                            string_agg(task_id, ', ' ORDER BY position) FILTER (WHERE status = 'RUNNING'),
                            (array_agg(task_id ORDER BY position) FILTER (WHERE status = 'READY'))[1],
                            (array_agg(task_id ORDER BY position) FILTER (WHERE status = 'FAILED'))[1]
                        ) AS current_step
                 FROM task_instances WHERE workflow_id = w.id
             ) t
             WHERE {FILTER}
             ORDER BY w.created_at DESC LIMIT $4 OFFSET $5"
        ))
        .bind(name)
        .bind(status)
        .bind(q)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;
        let total: i64 = sqlx::query_scalar(&format!(
            "SELECT count(*) FROM workflow_instances w WHERE {FILTER}"
        ))
        .bind(name)
        .bind(status)
        .bind(q)
        .fetch_one(&self.pool)
        .await?;
        Ok((rows, total))
    }

    pub async fn counters(&self) -> sqlx::Result<Counters> {
        sqlx::query_as(
            "SELECT
               (SELECT count(*) FROM workflow_instances WHERE status = 'RUNNING') AS running,
               (SELECT count(*) FROM workflow_instances WHERE status = 'COMPLETED' AND completed_at >= now() - interval '24 hours') AS completed_24h,
               (SELECT count(*) FROM workflow_instances WHERE status = 'FAILED' AND completed_at >= now() - interval '24 hours') AS failed_24h,
               (SELECT count(*) FROM workflow_instances WHERE status = 'CANCELLED' AND completed_at >= now() - interval '24 hours') AS cancelled_24h,
               (SELECT count(*) FROM task_instances WHERE status = 'READY' AND available_at <= now()) AS queue_due,
               (SELECT count(*) FROM task_instances WHERE status = 'READY' AND available_at > now()) AS queue_backoff,
               (SELECT count(*) FROM task_instances WHERE status = 'RUNNING') AS tasks_running",
        )
        .fetch_one(&self.pool)
        .await
    }

    pub async fn window_stats(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> sqlx::Result<WindowStats> {
        sqlx::query_as(
            "SELECT w.wf_completed, w.wf_failed, w.p95_latency_s,
                    a.task_attempts_completed, a.task_attempts_failed, a.task_attempts_total
             FROM (
                 SELECT count(*) FILTER (WHERE status = 'COMPLETED') AS wf_completed,
                        count(*) FILTER (WHERE status = 'FAILED') AS wf_failed,
                        percentile_cont(0.95) WITHIN GROUP (ORDER BY extract(epoch FROM completed_at - created_at)::float8)
                            FILTER (WHERE status = 'COMPLETED') AS p95_latency_s
                 FROM workflow_instances WHERE completed_at >= $1 AND completed_at < $2
             ) w, (
                 SELECT count(*) FILTER (WHERE status = 'COMPLETED') AS task_attempts_completed,
                        count(*) FILTER (WHERE status IN ('FAILED', 'TIMED_OUT')) AS task_attempts_failed,
                        count(*) AS task_attempts_total
                 FROM task_attempts WHERE finished_at >= $1 AND finished_at < $2
             ) a",
        )
        .bind(from)
        .bind(to)
        .fetch_one(&self.pool)
        .await
    }

    /// Completed / failed workflows per bucket in [from, from + n*bucket_secs).
    pub async fn completion_buckets(
        &self,
        from: DateTime<Utc>,
        bucket_secs: f64,
        n: usize,
    ) -> sqlx::Result<Vec<(i64, i64)>> {
        let rows: Vec<(i32, i64, i64)> = sqlx::query_as(
            "SELECT floor(extract(epoch FROM completed_at - $1) / $2)::int AS b,
                    count(*) FILTER (WHERE status = 'COMPLETED'),
                    count(*) FILTER (WHERE status = 'FAILED')
             FROM workflow_instances
             WHERE completed_at >= $1 AND completed_at < $1 + ($2 * $3) * interval '1 second'
             GROUP BY b",
        )
        .bind(from)
        .bind(bucket_secs)
        .bind(n as f64)
        .fetch_all(&self.pool)
        .await?;
        let mut out = vec![(0i64, 0i64); n];
        for (b, c, f) in rows {
            if b >= 0 && (b as usize) < n {
                out[b as usize] = (c, f);
            }
        }
        Ok(out)
    }

    pub async fn workflow_counts(&self) -> sqlx::Result<HashMap<String, i64>> {
        let rows: Vec<(String, i64)> =
            sqlx::query_as("SELECT status, count(*) FROM workflow_instances GROUP BY status")
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().collect())
    }

    pub async fn get_tasks(&self, workflow_id: Uuid) -> sqlx::Result<Vec<TaskRow>> {
        sqlx::query_as(&format!(
            "SELECT {TASK_COLS} FROM task_instances WHERE workflow_id = $1 ORDER BY position"
        ))
        .bind(workflow_id)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn get_attempts(&self, workflow_id: Uuid) -> sqlx::Result<Vec<AttemptRow>> {
        sqlx::query_as(
            "SELECT task_id, attempt, worker_id, status, error, started_at, finished_at, duration_ms
             FROM task_attempts WHERE workflow_id = $1 ORDER BY started_at, id",
        )
        .bind(workflow_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Outputs of all completed tasks of a workflow (for templates).
    pub async fn task_outputs(&self, workflow_id: Uuid) -> sqlx::Result<HashMap<String, Value>> {
        let rows: Vec<(String, Option<Value>)> = sqlx::query_as(
            "SELECT task_id, output FROM task_instances WHERE workflow_id = $1 AND status = 'COMPLETED'",
        )
        .bind(workflow_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(k, v)| (k, v.unwrap_or(Value::Null)))
            .collect())
    }

    /// Cancels a running workflow and all its unfinished tasks. Returns false if it was not RUNNING.
    pub async fn cancel_workflow(&self, id: Uuid, reason: &str) -> sqlx::Result<bool> {
        let mut tx = self.pool.begin().await?;
        let res = sqlx::query(
            "UPDATE workflow_instances SET status = 'CANCELLED', error = $2, completed_at = now(), updated_at = now()
             WHERE id = $1 AND status = 'RUNNING'",
        )
        .bind(id)
        .bind(reason)
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() == 0 {
            tx.rollback().await?;
            return Ok(false);
        }
        sqlx::query(
            "UPDATE task_instances SET status = 'CANCELLED', updated_at = now(), completed_at = now()
             WHERE workflow_id = $1 AND status IN ('BLOCKED', 'READY', 'RUNNING')",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    // -------------------------------------------------------------- scheduler

    /// Atomically moves up to `limit` due READY tasks to RUNNING. `FOR UPDATE SKIP LOCKED`
    /// makes this safe even if several engine processes share the database.
    pub async fn claim_ready_tasks(&self, limit: i64) -> sqlx::Result<Vec<ClaimedTask>> {
        sqlx::query_as(
            "WITH due AS (
                 SELECT workflow_id, task_id FROM task_instances
                 WHERE status = 'READY' AND available_at <= now()
                 ORDER BY available_at
                 LIMIT $1
                 FOR UPDATE SKIP LOCKED
             ), claimed AS (
                 UPDATE task_instances t
                 SET status = 'RUNNING', attempt = t.attempt + 1, started_at = now(), updated_at = now(),
                     completed_at = NULL
                 FROM due
                 WHERE t.workflow_id = due.workflow_id AND t.task_id = due.task_id
                 RETURNING t.workflow_id, t.task_id, t.handler, t.attempt, t.max_attempts, t.available_at,
                           t.started_at
             )
             SELECT c.workflow_id, c.task_id, c.handler, c.attempt, c.max_attempts, c.available_at,
                    c.started_at, w.name AS workflow_name, w.version AS workflow_version
             FROM claimed c JOIN workflow_instances w ON w.id = c.workflow_id",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Records the resolved input and the chosen worker of a RUNNING attempt.
    pub async fn set_task_dispatch(
        &self,
        t: &ClaimedTask,
        input: &Value,
        worker_id: Option<&str>,
    ) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE task_instances SET input = $4, worker_id = $5
             WHERE workflow_id = $1 AND task_id = $2 AND attempt = $3 AND status = 'RUNNING'",
        )
        .bind(t.workflow_id)
        .bind(&t.task_id)
        .bind(t.attempt)
        .bind(input)
        .bind(worker_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn begin(&self) -> sqlx::Result<Transaction<'static, Postgres>> {
        self.pool.begin().await
    }

    /// Engine restart: tasks that were RUNNING have unknown outcome; make them READY again.
    /// The interrupted attempt is not counted against max_attempts.
    pub async fn recover_running_tasks(&self) -> sqlx::Result<Vec<(Uuid, String, i32, Option<String>, DateTime<Utc>)>> {
        let mut tx = self.pool.begin().await?;
        let rows: Vec<(Uuid, String, i32, Option<String>, DateTime<Utc>)> = sqlx::query_as(
            "UPDATE task_instances
             SET status = 'READY', attempt = GREATEST(attempt - 1, 0), available_at = now(), updated_at = now(),
                 error = 'interrupted: engine restarted while the task was running'
             WHERE status = 'RUNNING'
             RETURNING workflow_id, task_id, attempt + 1, worker_id, COALESCE(started_at, now())",
        )
        .fetch_all(&mut *tx)
        .await?;
        for (wf, task, attempt, worker, started) in &rows {
            insert_attempt(&mut tx, *wf, task, *attempt, worker.as_deref(), "INTERRUPTED",
                Some("engine restarted while the task was running"), *started).await?;
        }
        tx.commit().await?;
        Ok(rows)
    }
}

// ------------------------------------------------------------------ tx helpers

pub async fn insert_attempt(
    tx: &mut Transaction<'_, Postgres>,
    workflow_id: Uuid,
    task_id: &str,
    attempt: i32,
    worker_id: Option<&str>,
    status: &str,
    error: Option<&str>,
    started_at: DateTime<Utc>,
) -> sqlx::Result<()> {
    let duration_ms = (Utc::now() - started_at).num_milliseconds().max(0);
    sqlx::query(
        "INSERT INTO task_attempts (workflow_id, task_id, attempt, worker_id, status, error, started_at, duration_ms)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(workflow_id)
    .bind(task_id)
    .bind(attempt)
    .bind(worker_id)
    .bind(status)
    .bind(error)
    .bind(started_at)
    .bind(duration_ms)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Guarded transition of the current attempt. Returns false when the attempt is stale
/// (workflow cancelled, task already re-dispatched after recovery, ...).
pub async fn finish_running_task(
    tx: &mut Transaction<'_, Postgres>,
    workflow_id: Uuid,
    task_id: &str,
    attempt: i32,
    new_status: &str,
    output: Option<&Value>,
    error: Option<&str>,
    retry_in_ms: Option<i64>,
    restore_attempt: bool,
) -> sqlx::Result<bool> {
    let res = sqlx::query(
        "UPDATE task_instances SET
             status = $4,
             output = COALESCE($5, output),
             error = $6,
             available_at = CASE WHEN $7::bigint IS NULL THEN available_at
                                 ELSE now() + ($7::bigint * interval '1 millisecond') END,
             attempt = CASE WHEN $8 THEN attempt - 1 ELSE attempt END,
             completed_at = CASE WHEN $4 IN ('COMPLETED', 'FAILED') THEN now() ELSE NULL END,
             updated_at = now()
         WHERE workflow_id = $1 AND task_id = $2 AND attempt = $3 AND status = 'RUNNING'",
    )
    .bind(workflow_id)
    .bind(task_id)
    .bind(attempt)
    .bind(new_status)
    .bind(output)
    .bind(error)
    .bind(retry_in_ms)
    .bind(restore_attempt)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Decrements pending_deps of dependents; those reaching zero become READY.
pub async fn release_dependents(
    tx: &mut Transaction<'_, Postgres>,
    workflow_id: Uuid,
    dependents: &[String],
) -> sqlx::Result<u64> {
    if dependents.is_empty() {
        return Ok(0);
    }
    let res = sqlx::query(
        "UPDATE task_instances SET
             pending_deps = pending_deps - 1,
             status = CASE WHEN pending_deps - 1 <= 0 THEN 'READY' ELSE status END,
             available_at = now(),
             updated_at = now()
         WHERE workflow_id = $1 AND task_id = ANY($2) AND status = 'BLOCKED'",
    )
    .bind(workflow_id)
    .bind(dependents)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

pub async fn count_unfinished_tasks(tx: &mut Transaction<'_, Postgres>, workflow_id: Uuid) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM task_instances WHERE workflow_id = $1 AND status <> 'COMPLETED'")
        .bind(workflow_id)
        .fetch_one(&mut **tx)
        .await
}

pub async fn outputs_tx(tx: &mut Transaction<'_, Postgres>, workflow_id: Uuid) -> sqlx::Result<HashMap<String, Value>> {
    let rows: Vec<(String, Option<Value>)> = sqlx::query_as(
        "SELECT task_id, output FROM task_instances WHERE workflow_id = $1 AND status = 'COMPLETED'",
    )
    .bind(workflow_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.into_iter().map(|(k, v)| (k, v.unwrap_or(Value::Null))).collect())
}

/// Moves a RUNNING workflow to a terminal status. Returns (changed, created_at).
pub async fn finish_workflow(
    tx: &mut Transaction<'_, Postgres>,
    workflow_id: Uuid,
    status: &str,
    output: Option<&Value>,
    error: Option<&str>,
) -> sqlx::Result<Option<DateTime<Utc>>> {
    sqlx::query_scalar(
        "UPDATE workflow_instances SET status = $2, output = $3, error = $4, completed_at = now(), updated_at = now()
         WHERE id = $1 AND status = 'RUNNING' RETURNING created_at",
    )
    .bind(workflow_id)
    .bind(status)
    .bind(output)
    .bind(error)
    .fetch_optional(&mut **tx)
    .await
}

pub async fn cancel_open_tasks(tx: &mut Transaction<'_, Postgres>, workflow_id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE task_instances SET status = 'CANCELLED', updated_at = now(), completed_at = now()
         WHERE workflow_id = $1 AND status IN ('BLOCKED', 'READY')",
    )
    .bind(workflow_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

// Silence "unused" for constants only referenced in SQL strings / other modules.
#[allow(dead_code)]
const _ALL: [&str; 13] = [
    WF_RUNNING, WF_COMPLETED, WF_FAILED, WF_CANCELLED, T_BLOCKED, T_READY, T_RUNNING, T_COMPLETED,
    T_FAILED, T_CANCELLED, W_ACTIVE, W_UNAVAILABLE, W_DEREGISTERED,
];
