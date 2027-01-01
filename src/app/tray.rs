use super::clipboard::{
    copy_dib_only_to_clipboard_hwnd, copy_dib_only_to_clipboard_hwnd_ex,
    copy_file_drop_to_clipboard_hwnd, copy_image_to_clipboard_hwnd, copy_text_to_clipboard_hwnd,
    try_upgrade_clipboard_png,
};
use super::config::AppConfig;
use super::hotkey_hook::{
    HotkeyHook, WM_HOTKEY_CHORD_FULLSCREEN, WM_HOTKEY_CHORD_SNIP,
};
use super::startup::{disable_startup, enable_startup, is_startup_enabled};
use crate::capture::{
    encode_capture_bytes, encode_png_bytes, CaptureDelay, CaptureError, CaptureFormat,
    CaptureMediaMode, CaptureMode, DxgiSession, FrameBuffer, MonitorInfo, RectI, ThemeMode,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use crate::record::{generate_recording_filename, RecordConfig, RecordingSession};
use crate::ui::{
    build_sample_annotations, build_sample_editor_frame, create_editor_window,
    load_tray_icon_for_dpi, run_capture_overlay, run_recording_countdown, run_recording_pill_loop,
    show_saved_recording_toast, EditorCallbacks, EditorConfigSnapshot, EditorHandle,
    OverlayOutcome, OverlaySessionParams, Palette, SavedToastAction,
};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_WIN, VK_SPACE,
};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowExW, GetCursorPos, GetMessageW, KillTimer,
    PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, SetTimer, TrackPopupMenu,
    TranslateMessage, HMENU, HWND_MESSAGE, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP,
    WM_RBUTTONUP, WM_TIMER, WM_USER, WNDCLASSW,
};

const TRAY_ICON_ID: u32 = 1;
const WM_TRAYICON: u32 = WM_USER + 42;
const WM_START_CAPTURE: u32 = WM_USER + 43;
const WM_SHOW_EDITOR: u32 = WM_USER + 44;
const WM_BG_SAVE_FAILED: u32 = WM_USER + 45;
const HOTKEY_ID: i32 = 1;
const HOTKEY_FULLSCREEN_ID: i32 = 2;
const HOTKEY_SNIP_CTRL_ALT_S: i32 = 3;
const HOTKEY_FULLSCREEN_CTRL_ALT_F: i32 = 4;
const VK_S_KEY: u32 = b'S' as u32;
const VK_F_KEY: u32 = b'F' as u32;
const PROBE_TIMER_ID: usize = 7;
const DELAY_TIMER_ID: usize = 8;
const TIP_TIMER_ID: usize = 9;

const CMD_CAPTURE: usize = 200;
const CMD_RECORD: usize = 202;
const CMD_OPEN_EDITOR: usize = 201;
const CMD_MODE_RECT: usize = 210;
const CMD_MODE_WIN: usize = 211;
const CMD_MODE_FULL: usize = 212;
const CMD_MODE_FREE: usize = 213;
const CMD_DELAY_0: usize = 220;
const CMD_DELAY_3: usize = 221;
const CMD_DELAY_5: usize = 222;
const CMD_DELAY_10: usize = 223;
const CMD_THEME_SYS: usize = 230;
const CMD_THEME_DARK: usize = 231;
const CMD_THEME_LIGHT: usize = 232;
const CMD_OPEN_FOLDER: usize = 240;
const CMD_SETTINGS: usize = 241;
const CMD_QUIT: usize = 299;

struct SingleInstanceGuard(HANDLE);
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if self.0 .0 != 0 {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

/// Deferred tray actions executed strictly outside any `RefCell` borrow.
enum TrayAction {
    None,
    ScheduleCapture,
    ExecuteCaptureNow,
    InstantFullscreen,
    ShowMenu,
    ShowEditor,
}

struct TrayState {
    hwnd: HWND,
    config: AppConfig,
    dxgi: DxgiSession,
    editor: Option<EditorHandle>,
    capturing: Cell<bool>,
    pending_media_override: Option<CaptureMediaMode>,
    pending_post_hide_fresh: bool,
    last_fullscreen_at: Option<Instant>,
    countdown_remaining: u32,
    probe_exit: bool,
    probe_memory: Option<(u64, u64)>,
}

/// Monotonic counter so rapid Editor strokes skip stale background PNG encodes.
static ASYNC_COPY_GEN: AtomicU64 = AtomicU64::new(0);
static SAVE_SEQ: AtomicU64 = AtomicU64::new(0);

struct EditPngJob {
    gen: u64,
    seq: u32,
    owner_raw: isize,
    frame: FrameBuffer,
}

/// Single lazily-spawned latest-wins worker for Editor background PNG clipboard upgrades.
fn enqueue_edit_png_job(job: EditPngJob) {
    static WORKER: OnceLock<Arc<(Mutex<Option<EditPngJob>>, Condvar)>> = OnceLock::new();
    let shared = WORKER.get_or_init(|| {
        let pair = Arc::new((Mutex::new(None::<EditPngJob>), Condvar::new()));
        let bg = Arc::clone(&pair);
        let _ = std::thread::Builder::new()
            .name("rustsnip-edit-png".into())
            .spawn(move || {
                loop {
                    let next_job = {
                        let Ok(mut guard) = bg.0.lock() else {
                            return;
                        };
                        while guard.is_none() {
                            guard = match bg.1.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        guard.take()
                    };
                    if let Some(j) = next_job {
                        if ASYNC_COPY_GEN.load(Ordering::Relaxed) != j.gen {
                            continue;
                        }
                        if let Ok(png) = encode_png_bytes(&j.frame) {
                            if ASYNC_COPY_GEN.load(Ordering::Relaxed) == j.gen {
                                let _ = try_upgrade_clipboard_png(
                                    Some(HWND(j.owner_raw)),
                                    &png,
                                    j.seq,
                                );
                            }
                        }
                    }
                }
            });
        pair
    });
    if let Ok(mut slot) = shared.0.lock() {
        *slot = Some(job);
        shared.1.notify_one();
    }
}

/// Builds a collision-safe screenshot filename (appends counter when rapid captures share the same ms).
fn unique_capture_path(save_dir: &std::path::Path, format: CaptureFormat) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let ext = format.extension();
    let first = save_dir.join(format!("RustSnip_{ts}.{ext}"));
    if !first.exists() {
        return first;
    }
    let n = SAVE_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    save_dir.join(format!("RustSnip_{ts}_{n}.{ext}"))
}

fn config_to_snapshot(cfg: &AppConfig) -> EditorConfigSnapshot {
    EditorConfigSnapshot {
        media_mode: cfg.default_media_mode,
        capture_mode: cfg.default_mode,
        delay: cfg.default_delay,
        theme: cfg.theme,
        default_format: cfg.default_format,
        auto_copy: cfg.auto_copy,
        auto_save: cfg.auto_save,
        save_dir: cfg.save_dir.clone(),
        open_editor_after_capture: cfg.open_editor_after_capture,
        start_with_windows: is_startup_enabled(),
        hotkey_label: cfg.hotkey_label(),
    }
}

fn apply_snapshot_to_config(cfg: &mut AppConfig, snap: &EditorConfigSnapshot) {
    cfg.default_media_mode = snap.media_mode;
    cfg.default_mode = snap.capture_mode;
    cfg.default_delay = snap.delay;
    cfg.theme = snap.theme;
    cfg.default_format = snap.default_format;
    cfg.auto_copy = snap.auto_copy;
    cfg.auto_save = snap.auto_save;
    cfg.save_dir = snap.save_dir.clone();
    cfg.open_editor_after_capture = snap.open_editor_after_capture;
}

fn update_tray_tooltip(hwnd: HWND, text: &str) {
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid.uFlags = NIF_TIP;
    for (dst, ch) in nid.szTip.iter_mut().zip(text.encode_utf16()) {
        *dst = ch;
    }
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

/// Shows a short-lived tray tooltip status, then restores the default hotkey tooltip.
fn show_transient_tray_tooltip(hwnd: HWND, text: &str) {
    update_tray_tooltip(hwnd, text);
    unsafe {
        let _ = SetTimer(hwnd, TIP_TIMER_ID, 2200, None);
    }
}

/// Runs the resident RustSnip system tray daemon silently (used by `--tray` and probes).
pub fn run_tray_daemon(probe_ms: Option<u32>) -> Result<Option<(u64, u64)>, CaptureError> {
    run_tray_daemon_with_ui(probe_ms, false)
}

/// Runs the resident RustSnip system tray daemon, optionally opening the Main Editor on start
/// and bringing an existing instance's Main Editor to the foreground when re-launched.
pub fn run_tray_daemon_with_ui(
    probe_ms: Option<u32>,
    show_editor_on_start: bool,
) -> Result<Option<(u64, u64)>, CaptureError> {
    let mutex_name = if probe_ms.is_some() {
        w!("Local\\RustSnip_Probe_SingleInstance")
    } else {
        w!("Local\\RustSnip_SingleInstance_v1")
    };
    let _guard = unsafe {
        let h = CreateMutexW(None, true, mutex_name)
            .map_err(|e| CaptureError::Win32(format!("CreateMutexW failed: {e}")))?;
        if GetLastError().0 == 183 {
            if show_editor_on_start {
                let existing = FindWindowExW(HWND_MESSAGE, None, w!("RustSnipTrayWindow"), None);
                if existing.0 != 0 {
                    let _ = PostMessageW(existing, WM_SHOW_EDITOR, WPARAM(0), LPARAM(0));
                }
            }
            return Ok(None);
        }
        SingleInstanceGuard(h)
    };

    let config = AppConfig::load();
    let dxgi = DxgiSession::prewarm()?;
    // Trim cold driver-init pages immediately so idle tray WorkingSet stays well below 20 MB.
    unsafe {
        let _ = windows::Win32::System::ProcessStatus::K32EmptyWorkingSet(
            windows::Win32::System::Threading::GetCurrentProcess(),
        );
    }

    let class_name = w!("RustSnipTrayWindow");
    let hinstance: HINSTANCE = unsafe {
        GetModuleHandleW(None)
            .map_err(|e| CaptureError::Win32(format!("GetModuleHandleW failed: {e}")))?
            .into()
    };

    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_wndproc),
            hInstance: hinstance,
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }

    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            class_name,
            w!("RustSnip"),
            Default::default(),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            hinstance,
            None,
        )
    };
    if hwnd.0 == 0 {
        return Err(CaptureError::Win32("CreateWindowExW tray failed".into()));
    }

    let dpi = unsafe {
        let d = windows::Win32::UI::HiDpi::GetDpiForSystem();
        if d == 0 { 96 } else { d }
    };
    let icon = load_tray_icon_for_dpi(dpi);
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAYICON;
    nid.hIcon = icon;
    let tip = config.tray_tooltip();
    for (dst, ch) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
        *dst = ch;
    }

    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        // Register kernel-level RegisterHotKey shortcuts (zero registry writes, zero Win+Shift+S/PrtSc hijacks).
        let _ = RegisterHotKey(
            hwnd,
            HOTKEY_ID,
            HOT_KEY_MODIFIERS(config.hotkey_modifiers | MOD_NOREPEAT.0),
            config.hotkey_vk,
        );
        let _ = RegisterHotKey(
            hwnd,
            HOTKEY_FULLSCREEN_ID,
            HOT_KEY_MODIFIERS(MOD_WIN.0 | MOD_ALT.0 | MOD_NOREPEAT.0),
            VK_SPACE.0 as u32,
        );
        let cas_ok = RegisterHotKey(
            hwnd,
            HOTKEY_SNIP_CTRL_ALT_S,
            HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0 | MOD_NOREPEAT.0),
            VK_S_KEY,
        )
        .is_ok();
        let caf_ok = RegisterHotKey(
            hwnd,
            HOTKEY_FULLSCREEN_CTRL_ALT_F,
            HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0 | MOD_NOREPEAT.0),
            VK_F_KEY,
        )
        .is_ok();
        if !cas_ok || !caf_ok {
            let msg = match (cas_ok, caf_ok) {
                (false, false) => "RustSnip: Ctrl+Alt+S/F in use, use Win+Alt",
                (false, true) => "RustSnip: Ctrl+Alt+S in use, use Win+Alt",
                _ => "RustSnip: Ctrl+Alt+F in use, use Win+Alt+Space",
            };
            show_transient_tray_tooltip(hwnd, msg);
        }
        if let Some(ms) = probe_ms {
            let _ = SetTimer(hwnd, PROBE_TIMER_ID, ms.max(100), None);
        }
    }

    // Global Win+Alt chord hook (Win+Alt snip, Win+Alt+Space instant fullscreen).
    // Probe runs use a separate mutex and may overlap the resident tray, so they skip it.
    let hotkey_hook = if probe_ms.is_none() {
        HotkeyHook::install(hwnd).ok()
    } else {
        None
    };

    let state = Rc::new(RefCell::new(TrayState {
        hwnd,
        config,
        dxgi,
        editor: None,
        capturing: Cell::new(false),
        pending_media_override: None,
        pending_post_hide_fresh: false,
        last_fullscreen_at: None,
        countdown_remaining: 0,
        probe_exit: false,
        probe_memory: None,
    }));

    let ptr = Rc::into_raw(state.clone());
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            ptr as isize,
        );
        if show_editor_on_start {
            let _ = PostMessageW(hwnd, WM_SHOW_EDITOR, WPARAM(0), LPARAM(0));
        }
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if state.borrow().probe_exit {
                break;
            }
        }
        let _ = KillTimer(hwnd, DELAY_TIMER_ID);
        let editor_opt = state.borrow_mut().editor.take();
        if let Some(ed) = editor_opt {
            ed.destroy();
        }
        drop(hotkey_hook);
        let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
        let _ = UnregisterHotKey(hwnd, HOTKEY_FULLSCREEN_ID);
        let _ = UnregisterHotKey(hwnd, HOTKEY_SNIP_CTRL_ALT_S);
        let _ = UnregisterHotKey(hwnd, HOTKEY_FULLSCREEN_CTRL_ALT_F);
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        if icon.0 != 0 {
            let _ = DestroyIcon(icon);
        }
        let raw = windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            0,
        );
        if raw != 0 {
            drop(Rc::from_raw(raw as *const RefCell<TrayState>));
        }
        let _ = DestroyWindow(hwnd);
    }

    let mem = state.borrow().probe_memory;
    crate::ui::shutdown_shared_gpu();
    Ok(mem)
}

/// Probes cold tray idle RAM, opens + renders the Main Editor, then hides it and measures
/// post-hide idle RAM after GPU surface release & working-set trim.
pub fn run_tray_editor_cycle_probe(wait_ms: u32) -> Result<(u64, u64, u64, u64, u64, u64), CaptureError> {
    let config = AppConfig::load();
    let _dxgi = DxgiSession::prewarm()?;
    unsafe {
        let _ = windows::Win32::System::ProcessStatus::K32EmptyWorkingSet(
            windows::Win32::System::Threading::GetCurrentProcess(),
        );
    }
    // Measure cold idle tray-equivalent baseline before creating Editor.
    std::thread::sleep(std::time::Duration::from_millis(200));
    let (cold_priv, cold_ws) = current_process_memory_bytes();

    let pal = Palette::resolve(config.theme);
    let sample = build_sample_editor_frame(960, 520, pal);
    let scene = build_sample_annotations();
    let handle = create_editor_window(
        config_to_snapshot(&config),
        Some(sample),
        Some(scene),
        EditorCallbacks::default(),
        false,
        None,
    )?;
    handle.show();
    handle.force_paint();
    std::thread::sleep(std::time::Duration::from_millis(120));
    let (peak_priv, peak_ws) = current_process_memory_bytes();

    handle.hide();
    // Allow DWM & driver to reclaim released swapchain buffers.
    std::thread::sleep(std::time::Duration::from_millis(wait_ms.max(250) as u64));
    let (post_priv, post_ws) = current_process_memory_bytes();
    handle.destroy();
    crate::ui::shutdown_shared_gpu();
    Ok((cold_priv, cold_ws, peak_priv, peak_ws, post_priv, post_ws))
}

pub fn current_process_memory_bytes() -> (u64, u64) {
    use windows::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
            pmc.cb,
        )
        .as_bool()
        {
            (pmc.PrivateUsage as u64, pmc.WorkingSetSize as u64)
        } else {
            (0, 0)
        }
    }
}

fn ensure_editor(state_rc: &Rc<RefCell<TrayState>>) -> Option<EditorHandle> {
    let existing = state_rc.try_borrow().ok().and_then(|s| s.editor.clone());
    if let Some(ed) = existing {
        return Some(ed);
    }

    let (tray_hwnd, snap) = {
        let Ok(s) = state_rc.try_borrow() else {
            return None;
        };
        (s.hwnd, config_to_snapshot(&s.config))
    };

    let state_weak_new = Rc::downgrade(state_rc);
    let state_weak_cfg = Rc::downgrade(state_rc);
    let callbacks = EditorCallbacks {
        on_new_capture: Some(Box::new(move |mode, media, delay| {
            // Sync mode & delay from Editor toolbar before triggering capture so "+ New" always
            // honors the user's selected capture mode (e.g. Rectangle area selection).
            if let Some(rc) = state_weak_new.upgrade() {
                if let Ok(mut s) = rc.try_borrow_mut() {
                    s.config.default_mode = mode;
                    s.config.default_delay = delay;
                    let _ = s.config.save();
                }
            }
            // Post cleanly to tray HWND so editor wndproc unwinds before modal capture.
            let flag = if media == CaptureMediaMode::Video { 1usize } else { 0usize };
            unsafe {
                let _ = PostMessageW(tray_hwnd, WM_START_CAPTURE, WPARAM(flag), LPARAM(1));
            }
        })),
        on_copy_image: Some(Box::new(|editor_hwnd, frame| {
            let png = encode_png_bytes(frame)?;
            copy_image_to_clipboard_hwnd(Some(editor_hwnd), frame, &png)
        })),
        on_copy_image_async: Some(Box::new(|editor_hwnd, frame| {
            // Overwrite active clipboard immediately for Ctrl+V while excluding automatic live-edit
            // refreshes from Win+V Clipboard History so drawing strokes never clutter history.
            let seq = copy_dib_only_to_clipboard_hwnd_ex(Some(editor_hwnd), &frame, false)?;
            let gen = ASYNC_COPY_GEN.fetch_add(1, Ordering::Relaxed) + 1;
            enqueue_edit_png_job(EditPngJob {
                gen,
                seq,
                owner_raw: editor_hwnd.0,
                frame,
            });
            Ok(())
        })),
        on_copy_text: Some(Box::new(|editor_hwnd, text| {
            copy_text_to_clipboard_hwnd(Some(editor_hwnd), text)
        })),
        on_settings_changed: Some(Box::new(move |snap| {
            if let Some(rc) = state_weak_cfg.upgrade() {
                if let Ok(mut s) = rc.try_borrow_mut() {
                    apply_snapshot_to_config(&mut s.config, snap);
                    let _ = s.config.save();
                }
            }
        })),
        on_toggle_startup: Some(Box::new(|enable| {
            let exe = std::env::current_exe()
                .map_err(|e| CaptureError::Win32(format!("current_exe failed: {e}")))?;
            if enable {
                enable_startup(&exe).map(|r| r.enabled)
            } else {
                disable_startup(&exe).map(|r| r.enabled)
            }
        })),
        on_open_folder: Some(Box::new(move |dir| {
            open_screenshots_folder(tray_hwnd, dir);
        })),
    };

    let handle = create_editor_window(snap, None, None, callbacks, false, None).ok()?;
    if let Ok(mut s) = state_rc.try_borrow_mut() {
        s.editor = Some(handle.clone());
    }
    Some(handle)
}

fn open_screenshots_folder(owner: HWND, dir: &PathBuf) {
    let _ = std::fs::create_dir_all(dir);
    let wide: Vec<u16> = dir
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = ShellExecuteW(
            owner,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        );
    }
}

fn open_file_default(owner: HWND, path: &std::path::Path) {
    let wide: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = ShellExecuteW(
            owner,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        );
    }
}

fn reveal_file_in_explorer(owner: HWND, path: &std::path::Path) {
    // SHOpenFolderAndSelectItems requires STA COM on the calling thread.
    let com_ok = unsafe {
        windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        )
    }
    .is_ok();

    let wide: Vec<u16> = path
        .to_string_lossy()
        .replace('/', "\\")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let opened = unsafe {
        let pidl = windows::Win32::UI::Shell::ILCreateFromPathW(PCWSTR(wide.as_ptr()));
        if !pidl.is_null() {
            let ok = windows::Win32::UI::Shell::SHOpenFolderAndSelectItems(pidl, None, 0).is_ok();
            windows::Win32::UI::Shell::ILFree(Some(pidl));
            ok
        } else {
            false
        }
    };
    if !opened {
        if let Some(parent) = path.parent() {
            open_screenshots_folder(owner, &parent.to_path_buf());
        }
    }
    if com_ok {
        unsafe { windows::Win32::System::Com::CoUninitialize() };
    }
}

fn run_video_recording_flow(
    tray_hwnd: HWND,
    region: RectI,
    monitors: &[MonitorInfo],
    config: &AppConfig,
) {
    let base_tip = config.tray_tooltip();
    let Ok(proceed) = run_recording_countdown(region, monitors, config.theme) else {
        show_transient_tray_tooltip(tray_hwnd, "RustSnip: recording cancelled");
        return;
    };
    if !proceed {
        update_tray_tooltip(tray_hwnd, &base_tip);
        return;
    }

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let out_path = config
        .recordings_dir
        .join(generate_recording_filename(now_secs));
    let rec_cfg = RecordConfig::new(region, out_path);

    let session = match RecordingSession::start(rec_cfg) {
        Ok(s) => s,
        Err(e) => {
            update_tray_tooltip(tray_hwnd, &format!("RustSnip: record failed: {e}"));
            return;
        }
    };
    let handle = session.handle();
    let _ = run_recording_pill_loop(region, monitors, config.theme, handle);
    let stats = match session.finish() {
        Ok(st) => st,
        Err(e) => {
            update_tray_tooltip(tray_hwnd, &format!("RustSnip: save failed: {e}"));
            return;
        }
    };

    let _ = copy_file_drop_to_clipboard_hwnd(Some(tray_hwnd), &stats.output_path);
    show_transient_tray_tooltip(tray_hwnd, "RustSnip: recording saved");

    // Display the saved toast on a detached UI thread so tray capture stays immediately responsive.
    let saved_path = stats.output_path;
    let mons = monitors.to_vec();
    let theme = config.theme;
    let _ = std::thread::Builder::new()
        .name("rustsnip-saved-toast".into())
        .spawn(move || {
            if let Ok(action) = show_saved_recording_toast(&saved_path, &mons, theme) {
                match action {
                    SavedToastAction::Open => open_file_default(HWND(0), &saved_path),
                    SavedToastAction::Reveal => reveal_file_in_explorer(HWND(0), &saved_path),
                    SavedToastAction::Dismiss => {}
                }
            }
        });
}

/// Schedules a capture using a non-blocking Win32 `SetTimer` when delay > 0 so the tray
/// remains 100% responsive during 3s/5s/10s countdowns.
fn schedule_capture(state_rc: &Rc<RefCell<TrayState>>) {
    let (hwnd, delay_secs, default_tip, already_counting) = {
        let Ok(mut s) = state_rc.try_borrow_mut() else {
            return;
        };
        if s.capturing.get() {
            return;
        }
        if s.countdown_remaining > 0 {
            // Second click/hotkey during countdown cancels it cleanly and clears any mode override.
            s.countdown_remaining = 0;
            s.pending_media_override = None;
            (s.hwnd, 0, s.config.tray_tooltip(), true)
        } else {
            let secs = s.config.default_delay.seconds();
            if secs > 0 {
                s.countdown_remaining = secs;
            }
            (s.hwnd, secs, s.config.tray_tooltip(), false)
        }
    };

    if already_counting {
        unsafe {
            let _ = KillTimer(hwnd, DELAY_TIMER_ID);
        }
        update_tray_tooltip(hwnd, &default_tip);
        return;
    }

    if delay_secs == 0 {
        execute_capture_now(state_rc);
    } else {
        update_tray_tooltip(hwnd, &format!("RustSnip: capturing in {delay_secs}s..."));
        unsafe {
            let _ = SetTimer(hwnd, DELAY_TIMER_ID, 1000, None);
        }
    }
}

struct CaptureSession {
    tray_hwnd: HWND,
    config: AppConfig,
    needs_fresh: bool,
}

/// Starts a capture exclusively: hides any visible Editor, flushes DWM so it is absent
/// from the next DXGI composite, and returns the captured settings snapshot.
fn begin_capture_session(state_rc: &Rc<RefCell<TrayState>>) -> Option<CaptureSession> {
    let (tray_hwnd, config, editor, post_hide) = {
        let Ok(mut s) = state_rc.try_borrow_mut() else {
            return None;
        };
        if s.capturing.get() {
            return None;
        }
        s.capturing.set(true);
        let post_hide = std::mem::take(&mut s.pending_post_hide_fresh);
        (s.hwnd, s.config.clone(), s.editor.clone(), post_hide)
    };
    let mut needs_fresh = post_hide;
    if let Some(ed) = editor.as_ref() {
        if ed.is_visible() {
            ed.hide();
            needs_fresh = true;
        }
    }
    if needs_fresh {
        unsafe {
            let _ = DwmFlush();
            let _ = DwmFlush();
        }
    }
    Some(CaptureSession {
        tray_hwnd,
        config,
        needs_fresh,
    })
}

fn grab_desktop_frame(
    state_rc: &Rc<RefCell<TrayState>>,
    needs_fresh: bool,
) -> Option<(FrameBuffer, Vec<MonitorInfo>)> {
    let mut s = state_rc.try_borrow_mut().ok()?;
    s.dxgi.refresh_monitors();
    if needs_fresh {
        s.dxgi.invalidate_cache();
    }
    match s.dxgi.freeze_desktop_opaque() {
        Ok((frame, _)) => Some((frame, s.dxgi.monitors().to_vec())),
        Err(_) => None,
    }
}

fn end_capture_session(state_rc: &Rc<RefCell<TrayState>>) {
    if let Ok(mut s) = state_rc.try_borrow_mut() {
        s.dxgi.invalidate_cache();
        s.capturing.set(false);
    }
}

fn capture_toast_text(config: &AppConfig, delivery: &CaptureDelivery) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    if config.auto_copy {
        if delivery.copied {
            parts.push("Copied to clipboard");
        } else if delivery.copy_error.is_some() {
            parts.push("Copy failed");
        }
    }
    if delivery.save_error.is_some() {
        parts.push("Save failed");
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}

fn capture_tooltip_text(config: &AppConfig, delivery: &CaptureDelivery) -> Option<String> {
    if config.auto_copy {
        if let Some(err) = delivery.copy_error.as_ref() {
            return Some(format!("RustSnip: copy failed: {err}"));
        }
    }
    if let Some(err) = delivery.save_error.as_ref() {
        return Some(format!("RustSnip: save failed: {err}"));
    }
    if config.auto_copy && delivery.copied {
        return Some("RustSnip: Copied to clipboard".into());
    }
    None
}

/// Captures a frame and always opens the interactive overlay with NO `RefCell` borrow held
/// across modal loops (never skips selection even if `default_mode == Fullscreen`).
fn execute_capture_now(state_rc: &Rc<RefCell<TrayState>>) {
    let Some(sess) = begin_capture_session(state_rc) else {
        return;
    };
    let tray_hwnd = sess.tray_hwnd;
    let config_snapshot = sess.config;
    let media_mode = state_rc
        .try_borrow_mut()
        .ok()
        .and_then(|mut s| s.pending_media_override.take())
        .unwrap_or(config_snapshot.default_media_mode);

    let captured = grab_desktop_frame(state_rc, sess.needs_fresh);

    if let Some((frame, monitors)) = captured {
        // Always open the interactive capture overlay so "+ New" and Snip hotkeys
        // never get trapped skipping area selection. Instant zero-overlay fullscreen
        // is reserved strictly for dedicated fullscreen hotkeys (Ctrl+Alt+F / Win+Alt+Space).
        let outcome = run_capture_overlay(OverlaySessionParams {
            frame,
            monitors: monitors.clone(),
            mode: config_snapshot.default_mode,
            media_mode,
            theme: config_snapshot.theme,
            quick_markup: false,
        });

        match outcome {
            Err(_) => show_transient_tray_tooltip(tray_hwnd, "RustSnip: capture failed"),
            Ok(outcome) => match outcome {
                OverlayOutcome::Captured {
                    frame,
                    quick_markup,
                    open_ocr,
                    ..
                } => {
                    // Non-blocking CF_DIB-first clipboard copy (< 2ms), open Editor immediately (0ms PNG wait),
                    // then encode PNG/JPEG + auto-save + optional clipboard PNG upgrade off-thread.
                    let delivery = deliver_capture_fast_async(Some(tray_hwnd), &frame, &config_snapshot);
                    let toast = capture_toast_text(&config_snapshot, &delivery);
                    if open_ocr {
                        if let Some(ed) = ensure_editor(state_rc) {
                            ed.sync_config(config_to_snapshot(&config_snapshot));
                            ed.load_frame_and_run_ocr_with_toast(frame, toast);
                        } else if let Some(tip) = capture_tooltip_text(&config_snapshot, &delivery)
                        {
                            show_transient_tray_tooltip(tray_hwnd, &tip);
                        }
                    } else if quick_markup || config_snapshot.open_editor_after_capture {
                        if let Some(ed) = ensure_editor(state_rc) {
                            ed.sync_config(config_to_snapshot(&config_snapshot));
                            ed.load_frame_and_show_with_toast(frame, toast);
                        } else if let Some(tip) = capture_tooltip_text(&config_snapshot, &delivery)
                        {
                            show_transient_tray_tooltip(tray_hwnd, &tip);
                        }
                    } else if let Some(tip) = capture_tooltip_text(&config_snapshot, &delivery) {
                        show_transient_tray_tooltip(tray_hwnd, &tip);
                    }
                }
                OverlayOutcome::RecordRegion { region, .. } => {
                    run_video_recording_flow(tray_hwnd, region, &monitors, &config_snapshot);
                }
                OverlayOutcome::ColorPicked(hex) => {
                    let _ = copy_text_to_clipboard_hwnd(Some(tray_hwnd), &hex);
                }
                OverlayOutcome::Cancelled => {}
            },
        }
    } else {
        show_transient_tray_tooltip(tray_hwnd, "RustSnip: capture failed");
    }

    end_capture_session(state_rc);
}

/// `Ctrl+Alt+F` / `Win+Alt+Space`: captures the full desktop instantly (bypassing `default_mode` and
/// delay), copies to the clipboard immediately, then opens the Editor in the foreground
/// with a "Copied to clipboard" toast when `open_editor_after_capture` is enabled or
/// stays unobtrusive in the tray with a brief tooltip when disabled.
fn execute_instant_fullscreen(state_rc: &Rc<RefCell<TrayState>>) {
    // Deduplicate when both WH_KEYBOARD_LL and RegisterHotKey deliver Win+Alt+Space.
    if let Ok(mut s) = state_rc.try_borrow_mut() {
        let now = Instant::now();
        if let Some(prev) = s.last_fullscreen_at {
            if now.duration_since(prev).as_millis() < 350 {
                return;
            }
        }
        s.last_fullscreen_at = Some(now);
    }
    // Instant capture supersedes any pending delayed-snip countdown so it cannot later
    // fire a second, unintended overlay capture.
    let cancelled = {
        match state_rc.try_borrow_mut() {
            Ok(mut s) if s.countdown_remaining > 0 => {
                s.countdown_remaining = 0;
                s.pending_media_override = None;
                Some((s.hwnd, s.config.tray_tooltip()))
            }
            _ => None,
        }
    };
    if let Some((hwnd, tip)) = cancelled {
        unsafe {
            let _ = KillTimer(hwnd, DELAY_TIMER_ID);
            let _ = KillTimer(hwnd, TIP_TIMER_ID);
        }
        update_tray_tooltip(hwnd, &tip);
    }

    let Some(sess) = begin_capture_session(state_rc) else {
        return;
    };
    let tray_hwnd = sess.tray_hwnd;
    let config_snapshot = sess.config;
    if let Some((frame, _monitors)) = grab_desktop_frame(state_rc, sess.needs_fresh) {
        let delivery = deliver_capture_fast_async(Some(tray_hwnd), &frame, &config_snapshot);
        let toast = capture_toast_text(&config_snapshot, &delivery);
        let mut editor_shown = false;
        if config_snapshot.open_editor_after_capture {
            if let Some(ed) = ensure_editor(state_rc) {
                ed.sync_config(config_to_snapshot(&config_snapshot));
                ed.load_frame_and_show_with_toast(frame, toast);
                editor_shown = true;
            }
        }
        if !editor_shown {
            if let Some(tip) = capture_tooltip_text(&config_snapshot, &delivery) {
                show_transient_tray_tooltip(tray_hwnd, &tip);
            }
        }
    } else {
        show_transient_tray_tooltip(tray_hwnd, "RustSnip: capture failed");
    }
    end_capture_session(state_rc);
}

#[derive(Debug, Default, Clone)]
pub struct CaptureDelivery {
    pub copied: bool,
    pub copy_error: Option<String>,
    pub saved_path: Option<PathBuf>,
    pub save_error: Option<String>,
}

/// Fast non-blocking capture delivery:
/// 1. Writes `CF_DIB` to the clipboard FIRST (`< 2 ms`) so `Ctrl+V` works immediately.
/// 2. Spawns a background worker to encode PNG (or JPEG 92%) + auto-save to disk + safely
///    upgrade the clipboard with `"PNG"` format if the sequence number still matches.
pub fn deliver_capture_fast_async(
    owner: Option<HWND>,
    frame: &FrameBuffer,
    config: &AppConfig,
) -> CaptureDelivery {
    let mut out = CaptureDelivery::default();
    let mut dib_seq: Option<u32> = None;
    if config.auto_copy {
        match copy_dib_only_to_clipboard_hwnd(owner, frame) {
            Ok(seq) => {
                out.copied = true;
                dib_seq = Some(seq);
            }
            Err(e) => out.copy_error = Some(e.to_string()),
        }
    }
    let need_bg = config.auto_save || (config.auto_copy && dib_seq.is_some());
    if need_bg {
        let bg_frame = frame.clone();
        let save_dir = config.save_dir.clone();
        let auto_save = config.auto_save;
        let fmt = config.default_format;
        let owner_raw = owner.map(|h| h.0);
        let gen = ASYNC_COPY_GEN.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = std::thread::Builder::new()
            .name("rustsnip-capture-encode".into())
            .spawn(move || {
                let notify_save_failed = || {
                    if let Some(raw) = owner_raw {
                        unsafe {
                            let _ = PostMessageW(HWND(raw), WM_BG_SAVE_FAILED, WPARAM(0), LPARAM(0));
                        }
                    }
                };
                let write_capture_bytes = |bytes: &[u8]| {
                    let path = unique_capture_path(&save_dir, fmt);
                    if let Some(parent) = path.parent() {
                        if std::fs::create_dir_all(parent).is_err() {
                            notify_save_failed();
                            return;
                        }
                    }
                    if std::fs::write(&path, bytes).is_err() {
                        notify_save_failed();
                    }
                };

                let mut png_attempted = false;
                if let Some(seq) = dib_seq {
                    png_attempted = true;
                    match encode_png_bytes(&bg_frame) {
                        Ok(png) => {
                            if ASYNC_COPY_GEN.load(Ordering::Relaxed) == gen {
                                let _ = try_upgrade_clipboard_png(owner_raw.map(HWND), &png, seq);
                            }
                            if auto_save && fmt == CaptureFormat::Png {
                                write_capture_bytes(&png);
                                return;
                            }
                        }
                        Err(_) => {
                            if auto_save && fmt == CaptureFormat::Png {
                                notify_save_failed();
                                return;
                            }
                        }
                    }
                }
                if auto_save && !(png_attempted && fmt == CaptureFormat::Png) {
                    match encode_capture_bytes(&bg_frame, fmt) {
                        Ok(bytes) => write_capture_bytes(&bytes),
                        Err(_) => notify_save_failed(),
                    }
                }
            });
    }
    out
}

/// Delivers a capture synchronously (used by `--autocopy-verify`), immediately copying
/// `CF_DIB` + `"PNG"` to the clipboard when `auto_copy` is enabled and writing the
/// configured default format (`PNG` lossless default or `JPEG` 92%) when `auto_save` is enabled.
pub fn deliver_capture(
    owner: Option<HWND>,
    frame: &FrameBuffer,
    config: &AppConfig,
) -> CaptureDelivery {
    deliver_capture_with_copier(frame, config, |f, png| {
        copy_image_to_clipboard_hwnd(owner, f, png)
    })
}

fn deliver_capture_with_copier<F>(
    frame: &FrameBuffer,
    config: &AppConfig,
    mut copy_fn: F,
) -> CaptureDelivery
where
    F: FnMut(&FrameBuffer, &[u8]) -> Result<(), CaptureError>,
{
    let mut out = CaptureDelivery::default();
    let png = match encode_png_bytes(frame) {
        Ok(png) => png,
        Err(e) => {
            let msg = e.to_string();
            if config.auto_copy {
                out.copy_error = Some(msg.clone());
            }
            if config.auto_save {
                out.save_error = Some(msg);
            }
            return out;
        }
    };
    if config.auto_copy {
        match copy_fn(frame, &png) {
            Ok(()) => out.copied = true,
            Err(e) => out.copy_error = Some(e.to_string()),
        }
    }
    if config.auto_save {
        let save_bytes = if config.default_format == CaptureFormat::Png {
            Ok(png)
        } else {
            encode_capture_bytes(frame, config.default_format)
        };
        match save_bytes {
            Ok(bytes) => {
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let path = config
                    .save_dir
                    .join(format!("RustSnip_{ts}.{}", config.default_format.extension()));
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                match std::fs::write(&path, &bytes) {
                    Ok(()) => out.saved_path = Some(path),
                    Err(e) => out.save_error = Some(format!("write failed: {e}")),
                }
            }
            Err(e) => out.save_error = Some(e.to_string()),
        }
    }
    out
}

pub fn persist_and_copy_hwnd(
    owner: Option<HWND>,
    frame: &FrameBuffer,
    config: &AppConfig,
) -> Result<Option<PathBuf>, CaptureError> {
    let delivery = deliver_capture(owner, frame, config);
    if let Some(err) = delivery.copy_error {
        return Err(CaptureError::Win32(err));
    }
    if let Some(err) = delivery.save_error {
        return Err(CaptureError::Codec(err));
    }
    Ok(delivery.saved_path)
}

pub fn persist_and_copy(
    frame: &FrameBuffer,
    config: &AppConfig,
) -> Result<Option<PathBuf>, CaptureError> {
    persist_and_copy_hwnd(None, frame, config)
}

/// Shows the tray popup menu with NO `RefCell` borrow held across `TrackPopupMenu`.
fn show_tray_menu_reentrant_safe(state_rc: &Rc<RefCell<TrayState>>) {
    let (hwnd, cfg) = {
        let Ok(s) = state_rc.try_borrow() else {
            return;
        };
        (s.hwnd, s.config.clone())
    };

    let cmd_id = unsafe {
        let Ok(menu): Result<HMENU, _> = CreatePopupMenu() else {
            return;
        };
        let add = |id: usize, text: &str, checked: bool| {
            let flags = MF_STRING | if checked { MF_CHECKED } else { MF_STRING };
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = AppendMenuW(menu, flags, id, PCWSTR(wide.as_ptr()));
        };

        add(
            CMD_CAPTURE,
            &format!(
                "New Capture ({} / {})",
                super::config::CHORD_SNIP_LABEL,
                cfg.hotkey_label()
            ),
            false,
        );
        add(CMD_RECORD, "Start Screen Recording", false);
        add(CMD_OPEN_EDITOR, "Open Editor", false);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        add(CMD_MODE_RECT, "Mode: Rectangle", cfg.default_mode == CaptureMode::Rectangle);
        add(CMD_MODE_WIN, "Mode: Window", cfg.default_mode == CaptureMode::Window);
        add(CMD_MODE_FULL, "Mode: Fullscreen", cfg.default_mode == CaptureMode::Fullscreen);
        add(CMD_MODE_FREE, "Mode: Freeform", cfg.default_mode == CaptureMode::Freeform);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        add(CMD_DELAY_0, "Delay: None", cfg.default_delay == CaptureDelay::Zero);
        add(CMD_DELAY_3, "Delay: 3s", cfg.default_delay == CaptureDelay::Three);
        add(CMD_DELAY_5, "Delay: 5s", cfg.default_delay == CaptureDelay::Five);
        add(CMD_DELAY_10, "Delay: 10s", cfg.default_delay == CaptureDelay::Ten);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        add(CMD_THEME_SYS, "Theme: System", cfg.theme == ThemeMode::System);
        add(CMD_THEME_DARK, "Theme: Dark", cfg.theme == ThemeMode::Dark);
        add(CMD_THEME_LIGHT, "Theme: Light", cfg.theme == ThemeMode::Light);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        add(CMD_OPEN_FOLDER, "Open Screenshots Folder", false);
        add(CMD_SETTINGS, "Settings...", false);
        add(CMD_QUIT, "Quit RustSnip", false);

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        cmd.0 as usize
    };

    match cmd_id {
        CMD_CAPTURE => {
            if let Ok(mut s) = state_rc.try_borrow_mut() {
                if !s.capturing.get() {
                    s.pending_media_override = Some(CaptureMediaMode::Camera);
                }
            }
            schedule_capture(state_rc);
        }
        CMD_RECORD => {
            if let Ok(mut s) = state_rc.try_borrow_mut() {
                if !s.capturing.get() {
                    s.pending_media_override = Some(CaptureMediaMode::Video);
                }
            }
            schedule_capture(state_rc);
        }
        CMD_OPEN_EDITOR => {
            if let Some(ed) = ensure_editor(state_rc) {
                ed.sync_config(config_to_snapshot(&cfg));
                ed.show();
            }
        }
        CMD_OPEN_FOLDER => open_screenshots_folder(hwnd, &cfg.save_dir),
        CMD_SETTINGS => {
            if let Some(ed) = ensure_editor(state_rc) {
                ed.sync_config(config_to_snapshot(&cfg));
                ed.open_settings();
            }
        }
        CMD_QUIT => unsafe {
            PostQuitMessage(0);
        },
        other => {
            let mut sync_snap = None;
            if let Ok(mut s) = state_rc.try_borrow_mut() {
                let mut dirty = false;
                match other {
                    CMD_MODE_RECT => { s.config.default_mode = CaptureMode::Rectangle; dirty = true; }
                    CMD_MODE_WIN => { s.config.default_mode = CaptureMode::Window; dirty = true; }
                    CMD_MODE_FULL => { s.config.default_mode = CaptureMode::Fullscreen; dirty = true; }
                    CMD_MODE_FREE => { s.config.default_mode = CaptureMode::Freeform; dirty = true; }
                    CMD_DELAY_0 => { s.config.default_delay = CaptureDelay::Zero; dirty = true; }
                    CMD_DELAY_3 => { s.config.default_delay = CaptureDelay::Three; dirty = true; }
                    CMD_DELAY_5 => { s.config.default_delay = CaptureDelay::Five; dirty = true; }
                    CMD_DELAY_10 => { s.config.default_delay = CaptureDelay::Ten; dirty = true; }
                    CMD_THEME_SYS => { s.config.theme = ThemeMode::System; dirty = true; }
                    CMD_THEME_DARK => { s.config.theme = ThemeMode::Dark; dirty = true; }
                    CMD_THEME_LIGHT => { s.config.theme = ThemeMode::Light; dirty = true; }
                    _ => {}
                }
                if dirty {
                    let _ = s.config.save();
                    sync_snap = Some((s.editor.clone(), config_to_snapshot(&s.config)));
                }
            }
            if let Some((Some(ed), snap)) = sync_snap {
                ed.sync_config(snap);
            }
        }
    }
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let raw = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
        hwnd,
        windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
    );
    if raw == 0 {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state_rc = Rc::from_raw(raw as *const RefCell<TrayState>);

    let (handled, action) = match msg {
        WM_HOTKEY if wparam.0 as i32 == HOTKEY_ID || wparam.0 as i32 == HOTKEY_SNIP_CTRL_ALT_S => {
            (true, TrayAction::ScheduleCapture)
        }
        WM_HOTKEY
            if wparam.0 as i32 == HOTKEY_FULLSCREEN_ID
                || wparam.0 as i32 == HOTKEY_FULLSCREEN_CTRL_ALT_F =>
        {
            (true, TrayAction::InstantFullscreen)
        }
        WM_HOTKEY_CHORD_SNIP => (true, TrayAction::ScheduleCapture),
        WM_HOTKEY_CHORD_FULLSCREEN => (true, TrayAction::InstantFullscreen),
        WM_START_CAPTURE => {
            if let Ok(mut s) = state_rc.try_borrow_mut() {
                if !s.capturing.get() {
                    s.pending_media_override = Some(if wparam.0 == 1 {
                        CaptureMediaMode::Video
                    } else {
                        CaptureMediaMode::Camera
                    });
                    if lparam.0 != 0 {
                        s.pending_post_hide_fresh = true;
                    }
                }
            }
            (true, TrayAction::ScheduleCapture)
        }
        WM_SHOW_EDITOR => (true, TrayAction::ShowEditor),
        WM_BG_SAVE_FAILED => {
            show_transient_tray_tooltip(hwnd, "RustSnip: background save failed");
            (true, TrayAction::None)
        }
        WM_TRAYICON => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == WM_LBUTTONUP {
                (true, TrayAction::ScheduleCapture)
            } else if event == WM_RBUTTONUP {
                (true, TrayAction::ShowMenu)
            } else {
                (true, TrayAction::None)
            }
        }
        WM_TIMER if wparam.0 == DELAY_TIMER_ID => {
            let mut fire = false;
            let mut tooltip = None;
            if let Ok(mut s) = state_rc.try_borrow_mut() {
                if s.countdown_remaining <= 1 {
                    s.countdown_remaining = 0;
                    let _ = KillTimer(hwnd, DELAY_TIMER_ID);
                    tooltip = Some(s.config.tray_tooltip());
                    fire = true;
                } else {
                    s.countdown_remaining -= 1;
                    tooltip = Some(format!("RustSnip: capturing in {}s...", s.countdown_remaining));
                }
            }
            if let Some(tip) = tooltip {
                update_tray_tooltip(hwnd, &tip);
            }
            (
                true,
                if fire {
                    TrayAction::ExecuteCaptureNow
                } else {
                    TrayAction::None
                },
            )
        }
        WM_TIMER if wparam.0 == TIP_TIMER_ID => {
            let tip = state_rc.try_borrow().ok().map(|s| {
                if s.countdown_remaining > 0 {
                    format!("RustSnip: capturing in {}s...", s.countdown_remaining)
                } else {
                    s.config.tray_tooltip()
                }
            });
            unsafe {
                let _ = KillTimer(hwnd, TIP_TIMER_ID);
            }
            if let Some(t) = tip {
                update_tray_tooltip(hwnd, &t);
            }
            (true, TrayAction::None)
        }
        WM_TIMER if wparam.0 == PROBE_TIMER_ID => {
            if let Ok(mut s) = state_rc.try_borrow_mut() {
                s.probe_memory = Some(current_process_memory_bytes());
                s.probe_exit = true;
            }
            (true, TrayAction::None)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            (true, TrayAction::None)
        }
        _ => (false, TrayAction::None),
    };

    // Execute modal actions strictly with NO RefCell borrow active.
    match action {
        TrayAction::None => {}
        TrayAction::ScheduleCapture => schedule_capture(&state_rc),
        TrayAction::ExecuteCaptureNow => execute_capture_now(&state_rc),
        TrayAction::InstantFullscreen => execute_instant_fullscreen(&state_rc),
        TrayAction::ShowMenu => show_tray_menu_reentrant_safe(&state_rc),
        TrayAction::ShowEditor => {
            if let Some(ed) = ensure_editor(&state_rc) {
                ed.show();
            }
        }
    }

    std::mem::forget(state_rc);
    if handled {
        LRESULT(0)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Palette;

    fn unique_temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("rustsnip_{tag}_{}", std::process::id()))
    }

    #[test]
    fn deliver_capture_autocopies_to_clipboard_and_autosaves() {
        let dir = unique_temp_dir("autocopy");
        let _ = std::fs::remove_dir_all(&dir);
        let frame = build_sample_editor_frame(32, 24, Palette::DARK);
        let mut cfg = AppConfig::default();
        cfg.auto_copy = true;
        cfg.auto_save = true;
        cfg.save_dir = dir.clone();

        // Use an in-memory mock copier so running `cargo test` NEVER clobbers the live Windows clipboard!
        let mut copied_dib = 0usize;
        let mut copied_png = 0usize;
        let delivery = deliver_capture_with_copier(&frame, &cfg, |f, png| {
            copied_dib = crate::capture::dib_byte_len(f);
            copied_png = png.len();
            Ok(())
        });
        assert!(delivery.copied, "copy_error: {:?}", delivery.copy_error);
        assert!(delivery.copy_error.is_none());
        assert!(copied_dib > 0, "CF_DIB payload missing");
        assert!(copied_png > 0, "PNG payload missing");

        let saved = delivery.saved_path.expect("saved path");
        assert!(saved.exists(), "saved PNG missing: {}", saved.display());
        assert!(delivery.save_error.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_capture_path_avoids_same_millisecond_collision() {
        let dir = unique_temp_dir("collision");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p1 = unique_capture_path(&dir, CaptureFormat::Png);
        assert_eq!(p1.extension().and_then(|e| e.to_str()), Some("png"));
        std::fs::write(&p1, b"first").unwrap();
        let p2 = unique_capture_path(&dir, CaptureFormat::Png);
        assert_ne!(p1, p2, "rapid second capture must not overwrite first");
        assert_eq!(p2.extension().and_then(|e| e.to_str()), Some("png"));
        let pj = unique_capture_path(&dir, CaptureFormat::Jpeg);
        assert_eq!(pj.extension().and_then(|e| e.to_str()), Some("jpg"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deliver_capture_respects_disabled_auto_copy() {
        let dir = unique_temp_dir("no_autocopy");
        let _ = std::fs::remove_dir_all(&dir);
        let frame = build_sample_editor_frame(16, 16, Palette::LIGHT);
        let mut cfg = AppConfig::default();
        cfg.auto_copy = false;
        cfg.auto_save = true;
        cfg.save_dir = dir.clone();

        let delivery = deliver_capture(None, &frame, &cfg);
        assert!(!delivery.copied);
        assert!(delivery.copy_error.is_none());
        assert!(delivery.saved_path.as_ref().map(|p| p.exists()).unwrap_or(false));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snip_capture_never_skips_overlay_even_when_default_mode_is_fullscreen() {
        let src = include_str!("tray.rs");
        let exec_idx = src.find("fn execute_capture_now").expect("execute_capture_now");
        let instant_idx = src.find("fn execute_instant_fullscreen").expect("execute_instant_fullscreen");
        let body = &src[exec_idx..instant_idx];
        assert!(
            body.contains("run_capture_overlay("),
            "execute_capture_now must always run the interactive capture overlay"
        );
        assert!(
            !body.contains("if config_snapshot.default_mode == CaptureMode::Fullscreen"),
            "execute_capture_now must not short-circuit Fullscreen mode"
        );
    }

    #[test]
    fn capture_toast_and_tooltip_text_report_copy_status() {
        let cfg = AppConfig::default();
        let ok = CaptureDelivery {
            copied: true,
            ..Default::default()
        };
        assert_eq!(capture_toast_text(&cfg, &ok).as_deref(), Some("Copied to clipboard"));
        assert!(capture_tooltip_text(&cfg, &ok)
            .unwrap_or_default()
            .contains("Copied to clipboard"));

        let failed = CaptureDelivery {
            copied: false,
            copy_error: Some("OpenClipboard failed".into()),
            ..Default::default()
        };
        assert_eq!(capture_toast_text(&cfg, &failed).as_deref(), Some("Copy failed"));
        assert!(capture_tooltip_text(&cfg, &failed)
            .unwrap_or_default()
            .contains("copy failed"));

        let save_failed = CaptureDelivery {
            copied: true,
            save_error: Some("disk full".into()),
            ..Default::default()
        };
        assert_eq!(
            capture_toast_text(&cfg, &save_failed).as_deref(),
            Some("Copied to clipboard · Save failed")
        );
        assert!(capture_tooltip_text(&cfg, &save_failed)
            .unwrap_or_default()
            .contains("save failed"));
    }
}
