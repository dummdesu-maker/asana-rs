//! `asana-rs` desktop entry point (SPEC3 section 5.1).

use std::sync::Arc;

use asana_app::AppShell;
use asana_core::{CoreHandle, EngineConfig, KeyringTokenStore};
use gpui_kit::*;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let core = start_core();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| AppShell::new(core, window, cx))
            })
            .expect("Failed to open window");
        });
}

/// Starts the core engine on its own thread and returns a handle to it.
fn start_core() -> CoreHandle {
    let config = EngineConfig::new(asana_core::default_db_path());
    let store = Arc::new(KeyringTokenStore::new());
    asana_core::spawn(config, store).expect("could not start the core engine")
}
