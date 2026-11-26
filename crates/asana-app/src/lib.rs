//! GPUI desktop shell for `asana-rs` (SPEC4 section 5).

#![forbid(unsafe_code)]

mod app;
pub mod search;
pub mod theme;

pub use app::AppShell;
