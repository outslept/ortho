//! Native popup menu shown on tray icon clicks.

use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, GetForegroundWindow, HMENU, IsWindow,
    MENU_ITEM_FLAGS, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, PostMessageW,
    SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenuEx, WM_NULL,
};
use windows::core::{PCWSTR, w};

use super::startup::is_startup_enabled;
use super::{COMMANDS, Entry, Tray, TrayEvent, WM_APP_TRAY_CMD};
use crate::hotkey::{Command, HotkeyRegistry};
use crate::tile::{ALMOST_PERCENT, Action};

/// Menu group; groups are separated by a separator line, `Quarters` is a submenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Section {
    Halves,
    Quarters,
    Placement,
    Monitors,
    Settings,
    Quit,
}

impl Section {
    const ALL: [Self; 6] =
        [Self::Halves, Self::Quarters, Self::Placement, Self::Monitors, Self::Settings, Self::Quit];
}

/// Builds and displays the native Win32 popup menu at the cursor position, posting any
/// selected command ID to the main message loop via [`WM_APP_TRAY_CMD`].
///
/// Entries show the shortcuts `hotkeys` has registered.
pub(super) fn show(hwnd: HWND, hotkeys: &HotkeyRegistry) {
    // SAFETY: `CreatePopupMenu` allocates a new empty menu handle and has no preconditions.
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };
    populate(menu, is_startup_enabled(), hotkeys);

    let mut pt = POINT::default();
    // SAFETY: `pt` is a valid writable `POINT` on the stack.
    let _ = unsafe { GetCursorPos(&raw mut pt) };

    // SAFETY: `GetForegroundWindow` takes no arguments; it reports who had focus before the click.
    let prev_fg = unsafe { GetForegroundWindow() };
    // SAFETY: `hwnd` is our valid hidden tray window; required by Win32 so the popup menu
    // dismisses when the user clicks outside it.
    let _ = unsafe { SetForegroundWindow(hwnd) };

    let flags = (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN).0;
    // SAFETY: `menu` and `hwnd` are valid handles.
    let selected = unsafe { TrackPopupMenuEx(menu, flags, pt.x, pt.y, hwnd, None) };

    // SAFETY: Standard Win32 `TrackPopupMenuEx` post-dismissal no-op message.
    let _ = unsafe { PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0)) };
    // SAFETY: `DestroyMenu` frees `menu` and its attached `Quarters` submenu.
    let _ = unsafe { DestroyMenu(menu) };
    restore_focus(prev_fg, hwnd);

    if selected.0 > 0
        && let Ok(cmd_id) = usize::try_from(selected.0)
    {
        // SAFETY: `hwnd` is a valid window handle on this thread.
        let _ = unsafe { PostMessageW(Some(hwnd), WM_APP_TRAY_CMD, WPARAM(cmd_id), LPARAM(0)) };
    }
}

/// Fills `menu` with every catalog section, separated by separator lines.
fn populate(menu: HMENU, startup_on: bool, hotkeys: &HotkeyRegistry) {
    for (index, section) in Section::ALL.into_iter().enumerate() {
        if index > 0 {
            append(menu, MF_SEPARATOR, 0, PCWSTR::null());
        }
        if section == Section::Quarters {
            // SAFETY: `CreatePopupMenu` allocates a new empty menu handle; no preconditions.
            if let Ok(submenu) = unsafe { CreatePopupMenu() } {
                add_entries(submenu, section, startup_on, hotkeys);
                append(menu, MF_POPUP, submenu.0 as usize, w!("Quarters"));
            }
        } else {
            add_entries(menu, section, startup_on, hotkeys);
        }
    }
}

fn add_entries(menu: HMENU, section: Section, startup_on: bool, hotkeys: &HotkeyRegistry) {
    for entry in COMMANDS.iter().filter(|entry| entry.section == section) {
        let flags = if entry.event == TrayEvent::ToggleStartup {
            MF_STRING | if startup_on { MF_CHECKED } else { MF_UNCHECKED }
        } else {
            MF_STRING
        };
        append_text(menu, flags, entry.id, &item_text(entry, hotkeys));
    }
}

/// The text of one menu row: the label, then the registered shortcut after a tab character.
fn item_text(entry: &Entry, hotkeys: &HotkeyRegistry) -> String {
    let name = entry.label;
    let mut text = match entry.event {
        TrayEvent::Window(Command::Tile(Action::Almost)) => format!("{name} ({ALMOST_PERCENT}%)"),
        _ => name.to_owned(),
    };
    if let TrayEvent::Window(cmd) = entry.event
        && let Some(shortcut) = hotkeys.shortcut_for(cmd)
    {
        text.push('\t');
        text.push_str(&shortcut);
    }
    text
}

fn append_text(menu: HMENU, flags: MENU_ITEM_FLAGS, id: usize, text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    append(menu, flags, id, PCWSTR(wide.as_ptr()));
}

fn append(menu: HMENU, flags: MENU_ITEM_FLAGS, id: usize, label: PCWSTR) {
    // SAFETY: `menu` is a valid `HMENU`; `label` is null (separator) or a null-terminated
    // UTF-16 string that outlives the call, which copies it; with `MF_POPUP`, `id` is a valid
    // submenu handle whose ownership passes to `menu`.
    let _ = unsafe { AppendMenuW(menu, flags, id, label) };
}

/// Restores focus to the previously active window (or last tracked user window) so dismissing
/// the tray menu with Escape does not leave the hidden tray window as the foreground window.
fn restore_focus(prev_fg: HWND, tray: HWND) {
    let target = if !prev_fg.is_invalid() && prev_fg != tray {
        Some(prev_fg)
    } else {
        Tray::last_active_window()
    };
    let Some(target) = target else {
        return;
    };
    // SAFETY: `IsWindow` accepts any handle value and only reports whether it is a live window.
    if !unsafe { IsWindow(Some(target)) }.as_bool() {
        return;
    }
    // SAFETY: `target` was verified to be a live window handle.
    let _ = unsafe { SetForegroundWindow(target) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn almost_label_names_the_percentage_and_unbound_commands_have_no_shortcut() {
        let unbound = HotkeyRegistry::default();
        let text_of = |event: TrayEvent| {
            COMMANDS.iter().find(|e| e.event == event).map(|e| item_text(e, &unbound))
        };
        assert_eq!(
            text_of(TrayEvent::Window(Command::Tile(Action::Almost))),
            Some(format!("Almost Maximize ({ALMOST_PERCENT}%)"))
        );
        assert_eq!(text_of(TrayEvent::Quit), Some(String::from("Quit Ortho")));
    }
}
