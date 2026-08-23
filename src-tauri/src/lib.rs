pub mod intelligence;
pub mod monitor;
pub mod optimize;
pub mod platform;

use std::sync::Arc;

use tauri::Manager;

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
        .invoke_handler(tauri::generate_handler![greet])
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

            let config = SamplerConfig::default();
            let handle = Sampler::spawn(app.handle().clone(), Arc::clone(&provider), config);

            // Managed state: sampler handle owns the background thread for the
            // app lifetime; provider is also managed for future commands.
            app.manage(provider);
            app.manage(handle);
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
