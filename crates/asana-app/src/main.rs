//! `asana-rs` desktop entry point.
//!
//! Milestone 1 ships a placeholder binary. Milestone 3 replaces this with the
//! GPUI `AppShell` (see SPEC3 section 5).

fn main() {
    eprintln!(
        "asana-rs {} — UI arrives in Milestone 3 (SPEC3 section 5)",
        env!("CARGO_PKG_VERSION")
    );
}
