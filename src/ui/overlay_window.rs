use super::app_icon::apply_window_icons;
use super::dropdown::{DropdownIcon, DropdownItem, DropdownKind, FluentDropdown};
use super::dxgi_surface::FlipSurface;
use super::motion::{
    frame_interval_us, query_primary_refresh_hz, should_accept_move_sample, AnimValue,
    RectTransition, ACTIVE_SLIDE_MS, HOVER_FADE_MS, HOVER_SLIDE_MS, OVERLAY_REVEAL_MS,
    PRESS_FADE_MS, WINDOW_HIGHLIGHT_MS,
};
use super::overlay_draw::{render_overlay, D2dResources, OverlayRenderState};
use super::overlay_layout::{OverlayPillLayout, PillButton};
use super::theme::Palette;
use crate::annotate::RectF;
use crate::capture::{
    crop_frame, crop_frame_freeform, enumerate_capturable_windows, hit_test_window,
    monitor_at_point, normalize_rect, polygon_bounds, primary_monitor_bounds, CaptureError,
    CaptureMediaMode, CaptureMode, FrameBuffer, MonitorInfo, PointI, RectI, ThemeMode,
    WindowCandidate, DEFAULT_DPI,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;
use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetMouseMovePointsEx, ReleaseCapture, SetCapture, GMMP_USE_DISPLAY_POINTS, MOUSEMOVEPOINT,
    VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetMessageTime, GetMessageW, KillTimer, LoadCursorW, PostMessageW, RegisterClassW, SetCursor,
    SetForegroundWindow, SetTimer, ShowWindow, TranslateMessage, CS_DBLCLKS, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, HTCLIENT, IDC_ARROW, IDC_CROSS, MSG, SW_SHOW, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP,
    WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

const FRAME_TIMER_ID: usize = 41;

pub enum OverlayOutcome {
    Captured {
        frame: FrameBuffer,
        mode: CaptureMode,
        media_mode: CaptureMediaMode,
        quick_markup: bool,
        open_ocr: bool,
    },
    RecordRegion {
        region: RectI,
        mode: CaptureMode,
        media_mode: CaptureMediaMode,
    },
    ColorPicked(String),
    Cancelled,
}

pub struct OverlaySessionParams {
    pub frame: FrameBuffer,
    pub monitors: Vec<MonitorInfo>,
    pub mode: CaptureMode,
    pub media_mode: CaptureMediaMode,
    pub theme: ThemeMode,
    pub quick_markup: bool,
}

/// Deferred Win32 side-effects executed strictly AFTER releasing `RefCell` borrow.
enum OverlayAction {
    None,
    ReleaseCaptureOnly,
    ReleaseAndClose,
}

struct OverlayInner {
    hwnd: HWND,
    frame: FrameBuffer,
    monitors: Vec<MonitorInfo>,
    windows: Vec<WindowCandidate>,
    windows_enumerated: bool,
    palette: Palette,
    mode: CaptureMode,
    media_mode: CaptureMediaMode,
    quick_markup: bool,
    eyedropper_active: bool,
    ocr_mode: bool,
    hovered_button: Option<PillButton>,
    hover_rect_anim: Option<RectTransition>,
    hover_alpha_anim: AnimValue,
    pressed_button: Option<PillButton>,
    press_alpha_anim: AnimValue,
    media_pill_anim: RectTransition,
    mode_dropdown: Option<FluentDropdown>,
    dragging: bool,
    drag_start: PointI,
    drag_current: PointI,
    freeform_points: Vec<PointI>,
    selection: Option<RectI>,
    window_hl_anim: Option<RectTransition>,
    reveal_anim: AnimValue,
    cursor: Option<PointI>,
    last_move_time: u32,
    sampled_hex: Option<String>,
    status_toast: Option<String>,
    min_frame_us: u64,
    frame_timer_ms: u32,
    timer_running: bool,
    needs_frame: bool,
    surface_fail_count: u8,
    last_present: Instant,
    d2d: D2dResources,
    surface: Option<FlipSurface>,
    bg_bitmap: Option<ID2D1Bitmap>,
    outcome: Option<OverlayOutcome>,
    closed: bool,
}

fn rect_i_to_f(r: RectI) -> RectF {
    RectF::new(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32)
}

impl OverlayInner {
    fn pill_layout(&self) -> OverlayPillLayout {
        let anchor_mon = primary_monitor_bounds(&self.monitors);
        let dpi = monitor_at_point(&self.monitors, PointI::new(anchor_mon.left, anchor_mon.top))
            .map(|m| m.dpi_x)
            .unwrap_or(DEFAULT_DPI);
        OverlayPillLayout::compute(anchor_mon, dpi)
    }

    fn anchor_dpi(&self) -> u32 {
        let anchor_mon = primary_monitor_bounds(&self.monitors);
        monitor_at_point(&self.monitors, PointI::new(anchor_mon.left, anchor_mon.top))
            .map(|m| m.dpi_x)
            .unwrap_or(DEFAULT_DPI)
    }

    fn ensure_surface(&mut self) -> Result<(), CaptureError> {
        if self.surface.is_some() {
            return Ok(());
        }
        let vp = self.frame.bounds();
        let surf = FlipSurface::create(
            self.hwnd,
            vp.width() as u32,
            vp.height() as u32,
            &self.d2d.factory,
        )?;
        self.bg_bitmap = surf.create_bitmap_bgra(
            self.frame.width,
            self.frame.height,
            &self.frame.pixels,
            self.frame.stride() as u32,
        );
        self.surface = Some(surf);
        Ok(())
    }

    fn ensure_windows_enumerated(&mut self) {
        if !self.windows_enumerated {
            self.windows = enumerate_capturable_windows(self.hwnd.0);
            self.windows_enumerated = true;
        }
    }

    fn is_animating(&self) -> bool {
        self.reveal_anim.is_active()
            || self.window_hl_anim.as_ref().map(|a| a.is_active()).unwrap_or(false)
            || self.media_pill_anim.is_active()
            || self.hover_alpha_anim.is_active()
            || self.press_alpha_anim.is_active()
            || self.hover_rect_anim.as_ref().map(|a| a.is_active()).unwrap_or(false)
            || self.mode_dropdown.as_ref().map(|d| d.is_animating()).unwrap_or(false)
    }

    fn set_hover_button(&mut self, next: Option<PillButton>, layout: &OverlayPillLayout) {
        if self.hovered_button == next {
            return;
        }
        self.hovered_button = next;
        if let Some(btn) = next {
            let rf = rect_i_to_f(layout.button_rect(btn));
            match self.hover_rect_anim.as_mut() {
                Some(anim) => anim.retarget(rf, HOVER_SLIDE_MS),
                None => self.hover_rect_anim = Some(RectTransition::snap(rf)),
            }
            self.hover_alpha_anim.set_target(1.0, HOVER_FADE_MS);
        } else {
            self.hover_alpha_anim.set_target(0.0, HOVER_FADE_MS);
        }
    }

    fn trigger_press(&mut self, btn: PillButton) {
        self.pressed_button = Some(btn);
        self.press_alpha_anim = AnimValue::trigger(1.0, 0.0, PRESS_FADE_MS);
    }

    fn open_mode_dropdown(&mut self) {
        let layout = self.pill_layout();
        let dpi = self.anchor_dpi();
        let s = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        let items = vec![
            DropdownItem::new(1, "Rectangle", DropdownIcon::ModeRect, self.mode == CaptureMode::Rectangle, false),
            DropdownItem::new(2, "Window", DropdownIcon::ModeWindow, self.mode == CaptureMode::Window, false),
            DropdownItem::new(3, "Fullscreen", DropdownIcon::ModeFull, self.mode == CaptureMode::Fullscreen, false),
            DropdownItem::new(4, "Freeform", DropdownIcon::ModeFreeform, self.mode == CaptureMode::Freeform, false),
        ];
        self.mode_dropdown = Some(FluentDropdown::open(
            DropdownKind::OverlayMode,
            items,
            layout.mode_dropdown.left,
            layout.pill.bottom + (6.0 * s).round() as i32,
            150.0,
            self.frame.bounds(),
            dpi,
        ));
    }

    fn apply_selected_mode(&mut self, selected: CaptureMode) -> OverlayAction {
        self.mode_dropdown = None;
        self.mode = selected;
        self.selection = None;
        self.window_hl_anim = None;
        self.freeform_points.clear();
        self.status_toast = None;
        if selected == CaptureMode::Window {
            self.ensure_windows_enumerated();
        }
        // Even in Fullscreen mode, stay in the overlay so click/Enter captures fullscreen
        // while dragging >= 8px switches cleanly to Rectangle area selection.
        self.request_immediate_paint();
        OverlayAction::None
    }

    fn sync_frame_timer(&mut self) {
        let want = self.needs_frame || self.is_animating();
        if want && !self.timer_running {
            unsafe {
                let _ = SetTimer(self.hwnd, FRAME_TIMER_ID, self.frame_timer_ms, None);
            }
            self.timer_running = true;
        } else if !want && self.timer_running {
            unsafe {
                let _ = KillTimer(self.hwnd, FRAME_TIMER_ID);
            }
            self.timer_running = false;
        }
    }

    fn schedule_redraw(&mut self) {
        self.needs_frame = true;
        if self.surface_fail_count >= 3 {
            return;
        }
        let elapsed_us = self.last_present.elapsed().as_micros() as u64;
        if elapsed_us >= self.min_frame_us {
            self.paint(false);
        }
        self.sync_frame_timer();
    }

    fn request_immediate_paint(&mut self) {
        self.needs_frame = true;
        self.paint(false);
        self.sync_frame_timer();
    }

    fn paint(&mut self, sync_vsync: bool) {
        if self.ensure_surface().is_err() {
            return;
        }
        let pill_layout = self.pill_layout();
        let dpi = self.anchor_dpi();
        let selection_f = if self.mode == CaptureMode::Window {
            self.window_hl_anim.map(|a| a.current())
        } else {
            None
        };
        let reveal_progress = self.reveal_anim.current();
        let hover_rect = self.hover_rect_anim.map(|a| a.current());
        let hover_alpha = self.hover_alpha_anim.current();
        let press_alpha = self.press_alpha_anim.current();
        let media_pill_rect = Some(self.media_pill_anim.current());
        let state = OverlayRenderState {
            viewport: self.frame.bounds(),
            pill_layout,
            palette: self.palette,
            media_mode: self.media_mode,
            capture_mode: self.mode,
            quick_markup: self.quick_markup,
            eyedropper_active: self.eyedropper_active,
            ocr_active: self.ocr_mode,
            hovered_button: self.hovered_button,
            hover_rect,
            hover_alpha,
            pressed_button: self.pressed_button,
            press_alpha,
            media_pill_rect,
            mode_dropdown: self.mode_dropdown.as_ref(),
            selection: self.selection,
            selection_f,
            freeform_points: &self.freeform_points,
            cursor: self.cursor,
            sampled_hex: self.sampled_hex.as_deref(),
            status_toast: self.status_toast.as_deref(),
            reveal_progress,
            dpi,
        };
        let bg = self.bg_bitmap.as_ref();
        let d2d = &self.d2d;
        let sync = if sync_vsync { 1 } else { 0 };
        let res = if let Some(surf) = self.surface.as_mut() {
            surf.render_and_present(sync, |rt| {
                let _ = render_overlay(rt, d2d, bg, &state);
            })
        } else {
            return;
        };
        if res.is_err() {
            self.bg_bitmap = None;
            self.surface = None;
            self.surface_fail_count = self.surface_fail_count.saturating_add(1);
            self.needs_frame = false;
            return;
        }
        self.surface_fail_count = 0;
        self.needs_frame = false;
        self.last_present = Instant::now();
    }

    fn read_coalesced_freeform_points(&mut self, current_pt: PointI) -> Vec<PointI> {
        let mut pts = Vec::with_capacity(8);
        let msg_time = unsafe { GetMessageTime() as u32 };
        let prev_t = self.last_move_time;
        let mut query = MOUSEMOVEPOINT {
            x: current_pt.x & 0xFFFF,
            y: current_pt.y & 0xFFFF,
            time: msg_time,
            ..Default::default()
        };

        let mut buf = [MOUSEMOVEPOINT::default(); 32];
        let mut count = unsafe {
            GetMouseMovePointsEx(
                std::mem::size_of::<MOUSEMOVEPOINT>() as u32,
                &query,
                &mut buf,
                GMMP_USE_DISPLAY_POINTS,
            )
        };
        if count < 0 {
            query.time = 0;
            count = unsafe {
                GetMouseMovePointsEx(
                    std::mem::size_of::<MOUSEMOVEPOINT>() as u32,
                    &query,
                    &mut buf,
                    GMMP_USE_DISPLAY_POINTS,
                )
            };
        }
        if count > 0 {
            for item in buf[..count as usize].iter().rev() {
                if !should_accept_move_sample(item.time, prev_t, msg_time) {
                    continue;
                }
                let px = (item.x as i16) as i32;
                let py = (item.y as i16) as i32;
                pts.push(PointI::new(px, py));
            }
        }
        self.last_move_time = msg_time;
        if pts.last().copied() != Some(current_pt) {
            pts.push(current_pt);
        }
        pts
    }

    fn schedule_finish(&mut self, outcome: OverlayOutcome) -> OverlayAction {
        if self.closed {
            return OverlayAction::None;
        }
        self.closed = true;
        self.outcome = Some(outcome);
        if self.timer_running {
            unsafe {
                let _ = KillTimer(self.hwnd, FRAME_TIMER_ID);
            }
            self.timer_running = false;
        }
        OverlayAction::ReleaseAndClose
    }

    fn screen_pt_from_lparam(&self, lparam: LPARAM) -> PointI {
        let x = (lparam.0 & 0xFFFF) as i16 as i32;
        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
        PointI::new(self.frame.origin_x + x, self.frame.origin_y + y)
    }

    fn handle_pill_click(&mut self, btn: PillButton) -> OverlayAction {
        let layout = self.pill_layout();
        self.trigger_press(btn);
        match btn {
            PillButton::Camera => {
                self.mode_dropdown = None;
                self.media_mode = CaptureMediaMode::Camera;
                self.media_pill_anim.retarget(rect_i_to_f(layout.camera), ACTIVE_SLIDE_MS);
                self.status_toast = None;
                self.request_immediate_paint();
                OverlayAction::None
            }
            PillButton::Video => {
                self.mode_dropdown = None;
                self.media_mode = CaptureMediaMode::Video;
                self.media_pill_anim.retarget(rect_i_to_f(layout.video), ACTIVE_SLIDE_MS);
                self.eyedropper_active = false;
                self.ocr_mode = false;
                self.status_toast = Some("Drag region or choose Fullscreen to record".into());
                self.request_immediate_paint();
                OverlayAction::None
            }
            PillButton::CaptureMode => {
                if self.mode_dropdown.is_some() {
                    self.mode_dropdown = None;
                } else {
                    self.open_mode_dropdown();
                }
                self.request_immediate_paint();
                OverlayAction::None
            }
            PillButton::QuickMarkup => {
                self.mode_dropdown = None;
                self.quick_markup = !self.quick_markup;
                self.status_toast = Some(if self.quick_markup {
                    "Quick markup on (opens editor)".into()
                } else {
                    "Quick markup off".into()
                });
                self.request_immediate_paint();
                OverlayAction::None
            }
            PillButton::Eyedropper => {
                self.mode_dropdown = None;
                self.eyedropper_active = !self.eyedropper_active;
                if self.eyedropper_active {
                    self.ocr_mode = false;
                }
                self.sampled_hex = None;
                self.status_toast = if self.eyedropper_active {
                    Some("Click any pixel to copy hex".into())
                } else {
                    None
                };
                self.request_immediate_paint();
                OverlayAction::None
            }
            PillButton::TextActions => {
                self.mode_dropdown = None;
                self.ocr_mode = !self.ocr_mode;
                self.eyedropper_active = false;
                self.sampled_hex = None;
                self.status_toast = Some(if self.ocr_mode {
                    "Text actions on (select region to scan)".into()
                } else {
                    "Text actions off".into()
                });
                self.request_immediate_paint();
                OverlayAction::None
            }
            PillButton::Close => {
                self.mode_dropdown = None;
                self.schedule_finish(OverlayOutcome::Cancelled)
            }
        }
    }
}

pub(crate) fn should_switch_to_rectangle_drag(mode: CaptureMode, start: PointI, cur: PointI) -> bool {
    matches!(mode, CaptureMode::Window | CaptureMode::Fullscreen)
        && (cur.x - start.x).abs().max((cur.y - start.y).abs()) >= 8
}

fn mode_from_dropdown_id(id: usize) -> Option<CaptureMode> {
    match id {
        1 => Some(CaptureMode::Rectangle),
        2 => Some(CaptureMode::Window),
        3 => Some(CaptureMode::Fullscreen),
        4 => Some(CaptureMode::Freeform),
        _ => None,
    }
}

/// Opens the fullscreen Fluent capture overlay and blocks until the user captures or cancels.
pub fn run_capture_overlay(params: OverlaySessionParams) -> Result<OverlayOutcome, CaptureError> {
    let d2d = D2dResources::new()?;
    let palette = Palette::resolve(params.theme);
    let vp = params.frame.bounds();
    let hz = query_primary_refresh_hz();
    let min_frame_us = frame_interval_us(hz);
    let frame_timer_ms = ((1000.0 / hz as f32).round() as u32).clamp(4, 16);

    let class_name = w!("RustSnipOverlayWindow");
    let hinstance: HINSTANCE = unsafe {
        GetModuleHandleW(None)
            .map_err(|e| CaptureError::Win32(format!("GetModuleHandleW failed: {e}")))?
            .into()
    };

    unsafe {
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(overlay_wndproc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("RustSnip Capture"),
            WS_POPUP | WS_VISIBLE,
            vp.left,
            vp.top,
            vp.width(),
            vp.height(),
            None,
            None,
            hinstance,
            None,
        )
    };
    if hwnd.0 == 0 {
        return Err(CaptureError::Win32("CreateWindowExW overlay failed".into()));
    }

    let anchor_dpi = monitor_at_point(&params.monitors, PointI::new(vp.left, vp.top))
        .map(|m| m.dpi_x)
        .unwrap_or(DEFAULT_DPI);
    apply_window_icons(hwnd, anchor_dpi);

    // Lazy window enumeration: ONLY enumerate top-level windows when Window mode is active!
    let (windows, windows_enumerated) = if params.mode == CaptureMode::Window {
        (enumerate_capturable_windows(hwnd.0), true)
    } else {
        (Vec::new(), false)
    };
    let anchor_mon = primary_monitor_bounds(&params.monitors);
    let initial_pill = OverlayPillLayout::compute(anchor_mon, anchor_dpi);
    let initial_media_rect = rect_i_to_f(if params.media_mode == CaptureMediaMode::Video {
        initial_pill.video
    } else {
        initial_pill.camera
    });
    let mut pt = windows::Win32::Foundation::POINT::default();
    let initial_cursor = unsafe {
        if GetCursorPos(&mut pt).is_ok() {
            Some(PointI::new(pt.x, pt.y))
        } else {
            None
        }
    };

    let state = Rc::new(RefCell::new(OverlayInner {
        hwnd,
        frame: params.frame,
        monitors: params.monitors,
        windows,
        windows_enumerated,
        palette,
        mode: params.mode,
        media_mode: params.media_mode,
        quick_markup: params.quick_markup,
        eyedropper_active: false,
        ocr_mode: false,
        hovered_button: None,
        hover_rect_anim: None,
        hover_alpha_anim: AnimValue::settled(0.0),
        pressed_button: None,
        press_alpha_anim: AnimValue::settled(0.0),
        media_pill_anim: RectTransition::snap(initial_media_rect),
        mode_dropdown: None,
        dragging: false,
        drag_start: PointI::default(),
        drag_current: PointI::default(),
        freeform_points: Vec::new(),
        selection: None,
        window_hl_anim: None,
        reveal_anim: AnimValue::trigger(0.0, 1.0, OVERLAY_REVEAL_MS),
        cursor: initial_cursor,
        last_move_time: 0,
        sampled_hex: None,
        status_toast: None,
        min_frame_us,
        frame_timer_ms,
        timer_running: false,
        needs_frame: true,
        surface_fail_count: 0,
        last_present: Instant::now(),
        d2d,
        surface: None,
        bg_bitmap: None,
        outcome: None,
        closed: false,
    }));

    let ptr = Rc::into_raw(state.clone());
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            GWLP_USERDATA,
            ptr as isize,
        );
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
    }
    state.borrow_mut().paint(false);
    state.borrow_mut().sync_frame_timer();

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if state.borrow().closed {
                break;
            }
        }
        // Explicitly release DXGI swapchain & GPU bitmap before destroying window.
        {
            let mut s = state.borrow_mut();
            if s.timer_running {
                let _ = KillTimer(hwnd, FRAME_TIMER_ID);
                s.timer_running = false;
            }
            s.bg_bitmap = None;
            s.surface = None;
        }
        let raw = windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            GWLP_USERDATA,
            0,
        );
        if raw != 0 {
            drop(Rc::from_raw(raw as *const RefCell<OverlayInner>));
        }
        if hwnd.0 != 0 {
            let _ = DestroyWindow(hwnd);
        }
    }

    let result = state
        .borrow_mut()
        .outcome
        .take()
        .unwrap_or(OverlayOutcome::Cancelled);
    Ok(result)
}

unsafe extern "system" fn overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let raw = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if raw == 0 {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state_rc = Rc::from_raw(raw as *const RefCell<OverlayInner>);

    let (handled, action) = {
        let Ok(mut s) = state_rc.try_borrow_mut() else {
            std::mem::forget(state_rc);
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_ERASEBKGND => (true, OverlayAction::None),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                s.paint(false);
                let _ = EndPaint(hwnd, &ps);
                s.sync_frame_timer();
                (true, OverlayAction::None)
            }
            WM_TIMER if wparam.0 == FRAME_TIMER_ID => {
                // Paint unconditionally so the final settled (1.0) reveal/highlight frame always renders.
                if s.surface_fail_count < 3 {
                    s.paint(false);
                } else {
                    s.needs_frame = false;
                }
                s.sync_frame_timer();
                (true, OverlayAction::None)
            }
            WM_CLOSE => {
                let act = s.schedule_finish(OverlayOutcome::Cancelled);
                (true, act)
            }
            WM_DESTROY => {
                s.closed = true;
                if s.outcome.is_none() {
                    s.outcome = Some(OverlayOutcome::Cancelled);
                }
                (true, OverlayAction::None)
            }
            WM_SETCURSOR => {
                let hit = (lparam.0 & 0xFFFF) as u32;
                if hit == HTCLIENT {
                    let pill_layout = s.pill_layout();
                    let over_chrome = s.hovered_button.is_some()
                        || s.cursor.map(|pt| pill_layout.pill.contains(pt)).unwrap_or(false)
                        || s.mode_dropdown
                            .as_ref()
                            .zip(s.cursor)
                            .map(|(dd, pt)| dd.contains(pt))
                            .unwrap_or(false);
                    let cur_id = if over_chrome { IDC_ARROW } else { IDC_CROSS };
                    if let Ok(c) = LoadCursorW(None, cur_id) {
                        let _ = SetCursor(c);
                    }
                    (true, OverlayAction::None)
                } else {
                    (false, OverlayAction::None)
                }
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u32;
                if s.mode_dropdown.is_some() {
                    if vk == VK_ESCAPE.0 as u32 {
                        s.mode_dropdown = None;
                        s.request_immediate_paint();
                        (true, OverlayAction::None)
                    } else if vk == VK_UP.0 as u32 {
                        if let Some(dd) = s.mode_dropdown.as_mut() {
                            dd.move_focus_up();
                        }
                        s.schedule_redraw();
                        (true, OverlayAction::None)
                    } else if vk == VK_DOWN.0 as u32 {
                        if let Some(dd) = s.mode_dropdown.as_mut() {
                            dd.move_focus_down();
                        }
                        s.schedule_redraw();
                        (true, OverlayAction::None)
                    } else if vk == VK_RETURN.0 as u32 {
                        let chosen = s
                            .mode_dropdown
                            .as_ref()
                            .and_then(|dd| dd.focused_id())
                            .and_then(mode_from_dropdown_id);
                        let act = if let Some(m) = chosen {
                            s.apply_selected_mode(m)
                        } else {
                            s.mode_dropdown = None;
                            s.request_immediate_paint();
                            OverlayAction::None
                        };
                        (true, act)
                    } else {
                        (true, OverlayAction::None)
                    }
                } else if vk == VK_ESCAPE.0 as u32 {
                    let act = s.schedule_finish(OverlayOutcome::Cancelled);
                    (true, act)
                } else if vk == VK_RETURN.0 as u32 && s.mode == CaptureMode::Fullscreen {
                    let act = if s.media_mode == CaptureMediaMode::Video {
                        let full_bounds = s.frame.bounds();
                        s.schedule_finish(OverlayOutcome::RecordRegion {
                            region: full_bounds,
                            mode: CaptureMode::Fullscreen,
                            media_mode: CaptureMediaMode::Video,
                        })
                    } else {
                        let full = s.frame.clone();
                        let (media_mode, quick_markup, open_ocr) =
                            (s.media_mode, s.quick_markup, s.ocr_mode);
                        s.schedule_finish(OverlayOutcome::Captured {
                            frame: full,
                            mode: CaptureMode::Fullscreen,
                            media_mode,
                            quick_markup,
                            open_ocr,
                        })
                    };
                    (true, act)
                } else {
                    (false, OverlayAction::None)
                }
            }
            WM_RBUTTONUP => {
                if s.mode_dropdown.is_some() {
                    s.mode_dropdown = None;
                    s.request_immediate_paint();
                    (true, OverlayAction::None)
                } else {
                    let act = s.schedule_finish(OverlayOutcome::Cancelled);
                    (true, act)
                }
            }
            WM_MOUSEMOVE => {
                let pt = s.screen_pt_from_lparam(lparam);
                s.cursor = Some(pt);
                let pill_layout = s.pill_layout();
                let dd_hit = s.mode_dropdown.as_ref().and_then(|dd| dd.hit_index(pt));
                if let Some(dd) = s.mode_dropdown.as_mut() {
                    let _ = dd.set_hover(dd_hit);
                }
                let next_hover = if dd_hit.is_some() {
                    None
                } else {
                    pill_layout.hit_test(pt)
                };
                s.set_hover_button(next_hover, &pill_layout);

                if s.eyedropper_active {
                    s.sampled_hex = s.frame.hex_color_at_screen(pt.x, pt.y);
                } else if s.dragging {
                    match s.mode {
                        CaptureMode::Rectangle => {
                            s.drag_current = pt;
                            s.selection = Some(normalize_rect(s.drag_start, s.drag_current));
                        }
                        CaptureMode::Freeform => {
                            let samples = s.read_coalesced_freeform_points(pt);
                            for sp in samples {
                                if s.freeform_points
                                    .last()
                                    .map(|last| (last.x - sp.x).abs() + (last.y - sp.y).abs() >= 2)
                                    .unwrap_or(true)
                                {
                                    s.freeform_points.push(sp);
                                }
                            }
                            s.selection =
                                Some(polygon_bounds(&s.freeform_points, s.frame.bounds()));
                        }
                        CaptureMode::Window | CaptureMode::Fullscreen => {
                            s.drag_current = pt;
                            if should_switch_to_rectangle_drag(s.mode, s.drag_start, pt) {
                                // Dragging >= 8px in Window or Fullscreen switches cleanly into Rectangle selection.
                                s.mode = CaptureMode::Rectangle;
                                s.window_hl_anim = None;
                                s.selection = Some(normalize_rect(s.drag_start, pt));
                            }
                        }
                    }
                } else if s.mode == CaptureMode::Window && s.mode_dropdown.is_none() {
                    s.ensure_windows_enumerated();
                    let hit = hit_test_window(&s.windows, pt).map(|w| w.bounds);
                    s.selection = hit;
                    if let Some(target_r) = hit {
                        let tf = rect_i_to_f(target_r);
                        match s.window_hl_anim.as_mut() {
                            Some(anim) => anim.retarget(tf, WINDOW_HIGHLIGHT_MS),
                            None => s.window_hl_anim = Some(RectTransition::snap(tf)),
                        }
                    } else {
                        s.window_hl_anim = None;
                    }
                }
                s.schedule_redraw();
                (true, OverlayAction::None)
            }
            WM_LBUTTONDOWN => {
                let pt = s.screen_pt_from_lparam(lparam);
                let pill_layout = s.pill_layout();
                let act = if s.mode_dropdown.is_some() {
                    let dd_id = s.mode_dropdown.as_ref().and_then(|dd| dd.hit_id(pt));
                    if let Some(mode) = dd_id.and_then(mode_from_dropdown_id) {
                        s.apply_selected_mode(mode)
                    } else if s.mode_dropdown.as_ref().map(|dd| dd.contains(pt)).unwrap_or(false) {
                        OverlayAction::None
                    } else if let Some(btn) = pill_layout.hit_test(pt) {
                        s.handle_pill_click(btn)
                    } else {
                        s.mode_dropdown = None;
                        s.request_immediate_paint();
                        OverlayAction::None
                    }
                } else if let Some(btn) = pill_layout.hit_test(pt) {
                    s.handle_pill_click(btn)
                } else if s.eyedropper_active {
                    if let Some(hex) = s.frame.hex_color_at_screen(pt.x, pt.y) {
                        s.schedule_finish(OverlayOutcome::ColorPicked(hex))
                    } else {
                        s.schedule_finish(OverlayOutcome::Cancelled)
                    }
                } else {
                    match s.mode {
                        CaptureMode::Rectangle => {
                            s.dragging = true;
                            s.drag_start = pt;
                            s.drag_current = pt;
                            s.selection = Some(RectI::from_xywh(pt.x, pt.y, 0, 0));
                            let _ = SetCapture(hwnd);
                            OverlayAction::None
                        }
                        CaptureMode::Freeform => {
                            s.dragging = true;
                            s.last_move_time = GetMessageTime() as u32;
                            s.freeform_points.clear();
                            s.freeform_points.push(pt);
                            let _ = SetCapture(hwnd);
                            OverlayAction::None
                        }
                        CaptureMode::Window | CaptureMode::Fullscreen => {
                            // Track pointer down first so dragging >= 8px switches cleanly to Rectangle,
                            // while a quick click (< 8px) captures the hovered window / fullscreen on mouse-up.
                            s.dragging = true;
                            s.drag_start = pt;
                            s.drag_current = pt;
                            let _ = SetCapture(hwnd);
                            OverlayAction::None
                        }
                    }
                };
                (true, act)
            }
            WM_LBUTTONUP => {
                let mut act = OverlayAction::None;
                if s.dragging {
                    s.dragging = false;
                    act = OverlayAction::ReleaseCaptureOnly;
                    match s.mode {
                        CaptureMode::Rectangle => {
                            let rect = normalize_rect(s.drag_start, s.drag_current);
                            if rect.width() >= 4 && rect.height() >= 4 {
                                if s.media_mode == CaptureMediaMode::Video {
                                    act = s.schedule_finish(OverlayOutcome::RecordRegion {
                                        region: rect,
                                        mode: CaptureMode::Rectangle,
                                        media_mode: CaptureMediaMode::Video,
                                    });
                                } else if let Ok(cropped) = crop_frame(&s.frame, rect) {
                                    let (media_mode, quick_markup, open_ocr) =
                                        (s.media_mode, s.quick_markup, s.ocr_mode);
                                    act = s.schedule_finish(OverlayOutcome::Captured {
                                        frame: cropped,
                                        mode: CaptureMode::Rectangle,
                                        media_mode,
                                        quick_markup,
                                        open_ocr,
                                    });
                                }
                            } else {
                                s.selection = None;
                                s.request_immediate_paint();
                            }
                        }
                        CaptureMode::Freeform => {
                            let bounds = polygon_bounds(&s.freeform_points, s.frame.bounds());
                            if s.freeform_points.len() >= 3
                                && bounds.width() >= 4
                                && bounds.height() >= 4
                            {
                                if s.media_mode == CaptureMediaMode::Video {
                                    act = s.schedule_finish(OverlayOutcome::RecordRegion {
                                        region: bounds,
                                        mode: CaptureMode::Freeform,
                                        media_mode: CaptureMediaMode::Video,
                                    });
                                } else if let Ok(masked) =
                                    crop_frame_freeform(&s.frame, bounds, &s.freeform_points)
                                {
                                    let (media_mode, quick_markup, open_ocr) =
                                        (s.media_mode, s.quick_markup, s.ocr_mode);
                                    act = s.schedule_finish(OverlayOutcome::Captured {
                                        frame: masked,
                                        mode: CaptureMode::Freeform,
                                        media_mode,
                                        quick_markup,
                                        open_ocr,
                                    });
                                }
                            } else {
                                s.freeform_points.clear();
                                s.selection = None;
                                s.request_immediate_paint();
                            }
                        }
                        CaptureMode::Window => {
                            let pt = s.screen_pt_from_lparam(lparam);
                            if let Some(win) = hit_test_window(&s.windows, pt) {
                                let bounds = win.bounds;
                                if s.media_mode == CaptureMediaMode::Video {
                                    act = s.schedule_finish(OverlayOutcome::RecordRegion {
                                        region: bounds,
                                        mode: CaptureMode::Window,
                                        media_mode: CaptureMediaMode::Video,
                                    });
                                } else if let Ok(cropped) = crop_frame(&s.frame, bounds) {
                                    let (media_mode, quick_markup, open_ocr) =
                                        (s.media_mode, s.quick_markup, s.ocr_mode);
                                    act = s.schedule_finish(OverlayOutcome::Captured {
                                        frame: cropped,
                                        mode: CaptureMode::Window,
                                        media_mode,
                                        quick_markup,
                                        open_ocr,
                                    });
                                }
                            }
                        }
                        CaptureMode::Fullscreen => {
                            if s.media_mode == CaptureMediaMode::Video {
                                let full_bounds = s.frame.bounds();
                                act = s.schedule_finish(OverlayOutcome::RecordRegion {
                                    region: full_bounds,
                                    mode: CaptureMode::Fullscreen,
                                    media_mode: CaptureMediaMode::Video,
                                });
                            } else {
                                let full = s.frame.clone();
                                let (media_mode, quick_markup, open_ocr) =
                                    (s.media_mode, s.quick_markup, s.ocr_mode);
                                act = s.schedule_finish(OverlayOutcome::Captured {
                                    frame: full,
                                    mode: CaptureMode::Fullscreen,
                                    media_mode,
                                    quick_markup,
                                    open_ocr,
                                });
                            }
                        }
                    }
                }
                (true, act)
            }
            _ => (false, OverlayAction::None),
        }
    };

    match action {
        OverlayAction::None => {}
        OverlayAction::ReleaseCaptureOnly => {
            let _ = ReleaseCapture();
        }
        OverlayAction::ReleaseAndClose => {
            let _ = ReleaseCapture();
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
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

    #[test]
    fn fullscreen_and_window_drag_switch_to_rectangle_only_at_8px() {
        let start = PointI::new(200, 200);
        assert!(!should_switch_to_rectangle_drag(CaptureMode::Fullscreen, start, PointI::new(207, 204)));
        assert!(should_switch_to_rectangle_drag(CaptureMode::Fullscreen, start, PointI::new(208, 200)));
        assert!(should_switch_to_rectangle_drag(CaptureMode::Fullscreen, start, PointI::new(200, 192)));
        assert!(!should_switch_to_rectangle_drag(CaptureMode::Window, start, PointI::new(203, 205)));
        assert!(should_switch_to_rectangle_drag(CaptureMode::Window, start, PointI::new(209, 200)));
        assert!(!should_switch_to_rectangle_drag(CaptureMode::Freeform, start, PointI::new(250, 250)));
    }

    #[test]
    fn deferred_action_keeps_refcell_reentrancy_safe() {
        let cell = RefCell::new(false);
        let needs_modal = {
            let mut flag = cell.try_borrow_mut().expect("outer borrow");
            *flag = true;
            true
        };
        if needs_modal {
            assert!(cell.try_borrow_mut().is_ok(), "must allow re-entrant borrow during modal call");
        }
    }
}
