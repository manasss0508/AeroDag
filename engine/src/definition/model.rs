//! Raw YAML shape (what users write) and the validated, native definition the
//! engine runs.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const API_VERSION: &str = "workflow/v1";

// ---------------------------------------------------------------------------
// Raw YAML
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawWorkflow {
    #[serde(rename = "apiVersion", default)]
    pub api_version: Option<String>,
    pub name: String,
    pub version: u32,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub defaults: Option<RawDefaults>,
    pub tasks: Vec<RawTask>,
    #[serde(default)]
    pub output: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawDefaults {
    #[serde(default)]
    pub timeout: Option<String>,
    #[serde(default)]
    pub retry: Option<RawRetry>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawRetry {
    #[serde(default)]
    pub max_attempts: Option<u32>,
    #[serde(default)]
    pub backoff: Option<String>,
    #[serde(default)]
    pub initial_interval: Option<String>,
    #[serde(default)]
    pub max_interval: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawTask {
    pub id: String,
    pub handler: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub input: Option<Value>,
    #[serde(default)]
    pub timeout: Option<String>,
    #[serde(default)]
    pub retry: Option<RawRetry>,
}

// ---------------------------------------------------------------------------
// Validated definition
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowDefinition {
    pub name: String,
    pub version: u32,
    pub description: Option<String>,
    pub tasks: Vec<TaskDefinition>,
    /// Template for the workflow result. `None` = outputs of the leaf tasks.
    pub output: Option<Value>,
    /// Task ids in a valid execution order.
    pub topo_order: Vec<String>,
    /// Tasks with no dependencies (dispatched first).
    pub roots: Vec<String>,
    /// Tasks nothing depends on.
    pub leaves: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskDefinition {
    pub id: String,
    pub handler: String,
    pub depends_on: Vec<String>,
    /// Tasks that depend on this one (reverse edges, precomputed).
    pub dependents: Vec<String>,
    /// Input template. `None` = default input (`{input, deps}`).
    pub input: Option<Value>,
    pub timeout_ms: u64,
    pub retry: RetryPolicy,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Backoff {
    Fixed,
    Exponential,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub backoff: Backoff,
    pub initial_interval_ms: u64,
    pub max_interval_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            backoff: Backoff::Exponential,
            initial_interval_ms: 1_000,
            max_interval_ms: 60_000,
        }
    }
}

impl RetryPolicy {
    /// Delay before the next attempt, given the attempt that just failed (1-based).
    pub fn delay_after(&self, failed_attempt: u32) -> Duration {
        let ms = match self.backoff {
            Backoff::Fixed => self.initial_interval_ms,
            Backoff::Exponential => {
                let exp = failed_attempt.saturating_sub(1).min(20);
                self.initial_interval_ms.saturating_mul(1u64 << exp)
            }
        };
        Duration::from_millis(ms.min(self.max_interval_ms))
    }
}

impl WorkflowDefinition {
    pub fn task(&self, id: &str) -> Option<&TaskDefinition> {
        self.tasks.iter().find(|t| t.id == id)
    }
}
