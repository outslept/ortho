//! Opt-in to Windows 10/11 Dark Mode popup menus via undocumented `uxtheme.dll` ordinals.

use std::mem::{size_of, transmute};

use windows::Win32::Foundation::FreeLibrary;
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{PCSTR, s, w};

/// Minimum Windows 10 build number (1903) supporting `SetPreferredAppMode` & `FlushMenuThemes`.
const MIN_DARK_MENU_BUILD: u32 = 18362;
/// `uxtheme.dll` ordinal 135 (`SetPreferredAppMode` on Windows 10 1903+).
const UXTHEME_ORD_SET_PREFERRED_APP_MODE: usize = 135;
/// `uxtheme.dll` ordinal 136 (`FlushMenuThemes` on Windows 10 1903+).
const UXTHEME_ORD_FLUSH_MENU_THEMES: usize = 136;
/// `PreferredAppMode::AllowDark` value passed to `SetPreferredAppMode`.
const PREFERRED_APP_MODE_ALLOW_DARK: i32 = 1;

/// Opts native Win32 popup menus into Windows 10/11 Dark Mode through `uxtheme.dll`
/// ordinals 135 and 136.
pub(super) fn enable() {
    type SetPreferredAppModeFn = unsafe extern "system" fn(i32) -> i32;
    type FlushMenuThemesFn = unsafe extern "system" fn();

    if !supports_dark_mode_ordinals() {
        return;
    }
    // SAFETY: Loads `uxtheme.dll` strictly from `%SystemRoot%\System32`.
    let Ok(uxtheme) =
        (unsafe { LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) })
    else {
        return;
    };
    let ord_135 = PCSTR(UXTHEME_ORD_SET_PREFERRED_APP_MODE as *const u8);
    // SAFETY: `uxtheme` is a loaded module and `ord_135` is an integer ordinal, which
    // `GetProcAddress` accepts in the low word of the name pointer.
    if let Some(proc_135) = unsafe { GetProcAddress(uxtheme, ord_135) } {
        // SAFETY: Ordinal 135 in `uxtheme.dll` exports `SetPreferredAppMode(i32) -> i32` using
        // the `extern "system"` ABI on Windows 10 1903+ and Windows 11.
        let set_mode: SetPreferredAppModeFn = unsafe {
            transmute::<unsafe extern "system" fn() -> isize, SetPreferredAppModeFn>(proc_135)
        };
        // SAFETY: `set_mode` stays valid while `uxtheme` is loaded and the mode is a valid value.
        let _ = unsafe { set_mode(PREFERRED_APP_MODE_ALLOW_DARK) };
    }
    let ord_136 = PCSTR(UXTHEME_ORD_FLUSH_MENU_THEMES as *const u8);
    // SAFETY: `uxtheme` is a loaded module and `ord_136` is an integer ordinal, which
    // `GetProcAddress` accepts in the low word of the name pointer.
    if let Some(proc_136) = unsafe { GetProcAddress(uxtheme, ord_136) } {
        // SAFETY: Ordinal 136 in `uxtheme.dll` exports `FlushMenuThemes()` using the
        // `extern "system"` ABI on Windows 10 1903+ and Windows 11.
        let flush: FlushMenuThemesFn = unsafe {
            transmute::<unsafe extern "system" fn() -> isize, FlushMenuThemesFn>(proc_136)
        };
        // SAFETY: `flush` takes no arguments and stays valid while `uxtheme` is loaded.
        unsafe { flush() };
    }
    // SAFETY: Balances the reference count incremented by `LoadLibraryExW` above.
    let _ = unsafe { FreeLibrary(uxtheme) };
}

/// Returns `true` if the host OS is Windows 10 build 18362 (1903) or newer.
fn supports_dark_mode_ordinals() -> bool {
    #[repr(C)]
    struct OsVersionInfoW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
    }
    type RtlGetVersionFn = unsafe extern "system" fn(*mut OsVersionInfoW) -> i32;

    // SAFETY: `ntdll.dll` is always mapped into every Win32 process.
    let Ok(ntdll) = (unsafe { GetModuleHandleW(w!("ntdll.dll")) }) else {
        return false;
    };
    // SAFETY: `RtlGetVersion` is a standard exported function in `ntdll.dll`.
    let Some(proc_addr) = (unsafe { GetProcAddress(ntdll, s!("RtlGetVersion")) }) else {
        return false;
    };
    // SAFETY: `proc_addr` has the `RtlGetVersion` signature
    // `extern "system" fn(*mut OsVersionInfoW) -> NTSTATUS`.
    let rtl_get_version: RtlGetVersionFn =
        unsafe { transmute::<unsafe extern "system" fn() -> isize, RtlGetVersionFn>(proc_addr) };
    #[expect(clippy::cast_possible_truncation)]
    let mut info = OsVersionInfoW {
        dw_os_version_info_size: size_of::<OsVersionInfoW>() as u32,
        dw_major_version: 0,
        dw_minor_version: 0,
        dw_build_number: 0,
        dw_platform_id: 0,
        sz_csd_version: [0; 128],
    };
    // SAFETY: `info` is properly sized and writable on the stack.
    let status = unsafe { rtl_get_version(&raw mut info) };
    status == 0 && info.dw_major_version >= 10 && info.dw_build_number >= MIN_DARK_MENU_BUILD
}
