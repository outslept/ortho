//! System tray icon, native Dark Mode popup menu, focus tracking hook, IPC CLI, and startup toggle.
//!
//! Creates a hidden top-level window (required to receive the `"TaskbarCreated"` broadcast
//! if `explorer.exe` restarts), registers a `Shell_NotifyIconW` tray icon, tracks the last
//! focused manageable window via `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)`, and posts
//! selected menu or CLI actions back to the main thread message loop via [`WM_APP_TRAY_CMD`].

mod dark_mode;
mod ipc;
mod menu;
mod startup;

pub use ipc::send_ipc_command;
pub use startup::{is_startup_enabled, toggle_startup};

use std::ffi::{OsStr, c_void};
use std::fmt::Write as _;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow,
    EVENT_SYSTEM_FOREGROUND, GetForegroundWindow, HICON, IDI_APPLICATION, LoadIconW, MSGFLT_ALLOW,
    PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SW_SHOWNORMAL,
    WINDOW_EX_STYLE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_CONTEXTMENU,
    WM_DESTROY, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::{PCWSTR, w};

use crate::hotkey::{Command, HotkeyRegistry};
use crate::tile::Action;
use crate::win;
use menu::Section;

/// Window class name used by the hidden tray window and IPC CLI lookup.
const TRAY_CLASS_NAME: PCWSTR = w!("OrthoTrayWindowClass");

/// Custom window message sent by `Shell_NotifyIconW` on tray icon mouse events.
const WM_TRAY_CALLBACK: u32 = WM_APP + 1;

/// Custom window message posted to the main message loop when a tray or CLI command is triggered.
///
/// It is addressed to the tray window but consumed by the main loop before `DispatchMessageW`,
/// so `tray_wnd_proc` never sees it. Keep that branch ahead of the dispatch call in `main`.
pub const WM_APP_TRAY_CMD: u32 = WM_APP + 2;

/// Custom window message posted by the tray window when the popup menu should open.
///
/// The menu shows the configured shortcuts, which only the main loop knows, so the request
/// travels there. Like [`WM_APP_TRAY_CMD`] it is consumed before `DispatchMessageW`.
pub const WM_APP_TRAY_MENU: u32 = WM_APP + 3;

/// Tray icon identifier.
const TRAY_ICON_ID: u32 = 1;

/// Embedded application icon resource ID (`MAKEINTRESOURCEW(1)`).
/// Must equal the id passed to `set_icon_with_id` in `build.rs`.
const APP_ICON_RESOURCE_ID: usize = 1;

/// Dynamically registered message ID for `"TaskbarCreated"` broadcasts.
/// Accessed only on the main UI thread (`Relaxed` ordering is sufficient).
static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

/// Handle of the most recently focused manageable user window (`HWND` stored as `isize`).
/// Written and read on the main UI thread via `WINEVENT_OUTOFCONTEXT` (`Relaxed` is sufficient).
static LAST_ACTIVE_HWND: AtomicIsize = AtomicIsize::new(0);

/// High-level action selected from the system tray popup menu or IPC CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    /// Execute a window manager command on the active (or last active) window.
    Window(Command),
    /// Open `%APPDATA%\ortho\config.json` in the user's default editor.
    OpenConfig,
    /// Toggle `"Launch at Login"` in `HKCU\...\Run`.
    ToggleStartup,
    /// Exit the application cleanly.
    Quit,
}

/// One row of the command catalog shared by the popup menu, the IPC wire format, and the CLI.
struct Entry {
    /// Identifier carried in `wParam` of [`WM_APP_TRAY_CMD`]; keep stable across versions.
    id: usize,
    event: TrayEvent,
    /// Lowercase CLI spellings accepted by [`parse_cli_arg`].
    aliases: &'static [&'static str],
    section: Section,
    /// Popup menu text; the shortcut and other suffixes are added when the menu is built.
    label: &'static str,
}

impl Entry {
    const fn new(
        id: usize,
        event: TrayEvent,
        aliases: &'static [&'static str],
        section: Section,
        label: &'static str,
    ) -> Self {
        Self { id, event, aliases, section, label }
    }
}

const fn tile(action: Action) -> TrayEvent {
    TrayEvent::Window(Command::Tile(action))
}

/// Every command reachable from the tray menu or the CLI, in menu order.
const COMMANDS: &[Entry] = &[
    Entry::new(101, tile(Action::Left), &["left", "l"], Section::Halves, "Left Half"),
    Entry::new(102, tile(Action::Right), &["right", "r"], Section::Halves, "Right Half"),
    Entry::new(103, tile(Action::Top), &["top", "up", "u"], Section::Halves, "Top Half"),
    Entry::new(104, tile(Action::Bottom), &["bottom", "down", "d"], Section::Halves, "Bottom Half"),
    Entry::new(
        105,
        tile(Action::TopLeft),
        &["top-left", "topleft", "tl"],
        Section::Quarters,
        "Top Left",
    ),
    Entry::new(
        106,
        tile(Action::TopRight),
        &["top-right", "topright", "tr"],
        Section::Quarters,
        "Top Right",
    ),
    Entry::new(
        107,
        tile(Action::BottomLeft),
        &["bottom-left", "bottomleft", "bl"],
        Section::Quarters,
        "Bottom Left",
    ),
    Entry::new(
        108,
        tile(Action::BottomRight),
        &["bottom-right", "bottomright", "br"],
        Section::Quarters,
        "Bottom Right",
    ),
    Entry::new(109, tile(Action::Almost), &["almost", "a"], Section::Placement, "Almost Maximize"),
    Entry::new(
        110,
        tile(Action::Maximize),
        &["maximize", "max", "m"],
        Section::Placement,
        "Maximize",
    ),
    Entry::new(111, tile(Action::Center), &["center", "c"], Section::Placement, "Center"),
    Entry::new(
        112,
        TrayEvent::Window(Command::Restore),
        &["restore", "back"],
        Section::Placement,
        "Restore",
    ),
    Entry::new(
        113,
        TrayEvent::Window(Command::NextMonitor),
        &["next-monitor", "next", "nm"],
        Section::Monitors,
        "Next Monitor",
    ),
    Entry::new(
        114,
        TrayEvent::Window(Command::PrevMonitor),
        &["prev-monitor", "prev", "pm"],
        Section::Monitors,
        "Previous Monitor",
    ),
    Entry::new(201, TrayEvent::OpenConfig, &["config", "cfg"], Section::Settings, "Open Config..."),
    Entry::new(
        202,
        TrayEvent::ToggleStartup,
        &["startup", "autostart"],
        Section::Settings,
        "Launch at Login",
    ),
    Entry::new(299, TrayEvent::Quit, &["quit", "exit", "stop", "q"], Section::Quit, "Quit Ortho"),
];

/// RAII guard for the system tray icon, hidden host window, and focus-tracking hook.
pub struct Tray {
    hwnd: HWND,
    hook: HWINEVENTHOOK,
}

impl Tray {
    /// Initializes dark mode menu themes, creates the hidden tray window, registers the
    /// system tray icon, and starts the foreground window focus hook.
    ///
    /// # Errors
    ///
    /// Returns the Win32 error if the module handle or the hidden host window cannot be created.
    pub fn new() -> windows::core::Result<Self> {
        dark_mode::enable();

        // SAFETY: `GetModuleHandleW(None)` retrieves the base address of the current executable.
        let hmodule = unsafe { GetModuleHandleW(None) }?;
        let hinstance = HINSTANCE::from(hmodule);

        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: hinstance,
            lpszClassName: TRAY_CLASS_NAME,
            ..Default::default()
        };
        // SAFETY: `wc` is a valid `WNDCLASSW` referencing static class name and `tray_wnd_proc`.
        let _ = unsafe { RegisterClassW(&raw const wc) };

        // SAFETY: `"TaskbarCreated"` is a valid null-terminated UTF-16 string literal.
        let taskbar_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        TASKBAR_CREATED_MSG.store(taskbar_msg, Ordering::Relaxed);

        // SAFETY: `TRAY_CLASS_NAME` is registered above and `hinstance` is the current module.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                TRAY_CLASS_NAME,
                w!("Ortho"),
                WS_OVERLAPPED,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                0,
                0,
                None,
                None,
                Some(hinstance),
                None,
            )
        }?;

        // Allow medium-integrity processes (`explorer.exe` and non-elevated CLI shells) to post
        // tray callbacks and IPC commands when Ortho itself is running elevated (UIPI).
        for msg in [WM_TRAY_CALLBACK, WM_APP_TRAY_CMD, taskbar_msg] {
            if msg != 0 {
                // SAFETY: `hwnd` is a valid window owned by the current process.
                let _ = unsafe { ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, None) };
            }
        }

        // SAFETY: `GetForegroundWindow` takes no arguments; returns the foreground window handle.
        let initial_fg = unsafe { GetForegroundWindow() };
        if win::is_manageable_hwnd(initial_fg) {
            LAST_ACTIVE_HWND.store(initial_fg.0 as isize, Ordering::Relaxed);
        }

        // SAFETY: `WINEVENT_OUTOFCONTEXT` delivers events on the calling thread's message loop
        // to `win_event_proc` without injecting a DLL into other processes.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        if hook.is_invalid() {
            crate::log::line("SetWinEventHook failed: foreground window tracking unavailable");
        }

        add_tray_icon(hwnd);
        Ok(Self { hwnd, hook })
    }

    /// Returns the most recently focused manageable window captured before the tray was clicked.
    #[must_use]
    pub fn last_active_window() -> Option<HWND> {
        let raw = LAST_ACTIVE_HWND.load(Ordering::Relaxed);
        if raw == 0 { None } else { Some(HWND(raw as *mut c_void)) }
    }

    /// Decodes a [`WM_APP_TRAY_CMD`] `wParam` value into a [`TrayEvent`].
    #[must_use]
    pub fn decode_event(cmd_id: usize) -> Option<TrayEvent> {
        COMMANDS.iter().find(|entry| entry.id == cmd_id).map(|entry| entry.event)
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if !self.hook.is_invalid() {
            // SAFETY: `self.hook` was returned by `SetWinEventHook` on this thread.
            let _ = unsafe { UnhookWinEvent(self.hook) };
        }
        remove_tray_icon(self.hwnd);
        if !self.hwnd.is_invalid() {
            // SAFETY: `self.hwnd` was created by `CreateWindowExW` on this thread.
            let _ = unsafe { DestroyWindow(self.hwnd) };
        }
    }
}

/// Shows the tray popup menu at the cursor, labelled with the shortcuts `hotkeys` holds.
///
/// Called by the main loop in answer to [`WM_APP_TRAY_MENU`]; `hwnd` is the tray window.
pub fn show_menu(hwnd: HWND, hotkeys: &HotkeyRegistry) {
    menu::show(hwnd, hotkeys);
}

/// Brings a command-line argument to its comparable form: no dashes, lowercase.
fn cli_name(arg: &str) -> String {
    arg.trim().trim_start_matches('-').to_ascii_lowercase()
}

/// Parses a CLI subcommand (e.g. `"quit"`, `"config"`, `"left"`, `"top-right"`, `"next"`)
/// into its corresponding [`WM_APP_TRAY_CMD`] identifier.
#[must_use]
pub fn parse_cli_arg(arg: &str) -> Option<usize> {
    let clean = cli_name(arg);
    COMMANDS.iter().find(|entry| entry.aliases.contains(&clean.as_str())).map(|entry| entry.id)
}

/// Returns `true` if `arg` asks for the usage text (`help`, `-h`, `--help`, `?`).
#[must_use]
pub fn is_help_arg(arg: &str) -> bool {
    matches!(cli_name(arg).as_str(), "help" | "h" | "?")
}

/// The usage text of the command line, generated from the command catalog.
#[must_use]
pub fn cli_usage() -> String {
    let mut text = String::from(
        "Usage: orthowm [COMMAND]\n\
         \n\
         Without a command, Ortho starts and keeps running in the background.\n\
         With a command, it is sent to the running instance.\n\
         \n\
         Commands:\n",
    );
    for entry in COMMANDS {
        let names = entry.aliases.join(", ");
        let label = entry.label;
        let _ = writeln!(text, "  {names:<32}{label}");
    }
    let _ = writeln!(text, "  {:<32}Show this text", "help, -h, --help");
    text.push_str("\nExit codes: 0 done, 1 no running instance reached, 2 unknown command\n");
    text
}

/// Opens `config_path` in the user's default associated editor via `ShellExecuteW`.
pub fn open_config_in_editor(config_path: &Path) {
    let wide_path: Vec<u16> =
        OsStr::new(config_path).encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: `wide_path` is a null-terminated UTF-16 string that outlives the
    // `ShellExecuteW` call.
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = res.0 as isize;
    if code <= 32 {
        crate::log::line(&format!("ShellExecuteW failed to open config (code {code})"));
    }
}

/// Callback invoked by Windows whenever the foreground window changes across the desktop.
unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    if id_object == 0 && id_child == 0 && win::is_manageable_hwnd(hwnd) {
        LAST_ACTIVE_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
    }
}

/// Window procedure for the hidden tray host window.
unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_TRAY_CALLBACK {
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let event = (lparam.0 as u32) & 0xFFFF;
        if event == WM_RBUTTONUP || event == WM_LBUTTONUP || event == WM_CONTEXTMENU {
            // SAFETY: `hwnd` is the tray window this procedure belongs to.
            let posted =
                unsafe { PostMessageW(Some(hwnd), WM_APP_TRAY_MENU, WPARAM(0), LPARAM(0)) };
            if let Err(e) = posted {
                crate::log::line(&format!("posting the tray menu request failed: {e}"));
            }
        }
        return LRESULT(0);
    }

    let taskbar_created = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if taskbar_created != 0 && msg == taskbar_created {
        add_tray_icon(hwnd);
        return LRESULT(0);
    }

    if msg == WM_DESTROY {
        // SAFETY: Posts `WM_QUIT` to the current thread's message queue.
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }

    // SAFETY: Forwards unhandled window messages to the default Win32 window procedure.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Registers the tray icon with `Shell_NotifyIconW(NIM_ADD)`.
fn add_tray_icon(hwnd: HWND) {
    let icon = load_app_icon();
    #[expect(clippy::cast_possible_truncation)]
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY_CALLBACK,
        hIcon: icon,
        ..Default::default()
    };
    for (dst, src) in nid.szTip.iter_mut().zip("Ortho Window Manager".encode_utf16()) {
        *dst = src;
    }
    // SAFETY: `nid` is properly sized and initialized with a null-terminated `szTip` buffer.
    if !unsafe { Shell_NotifyIconW(NIM_ADD, &raw const nid) }.as_bool() {
        crate::log::line("Shell_NotifyIconW(NIM_ADD) failed");
    }
}

/// Removes the tray icon with `Shell_NotifyIconW(NIM_DELETE)`.
fn remove_tray_icon(hwnd: HWND) {
    #[expect(clippy::cast_possible_truncation)]
    let nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        ..Default::default()
    };
    // SAFETY: `nid` identifies the registered tray icon via `(hWnd, uID)`.
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &raw const nid) };
}

/// Loads embedded icon resource `#1` (`MAKEINTRESOURCEW(1)`) from the executable,
/// falling back to `IDI_APPLICATION`.
fn load_app_icon() -> HICON {
    // SAFETY: `GetModuleHandleW(None)` retrieves the module handle of the current process.
    if let Ok(hmodule) = unsafe { GetModuleHandleW(None) } {
        let hinstance = HINSTANCE::from(hmodule);
        let resource_id = PCWSTR(APP_ICON_RESOURCE_ID as *const u16);
        // SAFETY: `MAKEINTRESOURCEW(1)` encodes an integer resource ID in the low 16 bits
        // as required by `LoadIconW`.
        if let Ok(icon) = unsafe { LoadIconW(Some(hinstance), resource_id) } {
            return icon;
        }
    }
    // SAFETY: `IDI_APPLICATION` is a standard system-shared icon resource identifier.
    unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_subcommands_map_to_valid_tray_events() {
        let cases = [
            ("left", TrayEvent::Window(Command::Tile(Action::Left))),
            ("--right", TrayEvent::Window(Command::Tile(Action::Right))),
            ("top-left", TrayEvent::Window(Command::Tile(Action::TopLeft))),
            ("br", TrayEvent::Window(Command::Tile(Action::BottomRight))),
            ("almost", TrayEvent::Window(Command::Tile(Action::Almost))),
            ("center", TrayEvent::Window(Command::Tile(Action::Center))),
            ("restore", TrayEvent::Window(Command::Restore)),
            ("next-monitor", TrayEvent::Window(Command::NextMonitor)),
            ("prev", TrayEvent::Window(Command::PrevMonitor)),
            ("config", TrayEvent::OpenConfig),
            ("startup", TrayEvent::ToggleStartup),
            ("quit", TrayEvent::Quit),
            ("--exit", TrayEvent::Quit),
        ];
        for (arg, expected) in cases {
            let id = parse_cli_arg(arg).unwrap_or_default();
            assert_eq!(Tray::decode_event(id), Some(expected));
        }
        assert!(parse_cli_arg("unknown").is_none());
    }

    #[test]
    fn new_returns_a_tray_that_drops_cleanly() {
        let created = Tray::new().map(drop);
        assert!(created.is_ok(), "{created:?}");
    }

    #[test]
    fn help_arguments_are_recognised_and_usage_lists_every_alias() {
        for arg in ["help", "-h", "--help", "H", "?"] {
            assert!(is_help_arg(arg), "{arg}");
        }
        assert!(!is_help_arg("quit"));
        assert!(parse_cli_arg("help").is_none());

        let usage = cli_usage();
        for entry in COMMANDS {
            for alias in entry.aliases {
                assert!(usage.contains(alias), "{alias}");
            }
        }
    }
}
