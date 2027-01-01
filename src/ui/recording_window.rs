use super::overlay_draw::D2dResources;
use super::recording_draw::{
    draw_countdown_badge, draw_recording_pill, draw_saved_toast, RecordPillRenderState,
};
use super::recording_layout::{
    RecordPillButton, RecordPillLayout, SavedToastButton, SavedToastLayout, TOAST_HEIGHT_DIP,
    TOAST_WIDTH_DIP,
};
use super::theme::Palette;
use crate::capture::{
    logical_to_physical, monitor_at_point, primary_monitor_bounds, CaptureError, MonitorInfo,
    PointI, RectI, ThemeMode, DEFAULT_DPI,
};
use crate::record::{clamp_even_dimensions, RecordingHandle};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1HwndRenderTarget, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_IMMEDIATELY,
    D2D1_RENDER_TARGET_PROPERTIES,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, KillTimer,
    PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, SetLayeredWindowAttributes,
    SetTimer, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, GetWindowLongPtrW, GWLP_USERDATA, HWND_TOPMOST,
    LWA_COLORKEY, MSG, SWP_NOACTIVATE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_SHOW, SW_SHOWNA,
    WDA_EXCLUDEFROMCAPTURE, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

const COUNTDOWN_TIMER_ID: usize = 51;
const REC_TICK_TIMER_ID: usize = 52;
const TOAST_DISMISS_TIMER_ID: usize = 53;
const TRANSPARENT_KEY_COLOR: u32 = 0x00FF_00FF; // Magenta colorkey for crisp border frame window

/// Pumps messages until `should_stop()` returns true. If `WM_QUIT` arrives, captures its exit
/// code so callers can skip follow-up UI and re-post `WM_QUIT` cleanly to the outer tray loop.
unsafe fn pump_modal_until(mut should_stop: impl FnMut() -> bool) -> Option<i32> {
    let mut msg = MSG::default();
    loop {
        let ret = GetMessageW(&mut msg, None, 0, 0);
        if ret.0 == -1 {
            return None;
        }
        if ret.0 == 0 {
            return Some(msg.wParam.0 as i32);
        }
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
        if should_stop() {
            return None;
        }
    }
}

unsafe fn track_mouse_leave(hwnd: HWND) {
    let mut tme = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    let _ = TrackMouseEvent(&mut tme);
}

/// Applies Windows 11 rounded corners + `WDA_EXCLUDEFROMCAPTURE` so recording chrome is never captured.
unsafe fn apply_window_chrome(hwnd: HWND, exclude_from_capture: bool) {
    let corner_pref: u32 = 2; // DWMWCP_ROUND
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &corner_pref as *const u32 as *const _,
        std::mem::size_of::<u32>() as u32,
    );
    super::app_icon::apply_window_icons(hwnd, 96);
    if exclude_from_capture {
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
    }
}

fn color_to_colorref(c: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F) -> COLORREF {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    COLORREF(r | (g << 8) | (b << 16))
}

struct BorderOverlayWindow(HWND);
impl BorderOverlayWindow {
    fn create(region: RectI, palette: Palette) -> Option<Self> {
        let pad = 3;
        let outer = RectI::new(
            region.left - pad,
            region.top - pad,
            region.right + pad,
            region.bottom + pad,
        );
        let hinstance: HINSTANCE = unsafe { GetModuleHandleW(None).ok()?.into() };
        let class_name = w!("RustSnipRecordBorder");
        unsafe {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(border_wndproc),
                hInstance: hinstance,
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            // Create hidden (no WS_VISIBLE) so colorkey + WDA_EXCLUDEFROMCAPTURE apply before first frame!
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
                class_name,
                w!("RustSnip Recording Border"),
                WS_POPUP,
                outer.left,
                outer.top,
                outer.width(),
                outer.height(),
                None,
                None,
                hinstance,
                None,
            );
            if hwnd.0 == 0 {
                return None;
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, color_to_colorref(palette.accent_record).0 as isize);
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(TRANSPARENT_KEY_COLOR), 255, LWA_COLORKEY);
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            let _ = ShowWindow(hwnd, SW_SHOWNA);
            let _ = InvalidateRect(hwnd, None, true);
            Some(Self(hwnd))
        }
    }
}

impl Drop for BorderOverlayWindow {
    fn drop(&mut self) {
        if self.0 .0 != 0 {
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }
}

unsafe extern "system" fn border_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let key_brush = CreateSolidBrush(COLORREF(TRANSPARENT_KEY_COLOR));
            let mut rc = windows::Win32::Foundation::RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
            let _ = FillRect(hdc, &rc, key_brush);
            let _ = DeleteObject(key_brush);

            let stroke_rgb = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as u32;
            let dash_brush = CreateSolidBrush(COLORREF(stroke_rgb));
            let thick = 2i32;
            let dash = 8i32;
            let gap = 5i32;
            let step = dash + gap;
            // Top & bottom horizontal dashes (crisp 2px segments; GDI PS_DASH ignores width > 1).
            let mut x = 0;
            while x < rc.right {
                let x2 = (x + dash).min(rc.right);
                let top_r = windows::Win32::Foundation::RECT { left: x, top: 0, right: x2, bottom: thick };
                let bot_r = windows::Win32::Foundation::RECT { left: x, top: (rc.bottom - thick).max(0), right: x2, bottom: rc.bottom };
                let _ = FillRect(hdc, &top_r, dash_brush);
                let _ = FillRect(hdc, &bot_r, dash_brush);
                x += step;
            }
            // Left & right vertical dashes.
            let mut y = 0;
            while y < rc.bottom {
                let y2 = (y + dash).min(rc.bottom);
                let left_r = windows::Win32::Foundation::RECT { left: 0, top: y, right: thick, bottom: y2 };
                let right_r = windows::Win32::Foundation::RECT { left: (rc.right - thick).max(0), top: y, right: rc.right, bottom: y2 };
                let _ = FillRect(hdc, &left_r, dash_brush);
                let _ = FillRect(hdc, &right_r, dash_brush);
                y += step;
            }
            let _ = DeleteObject(dash_brush);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

struct CountdownState {
    hwnd: HWND,
    remaining: u8,
    cancelled: bool,
    done: bool,
    palette: Palette,
    scale: f32,
    width: i32,
    height: i32,
    d2d: D2dResources,
    rt: Option<ID2D1HwndRenderTarget>,
}

/// Shows the crisp 3-2-1 Fluent Acrylic countdown centered over `region` (with red dashed frame).
/// Returns `Ok(true)` to proceed with recording, `Ok(false)` if user pressed `Escape` or right-clicked.
pub fn run_recording_countdown(
    region: RectI,
    monitors: &[MonitorInfo],
    theme: ThemeMode,
) -> Result<bool, CaptureError> {
    let region = clamp_even_dimensions(region);
    let palette = Palette::resolve(theme);
    let dpi = monitor_at_point(monitors, PointI::new(region.left + region.width() / 2, region.top + region.height() / 2))
        .map(|m| m.dpi_x)
        .unwrap_or(DEFAULT_DPI);
    let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
    let w = logical_to_physical(128.0, dpi);
    let h = logical_to_physical(120.0, dpi);
    let x = region.left + (region.width() - w) / 2;
    let y = region.top + (region.height() - h) / 2;

    let _border = BorderOverlayWindow::create(region, palette);
    let d2d = D2dResources::new()?;
    let hinstance: HINSTANCE = unsafe {
        GetModuleHandleW(None)
            .map_err(|e| CaptureError::Win32(format!("GetModuleHandleW failed: {e}")))?
            .into()
    };
    let class_name = w!("RustSnipCountdown");
    unsafe {
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(countdown_wndproc),
            hInstance: hinstance,
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }

    // Create hidden so rounded corners + WDA_EXCLUDEFROMCAPTURE apply BEFORE first reveal.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("RustSnip Countdown"),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            hinstance,
            None,
        )
    };
    if hwnd.0 == 0 {
        return Err(CaptureError::Win32("CreateWindowExW countdown failed".into()));
    }

    let state = Rc::new(RefCell::new(CountdownState {
        hwnd,
        remaining: 3,
        cancelled: false,
        done: false,
        palette,
        scale,
        width: w,
        height: h,
        d2d,
        rt: None,
    }));

    unsafe {
        apply_window_chrome(hwnd, true);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(state.clone()) as isize);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
        let _ = SetTimer(hwnd, COUNTDOWN_TIMER_ID, 1000, None);
    }

    let quit_code = unsafe {
        let qc = pump_modal_until(|| state.borrow().done);
        let _ = KillTimer(hwnd, COUNTDOWN_TIMER_ID);
        let raw = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if raw != 0 {
            drop(Rc::from_raw(raw as *const RefCell<CountdownState>));
        }
        let _ = DestroyWindow(hwnd);
        qc
    };

    if let Some(code) = quit_code {
        unsafe { PostQuitMessage(code) };
        return Ok(false);
    }
    let proceed = !state.borrow().cancelled;
    Ok(proceed)
}

unsafe extern "system" fn countdown_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if raw == 0 {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state_rc = Rc::from_raw(raw as *const RefCell<CountdownState>);
    let (handled, close_now) = {
        let Ok(mut s) = state_rc.try_borrow_mut() else {
            std::mem::forget(state_rc);
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_PAINT => {
                let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                if s.rt.is_none() {
                    let props = D2D1_RENDER_TARGET_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        ..Default::default()
                    };
                    let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                        hwnd: s.hwnd,
                        pixelSize: D2D_SIZE_U {
                            width: s.width as u32,
                            height: s.height as u32,
                        },
                        presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
                    };
                    s.rt = s.d2d.factory.CreateHwndRenderTarget(&props, &hprops).ok();
                }
                if let Some(rt) = s.rt.as_ref() {
                    rt.BeginDraw();
                    rt.Clear(Some(&s.palette.overlay_pill));
                    let _ = draw_countdown_badge(
                        rt.into(),
                        &s.d2d,
                        s.remaining,
                        s.width as f32,
                        s.height as f32,
                        s.palette,
                        s.scale,
                    );
                    if rt.EndDraw(None, None).is_err() {
                        s.rt = None;
                    }
                }
                let _ = EndPaint(hwnd, &ps);
                (true, false)
            }
            WM_TIMER if wparam.0 == COUNTDOWN_TIMER_ID => {
                if s.remaining <= 1 {
                    s.done = true;
                    (true, true)
                } else {
                    s.remaining -= 1;
                    let _ = InvalidateRect(s.hwnd, None, false);
                    (true, false)
                }
            }
            WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
                s.cancelled = true;
                s.done = true;
                (true, true)
            }
            WM_RBUTTONUP => {
                s.cancelled = true;
                s.done = true;
                (true, true)
            }
            WM_CLOSE => {
                if !s.done {
                    s.cancelled = true;
                    s.done = true;
                }
                (true, false)
            }
            WM_DESTROY => {
                s.done = true;
                (true, false)
            }
            _ => (false, false),
        }
    };
    if close_now {
        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    std::mem::forget(state_rc);
    if handled {
        LRESULT(0)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

struct PillWinState {
    hwnd: HWND,
    layout: RecordPillLayout,
    palette: Palette,
    handle: RecordingHandle,
    hovered: Option<RecordPillButton>,
    stopped: bool,
    d2d: D2dResources,
    rt: Option<ID2D1HwndRenderTarget>,
}

/// Runs the floating Acrylic Recording Pill + click-through red dashed border frame until the user
/// clicks Stop (or the recorder finishes). Both windows use `WDA_EXCLUDEFROMCAPTURE`.
pub fn run_recording_pill_loop(
    region: RectI,
    monitors: &[MonitorInfo],
    theme: ThemeMode,
    handle: RecordingHandle,
) -> Result<(), CaptureError> {
    let region = clamp_even_dimensions(region);
    let palette = Palette::resolve(theme);
    let anchor_mon = monitor_at_point(
        monitors,
        PointI::new(region.left + region.width() / 2, region.top + region.height() / 2),
    )
    .map(|m| (m.bounds, m.dpi_x))
    .unwrap_or_else(|| (primary_monitor_bounds(monitors), DEFAULT_DPI));

    let anchored = RecordPillLayout::anchor_below_region(region, anchor_mon.0, anchor_mon.1);
    let local_layout = RecordPillLayout::compute_at(0, 0, anchor_mon.1);
    let _border = BorderOverlayWindow::create(region, palette);

    let d2d = D2dResources::new()?;
    let hinstance: HINSTANCE = unsafe {
        GetModuleHandleW(None)
            .map_err(|e| CaptureError::Win32(format!("GetModuleHandleW failed: {e}")))?
            .into()
    };
    let class_name = w!("RustSnipRecordingPill");
    unsafe {
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(pill_wndproc),
            hInstance: hinstance,
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }

    // Create hidden so rounded corners + WDA_EXCLUDEFROMCAPTURE apply BEFORE first reveal.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            w!("RustSnip Recording"),
            WS_POPUP,
            anchored.pill.left,
            anchored.pill.top,
            anchored.pill.width(),
            anchored.pill.height(),
            None,
            None,
            hinstance,
            None,
        )
    };
    if hwnd.0 == 0 {
        return Err(CaptureError::Win32("CreateWindowExW recording pill failed".into()));
    }

    let state = Rc::new(RefCell::new(PillWinState {
        hwnd,
        layout: local_layout,
        palette,
        handle: handle.clone(),
        hovered: None,
        stopped: false,
        d2d,
        rt: None,
    }));

    unsafe {
        apply_window_chrome(hwnd, true);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(state.clone()) as isize);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            anchored.pill.left,
            anchored.pill.top,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = InvalidateRect(hwnd, None, false);
        let _ = SetTimer(hwnd, REC_TICK_TIMER_ID, 200, None);
    }

    let quit_code = unsafe {
        let qc = pump_modal_until(|| state.borrow().stopped || handle.is_finished());
        let _ = KillTimer(hwnd, REC_TICK_TIMER_ID);
        let raw = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if raw != 0 {
            drop(Rc::from_raw(raw as *const RefCell<PillWinState>));
        }
        let _ = DestroyWindow(hwnd);
        qc
    };
    if let Some(code) = quit_code {
        handle.request_stop();
        unsafe { PostQuitMessage(code) };
    }
    Ok(())
}

unsafe extern "system" fn pill_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if raw == 0 {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state_rc = Rc::from_raw(raw as *const RefCell<PillWinState>);
    let (handled, ret_override) = {
        let Ok(mut s) = state_rc.try_borrow_mut() else {
            std::mem::forget(state_rc);
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_PAINT => {
                let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                if s.rt.is_none() {
                    let props = D2D1_RENDER_TARGET_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        ..Default::default()
                    };
                    let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                        hwnd: s.hwnd,
                        pixelSize: D2D_SIZE_U {
                            width: s.layout.pill.width() as u32,
                            height: s.layout.pill.height() as u32,
                        },
                        presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
                    };
                    s.rt = s.d2d.factory.CreateHwndRenderTarget(&props, &hprops).ok();
                }
                if let Some(rt) = s.rt.as_ref() {
                    let rstate = RecordPillRenderState {
                        layout: s.layout,
                        palette: s.palette,
                        elapsed_ms: s.handle.elapsed_ms(),
                        paused: s.handle.is_paused(),
                        mic_muted: s.handle.is_mic_muted(),
                        system_muted: s.handle.is_system_muted(),
                        hovered: s.hovered,
                    };
                    rt.BeginDraw();
                    rt.Clear(Some(&s.palette.overlay_pill));
                    let _ = draw_recording_pill(rt.into(), &s.d2d, PointI::new(0, 0), &rstate);
                    if rt.EndDraw(None, None).is_err() {
                        s.rt = None;
                    }
                }
                let _ = EndPaint(hwnd, &ps);
                (true, None)
            }
            WM_TIMER if wparam.0 == REC_TICK_TIMER_ID => {
                if s.handle.is_finished() {
                    s.stopped = true;
                }
                let _ = InvalidateRect(s.hwnd, None, false);
                (true, None)
            }
            WM_MOUSEMOVE => {
                track_mouse_leave(hwnd);
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let next = s.layout.hit_test(PointI::new(x, y));
                if next != s.hovered {
                    s.hovered = next;
                    let _ = InvalidateRect(s.hwnd, None, false);
                }
                (true, None)
            }
            WM_MOUSELEAVE => {
                if s.hovered.take().is_some() {
                    let _ = InvalidateRect(s.hwnd, None, false);
                }
                (true, None)
            }
            WM_NCHITTEST => {
                // Allow dragging the pill by its timer/background while keeping buttons clickable.
                let def = DefWindowProcW(hwnd, msg, wparam, lparam);
                let mut pt = windows::Win32::Foundation::POINT {
                    x: (lparam.0 & 0xFFFF) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
                if s.layout.hit_test(PointI::new(pt.x, pt.y)).is_none() {
                    (true, Some(LRESULT(2))) // HTCAPTION
                } else {
                    (true, Some(def))
                }
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if let Some(btn) = s.layout.hit_test(PointI::new(x, y)) {
                    match btn {
                        RecordPillButton::PauseResume => {
                            s.handle.toggle_paused();
                        }
                        RecordPillButton::Stop => {
                            s.handle.request_stop();
                            s.stopped = true;
                        }
                        RecordPillButton::MicMute => {
                            s.handle.toggle_mic_muted();
                        }
                        RecordPillButton::SystemMute => {
                            s.handle.toggle_system_muted();
                        }
                    }
                    let _ = InvalidateRect(s.hwnd, None, false);
                }
                (true, None)
            }
            WM_CLOSE => {
                s.handle.request_stop();
                s.stopped = true;
                (true, None)
            }
            WM_DESTROY => {
                s.stopped = true;
                (true, None)
            }
            _ => (false, None),
        }
    };
    let should_close = state_rc.try_borrow().map(|s| s.stopped).unwrap_or(false);
    if should_close && msg == WM_LBUTTONDOWN {
        let _ = ReleaseCapture();
        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    std::mem::forget(state_rc);
    if let Some(r) = ret_override {
        r
    } else if handled {
        LRESULT(0)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

pub enum SavedToastAction {
    Open,
    Reveal,
    Dismiss,
}

struct ToastState {
    hwnd: HWND,
    layout: SavedToastLayout,
    palette: Palette,
    hovered: Option<SavedToastButton>,
    action: SavedToastAction,
    done: bool,
    d2d: D2dResources,
    rt: Option<ID2D1HwndRenderTarget>,
}

/// Shows a non-intrusive bottom-right Fluent toast after saving a recording (auto-dismisses after 8s).
pub fn show_saved_recording_toast(
    _path: &PathBuf,
    monitors: &[MonitorInfo],
    theme: ThemeMode,
) -> Result<SavedToastAction, CaptureError> {
    let palette = Palette::resolve(theme);
    let mon = primary_monitor_bounds(monitors);
    let dpi = monitor_at_point(monitors, PointI::new(mon.left, mon.top))
        .map(|m| m.dpi_x)
        .unwrap_or(DEFAULT_DPI);
    let w = logical_to_physical(TOAST_WIDTH_DIP, dpi);
    let h = logical_to_physical(TOAST_HEIGHT_DIP, dpi);
    let margin = logical_to_physical(16.0, dpi);
    let x = mon.right - w - margin;
    let y = mon.bottom - h - logical_to_physical(56.0, dpi);

    let d2d = D2dResources::new()?;
    let hinstance: HINSTANCE = unsafe {
        GetModuleHandleW(None)
            .map_err(|e| CaptureError::Win32(format!("GetModuleHandleW failed: {e}")))?
            .into()
    };
    let class_name = w!("RustSnipSavedToast");
    unsafe {
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(toast_wndproc),
            hInstance: hinstance,
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            w!("RustSnip Saved"),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            hinstance,
            None,
        )
    };
    if hwnd.0 == 0 {
        return Ok(SavedToastAction::Dismiss);
    }

    let state = Rc::new(RefCell::new(ToastState {
        hwnd,
        layout: SavedToastLayout::compute_at(0, 0, dpi),
        palette,
        hovered: None,
        action: SavedToastAction::Dismiss,
        done: false,
        d2d,
        rt: None,
    }));

    unsafe {
        apply_window_chrome(hwnd, false);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(state.clone()) as isize);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = InvalidateRect(hwnd, None, false);
        let _ = SetTimer(hwnd, TOAST_DISMISS_TIMER_ID, 8000, None);
    }

    let quit_code = unsafe {
        let qc = pump_modal_until(|| state.borrow().done);
        let _ = KillTimer(hwnd, TOAST_DISMISS_TIMER_ID);
        let raw = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if raw != 0 {
            drop(Rc::from_raw(raw as *const RefCell<ToastState>));
        }
        let _ = DestroyWindow(hwnd);
        qc
    };
    if let Some(code) = quit_code {
        unsafe { PostQuitMessage(code) };
        return Ok(SavedToastAction::Dismiss);
    }

    let act = std::mem::replace(&mut state.borrow_mut().action, SavedToastAction::Dismiss);
    Ok(act)
}

unsafe extern "system" fn toast_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if raw == 0 {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state_rc = Rc::from_raw(raw as *const RefCell<ToastState>);
    let (handled, close_now) = {
        let Ok(mut s) = state_rc.try_borrow_mut() else {
            std::mem::forget(state_rc);
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_PAINT => {
                let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                if s.rt.is_none() {
                    let props = D2D1_RENDER_TARGET_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        ..Default::default()
                    };
                    let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                        hwnd: s.hwnd,
                        pixelSize: D2D_SIZE_U {
                            width: s.layout.pill.width() as u32,
                            height: s.layout.pill.height() as u32,
                        },
                        presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
                    };
                    s.rt = s.d2d.factory.CreateHwndRenderTarget(&props, &hprops).ok();
                }
                if let Some(rt) = s.rt.as_ref() {
                    rt.BeginDraw();
                    rt.Clear(Some(&s.palette.overlay_pill));
                    let _ = draw_saved_toast(rt.into(), &s.d2d, &s.layout, s.palette, s.hovered);
                    if rt.EndDraw(None, None).is_err() {
                        s.rt = None;
                    }
                }
                let _ = EndPaint(hwnd, &ps);
                (true, false)
            }
            WM_MOUSEMOVE => {
                track_mouse_leave(hwnd);
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let next = s.layout.hit_test(PointI::new(x, y));
                if next != s.hovered {
                    s.hovered = next;
                    let _ = InvalidateRect(s.hwnd, None, false);
                }
                (true, false)
            }
            WM_MOUSELEAVE => {
                if s.hovered.take().is_some() {
                    let _ = InvalidateRect(s.hwnd, None, false);
                }
                (true, false)
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if let Some(btn) = s.layout.hit_test(PointI::new(x, y)) {
                    s.action = match btn {
                        SavedToastButton::Open => SavedToastAction::Open,
                        SavedToastButton::Reveal => SavedToastAction::Reveal,
                        SavedToastButton::Close => SavedToastAction::Dismiss,
                    };
                    s.done = true;
                    (true, true)
                } else {
                    (true, false)
                }
            }
            WM_TIMER if wparam.0 == TOAST_DISMISS_TIMER_ID => {
                let fire = !s.done;
                s.done = true;
                (true, fire)
            }
            WM_CLOSE | WM_DESTROY => {
                s.done = true;
                (true, false)
            }
            _ => (false, false),
        }
    };
    if close_now {
        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    std::mem::forget(state_rc);
    if handled {
        LRESULT(0)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}
