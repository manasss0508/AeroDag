//! gRPC services: RegistrationService (Worker SDK) and ExecutionService (Client SDK).

use std::sync::Arc;

use serde_json::Value;
use tonic::{Request, Response, Status};

use crate::engine::{parse_uuid, Engine};
use crate::proto::{self, execution_service_server::ExecutionService, registration_service_server::RegistrationService};
use crate::store::{TaskRow, WorkflowRow};

pub struct Registration(pub Arc<Engine>);
pub struct Execution(pub Arc<Engine>);

fn track<T>(e: &Engine, method: &str, r: Result<T, Status>) -> Result<T, Status> {
    e.metrics.grpc(method, &r);
    r
}

#[tonic::async_trait]
impl RegistrationService for Registration {
    async fn register_worker(
        &self,
        req: Request<proto::RegisterWorkerRequest>,
    ) -> Result<Response<proto::RegisterWorkerResponse>, Status> {
        let r = req.into_inner();
        let res = async {
            let id = self.0.register_worker(&r.worker_id, &r.address, r.handlers).await?;
            Ok(Response::new(proto::RegisterWorkerResponse {
                worker_id: id,
                heartbeat_interval_seconds: self.0.cfg.heartbeat_interval.as_secs() as u32,
            }))
        }
        .await;
        track(&self.0, "RegisterWorker", res)
    }

    async fn heartbeat(
        &self,
        req: Request<proto::HeartbeatRequest>,
    ) -> Result<Response<proto::HeartbeatResponse>, Status> {
        let r = req.into_inner();
        let res = async {
            let known = self.0.heartbeat(&r.worker_id).await?;
            Ok(Response::new(proto::HeartbeatResponse { known }))
        }
        .await;
        track(&self.0, "Heartbeat", res)
    }

    async fn deregister_worker(
        &self,
        req: Request<proto::DeregisterWorkerRequest>,
    ) -> Result<Response<proto::DeregisterWorkerResponse>, Status> {
        let r = req.into_inner();
        let res = async {
            self.0.deregister_worker(&r.worker_id).await?;
            Ok(Response::new(proto::DeregisterWorkerResponse {}))
        }
        .await;
        track(&self.0, "DeregisterWorker", res)
    }

    async fn register_workflow(
        &self,
        req: Request<proto::RegisterWorkflowRequest>,
    ) -> Result<Response<proto::RegisterWorkflowResponse>, Status> {
        let r = req.into_inner();
        let res = async {
            let out = self.0.register_workflow(&r.worker_id, &r.workflow_yaml).await?;
            Ok(Response::new(proto::RegisterWorkflowResponse {
                workflow_name: out.name,
                version: out.version,
                created: out.created,
                task_count: out.task_count,
            }))
        }
        .await;
        track(&self.0, "RegisterWorkflow", res)
    }
}

#[tonic::async_trait]
impl ExecutionService for Execution {
    async fn execute_workflow(
        &self,
        req: Request<proto::ExecuteWorkflowRequest>,
    ) -> Result<Response<proto::ExecuteWorkflowResponse>, Status> {
        let r = req.into_inner();
        let res = async {
            let input: Value = if r.input_json.is_empty() {
                Value::Object(Default::default())
            } else {
                serde_json::from_slice(&r.input_json)
                    .map_err(|e| Status::invalid_argument(format!("input_json is not valid JSON: {e}")))?
            };
            let key = (!r.idempotency_key.is_empty()).then_some(r.idempotency_key);
            let s = self.0.execute_workflow(&r.workflow_name, r.version, input, key).await?;
            Ok(Response::new(proto::ExecuteWorkflowResponse {
                workflow_id: s.workflow_id.to_string(),
                status: wf_status(&s.status) as i32,
                version: s.version,
                already_existed: s.already_existed,
            }))
        }
        .await;
        track(&self.0, "ExecuteWorkflow", res)
    }

    async fn get_workflow(
        &self,
        req: Request<proto::GetWorkflowRequest>,
    ) -> Result<Response<proto::GetWorkflowResponse>, Status> {
        let r = req.into_inner();
        let res = async {
            let id = parse_uuid(&r.workflow_id)?;
            let d = self.0.get_workflow(id, r.include_tasks).await?;
            Ok(Response::new(proto::GetWorkflowResponse {
                workflow: Some(to_info(&d.workflow, &d.tasks)),
            }))
        }
        .await;
        track(&self.0, "GetWorkflow", res)
    }

    async fn list_workflows(
        &self,
        req: Request<proto::ListWorkflowsRequest>,
    ) -> Result<Response<proto::ListWorkflowsResponse>, Status> {
        let r = req.into_inner();
        let res = async {
            let limit = match r.limit {
                0 => 50,
                n => n.min(500),
            } as i64;
            let name = (!r.workflow_name.is_empty()).then_some(r.workflow_name.as_str());
            let status = match proto::WorkflowStatus::try_from(r.status).unwrap_or_default() {
                proto::WorkflowStatus::Unspecified => None,
                s => Some(wf_status_str(s)),
            };
            let rows = self.0.store.list_workflows(name, status, limit, 0).await.map_err(crate::error::EngineError::from)?;
            Ok(Response::new(proto::ListWorkflowsResponse {
                workflows: rows.iter().map(|w| to_info(w, &[])).collect(),
            }))
        }
        .await;
        track(&self.0, "ListWorkflows", res)
    }

    async fn cancel_workflow(
        &self,
        req: Request<proto::CancelWorkflowRequest>,
    ) -> Result<Response<proto::CancelWorkflowResponse>, Status> {
        let r = req.into_inner();
        let res = async {
            let id = parse_uuid(&r.workflow_id)?;
            let s = self.0.cancel_workflow(id, &r.reason).await?;
            self.0.wake.notify_one();
            Ok(Response::new(proto::CancelWorkflowResponse { status: wf_status(&s) as i32 }))
        }
        .await;
        track(&self.0, "CancelWorkflow", res)
    }
}

fn json_bytes(v: &Option<Value>) -> Vec<u8> {
    v.as_ref().map(|v| serde_json::to_vec(v).unwrap_or_default()).unwrap_or_default()
}

fn to_info(w: &WorkflowRow, tasks: &[TaskRow]) -> proto::WorkflowInfo {
    proto::WorkflowInfo {
        workflow_id: w.id.to_string(),
        workflow_name: w.name.clone(),
        version: w.version as u32,
        status: wf_status(&w.status) as i32,
        input_json: serde_json::to_vec(&w.input).unwrap_or_default(),
        output_json: json_bytes(&w.output),
        error: w.error.clone().unwrap_or_default(),
        created_at_unix_ms: w.created_at.timestamp_millis(),
        completed_at_unix_ms: w.completed_at.map(|t| t.timestamp_millis()).unwrap_or(0),
        tasks: tasks
            .iter()
            .map(|t| proto::TaskInfo {
                task_id: t.task_id.clone(),
                handler: t.handler.clone(),
                status: task_status(&t.status) as i32,
                attempt: t.attempt as u32,
                max_attempts: t.max_attempts as u32,
                input_json: json_bytes(&t.input),
                output_json: json_bytes(&t.output),
                error: t.error.clone().unwrap_or_default(),
                worker_id: t.worker_id.clone().unwrap_or_default(),
                started_at_unix_ms: t.started_at.map(|x| x.timestamp_millis()).unwrap_or(0),
                completed_at_unix_ms: t.completed_at.map(|x| x.timestamp_millis()).unwrap_or(0),
            })
            .collect(),
    }
}

fn wf_status(s: &str) -> proto::WorkflowStatus {
    use proto::WorkflowStatus as W;
    match s {
        "RUNNING" => W::Running,
        "COMPLETED" => W::Completed,
        "FAILED" => W::Failed,
        "CANCELLED" => W::Cancelled,
        _ => W::Unspecified,
    }
}

fn wf_status_str(s: proto::WorkflowStatus) -> &'static str {
    use proto::WorkflowStatus as W;
    match s {
        W::Running => "RUNNING",
        W::Completed => "COMPLETED",
        W::Failed => "FAILED",
        W::Cancelled => "CANCELLED",
        W::Unspecified => "",
    }
}

fn task_status(s: &str) -> proto::TaskStatus {
    use proto::TaskStatus as T;
    match s {
        "BLOCKED" => T::Blocked,
        "READY" => T::Ready,
        "RUNNING" => T::Running,
        "COMPLETED" => T::Completed,
        "FAILED" => T::Failed,
        "CANCELLED" => T::Cancelled,
        _ => T::Unspecified,
    }
}
