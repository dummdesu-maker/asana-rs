//! `asana-rs` desktop entry point (SPEC4 section 5.1).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use asana_app::AppShell;
use asana_core::{CoreHandle, EngineConfig, KeyringTokenStore, MemoryTokenStore, TokenStore};
use gpui_kit::*;

fn main() {
    let mut bench_startup = false;
    let mut print_db_path = false;
    let mut db_path: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--bench-startup" => bench_startup = true,
            "--print-db-path" => print_db_path = true,
            "--db-path" => db_path = args.next().map(PathBuf::from),
            other => eprintln!("ignoring unknown argument: {other}"),
        }
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    tracing::info!(fast = gpui_kit::GPUI_FAST, "renderer selected");
    let started = Instant::now();
    let db_path = db_path.unwrap_or_else(asana_core::default_db_path);
    if print_db_path {
        println!("{}", db_path.display());
        return;
    }
    let core = start_core(db_path);
    // The shell gets a channel-only handle; this one owns the thread so the
    // checkpoint in SPEC4 section 5.1 can be awaited after the window closes.
    let shell_core = core.detach();

    gpui_kit::application()
        // AllAssets carries the full Lucide catalog; `Assets` only has the
        // default component subset, so most icons would 404 at runtime.
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            asana_app::theme::apply(cx);
            let window_options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(
                    None,
                    Size {
                        width: px(1280.),
                        height: px(800.),
                    },
                    cx,
                )),
                window_min_size: Some(Size {
                    width: px(900.),
                    height: px(600.),
                }),
                titlebar: Some(TitlebarOptions {
                    title: Some("Asana".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(window_options, cx, |window, cx| {
                cx.new(|cx| {
                    let mut shell = AppShell::new(shell_core, window, cx);
                    shell.set_bench_start(bench_startup.then_some(started));
                    shell
                })
            })
            .expect("Failed to open window");
        });

    // The window loop is over: let the core checkpoint and exit.
    core.join();
}

/// Starts the core engine on its own thread and returns a handle to it.
///
/// In debug builds `ASANA_PAT` short-circuits the OS keychain, which keeps
/// local testing from touching the Credential Manager. Release builds only
/// ever read the keychain.
fn start_core(db_path: PathBuf) -> CoreHandle {
    let config = EngineConfig::new(db_path);
    let store: Arc<dyn TokenStore> = match debug_pat() {
        Some(pat) => Arc::new(MemoryTokenStore::with_pat(pat)),
        None => Arc::new(KeyringTokenStore::new()),
    };
    asana_core::spawn(config, store).expect("could not start the core engine")
}

#[cfg(debug_assertions)]
fn debug_pat() -> Option<String> {
    std::env::var("ASANA_PAT")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[cfg(not(debug_assertions))]
fn debug_pat() -> Option<String> {
    None
}
