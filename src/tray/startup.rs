//! "Launch at Login" registration in `HKCU\...\CurrentVersion\Run`.
use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::os::windows::ffi::{OsStrExt, OsStringExt};

use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

/// Registry subkey for current-user login startup items.
const RUN_REG_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

/// Registry subkey where Task Manager and Settings record whether a startup item is allowed.
const APPROVED_REG_PATH: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";

/// Registry value name used for Ortho startup registration, in both subkeys.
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

/// Compares two registered commands the way Windows compares paths: ignoring letter case.
fn same_command(a: &OsStr, b: &OsStr) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// Whether a `StartupApproved` record leaves its item enabled.
///
/// Task Manager keeps 12 bytes there: the first is 2 or 6 for an enabled item and 3 when the
/// user disabled it (a timestamp follows). The format is undocumented, so only the low bit of
/// the first byte is read, and an empty record counts as enabled.
fn approval_allows(record: &[u8]) -> bool {
    record.first().is_none_or(|flag| flag & 1 == 0)
}

/// Returns `true` unless Task Manager or Settings has switched Ortho's startup item off.
///
/// A missing or unreadable record means the item was never switched off.
fn is_approved(hkcu: &RegKey) -> bool {
    let Ok(key) = hkcu.open_subkey(APPROVED_REG_PATH) else {
        return true;
    };
    match key.get_raw_value(RUN_VALUE_NAME) {
        Ok(value) => approval_allows(&value.bytes),
        Err(_) => true,
    }
}

/// Removes a "disabled" record left by Task Manager so that a fresh registration takes effect.
fn clear_disabled_record(hkcu: &RegKey) {
    let Ok(key) = hkcu.open_subkey_with_flags(APPROVED_REG_PATH, KEY_SET_VALUE) else {
        return;
    };
    if let Err(e) = key.delete_value(RUN_VALUE_NAME)
        && e.kind() != ErrorKind::NotFound
    {
        crate::log::line(&format!("toggle_startup: clearing StartupApproved failed: {e}"));
    }
}

/// Returns `true` if Ortho is registered under `HKCU\...\CurrentVersion\Run` for the current
/// executable (path compared without regard to case) and has not been switched off in
/// Task Manager.
#[must_use]
pub fn is_startup_enabled() -> bool {
    let Some(expected) = expected_startup_command() else {
        return false;
    };
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(run_key) = hkcu.open_subkey(RUN_REG_PATH) else {
        return false;
    };
    let registered = run_key
        .get_value::<OsString, _>(RUN_VALUE_NAME)
        .is_ok_and(|value| same_command(&value, &expected));
    registered && is_approved(&hkcu)
}

/// Toggles the `"Ortho"` startup entry in `HKCU\...\CurrentVersion\Run`.
///
/// Enabling also clears a "disabled" record left by Task Manager, otherwise the entry would
/// stay off after the click.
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
    } else if let Some(quoted) = expected_startup_command() {
        match run_key.set_value(RUN_VALUE_NAME, &quoted) {
            Ok(()) => clear_disabled_record(&hkcu),
            Err(e) => crate::log::line(&format!("toggle_startup: set_value failed: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_follows_the_first_byte_of_the_task_manager_record() {
        let record = |first: u8| [first, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert!(approval_allows(&record(0x02)));
        assert!(approval_allows(&record(0x06)));
        assert!(!approval_allows(&record(0x03)));
        assert!(!approval_allows(&record(0x07)));
        assert!(approval_allows(&[]));
    }

    #[test]
    fn registered_command_is_compared_without_regard_to_case() {
        let registered = OsString::from("\"c:\\tools\\ORTHOWM.exe\"");
        let expected = OsString::from("\"C:\\Tools\\orthowm.exe\"");
        assert!(same_command(&registered, &expected));
        assert!(!same_command(&registered, OsStr::new("\"C:\\Other\\orthowm.exe\"")));
    }
}
