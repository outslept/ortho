//! "Launch at Login" registration in `HKCU\...\CurrentVersion\Run`.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};

use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

/// Registry subkey for current-user login startup items.
const RUN_REG_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
/// Registry value name used for Ortho startup registration.
const RUN_VALUE_NAME: &str = "Ortho";

/// Returns the quoted executable path expected in `HKCU\...\CurrentVersion\Run` using native
/// UTF-16 wide characters so arbitrary Windows paths round-trip without UTF-8 conversion.
fn expected_startup_command() -> Option<OsString> {
    let exe = std::env::current_exe().ok()?;
    let q = u16::from(b'"');
    let wide: Vec<u16> =
        std::iter::once(q).chain(exe.as_os_str().encode_wide()).chain(std::iter::once(q)).collect();
    Some(OsString::from_wide(&wide))
}

/// Returns `true` if Ortho is currently registered under `HKCU\...\CurrentVersion\Run`
/// pointing to the current executable path.
#[must_use]
pub fn is_startup_enabled() -> bool {
    let Some(expected) = expected_startup_command() else {
        return false;
    };
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(run_key) = hkcu.open_subkey(RUN_REG_PATH) else {
        return false;
    };
    run_key.get_value::<OsString, _>(RUN_VALUE_NAME).is_ok_and(|val| val == expected)
}

/// Toggles the `"Ortho"` startup entry in `HKCU\...\CurrentVersion\Run`.
pub fn toggle_startup() {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok((run_key, _)) = hkcu.create_subkey(RUN_REG_PATH) else {
        crate::log::line("toggle_startup: failed to open Run registry key");
        return;
    };
    if is_startup_enabled() {
        if let Err(e) = run_key.delete_value(RUN_VALUE_NAME) {
            crate::log::line(&format!("toggle_startup: delete_value failed: {e}"));
        }
    } else if let Some(quoted) = expected_startup_command()
        && let Err(e) = run_key.set_value(RUN_VALUE_NAME, &quoted)
    {
        crate::log::line(&format!("toggle_startup: set_value failed: {e}"));
    }
}
