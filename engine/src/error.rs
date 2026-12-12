use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use crate::definition::ValidationError;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    InvalidArgument(String),
    #[error("workflow definition is invalid:\n{}", format_validation(.0))]
    InvalidDefinition(Vec<ValidationError>),
    #[error("{0}")]
    AlreadyExists(String),
    #[error("{0}")]
    FailedPrecondition(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

fn format_validation(errs: &[ValidationError]) -> String {
    errs.iter()
        .map(|e| format!("  - {e}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub type Result<T> = std::result::Result<T, EngineError>;

impl From<EngineError> for tonic::Status {
    fn from(e: EngineError) -> Self {
        let msg = e.to_string();
        match e {
            EngineError::NotFound(_) => tonic::Status::not_found(msg),
            EngineError::InvalidArgument(_) | EngineError::InvalidDefinition(_) => {
                tonic::Status::invalid_argument(msg)
            }
            EngineError::AlreadyExists(_) => tonic::Status::already_exists(msg),
            EngineError::FailedPrecondition(_) => tonic::Status::failed_precondition(msg),
            EngineError::Database(_) | EngineError::Internal(_) => {
                tracing::error!(error = %msg, "internal error");
                tonic::Status::internal(msg)
            }
        }
    }
}

impl IntoResponse for EngineError {
    fn into_response(self) -> Response {
        let (code, details) = match &self {
            EngineError::NotFound(_) => (StatusCode::NOT_FOUND, None),
            EngineError::InvalidArgument(_) => (StatusCode::BAD_REQUEST, None),
            EngineError::InvalidDefinition(errs) => (StatusCode::BAD_REQUEST, Some(json!(errs))),
            EngineError::AlreadyExists(_) => (StatusCode::CONFLICT, None),
            EngineError::FailedPrecondition(_) => (StatusCode::CONFLICT, None),
            EngineError::Database(_) | EngineError::Internal(_) => {
                tracing::error!(error = %self, "internal error");
                (StatusCode::INTERNAL_SERVER_ERROR, None)
            }
        };
        (code, Json(json!({ "error": self.to_string(), "details": details }))).into_response()
    }
}
