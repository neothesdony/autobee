use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;

use crate::agent::tools::{ToolCtx, ToolError, ToolErrorCode, ToolName, ToolOutput, call};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct WorkerSpec {
    pub name: String,
    pub question: String,
    pub tools: Vec<ToolName>,
    pub budget_tokens: u32,
    pub deadline_ms: u64,
}

#[derive(Debug, Clone, Default)]
pub struct WorkerMemo {
    pub name: String,
    pub findings: String,
    pub numbers: HashMap<String, f64>,
    pub confidence: f64,
    pub missing: bool,
}

impl WorkerMemo {
    pub fn ok(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            confidence: 1.0,
            ..Default::default()
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum WorkerError {
    #[error("worker_cap")]
    WorkerCap,
}

/// Bounded worker pool. `AGENT_WORKERS_MAX` permits.
pub struct WorkerPool {
    semaphore: Arc<Semaphore>,
}

impl WorkerPool {
    pub fn new(max: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(max.max(1))),
        }
    }

    pub fn available(&self) -> usize {
        self.semaphore.available_permits()
    }
}

/// Run one ephemeral worker under the pool and a deadline. A timeout is a
/// missing memo, not an error and not a blocked decision.
pub async fn spawn_worker<F>(
    spec: &WorkerSpec,
    pool: &WorkerPool,
    run: F,
) -> Result<WorkerMemo, WorkerError>
where
    F: Future<Output = WorkerMemo>,
{
    let permit = pool
        .semaphore
        .clone()
        .try_acquire_owned()
        .map_err(|_| WorkerError::WorkerCap)?;

    let deadline = Duration::from_millis(if spec.deadline_ms == 0 {
        20_000
    } else {
        spec.deadline_ms
    });

    let result = tokio::time::timeout(deadline, run).await;
    drop(permit);

    Ok(match result {
        Ok(mut memo) => {
            memo.name.clone_from(&spec.name);
            memo
        }
        Err(_) => WorkerMemo {
            name: spec.name.clone(),
            findings: "deadline".into(),
            numbers: HashMap::new(),
            confidence: 0.0,
            missing: true,
        },
    })
}

/// A worker's only way to touch a tool. Writes are refused and logged.
pub async fn read_only_call(
    name: &str,
    args: Value,
    ctx: &ToolCtx<'_>,
) -> Result<ToolOutput, ToolError> {
    match ToolName::parse(name) {
        Some(tool) if tool.is_write() => {
            let _ = ctx.memory.append_journal(
                "worker_denied",
                None,
                &format!("worker attempted {name}"),
                "",
                None,
            );
            Err(ToolError::new(
                ToolErrorCode::ReadOnly,
                format!("worker may not call {name}"),
            ))
        }
        Some(tool) => call(tool, args, &ctx.as_worker()).await,
        None => Err(ToolError::new(
            ToolErrorCode::UnknownTool,
            format!("unknown tool: {name}"),
        )),
    }
}
