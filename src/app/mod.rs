pub mod clipboard;
pub mod config;
pub mod diagnostics;
pub mod hotkey_hook;
pub mod installer;
pub mod startup;
pub mod tray;

pub use clipboard::{
    copy_dib_only_to_clipboard_hwnd, copy_dib_only_to_clipboard_hwnd_ex,
    copy_file_drop_to_clipboard_hwnd, copy_image_to_clipboard, copy_image_to_clipboard_hwnd,
    copy_text_to_clipboard, copy_text_to_clipboard_hwnd, inspect_clipboard_file_drop,
    inspect_clipboard_image_sizes, try_upgrade_clipboard_png,
};
pub use config::AppConfig;
pub use diagnostics::handle_cli;
pub use hotkey_hook::{
    ChordAction, ChordDecision, ChordState, HotkeyHook, WM_HOTKEY_CHORD_FULLSCREEN,
    WM_HOTKEY_CHORD_SNIP, WM_INSTANT_FULLSCREEN,
};
pub use installer::{
    build_install_plan, execute_install, execute_uninstall, set_process_app_user_model_id,
    InstallOptions, InstallPlan, InstallReport, UninstallReport, APP_USER_MODEL_ID,
};
pub use startup::{
    build_startup_report, disable_startup, enable_startup, format_startup_command,
    is_startup_enabled, StartupReport, RUN_SUBKEY, RUN_VALUE_NAME,
};
pub use tray::{
    current_process_memory_bytes, run_tray_daemon, run_tray_daemon_with_ui,
    run_tray_editor_cycle_probe,
};
