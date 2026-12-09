//! Command delivery to an already running Ortho instance, and the UIPI rules that let it in.
use std::ffi::c_void;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, FindWindowW, MSGFLT_ALLOW, PostMessageW,
};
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

/// Lets `hwnd` receive `messages` from processes of a lower integrity level, but only when
/// this process is elevated.
///
/// A non-elevated Ortho runs at the same level as `explorer.exe` and the user's shells, which
/// need no exception; opening the window to lower levels there would only widen who may
/// command it.
pub(super) fn open_to_lower_integrity(hwnd: HWND, messages: &[u32]) {
    for msg in messages_to_allow(is_elevated(), messages) {
        // SAFETY: `hwnd` is a valid window owned by the current process.
        let _ = unsafe { ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, None) };
    }
}

/// The messages to admit from lower integrity levels: all of `messages` when `elevated`,
/// none otherwise. A zero entry (a failed `RegisterWindowMessageW`) is never admitted.
fn messages_to_allow(elevated: bool, messages: &[u32]) -> Vec<u32> {
    if elevated { messages.iter().copied().filter(|&msg| msg != 0).collect() } else { Vec::new() }
}

/// Returns `true` if the current process token is elevated (UAC "run as administrator").
///
/// Any failure counts as "not elevated": the narrower filter is the safe answer.
fn is_elevated() -> bool {
    let mut token = HANDLE::default();
    // SAFETY: `GetCurrentProcess` returns a pseudo handle that is valid for this call and
    // needs no closing; `token` is a writable `HANDLE`.
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) };
    if let Err(e) = opened {
        crate::log::line(&format!("OpenProcessToken failed, assuming not elevated: {e}"));
        return false;
    }

    let mut elevation = TOKEN_ELEVATION::default();
    let size = u32::try_from(size_of::<TOKEN_ELEVATION>()).unwrap_or(u32::MAX);
    let mut returned = 0_u32;
    // SAFETY: `token` is an open token with `TOKEN_QUERY` access; `elevation` is a writable
    // `TOKEN_ELEVATION` of exactly `size` bytes, the structure `TokenElevation` yields.
    let queried = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast::<c_void>()),
            size,
            &raw mut returned,
        )
    };
    // SAFETY: `token` was opened above and is closed exactly once.
    let _ = unsafe { CloseHandle(token) };

    if let Err(e) = queried {
        crate::log::line(&format!("GetTokenInformation failed, assuming not elevated: {e}"));
        return false;
    }
    elevation.TokenIsElevated != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lower_integrity_callers_are_admitted_only_when_elevated() {
        let wanted = [10, 0, 30];
        assert_eq!(messages_to_allow(false, &wanted), Vec::<u32>::new());
        assert_eq!(messages_to_allow(true, &wanted), [10, 30]);
    }
}
