//! Local state, authentication and sync for `asana-rs`.
//!
//! This crate owns everything that is not UI: the SQLite cache, the PAT store,
//! the command/event seam, the optimistic mutation queue and the delta-sync
//! watcher described in SPEC3 section 4.
//!
//! Threading contract: the whole module is meant to run on one Tokio runtime
//! owned by a dedicated OS thread. `rusqlite::Connection` is `!Sync`, so the
//! GPUI thread must only ever see [`protocol::CoreEvent`] values.

#![forbid(unsafe_code)]

pub mod auth;
pub mod db;
pub mod engine;
pub mod markdown;
pub mod optimistic;
pub mod protocol;
pub mod sync;
pub mod timeutil;

pub use auth::{AuthError, KeyringTokenStore, MemoryTokenStore, SecretString, TokenStore};
pub use db::{Db, DbError};
pub use engine::{Container, CoreError, CoreHandle, Engine, EngineConfig, spawn};
pub use optimistic::{EchoRegistry, InverseOp, OptimisticQueue};
pub use protocol::{
    CoreCommand, CoreEvent, DueUpdate, ProjectRef, ProjectSummary, SearchTaskEntry, SectionSummary,
    StoryItem, TaskDetail, TaskListItem, ToastLevel, UserSummary, ViewId, ViewMode,
    WorkspaceSummary,
};
pub use sync::{DeltaEvents, classify, needs_full_refresh, token_is_stale};

/// Default location of the cache database.
///
/// Prefers the OS app-data directory, but falls back to local app data, the
/// temp directory and finally the working directory, so a restricted
/// environment (or a read-only profile) cannot leave the app without a cache.
pub fn default_db_path() -> std::path::PathBuf {
    for candidate in cache_candidates() {
        if candidate.parent().is_some_and(|parent| {
            parent.as_os_str().is_empty() || std::fs::create_dir_all(parent).is_ok()
        }) {
            return candidate;
        }
    }
    std::env::current_dir()
        .unwrap_or_default()
        .join("asana_cache.db")
}

fn cache_candidates() -> Vec<std::path::PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dirs) = directories::ProjectDirs::from("dev", "asana-rs", "asana-rs") {
        candidates.push(dirs.data_dir().join("asana_cache.db"));
        candidates.push(dirs.cache_dir().join("asana_cache.db"));
    }
    candidates.push(std::env::temp_dir().join("asana-rs").join("asana_cache.db"));
    candidates.push(std::path::PathBuf::from("asana_cache.db"));
    candidates
}

/// Version of the core crate, exported for diagnostics.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
