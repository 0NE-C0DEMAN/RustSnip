use crate::capture::CaptureError;
use serde::Serialize;
use std::path::{Path, PathBuf};
use windows::core::{w, Interface, PCWSTR, PROPVARIANT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, PROPERTYKEY};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

pub const APP_USER_MODEL_ID: &str = "RustSnip.Desktop.v1";
pub const APP_DISPLAY_NAME: &str = "RustSnip";
pub const APP_DESCRIPTION: &str = "Fast native Windows screenshot capture and screen recording";
pub const APP_VERSION: &str = "1.0.0";
pub const UNINSTALL_REG_KEY: &str =
    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\RustSnip";

/// `PKEY_AppUserModel_ID` (`{9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}`, pid = 5).
const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: windows::core::GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

#[derive(Debug, Clone)]
pub struct InstallOptions {
    /// When set, installs/uninstalls entirely inside this isolated directory (never touches host).
    pub root_override: Option<PathBuf>,
    /// Optional explicit install directory override (leaves Start Menu & Desktop dirs untouched).
    pub install_dir_override: Option<PathBuf>,
    pub desktop_shortcut: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstallPlan {
    pub source_exe: PathBuf,
    pub install_dir: PathBuf,
    pub install_exe: PathBuf,
    pub start_menu_dir: PathBuf,
    pub start_menu_lnk: PathBuf,
    pub desktop_lnk: Option<PathBuf>,
    pub app_user_model_id: String,
    pub uninstall_registry_key: String,
    pub uninstall_display_name: String,
    pub uninstall_version: String,
    pub uninstall_command: String,
    pub isolated_root: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstallReport {
    pub action: String,
    pub dry_run: bool,
    pub copied_exe: bool,
    pub created_start_menu_lnk: bool,
    pub created_desktop_lnk: bool,
    pub registry_modified: bool,
    pub note: String,
    pub plan: InstallPlan,
}

#[derive(Debug, Clone, Serialize)]
pub struct UninstallReport {
    pub action: String,
    pub dry_run: bool,
    pub removed_start_menu_lnk: bool,
    pub removed_desktop_lnk: bool,
    pub removed_exe: bool,
    pub registry_modified: bool,
    pub note: String,
    pub plan: InstallPlan,
}

pub fn set_process_app_user_model_id() {
    use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(w!("RustSnip.Desktop.v1"));
    }
}

/// Computes deterministic per-user install paths without touching disk or registry.
pub fn build_install_plan(opts: &InstallOptions, source_exe: &Path) -> InstallPlan {
    let (install_dir, start_menu_dir, desktop_dir, isolated) = if let Some(root) =
        opts.root_override.as_ref()
    {
        (
            root.join("LocalAppData").join("Programs").join("RustSnip"),
            root.join("AppData")
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
            root.join("Desktop"),
            true,
        )
    } else {
        let local = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let roaming = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let user_profile = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        (
            local.join("Programs").join("RustSnip"),
            roaming
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
            user_profile.join("Desktop"),
            false,
        )
    };

    let install_dir = opts
        .install_dir_override
        .clone()
        .unwrap_or(install_dir);
    let install_exe = install_dir.join("RustSnip.exe");
    let start_menu_lnk = start_menu_dir.join("RustSnip.lnk");
    let desktop_lnk = if opts.desktop_shortcut {
        Some(desktop_dir.join("RustSnip.lnk"))
    } else {
        None
    };
    let uninstall_command = format!("\"{}\" --uninstall", install_exe.display());

    InstallPlan {
        source_exe: source_exe.to_path_buf(),
        install_dir,
        install_exe,
        start_menu_dir,
        start_menu_lnk,
        desktop_lnk,
        app_user_model_id: APP_USER_MODEL_ID.to_string(),
        uninstall_registry_key: UNINSTALL_REG_KEY.to_string(),
        uninstall_display_name: APP_DISPLAY_NAME.to_string(),
        uninstall_version: APP_VERSION.to_string(),
        uninstall_command,
        isolated_root: isolated,
    }
}

/// Creates a Windows `.lnk` shortcut with embedded `PKEY_AppUserModel_ID` so Windows Search
/// and Taskbar pinning group cleanly under the RustSnip icon. Zero registry writes.
pub fn create_shortcut_with_aumid(
    lnk_path: &Path,
    target_exe: &Path,
    working_dir: &Path,
    description: &str,
    aumid: &str,
) -> Result<(), CaptureError> {
    if let Some(parent) = lnk_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| CaptureError::Codec(format!("create shortcut dir failed: {e}")))?;
    }

    let to_wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let target_w = to_wide(&target_exe.to_string_lossy());
    let work_w = to_wide(&working_dir.to_string_lossy());
    let desc_w = to_wide(description);
    let lnk_w = to_wide(&lnk_path.to_string_lossy());
    let aumid_w = to_wide(aumid);

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| CaptureError::Win32(format!("CoCreateInstance ShellLink failed: {e}")))?;
        link.SetPath(PCWSTR(target_w.as_ptr()))
            .map_err(|e| CaptureError::Win32(format!("SetPath failed: {e}")))?;
        link.SetWorkingDirectory(PCWSTR(work_w.as_ptr()))
            .map_err(|e| CaptureError::Win32(format!("SetWorkingDirectory failed: {e}")))?;
        link.SetDescription(PCWSTR(desc_w.as_ptr()))
            .map_err(|e| CaptureError::Win32(format!("SetDescription failed: {e}")))?;
        link.SetIconLocation(PCWSTR(target_w.as_ptr()), 0)
            .map_err(|e| CaptureError::Win32(format!("SetIconLocation failed: {e}")))?;

        // Attach AppUserModelID via IPropertyStore using a VT_LPWSTR PROPVARIANT.
        let store: IPropertyStore = link
            .cast()
            .map_err(|e| CaptureError::Win32(format!("cast IPropertyStore failed: {e}")))?;
        let mut pv = PROPVARIANT::default();
        // Allocate COM task memory for VT_LPWSTR so PropVariantClear frees it cleanly.
        let bytes = aumid_w.len() * std::mem::size_of::<u16>();
        let buf = windows::Win32::System::Com::CoTaskMemAlloc(bytes) as *mut u16;
        if buf.is_null() {
            return Err(CaptureError::Win32("CoTaskMemAlloc failed for AUMID".into()));
        }
        std::ptr::copy_nonoverlapping(aumid_w.as_ptr(), buf, aumid_w.len());
        // Standard Windows x64 PROPVARIANT layout: vt (u16) at +0, pwszVal (*mut u16) at +8.
        let raw = &mut pv as *mut PROPVARIANT as *mut u8;
        let vt: u16 = windows::Win32::System::Variant::VT_LPWSTR.0;
        std::ptr::write_unaligned(raw as *mut u16, vt);
        std::ptr::write_unaligned(raw.add(8) as *mut *mut u16, buf);
        let set_res = store.SetValue(&PKEY_APP_USER_MODEL_ID, &pv);
        let _ = windows::Win32::System::Com::StructuredStorage::PropVariantClear(&mut pv);
        set_res.map_err(|e| CaptureError::Win32(format!("SetValue AppUserModelID failed: {e}")))?;
        store
            .Commit()
            .map_err(|e| CaptureError::Win32(format!("IPropertyStore::Commit failed: {e}")))?;

        let pf: IPersistFile = link
            .cast()
            .map_err(|e| CaptureError::Win32(format!("cast IPersistFile failed: {e}")))?;
        pf.Save(PCWSTR(lnk_w.as_ptr()), true)
            .map_err(|e| CaptureError::Win32(format!("IPersistFile::Save failed: {e}")))?;
    }
    Ok(())
}

pub fn execute_install(plan: &InstallPlan, opts: &InstallOptions) -> Result<InstallReport, CaptureError> {
    if opts.dry_run {
        return Ok(InstallReport {
            action: "install".into(),
            dry_run: true,
            copied_exe: false,
            created_start_menu_lnk: false,
            created_desktop_lnk: false,
            registry_modified: false,
            note: "Dry-run only. No files, shortcuts, or registry keys were modified.".into(),
            plan: plan.clone(),
        });
    }

    std::fs::create_dir_all(&plan.install_dir)
        .map_err(|e| CaptureError::Codec(format!("create install dir failed: {e}")))?;

    let same_file = std::fs::canonicalize(&plan.source_exe)
        .ok()
        .zip(std::fs::canonicalize(&plan.install_exe).ok())
        .map(|(a, b)| a == b)
        .unwrap_or(false);
    let copied_exe = if !same_file {
        std::fs::copy(&plan.source_exe, &plan.install_exe)
            .map_err(|e| CaptureError::Codec(format!("copy executable failed: {e}")))?;
        true
    } else {
        false
    };

    create_shortcut_with_aumid(
        &plan.start_menu_lnk,
        &plan.install_exe,
        &plan.install_dir,
        APP_DESCRIPTION,
        &plan.app_user_model_id,
    )?;

    let mut created_desktop_lnk = false;
    if let Some(desktop) = plan.desktop_lnk.as_ref() {
        create_shortcut_with_aumid(
            desktop,
            &plan.install_exe,
            &plan.install_dir,
            APP_DESCRIPTION,
            &plan.app_user_model_id,
        )?;
        created_desktop_lnk = true;
    }

    Ok(InstallReport {
        action: "install".into(),
        dry_run: false,
        copied_exe,
        created_start_menu_lnk: true,
        created_desktop_lnk,
        registry_modified: false,
        note: "Executable and Start Menu shortcut installed. Use Install-RustSnip.ps1 to register the Apps & Features uninstall entry.".into(),
        plan: plan.clone(),
    })
}

pub fn execute_uninstall(
    plan: &InstallPlan,
    opts: &InstallOptions,
) -> Result<UninstallReport, CaptureError> {
    if opts.dry_run {
        return Ok(UninstallReport {
            action: "uninstall".into(),
            dry_run: true,
            removed_start_menu_lnk: false,
            removed_desktop_lnk: false,
            removed_exe: false,
            registry_modified: false,
            note: "Dry-run only. No files, shortcuts, or registry keys were modified.".into(),
            plan: plan.clone(),
        });
    }

    let mut removed_start_menu_lnk = false;
    if plan.start_menu_lnk.exists() {
        std::fs::remove_file(&plan.start_menu_lnk)
            .map_err(|e| CaptureError::Codec(format!("remove Start Menu shortcut failed: {e}")))?;
        removed_start_menu_lnk = true;
    }

    let mut removed_desktop_lnk = false;
    let desktop_candidate = plan.desktop_lnk.clone().or_else(|| {
        if opts.root_override.is_some() {
            opts.root_override
                .as_ref()
                .map(|r| r.join("Desktop").join("RustSnip.lnk"))
        } else {
            std::env::var_os("USERPROFILE")
                .map(|p| PathBuf::from(p).join("Desktop").join("RustSnip.lnk"))
        }
    });
    if let Some(dp) = desktop_candidate {
        if dp.exists() {
            let _ = std::fs::remove_file(&dp);
            removed_desktop_lnk = true;
        }
    }

    let current_exe = std::env::current_exe().ok();
    let is_self = current_exe
        .as_ref()
        .and_then(|c| std::fs::canonicalize(c).ok())
        .zip(std::fs::canonicalize(&plan.install_exe).ok())
        .map(|(a, b)| a == b)
        .unwrap_or(false);

    let mut removed_exe = false;
    if plan.install_exe.exists() && !is_self {
        std::fs::remove_file(&plan.install_exe)
            .map_err(|e| CaptureError::Codec(format!("remove executable failed: {e}")))?;
        removed_exe = true;
        let _ = std::fs::remove_dir(&plan.install_dir);
    }

    let note = if is_self {
        "Shortcuts removed. Run Install-RustSnip.ps1 -Uninstall or delete the folder after closing to remove the running executable.".to_string()
    } else {
        "Shortcuts and installed executable removed. Use Install-RustSnip.ps1 -Uninstall to also remove the Apps & Features entry.".to_string()
    };

    Ok(UninstallReport {
        action: "uninstall".into(),
        dry_run: false,
        removed_start_menu_lnk,
        removed_desktop_lnk,
        removed_exe,
        registry_modified: false,
        note,
        plan: plan.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_and_uninstall_round_trip_inside_isolated_temp_root() {
        let tmp_root = std::env::temp_dir().join(format!(
            "rustsnip_install_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let fake_src = tmp_root.join("source").join("RustSnip.exe");
        std::fs::create_dir_all(fake_src.parent().unwrap()).unwrap();
        std::fs::write(&fake_src, b"MZ-TEST-PAYLOAD").unwrap();

        let opts = InstallOptions {
            root_override: Some(tmp_root.clone()),
            install_dir_override: None,
            desktop_shortcut: true,
            dry_run: true,
        };
        let plan = build_install_plan(&opts, &fake_src);
        assert!(plan.isolated_root);
        assert!(plan.start_menu_lnk.ends_with("RustSnip.lnk"));
        assert!(plan.desktop_lnk.as_ref().unwrap().ends_with("RustSnip.lnk"));
        assert_eq!(plan.app_user_model_id, APP_USER_MODEL_ID);

        // Dry run creates zero files.
        let dry = execute_install(&plan, &opts).expect("dry install");
        assert!(dry.dry_run && !dry.copied_exe && !dry.registry_modified);
        assert!(!plan.install_exe.exists());
        assert!(!plan.start_menu_lnk.exists());

        // Real isolated install inside temp root copies exe + creates valid .lnk shortcuts.
        let live_opts = InstallOptions {
            dry_run: false,
            ..opts.clone()
        };
        let inst = execute_install(&plan, &live_opts).expect("isolated install");
        assert!(inst.copied_exe && inst.created_start_menu_lnk && inst.created_desktop_lnk);
        assert!(!inst.registry_modified);
        assert_eq!(std::fs::read(&plan.install_exe).unwrap(), b"MZ-TEST-PAYLOAD");
        assert!(std::fs::metadata(&plan.start_menu_lnk).unwrap().len() > 200);
        assert!(std::fs::metadata(plan.desktop_lnk.as_ref().unwrap()).unwrap().len() > 200);

        // Verify .lnk file contains AppUserModelID string (UTF-16LE inside serialized PropertyStore).
        let lnk_bytes = std::fs::read(&plan.start_menu_lnk).unwrap();
        let needle: Vec<u8> = APP_USER_MODEL_ID
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        assert!(
            lnk_bytes.windows(needle.len()).any(|w| w == needle.as_slice()),
            "Start Menu .lnk must embed PKEY_AppUserModel_ID"
        );

        // Isolated uninstall removes shortcuts + exe cleanly.
        let uninst = execute_uninstall(&plan, &live_opts).expect("isolated uninstall");
        assert!(uninst.removed_start_menu_lnk && uninst.removed_desktop_lnk && uninst.removed_exe);
        assert!(!plan.start_menu_lnk.exists());
        assert!(!plan.install_exe.exists());

        // Also verify custom install_dir_override leaves Start Menu/Desktop dirs untouched.
        let custom_dir = tmp_root.join("CustomPrograms").join("RS");
        let custom_opts = InstallOptions {
            install_dir_override: Some(custom_dir.clone()),
            ..live_opts.clone()
        };
        let custom_plan = build_install_plan(&custom_opts, &fake_src);
        assert_eq!(custom_plan.install_dir, custom_dir);
        assert_eq!(custom_plan.start_menu_lnk, plan.start_menu_lnk);

        let _ = std::fs::remove_dir_all(&tmp_root);
    }
}
