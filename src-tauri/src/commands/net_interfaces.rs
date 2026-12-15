use crate::error::{AppError, AppResult, LogErr};
use crate::platform::{self, Capabilities, NetworkInterface};
use log::info;

#[tauri::command(rename_all = "snake_case")]
pub async fn change_interface_state(interface_idx: u32, enable: bool) -> AppResult<()> {
    // Runs on a dedicated blocking thread: on Windows SetupAPI's class installer
    // synchronously tears the adapter down and brings it back up, and on Linux the call
    // may have to wait on the helper — either takes long enough to stall the async
    // runtime if it ran there.
    let result = tauri::async_runtime::spawn_blocking(move || {
        platform::set_interface_enabled(interface_idx, enable)
    })
    .await
    .map_err(|e| AppError::Task(e.to_string()))?
    .log_err("change_interface_state");

    if result.is_ok() {
        info!(
            "{} network interface {}",
            if enable { "Enabled" } else { "Disabled" },
            interface_idx
        );
    }
    result
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_best_interface() -> AppResult<NetworkInterface> {
    let idx = platform::best_interface_index()?;
    platform::list_interfaces()?
        .into_iter()
        .find(|i| i.interface_index == idx)
        .ok_or(AppError::InterfaceNotFound(idx))
        .log_err("get_best_interface")
}

/// Returns an empty list rather than an error when enumeration fails.
///
/// This is polled by the UI every few seconds; surfacing a toast on each transient
/// failure would be worse than showing nothing, so the error is logged and swallowed
/// here deliberately.
#[tauri::command(rename_all = "snake_case")]
pub fn get_interfaces() -> Vec<NetworkInterface> {
    platform::list_interfaces()
        .log_err("get_interfaces")
        .unwrap_or_default()
}

/// What this machine can actually do, so the UI can explain the differences rather than
/// behaving unlike the Windows build with no visible reason.
///
/// The one that matters is `per_interface`: on a Linux system without systemd-resolved
/// or NetworkManager there is a single DNS configuration for the whole machine, and a
/// change made against one interface applies to all of them.
#[tauri::command(rename_all = "snake_case")]
pub fn get_platform_capabilities() -> Capabilities {
    platform::capabilities()
}
