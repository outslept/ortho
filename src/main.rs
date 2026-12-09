//! Ortho (`orthowm`) binary entrypoint: CLI IPC client, single-instance guard
//! and the Win32 message loop.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub mod commands;
pub mod config;
pub mod hotkey;
pub mod log;
pub mod tile;
pub mod tray;
pub mod win;

use std::any::Any;
use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::Write;
use std::process::ExitCode;

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, PostQuitMessage, TranslateMessage, WM_HOTKEY,
};
use windows::core::{HSTRING, h};

use crate::commands::{Command, TrayEvent};
use crate::config::ConfigManager;
use crate::hotkey::HotkeyRegistry;
use crate::tray::{Tray, WM_APP_TRAY_CMD, WM_APP_TRAY_MENU};
use crate::win::RestoreHistory;

/// Guard that holds the single-instance OS mutex for the lifetime of the process.
struct SingleInstance(HANDLE);

impl Drop for SingleInstance {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is a valid mutex handle created by `CreateMutexW`.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// Outcome of trying to become the one running instance.
enum Startup {
    /// This process owns the mutex and must run the window manager.
    Primary(SingleInstance),
    /// Another instance in this session already holds the mutex.
    AlreadyRunning,
}

/// Creates or opens the session-local mutex `name` and reports who owns it.
///
/// A creation failure is an error, distinct from [`Startup::AlreadyRunning`], so the caller can
/// tell "someone else is running" apart from "the guard itself is broken".
fn acquire_named(name: &HSTRING) -> windows::core::Result<Startup> {
    // SAFETY: Creates or opens a session-local named Win32 mutex with default security
    // attributes; `name` is a valid NUL-terminated wide string for the whole call.
    let handle = unsafe { CreateMutexW(None, false, name) }?;
    // SAFETY: `GetLastError` reads the calling thread's last-error code set by `CreateMutexW`.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        // SAFETY: `handle` is valid and must be closed before exiting the duplicate instance.
        let _ = unsafe { CloseHandle(handle) };
        return Ok(Startup::AlreadyRunning);
    }
    Ok(Startup::Primary(SingleInstance(handle)))
}

/// Acquires the session-local mutex so launching `orthowm` twice exits cleanly
/// instead of competing for global hotkeys.
fn acquire_single_instance() -> windows::core::Result<Startup> {
    acquire_named(h!("Local\\OrthoWindowManagerMutex"))
}

/// Routes panics into the log file and then runs the previously installed hook.
///
/// A release build has no console, so without this a panic ends the process silently.
fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info.location().map(|l| (l.file(), l.line()));
        let message = panic_message(info.payload());
        log::line(&format_panic(message, location));
        default_hook(info);
    }));
}

/// Extracts the text of a panic payload; only `&str` and `String` payloads carry one.
fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("non-string payload")
}

/// Formats one log line for a panic at `location` (`file`, `line`).
fn format_panic(message: &str, location: Option<(&str, u32)>) -> String {
    match location {
        Some((file, line)) => format!("panic at {file}:{line}: {message}"),
        None => format!("panic at <unknown location>: {message}"),
    }
}

/// Maps the first command-line argument to a tray command identifier.
///
/// An argument that is not valid Unicode cannot name a command.
fn cli_command(arg: &OsStr) -> Option<usize> {
    arg.to_str().and_then(tray::parse_cli_arg)
}

/// What the first command-line argument asks for.
enum CliRequest {
    /// Print the usage text.
    Help,
    /// Deliver the command with this identifier to the running instance.
    Send(usize),
    /// The argument names nothing.
    Unknown,
}

fn cli_request(arg: &OsStr) -> CliRequest {
    if let Some(cmd_id) = cli_command(arg) {
        return CliRequest::Send(cmd_id);
    }
    if arg.to_str().is_some_and(tray::is_help_arg) { CliRequest::Help } else { CliRequest::Unknown }
}

/// Writes `text` to the console of the parent process.
///
/// A release build has no console of its own, so the standard handles are empty; this attaches
/// to the console of the shell that started us and writes to it directly, which means the
/// text bypasses any redirection. It prints nothing when there is no parent console.
fn console_print(text: &str) {
    // SAFETY: `AttachConsole` only changes which console this process is attached to; it
    // fails harmlessly when a console is already attached (debug builds).
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    if let Ok(mut console) = OpenOptions::new().write(true).open("CONOUT$") {
        let _ = console.write_all(text.as_bytes());
    }
}

/// Exit code of a command line that names no command.
const EXIT_UNKNOWN_COMMAND: u8 = 2;

/// Runs the command-line client for `arg` and returns the process exit code:
/// `0` done, `1` no running instance was reached, `2` unknown command.
fn run_cli(arg: &OsStr) -> ExitCode {
    match cli_request(arg) {
        CliRequest::Help => {
            console_print(&tray::cli_usage());
            ExitCode::SUCCESS
        }
        CliRequest::Send(cmd_id) => {
            if tray::send_ipc_command(cmd_id) {
                ExitCode::SUCCESS
            } else {
                console_print(
                    "orthowm: cannot reach a running Ortho; start it without arguments\n",
                );
                ExitCode::FAILURE
            }
        }
        CliRequest::Unknown => {
            console_print(&format!("orthowm: unknown command\n\n{}", tray::cli_usage()));
            ExitCode::from(EXIT_UNKNOWN_COMMAND)
        }
    }
}

/// Where a window command came from; decides which window it acts on.
#[derive(Clone, Copy)]
enum Origin {
    /// A global hotkey: the foreground window is the one the user is looking at.
    Hotkey,
    /// The tray menu or the CLI: the foreground window is the taskbar or the menu itself,
    /// so the window that was active before is used instead.
    Tray,
}

impl Origin {
    /// Window to act on when the foreground window is not a valid target.
    fn fallback_window(self) -> Option<HWND> {
        match self {
            Origin::Hotkey => None,
            Origin::Tray => Tray::last_active_window(),
        }
    }
}

/// Everything the message loop mutates, so the handlers do not take it piecemeal.
struct App {
    config_mgr: ConfigManager,
    hotkeys: HotkeyRegistry,
    history: RestoreHistory,
}

impl App {
    /// Handles `WM_HOTKEY`; `wparam` carries the hotkey identifier.
    fn on_hotkey(&mut self, wparam: usize) {
        self.refresh_config();
        if let Ok(hotkey_id) = i32::try_from(wparam)
            && let Some(cmd) = self.hotkeys.command_for_id(hotkey_id)
        {
            self.run(cmd, Origin::Hotkey);
        }
    }

    /// Handles `WM_APP_TRAY_MENU`; `hwnd` is the tray window the menu belongs to.
    fn on_tray_menu(&mut self, hwnd: HWND) {
        // Refresh first so the menu shows the shortcuts of the file as it is now.
        self.refresh_config();
        tray::show_menu(hwnd, &self.hotkeys);
    }

    /// Handles `WM_APP_TRAY_CMD`; `wparam` carries the command identifier.
    fn on_tray_cmd(&mut self, wparam: usize) {
        self.refresh_config();
        let Some(event) = Tray::decode_event(wparam) else {
            return;
        };
        match event {
            TrayEvent::Window(cmd) => self.run(cmd, Origin::Tray),
            TrayEvent::OpenConfig => match self.config_mgr.path() {
                Some(path) => tray::open_config_in_editor(path),
                None => log::line("no config file to open: APPDATA is not set"),
            },
            TrayEvent::ToggleStartup => {
                tray::toggle_startup();
            }
            TrayEvent::Quit => {
                // SAFETY: Posts `WM_QUIT` to terminate the calling thread's message loop.
                unsafe { PostQuitMessage(0) };
            }
        }
    }

    /// Executes a tiling, restore, or monitor-hop command on the window `origin` selects.
    fn run(&mut self, cmd: Command, origin: Origin) {
        let gap = self.config_mgr.config().gap;
        let fallback = origin.fallback_window();
        let history = &mut self.history;
        let res = match cmd {
            Command::Tile(action) => win::apply_foreground(action, gap, history, fallback),
            Command::Restore => win::restore_foreground(history, fallback),
            Command::PrevMonitor => win::move_foreground_monitor(-1, gap, history, fallback),
            Command::NextMonitor => win::move_foreground_monitor(1, gap, history, fallback),
        };
        if let Err(e) = res {
            log::line(&format!("command {cmd:?} failed: {e}"));
        }
    }

    /// Reloads the configuration if the file changed on disk and rebinds hotkeys to match.
    fn refresh_config(&mut self) {
        if self.config_mgr.reload_if_changed() {
            self.hotkeys.rebind(&self.config_mgr.config().hotkeys);
        }
    }
}

fn main() -> ExitCode {
    install_panic_hook();
    if let Some(arg) = std::env::args_os().nth(1) {
        return run_cli(&arg);
    }
    let _instance = match acquire_single_instance() {
        Ok(Startup::Primary(instance)) => instance,
        Ok(Startup::AlreadyRunning) => return ExitCode::SUCCESS,
        Err(e) => {
            log::line(&format!("single-instance mutex unavailable: {e}"));
            return ExitCode::FAILURE;
        }
    };
    win::init_dpi();
    let config_mgr = ConfigManager::load();
    let hotkeys = HotkeyRegistry::register(&config_mgr.config().hotkeys);
    let mut app = App { config_mgr, hotkeys, history: RestoreHistory::new() };
    // Without the tray there is no icon, no CLI channel and no way to quit, so do not run.
    let _tray_icon = match Tray::new() {
        Ok(tray_icon) => tray_icon,
        Err(e) => {
            log::line(&format!("tray unavailable, exiting: {e}"));
            return ExitCode::FAILURE;
        }
    };
    let mut msg = MSG::default();
    loop {
        // SAFETY: `msg` is a valid writable `MSG` on the stack, and `None` retrieves messages
        // for any window or thread message belonging to the calling thread.
        let ret = unsafe { GetMessageW(&raw mut msg, None, 0, 0) }.0;
        if ret < 0 {
            log::line("GetMessageW returned -1; terminating message loop");
            return ExitCode::FAILURE;
        }
        if ret == 0 {
            break;
        }
        match msg.message {
            WM_HOTKEY => app.on_hotkey(msg.wParam.0),
            // The two tray messages are posted to the tray window but handled here:
            // `tray_wnd_proc` never sees them, so these arms must stay ahead of
            // `DispatchMessageW`.
            WM_APP_TRAY_CMD => app.on_tray_cmd(msg.wParam.0),
            WM_APP_TRAY_MENU => app.on_tray_menu(msg.hwnd),
            _ => {
                // SAFETY: `msg` was populated by `GetMessageW` on the current thread.
                let _ = unsafe { TranslateMessage(&raw const msg) };
                // SAFETY: Dispatches `msg` to the target window procedure on the current thread.
                let _ = unsafe { DispatchMessageW(&raw const msg) };
            }
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    use super::*;

    #[test]
    fn format_panic_names_location_and_message() {
        let at = format_panic("boom", Some(("src/tile.rs", 42)));
        assert_eq!(at, "panic at src/tile.rs:42: boom");
        assert_eq!(format_panic("boom", None), "panic at <unknown location>: boom");
    }

    #[test]
    fn panic_message_reads_str_and_string_payloads_only() {
        let literal: Box<dyn Any + Send> = Box::new("literal");
        let owned: Box<dyn Any + Send> = Box::new(String::from("owned"));
        let other: Box<dyn Any + Send> = Box::new(7_u32);
        assert_eq!(panic_message(&*literal), "literal");
        assert_eq!(panic_message(&*owned), "owned");
        assert_eq!(panic_message(&*other), "non-string payload");
    }

    #[test]
    fn second_acquire_reports_already_running_until_the_first_is_dropped() {
        let name = HSTRING::from(format!("Local\\OrthoTest-{}", std::process::id()));
        let first = acquire_named(&name).expect("first acquire");
        assert!(matches!(first, Startup::Primary(_)));
        assert!(matches!(acquire_named(&name), Ok(Startup::AlreadyRunning)));
        drop(first);
        assert!(matches!(acquire_named(&name), Ok(Startup::Primary(_))));
    }

    #[test]
    fn cli_command_maps_known_names_and_rejects_non_unicode_arguments() {
        assert_eq!(cli_command(OsStr::new("quit")), tray::parse_cli_arg("quit"));
        assert!(cli_command(OsStr::new("quit")).is_some());
        assert_eq!(cli_command(OsStr::new("nonsense")), None);
        // An unpaired surrogate is valid for Windows but not Unicode: `env::args()` panics on it.
        let lone_surrogate = OsString::from_wide(&[0xD800]);
        assert_eq!(lone_surrogate.to_str(), None);
        assert_eq!(cli_command(&lone_surrogate), None);
    }
}
