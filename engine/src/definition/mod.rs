//! Workflow definitions: YAML format, validation and templates.

pub mod model;
pub mod template;
pub mod validate;

pub use model::{TaskDefinition, WorkflowDefinition};
pub use validate::{parse_and_validate, ValidationError};
