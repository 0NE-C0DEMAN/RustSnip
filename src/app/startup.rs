use crate::capture::CaptureError;
use serde::Serialize;
use std::path::Path;
use windows::core::w;
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_SZ,
};

pub const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE_NAME: &str = "RustSnip";

#[derive(Debug, Clone, Serialize)]
pub struct StartupReport {
    pub action: String,
    pub key: String,
    pub value_name: String,
    pub command: String,
    pub enabled: bool,
    pub dry_run: bool,
    pub registry_modified: bool,
}

/// Formats the exact startup command written to `HKCU\...\Run\RustSnip`.
pub fn format_startup_command(exe_path: &Path) -> String {
    let raw = exe_path.to_string_lossy().replace('/', "\\");
    let clean = raw.strip_prefix("\\\\?\\").unwrap_or(&raw);
    let trimmed = clean.trim().trim_matches('"');
    format!("\"{trimmed}\" --tray")
}

/// Strictly read-only check whether `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\RustSnip` exists.
pub fn is_startup_enabled() -> bool {
    let mut size: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            w!("RustSnip"),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    };
    status.is_ok() && size > 0
}

pub fn build_startup_report(
    action: &str,
    exe_path: &Path,
    enabled: bool,
    dry_run: bool,
    registry_modified: bool,
) -> StartupReport {
    StartupReport {
        action: action.to_string(),
        key: format!(r"HKCU\{RUN_SUBKEY}"),
        value_name: RUN_VALUE_NAME.to_string(),
        command: format_startup_command(exe_path),
        enabled,
        dry_run,
        registry_modified,
    }
}

/// Enables opt-in startup ONLY under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\RustSnip`.
pub fn enable_startup(exe_path: &Path) -> Result<StartupReport, CaptureError> {
    let cmd = format_startup_command(exe_path);
    let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = unsafe {
        std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * std::mem::size_of::<u16>())
    };
    unsafe {
        let mut hkey = HKEY::default();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if status.is_err() {
            return Err(CaptureError::Win32(format!("RegOpenKeyExW failed: {status:?}")));
        }
        let set_status = RegSetValueExW(hkey, w!("RustSnip"), 0, REG_SZ, Some(bytes));
        let _ = RegCloseKey(hkey);
        if set_status.is_err() {
            return Err(CaptureError::Win32(format!("RegSetValueExW failed: {set_status:?}")));
        }
    }
    Ok(build_startup_report("enable_startup", exe_path, true, false, true))
}

/// Removes ONLY `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\RustSnip`.
pub fn disable_startup(exe_path: &Path) -> Result<StartupReport, CaptureError> {
    unsafe {
        let mut hkey = HKEY::default();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if status.is_err() {
            return Err(CaptureError::Win32(format!("RegOpenKeyExW failed: {status:?}")));
        }
        let del_status = RegDeleteValueW(hkey, w!("RustSnip"));
        let _ = RegCloseKey(hkey);
        if del_status.is_err() && del_status != ERROR_FILE_NOT_FOUND {
            return Err(CaptureError::Win32(format!("RegDeleteValueW failed: {del_status:?}")));
        }
    }
    Ok(build_startup_report("disable_startup", exe_path, false, false, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_command_quotes_exe_and_passes_tray_flag() {
        let cmd = format_startup_command(Path::new(r"C:\Users\Ada\AppData\Local\Programs\RustSnip\RustSnip.exe"));
        assert_eq!(cmd, r#""C:\Users\Ada\AppData\Local\Programs\RustSnip\RustSnip.exe" --tray"#);

        let spaced = format_startup_command(Path::new(r"\\?\D:/My Apps/RustSnip/RustSnip.exe"));
        assert_eq!(spaced, r#""D:\My Apps\RustSnip\RustSnip.exe" --tray"#);

        let dry = build_startup_report("enable_startup", Path::new(r"C:\RustSnip.exe"), true, true, false);
        assert!(dry.dry_run && !dry.registry_modified);
        assert_eq!(dry.key, r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run");
        assert_eq!(dry.value_name, "RustSnip");
    }
}
