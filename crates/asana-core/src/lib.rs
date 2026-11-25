//! Local state, authentication and sync for `asana-rs`.
//!
//! Milestone 1 ships the crate skeleton only. Milestone 2 adds the SQLite
//! cache, the single-owner Tokio engine, the `TokenStore` abstraction and the
//! optimistic mutation queue described in SPEC3 section 4.

#![forbid(unsafe_code)]

/// Version of the core crate, re-exported for diagnostics.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
