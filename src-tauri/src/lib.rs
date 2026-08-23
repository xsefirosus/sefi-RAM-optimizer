pub mod clock;
pub mod commands;
pub mod intelligence;
pub mod monitor;
pub mod optimize;
pub mod persistence;
pub mod platform;

use std::sync::Arc;

use tauri::Manager;

use crate::monitor::history::HistoryStore;
use crate::monitor::sampler::{Sampler, SamplerConfig};
use crate::platform::SystemProvider;

// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
#[tauri::command]
fn greet(name: &str) -> String {
    format!("Hello, {}! You've been greeted from Rust!", name)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![greet, commands::history_range])
        .setup(|app| {
            // Single SystemProvider behind the trait seam — real on Windows,
            // mock fallback elsewhere (keeps `cargo test` green off-Windows).
            #[cfg(windows)]
            let provider: Arc<dyn SystemProvider> = Arc::new(platform::WindowsProvider::new());
            #[cfg(not(windows))]
            let provider: Arc<dyn SystemProvider> = {
                let mock = platform::mock::MockProvider::normal()
                    .expect("mock fixture load failed in setup");
                Arc::new(mock)
            };

            // Three-tier history under the OS app-data dir (plan P2-T7).
            // A failure to open is a startup failure on purpose: an
            // unwritable data dir means every persistence feature would be a
            // silent lie.
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            let history = Arc::new(HistoryStore::open(data_dir.join("history.sqlite")).map_err(
                |err| format!("failed to open history database at {:?}: {err}", data_dir),
            )?);
            // Managed as Arc so the sampler thread can hold a clone while the
            // command layer reaches it via State<Arc<HistoryStore>>.
            app.manage(Arc::clone(&history));

            let config = SamplerConfig::default();
            let handle = Sampler::spawn(
                app.handle().clone(),
                Arc::clone(&provider),
                config,
                Some(history),
            );

            // Managed state: sampler handle owns the background thread for the
            // app lifetime; provider is also managed for future commands.
            app.manage(provider);
            app.manage(handle);
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
