#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use rustsnip::app::{handle_cli, run_tray_daemon_with_ui, set_process_app_user_model_id};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

fn main() {
    // Enable Per-Monitor V2 DPI awareness before any window/monitor query.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    // Bind process identity to the Start Menu shortcut's AppUserModelID for Taskbar pinning.
    set_process_app_user_model_id();

    let args: Vec<String> = std::env::args().collect();
    match handle_cli(&args) {
        Ok(true) => return,
        Ok(false) => {}
        Err(err) => {
            eprintln!("RustSnip error: {err}");
            std::process::exit(1);
        }
    }

    let start_in_tray = args.iter().any(|a| a == "--tray");
    let res = run_tray_daemon_with_ui(None, !start_in_tray);
    rustsnip::ui::shutdown_shared_gpu();
    if let Err(err) = res {
        eprintln!("RustSnip daemon error: {err}");
        std::process::exit(1);
    }
}
