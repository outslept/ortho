//! Command delivery to an already running Ortho instance.

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
use windows::core::PCWSTR;

use super::{TRAY_CLASS_NAME, WM_APP_TRAY_CMD};

/// Sends a command ID to the already-running `orthowm` background instance via `PostMessageW`.
///
/// Returns `true` if the running tray window was found and the message was posted.
#[must_use]
pub fn send_ipc_command(cmd_id: usize) -> bool {
    // SAFETY: `TRAY_CLASS_NAME` is a valid null-terminated UTF-16 string literal.
    let Ok(hwnd) = (unsafe { FindWindowW(TRAY_CLASS_NAME, PCWSTR::null()) }) else {
        return false;
    };
    if hwnd.is_invalid() {
        return false;
    }
    // SAFETY: `hwnd` is a valid top-level window handle belonging to the running Ortho instance.
    match unsafe { PostMessageW(Some(hwnd), WM_APP_TRAY_CMD, WPARAM(cmd_id), LPARAM(0)) } {
        Ok(()) => true,
        Err(e) => {
            crate::log::line(&format!("send_ipc_command PostMessageW failed: {e}"));
            false
        }
    }
}
