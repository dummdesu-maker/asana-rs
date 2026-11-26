//! Optimistic mutation bookkeeping: per-task ordering, inverse operations,
//! cascade-on-failure and echo suppression (SPEC4 section 4.4).

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};

/// What must be re-applied to the cache when a mutation fails.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InverseOp {
    /// Restore every mutable field of a task row.
    RestoreTask {
        gid: String,
        name: String,
        completed: bool,
        due_on: Option<String>,
        due_at: Option<String>,
        assignee_gid: Option<String>,
        assignee_name: Option<String>,
        notes: Option<String>,
        html_notes: Option<String>,
        notes_md: Option<String>,
        modified_at: Option<String>,
    },
    /// Restore a task's membership in one container.
    RestoreMembership {
        task_gid: String,
        container_gid: String,
        section_gid: Option<String>,
        position: i64,
    },
    /// Delete a row that only existed optimistically.
    RemoveTask { gid: String },
    /// Delete a story that only existed optimistically.
    RemoveStory { gid: String },
    /// Put a task's custom-field list back after a rejected field edit.
    RestoreFields {
        task_gid: String,
        fields: Vec<crate::protocol::FieldValue>,
    },
}

impl InverseOp {
    /// The task this operation belongs to, used for queue keying.
    pub fn task_gid(&self) -> &str {
        match self {
            InverseOp::RestoreTask { gid, .. } => gid,
            InverseOp::RestoreMembership { task_gid, .. } => task_gid,
            InverseOp::RemoveTask { gid } => gid,
            InverseOp::RemoveStory { gid } => gid,
            InverseOp::RestoreFields { task_gid, .. } => task_gid,
        }
    }
}

/// A mutation waiting on the network.
#[derive(Debug, Clone)]
pub struct PendingOp {
    pub id: u64,
    pub task_gid: String,
    pub inverse: InverseOp,
}

/// Per-task FIFO queues, so two mutations never race on the wire.
#[derive(Debug, Default)]
pub struct OptimisticQueue {
    per_task: HashMap<String, VecDeque<PendingOp>>,
    next_id: u64,
}

impl OptimisticQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a mutation, returning its id.
    pub fn enqueue(&mut self, task_gid: &str, inverse: InverseOp) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.per_task
            .entry(task_gid.to_string())
            .or_default()
            .push_back(PendingOp {
                id,
                task_gid: task_gid.to_string(),
                inverse,
            });
        id
    }

    /// Removes a settled mutation.
    pub fn complete(&mut self, id: u64) -> Option<InverseOp> {
        let key = self
            .per_task
            .iter()
            .find(|(_, queue)| queue.iter().any(|op| op.id == id))
            .map(|(key, _)| key.clone())?;
        let queue = self.per_task.get_mut(&key)?;
        let position = queue.iter().position(|op| op.id == id)?;
        let op = queue.remove(position)?;
        if queue.is_empty() {
            self.per_task.remove(&key);
        }
        Some(op.inverse)
    }

    /// Drops every queued mutation for a key (cascade on failure) and returns
    /// the inverse operations in reverse order.
    pub fn drop_queue(&mut self, task_gid: &str) -> Vec<InverseOp> {
        self.per_task
            .remove(task_gid)
            .map(|queue| {
                queue
                    .into_iter()
                    .rev()
                    .map(|op| op.inverse)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    }

    /// Whether a key still has in-flight mutations.
    pub fn is_busy(&self, task_gid: &str) -> bool {
        self.per_task
            .get(task_gid)
            .map(|queue| !queue.is_empty())
            .unwrap_or(false)
    }

    /// Number of registered mutations (diagnostics/tests).
    pub fn len(&self) -> usize {
        self.per_task.values().map(|queue| queue.len()).sum()
    }

    /// Whether the queue is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Evidence that a mutation completed, used to suppress its own echo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationStamp {
    pub server_modified_at: String,
    pub container_gid: String,
}

/// Remembers which tasks we just wrote, so a delta poll can drop the echo.
#[derive(Debug, Default)]
pub struct EchoRegistry {
    stamps: HashMap<String, MutationStamp>,
}

impl EchoRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records that `task_gid` was written, with the server's `modified_at`.
    pub fn record(&mut self, task_gid: &str, server_modified_at: &str, container_gid: &str) {
        self.stamps.insert(
            task_gid.to_string(),
            MutationStamp {
                server_modified_at: server_modified_at.to_string(),
                container_gid: container_gid.to_string(),
            },
        );
    }

    /// Whether an incoming server state is just our own echo.
    ///
    /// ISO-8601 timestamps sort lexicographically, so a server value at or
    /// before the recorded one carries no new information.
    pub fn is_echo(&self, task_gid: &str, server_modified_at: Option<&str>) -> bool {
        let Some(stamp) = self.stamps.get(task_gid) else {
            return false;
        };
        match server_modified_at {
            Some(value) => value <= stamp.server_modified_at.as_str(),
            None => true,
        }
    }

    /// Clears stamps once a poll for their container has completed.
    pub fn clear_container(&mut self, container_gid: &str) {
        self.stamps
            .retain(|_, stamp| stamp.container_gid != container_gid);
    }
}
