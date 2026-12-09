//! Win32 window manipulation, DWM border compensation, multi-monitor geometry, and DPI scaling.

use std::ffi::c_void;
use std::num::NonZeroIsize;

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_TRANSITIONS_FORCEDISABLED,
    DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETAUTOHIDEBAREX, APPBARDATA, SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsHungAppWindow, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
    SW_RESTORE, SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetProcessDPIAware,
    SetWindowPos, ShowWindow, WS_CAPTION, WS_DISABLED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_THICKFRAME,
};
use windows::core::BOOL;

use crate::tile::{self, Action, Rect};

/// Standard 100% scaling baseline DPI on Windows.
const DEFAULT_DPI: u32 = 96;

/// Half of [`DEFAULT_DPI`], added before integer division for nearest-integer DPI rounding.
const HALF_DEFAULT_DPI: i32 = DEFAULT_DPI.cast_signed() / 2;

/// Number of windows tracked by [`RestoreHistory`].
const HISTORY_CAP: usize = 16;

/// Pixels of screen edge left uncovered so an auto-hide taskbar still sees the mouse.
const AUTOHIDE_MARGIN: i32 = 1;

/// Identity of a top-level window: its non-null `HWND` value plus the thread and process
/// that own it.
///
/// Windows recycles handles, so the handle alone can name a different window after the
/// original one is destroyed. A recycled handle that belongs to another thread or process
/// compares unequal. A new window created by the same thread under the same handle value
/// is indistinguishable and is not covered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowId {
    handle: NonZeroIsize,
    thread: u32,
    process: u32,
}

impl WindowId {
    fn new(handle: isize, thread: u32, process: u32) -> Option<Self> {
        NonZeroIsize::new(handle).map(|handle| Self { handle, thread, process })
    }

    fn from_hwnd(hwnd: HWND) -> Option<Self> {
        let mut process = 0_u32;
        // SAFETY: `process` is a valid writable `u32`; the call tolerates any `HWND` value
        // and returns zero for a handle that no longer names a window.
        let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut process)) };
        Self::new(hwnd.0 as isize, thread, process)
    }
}

/// Saved pre-tiled floating bounds and last commanded tile target for a tracked window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HistoryEntry {
    key: WindowId,
    floating_rect: Rect,
    last_target: Option<Rect>,
    /// Insertion order: the entry with the smallest value is the oldest.
    seq: u64,
}

/// Fixed-capacity history of pre-tiled floating window positions.
///
/// When full, the entry that was inserted first is replaced.
#[derive(Debug, Clone)]
pub struct RestoreHistory {
    entries: [Option<HistoryEntry>; HISTORY_CAP],
    next_seq: u64,
}

impl Default for RestoreHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl RestoreHistory {
    /// Creates an empty 16-slot restore history buffer on the stack.
    #[must_use]
    pub const fn new() -> Self {
        Self { entries: [None; HISTORY_CAP], next_seq: 0 }
    }

    /// Returns `true` if `key` currently has a saved floating rectangle in history.
    #[must_use]
    pub fn has_entry(&self, key: WindowId) -> bool {
        self.entries.iter().flatten().any(|e| e.key == key)
    }

    /// Returns `true` if `current` matches the last target rectangle assigned to `key` by Ortho.
    #[must_use]
    pub fn is_tracked_at(&self, key: WindowId, current: Rect) -> bool {
        self.entries
            .iter()
            .flatten()
            .find(|e| e.key == key)
            .and_then(|e| e.last_target)
            .is_some_and(|target| current.approx_eq(target))
    }

    /// Decides whether `current` must be saved as the floating bounds of `key` before the
    /// window is tiled or moved.
    ///
    /// A window that was just un-maximized is saved only when it has no entry yet. Any other
    /// window is saved unless Ortho put it at `current` itself or it already sits on a
    /// canonical tile (`snapped`).
    fn should_record(&self, key: WindowId, current: Rect, was_zoomed: bool, snapped: bool) -> bool {
        if was_zoomed {
            !self.has_entry(key)
        } else {
            !self.is_tracked_at(key, current) && !snapped
        }
    }

    /// Records the pre-tiled `floating_rect` for window `key`.
    ///
    /// Updates the existing entry in-place if `key` is already tracked. Otherwise the new
    /// entry takes a free slot, or replaces the entry that was inserted earliest.
    pub fn record(&mut self, key: WindowId, floating_rect: Rect) {
        if let Some(entry) = self.entries.iter_mut().flatten().find(|e| e.key == key) {
            entry.floating_rect = floating_rect;
            return;
        }
        let seq = self.next_seq;
        self.next_seq = seq.saturating_add(1);
        let new_entry = Some(HistoryEntry { key, floating_rect, last_target: None, seq });
        // `None < Some(_)`, so a free slot always wins; otherwise the smallest `seq` does.
        let victim = self.entries.iter_mut().min_by_key(|slot| slot.as_ref().map(|e| e.seq));
        if let Some(slot) = victim {
            *slot = new_entry;
        }
    }

    /// Updates the last commanded tile `target` for an existing window `key`.
    pub fn set_last_target(&mut self, key: WindowId, target: Rect) {
        if let Some(entry) = self.entries.iter_mut().flatten().find(|e| e.key == key) {
            entry.last_target = Some(target);
        }
    }

    /// Removes and returns the saved floating [`Rect`] for window `key`, if present.
    pub fn take(&mut self, key: WindowId) -> Option<Rect> {
        let slot = self.entries.iter_mut().find(|slot| slot.is_some_and(|e| e.key == key))?;
        slot.take().map(|e| e.floating_rect)
    }
}

/// Logs a failed Win32 call that is not fatal for the current command.
fn log_failure(what: &str, result: windows::core::Result<()>) {
    if let Err(e) = result {
        crate::log::line(&format!("{what} failed: {e}"));
    }
}

/// Sets `DWMWA_TRANSITIONS_FORCEDISABLED` on `hwnd`.
fn set_transitions_disabled(hwnd: HWND, disabled: BOOL) {
    // SAFETY: `disabled` is a valid `BOOL` matching `DWMWA_TRANSITIONS_FORCEDISABLED`.
    let result = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            (&raw const disabled).cast::<c_void>(),
            size_u32::<BOOL>(),
        )
    };
    log_failure("DwmSetWindowAttribute(TRANSITIONS_FORCEDISABLED)", result);
}

/// RAII guard that suppresses DWM window animations for the duration of a
/// restore/reposition sequence, then puts the previous setting back.
struct DwmTransitionGuard {
    hwnd: HWND,
    previous: BOOL,
}

impl DwmTransitionGuard {
    fn suppress(hwnd: HWND) -> Self {
        let mut previous = BOOL(0);
        // SAFETY: `previous` is a writable `BOOL`, the type used by
        // `DWMWA_TRANSITIONS_FORCEDISABLED`.
        // If the query fails, `previous` stays FALSE, which is the default setting.
        let _ = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_TRANSITIONS_FORCEDISABLED,
                (&raw mut previous).cast::<c_void>(),
                size_u32::<BOOL>(),
            )
        };
        set_transitions_disabled(hwnd, BOOL(1));
        Self { hwnd, previous }
    }
}

impl Drop for DwmTransitionGuard {
    fn drop(&mut self) {
        set_transitions_disabled(self.hwnd, self.previous);
    }
}

/// Errors returned by Win32 window queries and geometry operations.
#[derive(Debug)]
pub enum WinError {
    /// Failed to query monitor bounds via `GetMonitorInfoW`.
    MonitorInfo,
    /// Failed to read raw window coordinates via `GetWindowRect`.
    WindowRect(windows::core::Error),
    /// Failed to reposition the window via `SetWindowPos`.
    SetPos(windows::core::Error),
}

impl std::fmt::Display for WinError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MonitorInfo => write!(f, "failed to get monitor info"),
            Self::WindowRect(e) => write!(f, "GetWindowRect failed: {e}"),
            Self::SetPos(e) => write!(f, "SetWindowPos failed: {e}"),
        }
    }
}

impl std::error::Error for WinError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::MonitorInfo => None,
            Self::WindowRect(e) | Self::SetPos(e) => Some(e),
        }
    }
}

/// Enables Per-Monitor V2 DPI awareness for the current process, falling back to system DPI
/// awareness on older Windows builds if needed.
///
/// Must be called once at startup before any Win32 window or monitor queries so
/// all coordinates are reported in physical pixels across mixed-DPI displays.
pub fn init_dpi() {
    // SAFETY: `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2` is a valid system constant
    // and calling `SetProcessDpiAwarenessContext` at startup before window creation is sound.
    let result =
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    if let Err(e) = result {
        // SAFETY: Fallback for older builds where Per-Monitor V2 context is unavailable.
        if !unsafe { SetProcessDPIAware() }.as_bool() {
            crate::log::line(&format!("init_dpi fallback failed after: {e}"));
        }
    }
}

/// Returns `true` if DWM reports `hwnd` as cloaked (on another virtual desktop, or a
/// suspended UWP app), in which case the user cannot see it.
fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0_u32;
    // SAFETY: `cloaked` is a writable `u32`, the type used by `DWMWA_CLOAKED`.
    let queried = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast::<c_void>(),
            size_u32::<u32>(),
        )
    };
    queried.is_ok() && cloaked != 0
}

/// Returns `true` if `hwnd` names a live window.
fn is_live_window(hwnd: HWND) -> bool {
    // SAFETY: `IsWindow` accepts any handle value and only reports whether it is a live window.
    unsafe { IsWindow(Some(hwnd)) }.as_bool()
}

/// Returns `true` if `hwnd` is visible (has `WS_VISIBLE` and visible ancestors).
fn is_visible_window(hwnd: HWND) -> bool {
    // SAFETY: `IsWindowVisible` accepts any handle value and only reads the window state.
    unsafe { IsWindowVisible(hwnd) }.as_bool()
}

/// Returns `true` if `hwnd` is minimized.
fn is_minimized(hwnd: HWND) -> bool {
    // SAFETY: `IsIconic` accepts any handle value and only reads the window state.
    unsafe { IsIconic(hwnd) }.as_bool()
}

/// Returns `true` if `hwnd` is currently a valid, user-resizable top-level application window.
#[must_use]
pub fn is_manageable_hwnd(hwnd: HWND) -> bool {
    if hwnd.is_invalid()
        || !is_live_window(hwnd)
        || !is_visible_window(hwnd)
        || is_minimized(hwnd)
        || is_cloaked(hwnd)
    {
        return false;
    }
    // SAFETY: `hwnd` was verified to be a valid window via `IsWindow`.
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) }.cast_unsigned();
    // SAFETY: `hwnd` was verified to be a valid window via `IsWindow`.
    let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) }.cast_unsigned();
    let disabled = (style & (WS_DISABLED.0 as usize)) != 0;
    let resizable = (style & (WS_THICKFRAME.0 as usize)) != 0;
    let has_caption = (style & (WS_CAPTION.0 as usize)) == (WS_CAPTION.0 as usize);
    let tool_window = (ex_style & (WS_EX_TOOLWINDOW.0 as usize)) != 0;
    let no_activate = (ex_style & (WS_EX_NOACTIVATE.0 as usize)) != 0;
    if disabled || !resizable || tool_window || no_activate {
        return false;
    }
    // Do not disturb borderless fullscreen games or media players covering the display.
    if !has_caption {
        // SAFETY: `MonitorFromWindow` accepts any valid `HWND`.
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        if let Ok(full_monitor) = monitor_full_rect(monitor)
            && let Ok(rect) = raw_window_rect(hwnd)
            && rect == full_monitor
        {
            return false;
        }
    }
    true
}

/// Resolves the active target window: uses `GetForegroundWindow()` if manageable,
/// or falls back to `fallback` (the last focused user window before opening the tray menu).
fn resolve_target(fallback: Option<HWND>) -> Option<(HWND, WindowId)> {
    // SAFETY: `GetForegroundWindow` takes no parameters and returns the current foreground
    // `HWND` or null.
    let fg = unsafe { GetForegroundWindow() };
    if is_manageable_hwnd(fg) {
        return WindowId::from_hwnd(fg).map(|id| (fg, id));
    }
    let fb = fallback?;
    if is_manageable_hwnd(fb) {
        let id = WindowId::from_hwnd(fb)?;
        // SAFETY: `fb` was just verified to be a valid, visible top-level window.
        // Failure is routine (foreground lock) and the window is still repositioned.
        let _ = unsafe { SetForegroundWindow(fb) };
        Some((fb, id))
    } else {
        None
    }
}

/// Returns the rectangle `action` places a window at.
///
/// A window that was just un-maximized has no bounds worth comparing with the tiles, so every
/// action except [`Action::Center`] (which keeps the window's size) starts from its first step.
fn tile_target(action: Action, work: Rect, current: Rect, was_zoomed: bool, gap: i32) -> Rect {
    let basis = (!was_zoomed || action == Action::Center).then_some(current);
    tile::apply_to(action, work, basis, gap)
}

/// Returns where a window moves when it hops from the `src_work` monitor to `dst_work`.
///
/// A window that was maximized stays maximized on the destination; any other window keeps its
/// canonical tile or its relative floating bounds.
fn hop_target(
    current: Rect,
    was_zoomed: bool,
    src_work: Rect,
    src_gap: i32,
    dst_work: Rect,
    dst_gap: i32,
) -> Rect {
    if was_zoomed {
        tile::apply(Action::Maximize, dst_work, current, dst_gap)
    } else {
        tile::remap_to_screen(current, src_work, src_gap, dst_work, dst_gap)
    }
}

/// Applies a tiling `action` to the focused (or `fallback`) window using `logical_gap`
/// (in 96-DPI pixels, scaled automatically to the target monitor's physical DPI).
///
/// If the window is currently in a floating (non-snapped, non-tracked) state,
/// its bounds are recorded in `history` before tiling.
///
/// # Errors
///
/// Returns [`WinError`] if querying monitor info, reading window bounds, or repositioning fails.
pub fn apply_foreground(
    action: Action,
    logical_gap: i32,
    history: &mut RestoreHistory,
    fallback: Option<HWND>,
) -> Result<bool, WinError> {
    let Some((hwnd, key)) = resolve_target(fallback) else {
        return Ok(false);
    };
    // SAFETY: `hwnd` is a valid window handle resolved by `resolve_target`.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let work_area = monitor_work_rect(monitor)?;
    let physical_gap = scale_gap(monitor, logical_gap);
    // SAFETY: `hwnd` is a valid window handle.
    let was_zoomed = unsafe { IsZoomed(hwnd) }.as_bool();
    let _no_anim = was_zoomed.then(|| DwmTransitionGuard::suppress(hwnd));
    if was_zoomed {
        unmaximize_and_sync_frame(hwnd);
    }
    let current = visible_rect(hwnd)?;
    let snapped = tile::is_snapped(work_area, current, physical_gap);
    if history.should_record(key, current, was_zoomed, snapped) {
        history.record(key, current);
    }
    let target = tile_target(action, work_area, current, was_zoomed, physical_gap);
    set_visible_rect(hwnd, target)?;
    history.set_last_target(key, target);
    Ok(true)
}

/// Returns where to place a restored window and whether that is a different monitor.
///
/// The destination is the work area that overlaps `saved` the most, or `current_work` when the
/// saved rectangle overlaps none of `areas` (for example, its monitor was disconnected).
fn restore_placement(saved: Rect, areas: &[Rect], current_work: Rect) -> (Rect, bool) {
    let dest = tile::best_overlap_area(saved, areas).unwrap_or(current_work);
    (tile::clamp_to_work_area(saved, dest), dest != current_work)
}

/// Restores the focused (or `fallback`) window to its saved pre-tiled floating bounds in
/// `history`.
///
/// If no saved bounds exist for the window but it is currently maximized via Windows,
/// unmaximizes it in 0ms.
///
/// # Errors
///
/// Returns [`WinError`] if querying monitor info or repositioning the window fails.
pub fn restore_foreground(
    history: &mut RestoreHistory,
    fallback: Option<HWND>,
) -> Result<bool, WinError> {
    let Some((hwnd, key)) = resolve_target(fallback) else {
        return Ok(false);
    };
    // SAFETY: `hwnd` is a valid window handle resolved by `resolve_target`.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let work_area = monitor_work_rect(monitor)?;
    // SAFETY: `hwnd` is a valid window handle.
    let was_zoomed = unsafe { IsZoomed(hwnd) }.as_bool();
    let _no_anim = was_zoomed.then(|| DwmTransitionGuard::suppress(hwnd));
    if let Some(saved) = history.take(key) {
        if was_zoomed {
            unmaximize_and_sync_frame(hwnd);
        }
        let areas: Vec<Rect> = enumerate_monitors().into_iter().map(|(_, work)| work).collect();
        let (target, crossed) = restore_placement(saved, &areas, work_area);
        if crossed {
            // Pass 1: move onto the destination monitor so Windows sends WM_DPICHANGED
            // and refreshes the invisible border metrics before the final placement.
            set_visible_rect(hwnd, target)?;
        }
        set_visible_rect(hwnd, target)?;
        return Ok(true);
    }
    if was_zoomed {
        unmaximize_and_sync_frame(hwnd);
        return Ok(true);
    }
    Ok(false)
}

/// Moves the focused (or `fallback`) window to an adjacent monitor in spatial order
/// (`step = -1` for previous monitor, `step = 1` for next monitor).
///
/// Preserves the window's canonical snap tile or relative floating bounds on the destination
/// monitor's work area, and uses a two-pass `SetWindowPos` when crossing monitors with
/// different DPIs so Windows recalculates DWM frame borders before final placement.
///
/// # Errors
///
/// Returns [`WinError`] if querying monitor info, reading window bounds, or repositioning fails.
pub fn move_foreground_monitor(
    step: isize,
    logical_gap: i32,
    history: &mut RestoreHistory,
    fallback: Option<HWND>,
) -> Result<bool, WinError> {
    let Some((hwnd, key)) = resolve_target(fallback) else {
        return Ok(false);
    };
    let monitors = enumerate_monitors();
    if monitors.len() <= 1 {
        return Ok(false);
    }
    // SAFETY: `hwnd` is a valid window handle resolved by `resolve_target`.
    let src_mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let src_work = monitor_work_rect(src_mon)?;
    let Some(src_idx) = monitors.iter().position(|&(m, _)| m == src_mon) else {
        return Ok(false);
    };
    let len = monitors.len().cast_signed();
    let dst_idx = (src_idx.cast_signed() + step).rem_euclid(len).cast_unsigned();
    let Some(&(dst_mon, dst_work)) = monitors.get(dst_idx) else {
        return Ok(false);
    };
    let src_gap = scale_gap(src_mon, logical_gap);
    let dst_gap = scale_gap(dst_mon, logical_gap);
    // SAFETY: `hwnd` is a valid window handle.
    let was_zoomed = unsafe { IsZoomed(hwnd) }.as_bool();
    let _no_anim = was_zoomed.then(|| DwmTransitionGuard::suppress(hwnd));
    if was_zoomed {
        unmaximize_and_sync_frame(hwnd);
    }
    let current = visible_rect(hwnd)?;
    let snapped = tile::is_snapped(src_work, current, src_gap);
    if history.should_record(key, current, was_zoomed, snapped) {
        history.record(key, current);
    }
    let target = hop_target(current, was_zoomed, src_work, src_gap, dst_work, dst_gap);
    if monitor_dpi(src_mon) != monitor_dpi(dst_mon) {
        // Pass 1: move window onto the destination monitor so Windows sends WM_DPICHANGED
        // and updates the window's DWM invisible border metrics immediately.
        set_visible_rect(hwnd, target)?;
    }
    // Pass 2: apply final placement using the destination monitor's frame delta.
    set_visible_rect(hwnd, target)?;
    history.set_last_target(key, target);
    Ok(true)
}

/// Enumerates all connected display monitors sorted primarily from left to right (by `work.x`),
/// breaking ties from top to bottom (by `work.y`).
fn enumerate_monitors() -> Vec<(HMONITOR, Rect)> {
    let mut list: Vec<(HMONITOR, Rect)> = Vec::with_capacity(4);
    let lparam = LPARAM((&raw mut list) as isize);
    // SAFETY: `EnumDisplayMonitors` invokes `enum_monitors_proc` synchronously on the
    // current thread before returning, so `list` outlives all callback invocations and is
    // never accessed concurrently.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(enum_monitors_proc), lparam) };
    list.sort_by_key(|&(_, work)| (work.x, work.y));
    list
}

/// Win32 callback invoked synchronously by `EnumDisplayMonitors` for each active display.
unsafe extern "system" fn enum_monitors_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _lprc: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list_ptr = lparam.0 as *mut Vec<(HMONITOR, Rect)>;
    // SAFETY: `lparam` was constructed from `&raw mut list` in `enumerate_monitors`, and
    // `EnumDisplayMonitors` invokes this callback sequentially on the same thread.
    if let Some(list) = unsafe { list_ptr.as_mut() }
        && let Ok(work) = monitor_work_rect(hmonitor)
    {
        list.push((hmonitor, work));
    }
    BOOL(1)
}

/// Returns the effective DPI of `monitor`, falling back to 96 DPI on failure.
fn monitor_dpi(monitor: HMONITOR) -> u32 {
    let mut dpi_x: u32 = DEFAULT_DPI;
    let mut dpi_y: u32 = DEFAULT_DPI;
    // SAFETY: `dpi_x` and `dpi_y` are valid writable `u32` stack pointers.
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &raw mut dpi_x, &raw mut dpi_y) }
        .is_ok()
        && dpi_x > 0
    {
        dpi_x
    } else {
        DEFAULT_DPI
    }
}

/// Scales `logical_gap` from 96-DPI logical pixels to the physical pixels of `monitor`.
fn scale_gap(monitor: HMONITOR, logical_gap: i32) -> i32 {
    let dpi = monitor_dpi(monitor).cast_signed();
    (logical_gap.max(0) * dpi + HALF_DEFAULT_DPI) / DEFAULT_DPI.cast_signed()
}

/// Unmaximizes `hwnd` and forces a synchronous non-client frame update so subsequent
/// `DWMWA_EXTENDED_FRAME_BOUNDS` queries read the restored frame padding rather than stale
/// maximized metrics.
fn unmaximize_and_sync_frame(hwnd: HWND) {
    // SAFETY: `hwnd` is a valid window handle.
    // The return value is the previous visibility, not an error indicator.
    let _ = unsafe { ShowWindow(hwnd, SW_RESTORE) };
    // SAFETY: Triggers `WM_NCCALCSIZE` / frame recalculation without moving or activating `hwnd`.
    let result = unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE
                | SWP_NOSIZE
                | SWP_NOZORDER
                | SWP_NOOWNERZORDER
                | SWP_NOACTIVATE
                | SWP_FRAMECHANGED,
        )
    };
    log_failure("SetWindowPos(frame sync)", result);
}

/// Reads the `MONITORINFO` of `monitor`.
fn monitor_info(monitor: HMONITOR) -> Result<MONITORINFO, WinError> {
    let mut info = MONITORINFO { cbSize: size_u32::<MONITORINFO>(), ..Default::default() };
    // SAFETY: `info.cbSize` is initialized to the exact size of `MONITORINFO`.
    if unsafe { GetMonitorInfoW(monitor, &raw mut info) }.as_bool() {
        Ok(info)
    } else {
        Err(WinError::MonitorInfo)
    }
}

/// Queries only the full physical bounds (`rcMonitor`) of `monitor` without appbar IPC calls.
fn monitor_full_rect(monitor: HMONITOR) -> Result<Rect, WinError> {
    monitor_info(monitor).map(|info| from_win_rect(info.rcMonitor))
}

/// Queries the work area of `monitor` in physical pixels, reserving a 1px margin on any edge
/// that hosts an auto-hide taskbar when the work area equals the full monitor area.
fn monitor_work_rect(monitor: HMONITOR) -> Result<Rect, WinError> {
    let info = monitor_info(monitor)?;
    let full = from_win_rect(info.rcMonitor);
    let work = from_win_rect(info.rcWork);
    Ok(if work == full { adjust_for_autohide(work, info.rcMonitor) } else { work })
}

/// Shrinks `work` by [`AUTOHIDE_MARGIN`] on edges where an auto-hide taskbar is registered on
/// `monitor_rect`.
///
/// Windows requires at least 1px of uncovered screen edge for an auto-hide taskbar to receive
/// mouse hover events when a window is tiled flush to the work area.
fn adjust_for_autohide(mut work: Rect, monitor_rect: RECT) -> Rect {
    let has_autohide = |edge: u32| -> bool {
        let mut data = APPBARDATA {
            cbSize: size_u32::<APPBARDATA>(),
            uEdge: edge,
            rc: monitor_rect,
            ..Default::default()
        };
        // SAFETY: `data.cbSize` is initialized to `size_of::<APPBARDATA>()`.
        unsafe { SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &raw mut data) != 0 }
    };
    if has_autohide(ABE_LEFT) {
        work.x += AUTOHIDE_MARGIN;
        work.width = (work.width - AUTOHIDE_MARGIN).max(1);
    }
    if has_autohide(ABE_TOP) {
        work.y += AUTOHIDE_MARGIN;
        work.height = (work.height - AUTOHIDE_MARGIN).max(1);
    }
    if has_autohide(ABE_RIGHT) {
        work.width = (work.width - AUTOHIDE_MARGIN).max(1);
    }
    if has_autohide(ABE_BOTTOM) {
        work.height = (work.height - AUTOHIDE_MARGIN).max(1);
    }
    work
}

/// Returns the visible DWM frame bounds of `hwnd`, falling back to `GetWindowRect`.
fn visible_rect(hwnd: HWND) -> Result<Rect, WinError> {
    if let Some(dwm) = dwm_frame_rect(hwnd) { Ok(dwm) } else { raw_window_rect(hwnd) }
}

/// Repositions `hwnd` so that its *visible* DWM frame matches `target` on screen.
///
/// Uses synchronous placement for responsive windows so rapid hotkey cycling immediately sees
/// the updated geometry, and automatically switches to `SWP_ASYNCWINDOWPOS` if `hwnd` is hung.
fn set_visible_rect(hwnd: HWND, target: Rect) -> Result<(), WinError> {
    let raw = raw_window_rect(hwnd)?;
    let vis = dwm_frame_rect(hwnd).unwrap_or(raw);
    // Compensate for the invisible Win10/Win11 resize border overhang.
    let pad_left = vis.x - raw.x;
    let pad_top = vis.y - raw.y;
    let pad_width = raw.width - vis.width;
    let pad_height = raw.height - vis.height;
    let x = target.x - pad_left;
    let y = target.y - pad_top;
    let width = target.width + pad_width;
    let height = target.height + pad_height;
    let mut flags = SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
    // SAFETY: `IsHungAppWindow` safely checks whether the thread of `hwnd` has stopped
    // processing messages.
    if unsafe { IsHungAppWindow(hwnd) }.as_bool() {
        flags |= SWP_ASYNCWINDOWPOS;
    }
    // SAFETY: `hwnd` is a valid window handle and `None` is passed for `hWndInsertAfter`
    // because `SWP_NOZORDER` is set.
    unsafe { SetWindowPos(hwnd, None, x, y, width, height, flags) }.map_err(WinError::SetPos)
}

/// Queries `GetWindowRect` (which includes invisible DWM resize borders).
fn raw_window_rect(hwnd: HWND) -> Result<Rect, WinError> {
    let mut r = RECT::default();
    // SAFETY: `r` is a valid writable `RECT` on the stack.
    unsafe { GetWindowRect(hwnd, &raw mut r) }.map_err(WinError::WindowRect)?;
    Ok(from_win_rect(r))
}

/// Queries `DWMWA_EXTENDED_FRAME_BOUNDS` (the visible window bounds excluding invisible borders).
fn dwm_frame_rect(hwnd: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    // SAFETY: `r` is a valid writable `RECT` matching the size passed for
    // `DWMWA_EXTENDED_FRAME_BOUNDS`.
    let res = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut r).cast::<c_void>(),
            size_u32::<RECT>(),
        )
    };
    res.is_ok().then(|| from_win_rect(r))
}

/// Converts a Win32 `RECT` (`left, top, right, bottom`) to [`tile::Rect`] (`x, y, width, height`).
const fn from_win_rect(r: RECT) -> Rect {
    Rect { x: r.left, y: r.top, width: r.right - r.left, height: r.bottom - r.top }
}

/// Returns the size of `T` as the `u32` that Win32 `cbSize`-style parameters expect.
fn size_u32<T>() -> u32 {
    u32::try_from(std::mem::size_of::<T>()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(raw: isize) -> WindowId {
        WindowId::new(raw, 1, 1).expect("test ids are non-zero")
    }

    #[test]
    fn window_id_rejects_the_null_handle() {
        assert_eq!(WindowId::new(0, 1, 1), None);
        assert!(WindowId::new(1, 1, 1).is_some());
    }

    #[test]
    fn recycled_handle_owned_by_another_thread_is_a_different_window() {
        let mut hist = RestoreHistory::new();
        let rect = Rect { x: 10, y: 20, width: 500, height: 400 };
        let old = WindowId::new(7, 100, 10).expect("non-zero handle");
        let recycled = WindowId::new(7, 200, 20).expect("non-zero handle");
        hist.record(old, rect);
        assert_ne!(old, recycled);
        assert!(!hist.has_entry(recycled));
        assert_eq!(hist.take(recycled), None);
        assert!(hist.has_entry(old));
    }

    #[test]
    fn restore_history_records_tracks_targets_and_takes() {
        let mut hist = RestoreHistory::new();
        let r1 = Rect { x: 100, y: 120, width: 800, height: 600 };
        let r2 = Rect { x: 200, y: 220, width: 900, height: 700 };
        let target = Rect { x: 510, y: 215, width: 900, height: 700 };
        hist.record(id(42), r1);
        hist.record(id(42), r2); // In-place update for same HWND key
        hist.set_last_target(id(42), target);
        assert!(hist.has_entry(id(42)));
        assert!(hist.is_tracked_at(id(42), target));
        assert_eq!(hist.take(id(42)), Some(r2));
        assert!(!hist.has_entry(id(42)));
        assert_eq!(hist.take(id(42)), None);
    }

    #[test]
    fn restore_history_reuses_taken_slots_before_evicting() {
        let mut hist = RestoreHistory::new();
        for i in 1..=16_isize {
            #[expect(clippy::cast_possible_truncation)]
            let r = Rect { x: i as i32, y: 0, width: 500, height: 400 };
            hist.record(id(i), r);
        }
        // Free slot 5 and insert key 99: key 1 must NOT be evicted because slot 5 is empty.
        assert!(hist.take(id(5)).is_some());
        hist.record(id(99), Rect { x: 99, y: 0, width: 500, height: 400 });
        assert!(hist.has_entry(id(1)));
        assert!(hist.has_entry(id(99)));
        // Now all 16 slots are full; inserting key 100 evicts slot 1.
        hist.record(id(100), Rect { x: 100, y: 0, width: 500, height: 400 });
        assert_eq!(hist.take(id(1)), None);
        assert_eq!(hist.take(id(100)), Some(Rect { x: 100, y: 0, width: 500, height: 400 }));
    }

    #[test]
    fn restore_placement_returns_window_to_the_monitor_it_was_saved_on() {
        let left = Rect { x: 0, y: 0, width: 1920, height: 1080 };
        let right = Rect { x: 1920, y: 0, width: 1920, height: 1080 };
        let saved = Rect { x: 100, y: 100, width: 960, height: 900 };
        // The window was moved to the right monitor after it was saved on the left one.
        assert_eq!(restore_placement(saved, &[left, right], right), (saved, true));
        // Still on the monitor it was saved on: nothing special happens.
        assert_eq!(restore_placement(saved, &[left, right], left), (saved, false));
        // The saved monitor is gone: fall back to the current work area.
        let fallback = Rect { x: 1920, y: 100, width: 960, height: 900 };
        assert_eq!(restore_placement(saved, &[right], right), (fallback, false));
    }

    #[test]
    fn eviction_removes_oldest_even_after_slot_reuse() {
        let mut hist = RestoreHistory::new();
        let rect = Rect { x: 0, y: 0, width: 500, height: 400 };
        for key in 1..=16_isize {
            hist.record(id(key), rect);
        }
        // Free the slot holding key 1, then reuse it for key 99.
        assert!(hist.take(id(1)).is_some());
        hist.record(id(99), rect);
        // The history is full again: key 100 must evict key 2, the oldest, not key 99.
        hist.record(id(100), rect);
        assert!(!hist.has_entry(id(2)));
        assert!(hist.has_entry(id(3)));
        assert!(hist.has_entry(id(99)));
        assert!(hist.has_entry(id(100)));
    }

    #[test]
    fn size_u32_reports_struct_size() {
        assert_eq!(size_u32::<RECT>(), 16);
    }

    #[test]
    fn should_record_saves_only_windows_that_are_not_already_known_or_tiled() {
        let mut hist = RestoreHistory::new();
        let floating = Rect { x: 140, y: 120, width: 900, height: 650 };
        let tiled = Rect { x: 8, y: 8, width: 952, height: 1064 };
        hist.record(id(1), floating);
        hist.set_last_target(id(1), tiled);
        // Normal window: skip when Ortho put it there or it sits on a tile; save otherwise.
        assert!(!hist.should_record(id(1), tiled, false, false));
        assert!(!hist.should_record(id(1), floating, false, true));
        assert!(hist.should_record(id(1), floating, false, false));
        assert!(hist.should_record(id(2), floating, false, false));
        // Just un-maximized: save only when there is no entry yet.
        assert!(!hist.should_record(id(1), floating, true, false));
        assert!(hist.should_record(id(2), floating, true, false));
    }

    #[test]
    fn unmaximized_window_starts_every_cycle_at_its_first_step() {
        let work = Rect { x: 0, y: 0, width: 1920, height: 1080 };
        let floating = Rect { x: 140, y: 120, width: 900, height: 650 };
        let gap = 8;
        let first = tile::apply(Action::Left, work, floating, gap);
        let second = tile::apply(Action::Left, work, first, gap);
        // A normal window already on the first step advances to the second.
        assert_eq!(tile_target(Action::Left, work, first, false, gap), second);
        // A just un-maximized window starts at the first step whatever its bounds are.
        assert_eq!(tile_target(Action::Left, work, first, true, gap), first);
        assert_eq!(tile_target(Action::Left, work, second, true, gap), first);
        // Center keeps the window's size either way.
        let centered = tile_target(Action::Center, work, floating, true, gap);
        assert_eq!((centered.width, centered.height), (floating.width, floating.height));
    }

    #[test]
    fn hop_target_keeps_tiles_and_maximizes_zoomed_windows_on_the_destination() {
        let src = Rect { x: 0, y: 0, width: 1920, height: 1080 };
        let dst = Rect { x: 1920, y: 0, width: 2560, height: 1440 };
        let floating = Rect { x: 140, y: 120, width: 900, height: 650 };
        let gap = 8;
        let left_src = tile::apply(Action::Left, src, floating, gap);
        let left_dst = tile::apply(Action::Left, dst, floating, gap);
        assert_eq!(hop_target(left_src, false, src, gap, dst, gap), left_dst);
        let padded = Rect { x: 1928, y: 8, width: 2544, height: 1424 };
        assert_eq!(hop_target(floating, true, src, gap, dst, gap), padded);
    }
}
