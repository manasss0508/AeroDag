//! Engine core: the operations exposed through gRPC and HTTP.

use std::collections::HashSet;
use std::sync::Arc;

use dashmap::DashMap;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use uuid::Uuid;

use crate::config::Config;
use crate::definition::{parse_and_validate, WorkflowDefinition};
use crate::error::{EngineError, Result};
use crate::metrics::Metrics;
use crate::registry::WorkerRegistry;
use crate::store::{status::*, AttemptRow, Store, TaskRow, WorkflowRow};

pub struct Engine {
    pub cfg: Config,
    pub store: Store,
    pub registry: WorkerRegistry,
    pub metrics: Metrics,
    /// Wakes the scheduler when new work may be ready.
    pub wake: Notify,
    definitions: DashMap<(String, u32), Arc<WorkflowDefinition>>,
    pub started_at: std::time::Instant,
    pub sysmon: Arc<crate::sysmon::Sysmon>,
    /// Recent scheduler lag samples (seconds).
    pub lag: crate::sysmon::Ring,
    /// Recent database round-trip samples (seconds).
    pub db_latency: crate::sysmon::Ring,
    pub auth: crate::console::Auth,
}

#[derive(Debug, Serialize)]
pub struct StartedWorkflow {
    pub workflow_id: Uuid,
    pub status: String,
    pub version: u32,
    pub already_existed: bool,
}

#[derive(Debug, Serialize)]
pub struct WorkflowDetails {
    #[serde(flatten)]
    pub workflow: WorkflowRow,
    pub tasks: Vec<TaskRow>,
    pub attempts: Vec<AttemptRow>,
}

#[derive(Debug, Serialize)]
pub struct RegisteredWorkflow {
    pub name: String,
    pub version: u32,
    pub created: bool,
    pub task_count: u32,
}

impl Engine {
    pub fn new(cfg: Config, store: Store) -> Arc<Self> {
        let auth = crate::console::Auth::from_config(&cfg);
        Arc::new(Self {
            auth,
            cfg,
            store,
            registry: WorkerRegistry::default(),
            metrics: Metrics::new(),
            wake: Notify::new(),
            definitions: DashMap::new(),
            started_at: std::time::Instant::now(),
            sysmon: crate::sysmon::Sysmon::start(),
            lag: crate::sysmon::Ring::new(2000),
            db_latency: crate::sysmon::Ring::new(150),
        })
    }

    /// Loads persisted workers. Previously ACTIVE workers get a fresh grace period
    /// to heartbeat again before they are marked UNAVAILABLE.
    pub async fn load_workers(&self) -> anyhow::Result<()> {
        for w in self.store.list_workers().await? {
            if w.status == W_ACTIVE {
                self.registry
                    .upsert(&w.id, &w.address, w.handlers.into_iter().collect());
            }
        }
        self.metrics.active_workers.set(self.registry.active_count());
        Ok(())
    }

    // ------------------------------------------------------------- workers

    pub async fn register_worker(&self, id: &str, address: &str, handlers: Vec<String>) -> Result<String> {
        let id = if id.trim().is_empty() {
            format!("worker-{}", Uuid::new_v4().simple())
        } else {
            id.trim().to_string()
        };
        if address.trim().is_empty() {
            return Err(EngineError::InvalidArgument("address is required (host:port the engine can reach)".into()));
        }
        if handlers.is_empty() {
            return Err(EngineError::InvalidArgument("a worker must register at least one handler".into()));
        }
        let mut uniq: Vec<String> = handlers.into_iter().collect::<HashSet<_>>().into_iter().collect();
        uniq.sort();
        self.store.upsert_worker(&id, address, &uniq).await?;
        self.registry.upsert(&id, address, uniq.iter().cloned().collect());
        self.metrics.active_workers.set(self.registry.active_count());
        tracing::info!(worker_id = %id, %address, handlers = ?uniq, "worker registered");
        self.wake.notify_one();
        Ok(id)
    }

    pub async fn heartbeat(&self, id: &str) -> Result<bool> {
        let (known, reactivated) = self.registry.heartbeat(id);
        if !known {
            return Ok(false);
        }
        self.store.touch_worker(id).await?;
        if reactivated {
            self.store.set_worker_status(id, W_ACTIVE).await?;
            self.metrics.active_workers.set(self.registry.active_count());
            tracing::info!(worker_id = %id, "worker is ACTIVE again");
            self.wake.notify_one();
        }
        Ok(true)
    }

    pub async fn deregister_worker(&self, id: &str) -> Result<()> {
        if let Some(w) = self.registry.get(id) {
            self.registry.set_status(id, W_DEREGISTERED);
            self.registry.drop_client(&w.address);
        }
        self.store.set_worker_status(id, W_DEREGISTERED).await?;
        self.metrics.active_workers.set(self.registry.active_count());
        tracing::info!(worker_id = %id, "worker deregistered");
        Ok(())
    }

    pub fn worker_counts(&self) -> (i64, i64) {
        self.registry.counts()
    }

    pub async fn mark_worker_unavailable(&self, id: &str, reason: &str) {
        if self.registry.set_status(id, W_UNAVAILABLE) {
            if let Some(w) = self.registry.get(id) {
                self.registry.drop_client(&w.address);
            }
            if let Err(e) = self.store.set_worker_status(id, W_UNAVAILABLE).await {
                tracing::warn!(error = %e, "failed to persist worker status");
            }
            self.metrics.active_workers.set(self.registry.active_count());
            tracing::warn!(worker_id = %id, %reason, "worker marked UNAVAILABLE");
        }
    }

    // ---------------------------------------------------------- definitions

    pub async fn register_workflow(&self, worker_id: &str, yaml: &str) -> Result<RegisteredWorkflow> {
        let worker = self.registry.get(worker_id).ok_or_else(|| {
            EngineError::FailedPrecondition(format!(
                "worker '{worker_id}' is not registered; call RegisterWorker first"
            ))
        })?;
        let def = parse_and_validate(yaml, Some(&worker.handlers)).map_err(EngineError::InvalidDefinition)?;

        let canonical = serde_json::to_vec(&def).map_err(anyhow::Error::from)?;
        let hash = hex(&Sha256::digest(&canonical));

        let created = self.store.insert_definition(&def, yaml, &hash, worker_id).await?;
        if !created {
            let existing = self
                .store
                .get_definition(&def.name, def.version as i32)
                .await?
                .ok_or_else(|| anyhow::anyhow!("definition vanished"))?;
            if existing.content_hash != hash {
                return Err(EngineError::AlreadyExists(format!(
                    "workflow '{}' version {} is already registered with different content; definitions are immutable, bump `version`",
                    def.name, def.version
                )));
            }
        }
        tracing::info!(workflow = %def.name, version = def.version, created, tasks = def.tasks.len(), worker_id, "workflow registered");
        let out = RegisteredWorkflow {
            name: def.name.clone(),
            version: def.version,
            created,
            task_count: def.tasks.len() as u32,
        };
        self.definitions.insert((def.name.clone(), def.version), Arc::new(def));
        Ok(out)
    }

    pub async fn definition(&self, name: &str, version: u32) -> Result<Arc<WorkflowDefinition>> {
        if let Some(d) = self.definitions.get(&(name.to_string(), version)) {
            return Ok(d.clone());
        }
        let row = self
            .store
            .get_definition(name, version as i32)
            .await?
            .ok_or_else(|| EngineError::NotFound(format!("workflow '{name}' version {version} is not registered")))?;
        let def: WorkflowDefinition = serde_json::from_value(row.definition).map_err(anyhow::Error::from)?;
        let def = Arc::new(def);
        self.definitions.insert((name.to_string(), version), def.clone());
        Ok(def)
    }

    // ------------------------------------------------------------ workflows

    pub async fn execute_workflow(
        &self,
        name: &str,
        version: u32,
        input: Value,
        idempotency_key: Option<String>,
    ) -> Result<StartedWorkflow> {
        if name.is_empty() {
            return Err(EngineError::InvalidArgument("workflow_name is required".into()));
        }
        let key = idempotency_key.filter(|k| !k.is_empty());
        if let Some(k) = &key {
            if let Some(existing) = self.store.workflow_by_idempotency_key(k).await? {
                return Ok(StartedWorkflow {
                    workflow_id: existing.id,
                    status: existing.status,
                    version: existing.version as u32,
                    already_existed: true,
                });
            }
        }
        let version = if version == 0 {
            self.store
                .latest_version(name)
                .await?
                .ok_or_else(|| EngineError::NotFound(format!("workflow '{name}' is not registered")))?
                as u32
        } else {
            version
        };
        let def = self.definition(name, version).await?;
        let id = Uuid::new_v4();
        match self.store.create_workflow(id, &def, &input, key.as_deref()).await {
            Ok(()) => {}
            // Concurrent request with the same idempotency key won the race.
            Err(sqlx::Error::Database(db)) if db.is_unique_violation() && key.is_some() => {
                let existing = self
                    .store
                    .workflow_by_idempotency_key(key.as_deref().unwrap())
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("idempotent workflow vanished"))?;
                return Ok(StartedWorkflow {
                    workflow_id: existing.id,
                    status: existing.status,
                    version: existing.version as u32,
                    already_existed: true,
                });
            }
            Err(e) => return Err(e.into()),
        }
        self.metrics.workflows_started.inc();
        tracing::info!(workflow_id = %id, workflow = name, version, "workflow started");
        self.wake.notify_one();
        Ok(StartedWorkflow {
            workflow_id: id,
            status: WF_RUNNING.into(),
            version,
            already_existed: false,
        })
    }

    pub async fn get_workflow(&self, id: Uuid, include_tasks: bool) -> Result<WorkflowDetails> {
        let workflow = self
            .store
            .get_workflow(id)
            .await?
            .ok_or_else(|| EngineError::NotFound(format!("workflow {id} not found")))?;
        let (tasks, attempts) = if include_tasks {
            (self.store.get_tasks(id).await?, self.store.get_attempts(id).await?)
        } else {
            (vec![], vec![])
        };
        Ok(WorkflowDetails { workflow, tasks, attempts })
    }

    pub async fn cancel_workflow(&self, id: Uuid, reason: &str) -> Result<String> {
        let reason = if reason.is_empty() { "cancelled by user" } else { reason };
        if self.store.cancel_workflow(id, reason).await? {
            self.metrics.workflows_finished.with_label_values(&[WF_CANCELLED]).inc();
            tracing::info!(workflow_id = %id, %reason, "workflow cancelled");
            return Ok(WF_CANCELLED.into());
        }
        let wf = self
            .store
            .get_workflow(id)
            .await?
            .ok_or_else(|| EngineError::NotFound(format!("workflow {id} not found")))?;
        Err(EngineError::FailedPrecondition(format!(
            "workflow {id} is already {}",
            wf.status
        )))
    }
}

pub fn parse_uuid(s: &str) -> Result<Uuid> {
    Uuid::parse_str(s).map_err(|_| EngineError::InvalidArgument(format!("'{s}' is not a valid workflow id")))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
