use super::app_icon::apply_window_icons;
use super::dropdown::{DropdownIcon, DropdownItem, DropdownKind, FluentDropdown};
use super::dxgi_surface::FlipSurface;
use super::editor_draw::{render_editor, EditorD2dResources, EditorRenderState, EditorSettingsView};
use super::editor_layout::{
    ActivePopover, CropBarLayout, EditorButton, EditorLayout, OcrPillLayout, PopoverHit,
    SettingsHit, SettingsSheetLayout, ToolPopoverLayout, CANVAS_PAD_DIP,
};
use super::motion::{
    frame_interval_us, query_primary_refresh_hz, should_accept_move_sample, AnimValue,
    RectTransition, ACTIVE_SLIDE_MS, HOVER_FADE_MS, HOVER_SLIDE_MS, POPOVER_REVEAL_MS,
    PRESS_FADE_MS,
};
use super::theme::Palette;
use crate::annotate::{
    apply_crop_handle_drag, clamp_crop_rect, decode_image_file, finalize_stroke_points,
    hit_test_crop_handle, rasterize_scene, save_image_file, Annotation, AnnotationScene,
    AnnotationTool, CropHandle, ExportFormat, PointF, RectF, ShapeStyle, ToolSettings,
    ViewportTransform, HIGHLIGHTER_SIZES, HIGHLIGHTER_SWATCHES, PEN_SIZES, PEN_SWATCHES,
};
use crate::capture::{
    crop_frame, CaptureDelay, CaptureError, CaptureFormat, CaptureMediaMode, CaptureMode,
    FrameBuffer, RectI, ThemeMode, DEFAULT_DPI,
};
use crate::ocr::{detect_sensitive_spans, recognize_frame, OcrResult, SensitiveSpan};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
    DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, ScreenToClient, PAINTSTRUCT};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentProcess, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetMouseMovePointsEx, ReleaseCapture, SetActiveWindow, SetCapture, SetFocus,
    GMMP_USE_DISPLAY_POINTS, MOUSEMOVEPOINT, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SHIFT,
    VK_SPACE, VK_UP,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileOpenDialog, IFileSaveDialog, FOS_FORCEFILESYSTEM,
    FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClientRect, GetForegroundWindow, GetMessageTime, GetMessageW, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, KillTimer, LoadCursorW, PostQuitMessage, RegisterClassW, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HTCLIENT, HWND_NOTOPMOST, HWND_TOPMOST,
    IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS,
    IDC_SIZENWSE, IDC_SIZEWE, MINMAXINFO, MSG, SW_HIDE, SW_RESTORE, SW_SHOW, SWP_NOMOVE,
    SWP_NOSIZE, SWP_SHOWWINDOW, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR,
    WM_SIZE, WM_TIMER, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};

const TOAST_TIMER_ID: usize = 31;
const PREVIEW_EXIT_TIMER_ID: usize = 32;
const FRAME_TIMER_ID: usize = 33;
const CENTER_NOTICE_TIMER_ID: usize = 34;
const SWATCH_HOVER_MS: f32 = 95.0;
const SWATCH_SELECT_SLIDE_MS: f32 = 120.0;
const CENTER_NOTICE_FADE_MS: f32 = 180.0;

const MK_CONTROL_FLAG: usize = 0x0008;

fn is_ctrl_down(wparam_flags: usize) -> bool {
    let key_down = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };
    key_down || (wparam_flags & MK_CONTROL_FLAG) != 0
}

fn is_space_down() -> bool {
    unsafe { (GetKeyState(VK_SPACE.0 as i32) as u16 & 0x8000) != 0 }
}

fn should_start_canvas_pan(ctrl_down: bool, space_down: bool, has_image: bool) -> bool {
    has_image && (ctrl_down || space_down)
}

/// Host callbacks decoupling `src/ui/` from `src/app/` (strict one-way boundary).
#[derive(Default)]
pub struct EditorCallbacks {
    pub on_new_capture: Option<Box<dyn FnMut(CaptureMode, CaptureMediaMode, CaptureDelay)>>,
    pub on_copy_image: Option<Box<dyn FnMut(HWND, &FrameBuffer) -> Result<(), CaptureError>>>,
    pub on_copy_image_async: Option<Box<dyn FnMut(HWND, FrameBuffer) -> Result<(), CaptureError>>>,
    pub on_copy_text: Option<Box<dyn FnMut(HWND, &str) -> Result<(), CaptureError>>>,
    pub on_settings_changed: Option<Box<dyn FnMut(&EditorConfigSnapshot)>>,
    pub on_toggle_startup: Option<Box<dyn FnMut(bool) -> Result<bool, CaptureError>>>,
    pub on_open_folder: Option<Box<dyn FnMut(&PathBuf)>>,
}

#[derive(Debug, Clone)]
pub struct EditorConfigSnapshot {
    pub media_mode: CaptureMediaMode,
    pub capture_mode: CaptureMode,
    pub delay: CaptureDelay,
    pub theme: ThemeMode,
    pub default_format: CaptureFormat,
    pub auto_copy: bool,
    pub auto_save: bool,
    pub save_dir: PathBuf,
    pub open_editor_after_capture: bool,
    pub start_with_windows: bool,
    pub hotkey_label: String,
}

impl Default for EditorConfigSnapshot {
    fn default() -> Self {
        Self {
            media_mode: CaptureMediaMode::Camera,
            capture_mode: CaptureMode::Rectangle,
            delay: CaptureDelay::Zero,
            theme: ThemeMode::System,
            default_format: CaptureFormat::Png,
            auto_copy: true,
            auto_save: true,
            save_dir: PathBuf::from("Pictures\\Screenshots"),
            open_editor_after_capture: true,
            start_with_windows: false,
            hotkey_label: "Alt+Shift+S".into(),
        }
    }
}

fn truncate_path_display(path: &str, max_chars: usize) -> String {
    let char_count = path.chars().count();
    if char_count <= max_chars + 3 {
        return path.to_owned();
    }
    let tail: String = path
        .chars()
        .skip(char_count.saturating_sub(max_chars))
        .collect();
    format!("...{tail}")
}

fn auto_copy_after_edit_enabled(auto_copy: bool, has_frame: bool) -> bool {
    auto_copy && has_frame
}

/// Keeps an edit confirmation (e.g. "Crop applied" / "Redacted 2 items") visible
/// alongside the auto-copy outcome instead of silently overwriting it.
fn merge_auto_copy_toast(prev: Option<&str>, status: &str) -> String {
    let Some(prev) = prev else {
        return status.to_string();
    };
    let mut base = prev;
    for prefix in ["Copied to clipboard · ", "Copy failed · "] {
        if let Some(rest) = base.strip_prefix(prefix) {
            base = rest;
            break;
        }
    }
    if base.is_empty()
        || base == "Copied to clipboard"
        || base == "Copy failed"
        || base.ends_with("Copied to clipboard")
        || base.ends_with("Copy failed")
    {
        return status.to_string();
    }
    format!("{base} · {status}")
}

impl EditorConfigSnapshot {
    fn to_view(&self) -> EditorSettingsView {
        let dir_s = self.save_dir.to_string_lossy();
        let display = truncate_path_display(&dir_s, 35);
        EditorSettingsView {
            auto_copy: self.auto_copy,
            auto_save: self.auto_save,
            save_dir_display: display,
            default_format: self.default_format,
            theme: self.theme,
            open_editor_after_capture: self.open_editor_after_capture,
            start_with_windows: self.start_with_windows,
            hotkey_label: self.hotkey_label.clone(),
        }
    }
}

enum DragState {
    None,
    DrawingPen(Vec<PointF>),
    DrawingHighlighter(Vec<PointF>),
    DrawingShape { start: PointF, current: PointF },
    Erasing,
    CropHandle {
        handle: CropHandle,
        start_img: PointF,
        initial: RectI,
    },
    Panning {
        start_x: i32,
        start_y: i32,
        initial_pan_x: f32,
        initial_pan_y: f32,
    },
    OcrSelecting {
        anchor: usize,
    },
    OcrMarquee {
        start: PointF,
        current: PointF,
    },
}

enum EditorAction {
    None,
    ReleaseCapture,
    RequestNewCapture {
        mode: CaptureMode,
        media_mode: CaptureMediaMode,
        delay: CaptureDelay,
    },
    CopyRasterized { async_fast: bool },
    CommitEdit,
    CopyText {
        text: String,
        toast: &'static str,
    },
    SaveDialog,
    OpenImageDialog,
    BrowseSaveFolder,
    NotifySettingsChanged,
    ToggleStartup,
    OpenScreenshotsFolder,
    HideOrClose,
}

enum CursorChoice {
    System(PCWSTR),
}

fn rect_i_to_f(r: RectI) -> RectF {
    RectF::new(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32)
}

struct EditorInner {
    hwnd: HWND,
    standalone: bool,
    client_w: i32,
    client_h: i32,
    dpi: u32,
    config: EditorConfigSnapshot,
    palette: Palette,
    base_frame: Option<FrameBuffer>,
    scene: Option<AnnotationScene>,
    viewport: ViewportTransform,
    active_tool: AnnotationTool,
    tool_settings: ToolSettings,
    hovered_button: Option<EditorButton>,
    hover_rect_anim: Option<RectTransition>,
    hover_alpha_anim: AnimValue,
    pressed_button: Option<EditorButton>,
    press_alpha_anim: AnimValue,
    media_pill_anim: RectTransition,
    tool_pill_anim: RectTransition,
    dropdown: Option<FluentDropdown>,
    ocr_context_indices: Vec<usize>,
    active_cursor: PCWSTR,
    active_popover: ActivePopover,
    popover_anim: AnimValue,
    hovered_popover: Option<PopoverHit>,
    popover_swatch_scales: [AnimValue; 6],
    popover_sel_swatch_anim: Option<RectTransition>,
    popover_sel_size_anim: Option<RectTransition>,
    popover_sel_shape_anim: Option<RectTransition>,
    popover_sel_fill_anim: Option<RectTransition>,
    center_notice: Option<String>,
    center_notice_anim: AnimValue,
    last_cursor_client: Option<crate::capture::PointI>,
    show_settings: bool,
    draft_crop: Option<RectI>,
    drag: DragState,
    erased_in_drag: bool,
    toast: Option<String>,
    ocr_active: bool,
    ocr_result: Option<OcrResult>,
    ocr_sensitive: Vec<SensitiveSpan>,
    ocr_selected_words: Vec<usize>,
    last_move_time: u32,
    min_frame_us: u64,
    frame_timer_ms: u32,
    timer_running: bool,
    needs_frame: bool,
    surface_fail_count: u8,
    last_present: Instant,
    d2d: EditorD2dResources,
    surface: Option<FlipSurface>,
    img_bmp: Option<ID2D1Bitmap>,
    callbacks: Rc<RefCell<EditorCallbacks>>,
    closed: bool,
}

impl EditorInner {
    fn layout(&self) -> EditorLayout {
        EditorLayout::compute(self.client_w.max(1), self.client_h.max(1), self.dpi, false)
    }

    fn apply_dwm_chrome(&self) {
        unsafe {
            let dark: i32 = if self.palette.is_dark { 1 } else { 0 };
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const i32 as *const _,
                std::mem::size_of::<i32>() as u32,
            );
            let corner = DWMWCP_ROUND.0;
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const i32 as *const _,
                std::mem::size_of::<i32>() as u32,
            );
            let cap_col = COLORREF(self.palette.titlebar_colorref);
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_CAPTION_COLOR,
                &cap_col as *const COLORREF as *const _,
                std::mem::size_of::<COLORREF>() as u32,
            );
            let txt_col = COLORREF(self.palette.titlebar_text_colorref);
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_TEXT_COLOR,
                &txt_col as *const COLORREF as *const _,
                std::mem::size_of::<COLORREF>() as u32,
            );
            // Disable DWM hide/close fade animations so "+ New" captures never catch a translucent Editor ghost.
            let disable_transitions: i32 = 1;
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_TRANSITIONS_FORCEDISABLED,
                &disable_transitions as *const i32 as *const _,
                std::mem::size_of::<i32>() as u32,
            );
        }
    }

    fn ensure_surface(&mut self) -> Result<(), CaptureError> {
        if self.surface.is_some() {
            return Ok(());
        }
        let w = self.client_w.max(1) as u32;
        let h = self.client_h.max(1) as u32;
        let surf = FlipSurface::create(self.hwnd, w, h, &self.d2d.factory)?;
        self.surface = Some(surf);
        self.rebuild_bitmap();
        Ok(())
    }

    fn release_gpu_surfaces(&mut self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TOAST_TIMER_ID);
            let _ = KillTimer(self.hwnd, CENTER_NOTICE_TIMER_ID);
            if self.timer_running {
                let _ = KillTimer(self.hwnd, FRAME_TIMER_ID);
            }
        }
        self.timer_running = false;
        self.needs_frame = false;
        self.toast = None;
        self.center_notice = None;
        self.center_notice_anim = AnimValue::settled(0.0);
        self.hovered_popover = None;
        self.dropdown = None;
        self.surface_fail_count = 0;
        self.img_bmp = None;
        self.surface = None; // Drop triggers d2d_device.ClearResources(0) + IDXGIDevice3::Trim()
        unsafe {
            let _ = K32EmptyWorkingSet(GetCurrentProcess());
        }
    }

    fn rebuild_bitmap(&mut self) {
        self.img_bmp = None;
        let (Some(surf), Some(fb)) = (self.surface.as_ref(), self.base_frame.as_ref()) else {
            return;
        };
        let mut premul = fb.pixels.clone();
        for px in premul.chunks_exact_mut(4) {
            let a = px[3] as u16;
            if a < 255 {
                px[0] = ((px[0] as u16 * a) / 255) as u8;
                px[1] = ((px[1] as u16 * a) / 255) as u8;
                px[2] = ((px[2] as u16 * a) / 255) as u8;
            }
        }
        self.img_bmp = surf.create_bitmap_bgra(fb.width, fb.height, &premul, fb.stride() as u32);
    }

    fn is_animating(&self) -> bool {
        self.popover_anim.is_active()
            || self.media_pill_anim.is_active()
            || self.tool_pill_anim.is_active()
            || self.hover_alpha_anim.is_active()
            || self.press_alpha_anim.is_active()
            || self.center_notice_anim.is_active()
            || self.hover_rect_anim.as_ref().map(|a| a.is_active()).unwrap_or(false)
            || self.popover_swatch_scales.iter().any(|a| a.is_active())
            || self.popover_sel_swatch_anim.as_ref().map(|a| a.is_active()).unwrap_or(false)
            || self.popover_sel_size_anim.as_ref().map(|a| a.is_active()).unwrap_or(false)
            || self.popover_sel_shape_anim.as_ref().map(|a| a.is_active()).unwrap_or(false)
            || self.popover_sel_fill_anim.as_ref().map(|a| a.is_active()).unwrap_or(false)
            || self.dropdown.as_ref().map(|d| d.is_animating()).unwrap_or(false)
    }

    fn set_hovered_popover(&mut self, next: Option<PopoverHit>) {
        if self.hovered_popover == next {
            return;
        }
        self.hovered_popover = next;
        let hovered_sw = match next {
            Some(PopoverHit::Swatch(i)) if i < 6 => Some(i),
            _ => None,
        };
        for i in 0..6 {
            let target = if hovered_sw == Some(i) { 1.14 } else { 1.0 };
            self.popover_swatch_scales[i].set_target(target, SWATCH_HOVER_MS);
        }
        self.request_redraw();
    }

    fn seed_popover_selection_anims(&mut self, kind: ActivePopover) {
        let layout = self.layout();
        let Some(pop) = ToolPopoverLayout::compute(kind, &layout, self.dpi) else {
            return;
        };
        let ts = self.tool_settings;
        let sw_rect = match kind {
            ActivePopover::Pen => PEN_SWATCHES
                .iter()
                .position(|c| *c == ts.pen_color)
                .and_then(|i| pop.swatches.get(i))
                .copied(),
            ActivePopover::Highlighter => HIGHLIGHTER_SWATCHES
                .iter()
                .position(|c| *c == ts.highlighter_color)
                .and_then(|i| pop.swatches.get(i))
                .copied(),
            ActivePopover::Shapes => PEN_SWATCHES
                .iter()
                .position(|c| *c == ts.shape_color)
                .and_then(|i| pop.swatches.get(i))
                .copied(),
            ActivePopover::None => None,
        };
        self.popover_sel_swatch_anim = sw_rect.map(|r| RectTransition::snap(rect_i_to_f(r)));
        let sz_rect = match kind {
            ActivePopover::Pen => PEN_SIZES
                .iter()
                .position(|&sz| (ts.pen_width - sz).abs() < 0.6)
                .and_then(|i| pop.sizes.get(i))
                .copied(),
            ActivePopover::Highlighter => HIGHLIGHTER_SIZES
                .iter()
                .position(|&sz| (ts.highlighter_width - sz).abs() < 1.0)
                .and_then(|i| pop.sizes.get(i))
                .copied(),
            _ => None,
        };
        self.popover_sel_size_anim = sz_rect.map(|r| RectTransition::snap(rect_i_to_f(r)));
        let sh_rect = if kind == ActivePopover::Shapes {
            pop.shape_kinds
                .iter()
                .find(|(k, _)| *k == ts.shape_kind)
                .map(|(_, r)| *r)
        } else {
            None
        };
        self.popover_sel_shape_anim = sh_rect.map(|r| RectTransition::snap(rect_i_to_f(r)));
        self.popover_sel_fill_anim = if kind == ActivePopover::Shapes {
            let r = if ts.shape_style == ShapeStyle::Outline {
                pop.outline_btn
            } else {
                pop.filled_btn
            };
            Some(RectTransition::snap(rect_i_to_f(r)))
        } else {
            None
        };
    }

    fn show_center_notice(&mut self, msg: impl Into<String>) {
        self.center_notice = Some(msg.into());
        self.center_notice_anim = AnimValue::trigger(0.0, 1.0, CENTER_NOTICE_FADE_MS);
        unsafe {
            let _ = SetTimer(self.hwnd, CENTER_NOTICE_TIMER_ID, 2200, None);
        }
        self.request_redraw();
    }

    fn clear_center_notice(&mut self) {
        unsafe {
            let _ = KillTimer(self.hwnd, CENTER_NOTICE_TIMER_ID);
        }
        self.center_notice = None;
        self.center_notice_anim = AnimValue::settled(0.0);
    }

    fn refresh_cursor_for_current_modifiers(&mut self) {
        if matches!(self.drag, DragState::Panning { .. }) {
            self.apply_cursor(CursorChoice::System(IDC_SIZEALL));
            return;
        }
        let Some(pt) = self.last_cursor_client else {
            return;
        };
        let layout = self.layout();
        let over_dd = self.dropdown.as_ref().map(|d| d.contains(pt)).unwrap_or(false);
        let over_pop = ToolPopoverLayout::compute(self.active_popover, &layout, self.dpi)
            .map(|p| p.box_rect.contains(pt))
            .unwrap_or(false);
        if layout.canvas.contains(pt)
            && self.base_frame.is_some()
            && !self.show_settings
            && !over_dd
            && !over_pop
        {
            let choice = self.compute_canvas_cursor(pt.x, pt.y, &layout);
            self.apply_cursor(choice);
        }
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

    fn active_tool_rect(&self, layout: &EditorLayout) -> RectI {
        if self.ocr_active {
            layout.ocr_btn
        } else {
            match self.active_tool {
                AnnotationTool::Pen => layout.pen_btn,
                AnnotationTool::Highlighter => layout.highlighter_btn,
                AnnotationTool::Eraser => layout.eraser_btn,
                AnnotationTool::Shape => layout.shapes_btn,
                AnnotationTool::Crop => layout.crop_btn,
            }
        }
    }

    fn slide_active_tool_pill(&mut self) {
        let layout = self.layout();
        let target = rect_i_to_f(self.active_tool_rect(&layout));
        self.tool_pill_anim.retarget(target, ACTIVE_SLIDE_MS);
    }

    fn slide_media_pill(&mut self) {
        let layout = self.layout();
        let target = rect_i_to_f(if self.config.media_mode == CaptureMediaMode::Video {
            layout.video_btn
        } else {
            layout.camera_btn
        });
        self.media_pill_anim.retarget(target, ACTIVE_SLIDE_MS);
    }

    fn set_hover_button(&mut self, next: Option<EditorButton>, layout: &EditorLayout) {
        if self.hovered_button == next {
            return;
        }
        self.hovered_button = next;
        if let Some(btn) = next {
            let r = layout.button_rect(btn);
            if !r.is_empty() {
                let rf = rect_i_to_f(r);
                match self.hover_rect_anim.as_mut() {
                    Some(anim) => anim.retarget(rf, HOVER_SLIDE_MS),
                    None => self.hover_rect_anim = Some(RectTransition::snap(rf)),
                }
                self.hover_alpha_anim.set_target(1.0, HOVER_FADE_MS);
            }
        } else {
            self.hover_alpha_anim.set_target(0.0, HOVER_FADE_MS);
        }
    }

    fn trigger_press(&mut self, btn: EditorButton) {
        self.pressed_button = Some(btn);
        self.press_alpha_anim = AnimValue::trigger(1.0, 0.0, PRESS_FADE_MS);
    }

    fn apply_cursor(&mut self, choice: CursorChoice) {
        unsafe {
            let CursorChoice::System(id) = choice;
            self.active_cursor = id;
            if let Ok(c) = LoadCursorW(None, id) {
                let _ = SetCursor(c);
            }
        }
    }

    fn compute_canvas_cursor(&mut self, x: i32, y: i32, _layout: &EditorLayout) -> CursorChoice {
        if should_start_canvas_pan(is_ctrl_down(0), is_space_down(), self.base_frame.is_some())
            || matches!(self.drag, DragState::Panning { .. })
        {
            return CursorChoice::System(IDC_SIZEALL);
        }
        if self.ocr_active {
            if let (Some(img_pt), Some(ocr)) = (self.screen_to_image(x, y), self.ocr_result.as_ref()) {
                return if ocr.hit_test_word(img_pt).is_some() {
                    CursorChoice::System(IDC_IBEAM)
                } else {
                    CursorChoice::System(IDC_ARROW)
                };
            }
            return CursorChoice::System(IDC_ARROW);
        }
        match self.active_tool {
            // Native Windows 11 Snipping Tool cursor feel: standard pointer for ink/shapes,
            // crosshair only for crop region drags (crop edges still use resize arrows).
            AnnotationTool::Pen
            | AnnotationTool::Highlighter
            | AnnotationTool::Eraser
            | AnnotationTool::Shape => CursorChoice::System(IDC_ARROW),
            AnnotationTool::Crop => CursorChoice::System(IDC_CROSS),
        }
    }

    fn open_mode_dropdown(&mut self) {
        let layout = self.layout();
        let items = vec![
            DropdownItem::new(1, "Rectangle", DropdownIcon::ModeRect, self.config.capture_mode == CaptureMode::Rectangle, false),
            DropdownItem::new(2, "Window", DropdownIcon::ModeWindow, self.config.capture_mode == CaptureMode::Window, false),
            DropdownItem::new(3, "Fullscreen", DropdownIcon::ModeFull, self.config.capture_mode == CaptureMode::Fullscreen, false),
            DropdownItem::new(4, "Freeform", DropdownIcon::ModeFreeform, self.config.capture_mode == CaptureMode::Freeform, false),
        ];
        self.dropdown = Some(FluentDropdown::open(
            DropdownKind::EditorMode,
            items,
            layout.mode_btn.left,
            layout.command_bar.bottom + 4,
            152.0,
            RectI::from_xywh(0, 0, self.client_w, self.client_h),
            self.dpi,
        ));
    }

    fn open_delay_dropdown(&mut self) {
        let layout = self.layout();
        let items = vec![
            DropdownItem::new(1, "No delay", DropdownIcon::Clock, self.config.delay == CaptureDelay::Zero, false),
            DropdownItem::new(2, "3 seconds", DropdownIcon::Clock, self.config.delay == CaptureDelay::Three, false),
            DropdownItem::new(3, "5 seconds", DropdownIcon::Clock, self.config.delay == CaptureDelay::Five, false),
            DropdownItem::new(4, "10 seconds", DropdownIcon::Clock, self.config.delay == CaptureDelay::Ten, false),
        ];
        self.dropdown = Some(FluentDropdown::open(
            DropdownKind::EditorDelay,
            items,
            layout.delay_btn.left,
            layout.command_bar.bottom + 4,
            148.0,
            RectI::from_xywh(0, 0, self.client_w, self.client_h),
            self.dpi,
        ));
    }

    fn open_overflow_dropdown(&mut self) {
        let layout = self.layout();
        let items = vec![
            DropdownItem::new(1, "Open image...", DropdownIcon::OpenImage, false, false),
            DropdownItem::new(2, "Open screenshots folder", DropdownIcon::Folder, false, false),
            DropdownItem::new(3, "Copy image", DropdownIcon::Copy, false, true),
            DropdownItem::new(4, "Save as...", DropdownIcon::Save, false, false),
            DropdownItem::new(5, "Settings", DropdownIcon::Settings, false, true),
            DropdownItem::new(6, "About RustSnip", DropdownIcon::Info, false, false),
        ];
        let anchor_x = layout.overflow_btn.right - (220.0 * layout.scale) as i32;
        self.dropdown = Some(FluentDropdown::open(
            DropdownKind::EditorOverflow,
            items,
            anchor_x,
            layout.command_bar.bottom + 4,
            210.0,
            RectI::from_xywh(0, 0, self.client_w, self.client_h),
            self.dpi,
        ));
    }

    fn open_ocr_context_dropdown(&mut self, x: i32, y: i32, indices: Vec<usize>) {
        self.ocr_context_indices = indices;
        let items = vec![
            DropdownItem::new(1, "Copy text", DropdownIcon::Copy, false, false),
            DropdownItem::new(2, "Redact text", DropdownIcon::Redact, false, false),
        ];
        self.dropdown = Some(FluentDropdown::open(
            DropdownKind::EditorOcrContext,
            items,
            x,
            y,
            148.0,
            RectI::from_xywh(0, 0, self.client_w, self.client_h),
            self.dpi,
        ));
    }

    fn apply_dropdown_selection(&mut self, kind: DropdownKind, id: usize) -> EditorAction {
        self.dropdown = None;
        match kind {
            DropdownKind::EditorMode => {
                self.config.capture_mode = match id {
                    1 => CaptureMode::Rectangle,
                    2 => CaptureMode::Window,
                    3 => CaptureMode::Fullscreen,
                    _ => CaptureMode::Freeform,
                };
                self.request_redraw();
                EditorAction::NotifySettingsChanged
            }
            DropdownKind::EditorDelay => {
                self.config.delay = match id {
                    1 => CaptureDelay::Zero,
                    2 => CaptureDelay::Three,
                    3 => CaptureDelay::Five,
                    _ => CaptureDelay::Ten,
                };
                self.request_redraw();
                EditorAction::NotifySettingsChanged
            }
            DropdownKind::EditorOverflow => match id {
                1 => EditorAction::OpenImageDialog,
                2 => EditorAction::OpenScreenshotsFolder,
                3 => {
                    if self.base_frame.is_some() {
                        EditorAction::CopyRasterized { async_fast: false }
                    } else {
                        self.show_toast("No image loaded");
                        EditorAction::None
                    }
                }
                4 => {
                    if self.base_frame.is_some() {
                        EditorAction::SaveDialog
                    } else {
                        self.show_toast("No image loaded");
                        EditorAction::None
                    }
                }
                5 => {
                    self.show_settings = true;
                    self.request_redraw();
                    EditorAction::None
                }
                6 => {
                    self.show_toast(concat!(
                        "RustSnip v",
                        env!("CARGO_PKG_VERSION"),
                        " · Native Rust Win11 Snipping"
                    ));
                    EditorAction::None
                }
                _ => EditorAction::None,
            },
            DropdownKind::EditorOcrContext => {
                let indices = std::mem::take(&mut self.ocr_context_indices);
                match id {
                    1 => {
                        let text = self
                            .ocr_result
                            .as_ref()
                            .map(|o| o.selected_text(&indices))
                            .unwrap_or_default();
                        if !text.is_empty() {
                            EditorAction::CopyText {
                                text,
                                toast: "Copied selected text",
                            }
                        } else {
                            EditorAction::None
                        }
                    }
                    2 => {
                        if self.redact_word_indices(&indices) && self.should_auto_copy_after_edit() {
                            EditorAction::CopyRasterized { async_fast: true }
                        } else {
                            EditorAction::None
                        }
                    }
                    _ => EditorAction::None,
                }
            }
            DropdownKind::OverlayMode => EditorAction::None,
        }
    }

    fn set_popover(&mut self, next: ActivePopover) {
        if self.active_popover != next {
            self.active_popover = next;
            self.hovered_popover = None;
            for sc in &mut self.popover_swatch_scales {
                *sc = AnimValue::settled(1.0);
            }
            if next != ActivePopover::None {
                self.popover_anim = AnimValue::trigger(0.0, 1.0, POPOVER_REVEAL_MS);
                self.seed_popover_selection_anims(next);
            }
            self.request_redraw();
        }
    }

    fn read_coalesced_image_points(&mut self, client_x: i32, client_y: i32) -> Vec<PointF> {
        let mut scr = POINT { x: client_x, y: client_y };
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(self.hwnd, &mut scr);
        }
        let msg_time = unsafe { GetMessageTime() as u32 };
        let prev_t = self.last_move_time;
        let mut query = MOUSEMOVEPOINT {
            x: scr.x & 0xFFFF,
            y: scr.y & 0xFFFF,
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
        let mut out = Vec::with_capacity(8);
        if count > 0 {
            for item in buf[..count as usize].iter().rev() {
                if !should_accept_move_sample(item.time, prev_t, msg_time) {
                    continue;
                }
                let mut cp = POINT {
                    x: (item.x as i16) as i32,
                    y: (item.y as i16) as i32,
                };
                unsafe {
                    let _ = ScreenToClient(self.hwnd, &mut cp);
                }
                if let Some(ip) = self.screen_to_image(cp.x, cp.y) {
                    out.push(ip);
                }
            }
        }
        self.last_move_time = msg_time;
        if let Some(cur) = self.screen_to_image(client_x, client_y) {
            if out.last().map(|p| p.dist(cur) > 0.2).unwrap_or(true) {
                out.push(cur);
            }
        }
        out
    }

    fn load_frame(&mut self, frame: FrameBuffer, scene_override: Option<AnnotationScene>) {
        let sc = scene_override.unwrap_or_else(|| AnnotationScene::new(frame.width, frame.height));
        self.base_frame = Some(frame);
        self.scene = Some(sc);
        self.viewport.set_fit();
        self.active_tool = AnnotationTool::Pen;
        self.active_popover = ActivePopover::None;
        self.dropdown = None;
        self.draft_crop = None;
        self.drag = DragState::None;
        self.clear_center_notice();
        self.invalidate_ocr();
        self.ocr_active = false;
        self.slide_active_tool_pill();
        self.rebuild_bitmap();
        self.request_redraw();
    }

    fn invalidate_ocr(&mut self) {
        self.ocr_result = None;
        self.ocr_sensitive.clear();
        self.ocr_selected_words.clear();
    }

    fn exit_ocr_mode(&mut self) {
        self.ocr_active = false;
        self.ocr_selected_words.clear();
        if matches!(self.drag, DragState::OcrSelecting { .. } | DragState::OcrMarquee { .. }) {
            self.drag = DragState::None;
        }
        self.slide_active_tool_pill();
        self.request_redraw();
    }

    fn enter_ocr_mode(&mut self) {
        if self.base_frame.is_none() || self.scene.is_none() {
            return;
        }
        self.active_popover = ActivePopover::None;
        self.dropdown = None;
        self.draft_crop = None;
        if self.active_tool == AnnotationTool::Crop {
            self.active_tool = AnnotationTool::Pen;
        }
        self.ocr_active = true;
        self.slide_active_tool_pill();
        self.ocr_selected_words.clear();

        let (Some(base), Some(sc)) = (self.base_frame.as_ref(), self.scene.as_ref()) else {
            return;
        };

        if self.ocr_result.is_none() {
            let crop = sc.effective_bounds();
            let target_res = if crop == sc.full_bounds() {
                let mut zero = base.clone();
                zero.origin_x = 0;
                zero.origin_y = 0;
                Ok(zero)
            } else {
                let mut zero = base.clone();
                zero.origin_x = 0;
                zero.origin_y = 0;
                crop_frame(&zero, crop)
            };
            match target_res {
                Ok(target) => match recognize_frame(&target) {
                    Ok(raw) => {
                        let shifted = raw.translated(crop.left as f32, crop.top as f32);
                        let sensitive = detect_sensitive_spans(&shifted);
                        let word_count = shifted.word_count();
                        let sens_count = sensitive.len();
                        self.ocr_result = Some(shifted);
                        self.ocr_sensitive = sensitive;
                        if word_count == 0 {
                            self.show_toast("No text found in image");
                        } else if sens_count > 0 {
                            self.show_toast(format!(
                                "Found {word_count} words ({sens_count} sensitive)"
                            ));
                        } else {
                            self.show_toast(format!("Found {word_count} words"));
                        }
                    }
                    Err(err) => {
                        self.ocr_result = None;
                        self.ocr_sensitive.clear();
                        self.show_toast(err.to_string());
                    }
                },
                Err(_) => {
                    self.show_toast("Could not prepare image for OCR");
                }
            }
        }
        self.request_redraw();
    }

    fn ocr_pill_layout(&self) -> Option<OcrPillLayout> {
        if !self.ocr_active || self.active_tool == AnnotationTool::Crop {
            return None;
        }
        let sc = self.scene.as_ref()?;
        let layout = self.layout();
        let pad = CANVAS_PAD_DIP * layout.scale;
        let dr = self
            .viewport
            .display_rect(layout.canvas_rect_f(), sc.effective_bounds(), pad);
        Some(OcrPillLayout::compute(
            dr,
            layout.canvas,
            self.dpi,
            self.ocr_sensitive.len(),
        ))
    }

    fn is_rect_already_redacted(&self, rect: RectF) -> bool {
        let Some(sc) = self.scene.as_ref() else {
            return false;
        };
        sc.annotations().iter().any(|ann| match ann {
            Annotation::Redaction { rect: existing, .. } => {
                let e = existing.normalized();
                let r = rect.normalized();
                let ix = (e.right.min(r.right) - e.left.max(r.left)).max(0.0);
                let iy = (e.bottom.min(r.bottom) - e.top.max(r.top)).max(0.0);
                let inter = ix * iy;
                let area = (r.width() * r.height()).max(1.0);
                inter / area >= 0.80
            }
            _ => false,
        })
    }

    fn apply_quick_redact(&mut self) -> bool {
        if self.ocr_sensitive.is_empty() {
            self.show_toast("No sensitive items detected");
            return false;
        }
        let pending: Vec<Annotation> = self
            .ocr_sensitive
            .iter()
            .filter(|sp| !self.is_rect_already_redacted(sp.rect))
            .map(|sp| Annotation::Redaction {
                id: 0,
                rect: sp.rect,
            })
            .collect();
        if pending.is_empty() {
            self.show_toast(format!(
                "Already redacted ({} items)",
                self.ocr_sensitive.len()
            ));
            return false;
        }
        let count = pending.len();
        if let Some(sc) = self.scene.as_mut() {
            sc.push_annotations_batch(pending);
        }
        self.ocr_selected_words.clear();
        self.show_toast(format!(
            "Redacted {count} sensitive item{}",
            if count == 1 { "" } else { "s" }
        ));
        true
    }

    fn redact_word_indices(&mut self, indices: &[usize]) -> bool {
        let Some(ocr) = self.ocr_result.as_ref() else {
            return false;
        };
        let flat = ocr.flat_words();
        let mut sorted: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|&i| i < flat.len())
            .collect();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.is_empty() {
            return false;
        }

        // Merge contiguous words on the same line into crisp single redaction bars.
        let mut rects: Vec<RectF> = Vec::new();
        let mut cur_line: Option<usize> = None;
        let mut cur_last_idx: Option<usize> = None;
        let mut cur_rect: Option<RectF> = None;
        for idx in sorted {
            let w = flat[idx];
            if cur_line == Some(w.line_index) && cur_last_idx == Some(idx.saturating_sub(1)) {
                if let Some(r) = cur_rect.as_mut() {
                    r.left = r.left.min(w.rect.left);
                    r.top = r.top.min(w.rect.top);
                    r.right = r.right.max(w.rect.right);
                    r.bottom = r.bottom.max(w.rect.bottom);
                }
            } else {
                if let Some(r) = cur_rect.take() {
                    rects.push(r);
                }
                cur_line = Some(w.line_index);
                cur_rect = Some(w.rect);
            }
            cur_last_idx = Some(idx);
        }
        if let Some(r) = cur_rect.take() {
            rects.push(r);
        }

        let anns: Vec<Annotation> = rects
            .into_iter()
            .map(|r| {
                let h = r.height().max(8.0);
                let px = (h * 0.14).clamp(2.0, 5.0);
                let py = (h * 0.12).clamp(1.5, 4.0);
                Annotation::Redaction {
                    id: 0,
                    rect: RectF::new(
                        (r.left - px).max(0.0),
                        (r.top - py).max(0.0),
                        r.right + px,
                        r.bottom + py,
                    ),
                }
            })
            .collect();
        let count = anns.len();
        if let Some(sc) = self.scene.as_mut() {
            sc.push_annotations_batch(anns);
        }
        self.ocr_selected_words.clear();
        self.show_toast(if count == 1 {
            "Redacted text".into()
        } else {
            format!("Redacted {count} spans")
        });
        true
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some(msg.into());
        unsafe {
            let _ = SetTimer(self.hwnd, TOAST_TIMER_ID, 2200, None);
        }
        self.request_redraw();
    }

    fn request_redraw(&mut self) {
        self.needs_frame = true;
        // Never recreate DXGI/D3D11 surfaces while hidden in tray.
        if !unsafe { IsWindowVisible(self.hwnd).as_bool() } {
            return;
        }
        if self.surface_fail_count >= 3 {
            return;
        }
        let elapsed_us = self.last_present.elapsed().as_micros() as u64;
        if elapsed_us >= self.min_frame_us {
            self.paint();
        }
        self.sync_frame_timer();
    }

    fn draft_annotation(&self) -> Option<Annotation> {
        let ts = self.tool_settings;
        match &self.drag {
            DragState::DrawingPen(pts) if !pts.is_empty() => Some(Annotation::PenStroke {
                id: 0,
                points: pts.clone(),
                color: ts.pen_color,
                width: ts.pen_width,
            }),
            DragState::DrawingHighlighter(pts) if !pts.is_empty() => {
                Some(Annotation::HighlighterStroke {
                    id: 0,
                    points: pts.clone(),
                    color: ts.highlighter_color,
                    width: ts.highlighter_width,
                })
            }
            DragState::DrawingShape { start, current } => Some(Annotation::Shape {
                id: 0,
                kind: ts.shape_kind,
                start: *start,
                end: *current,
                color: ts.shape_color,
                stroke_width: ts.shape_width,
                style: ts.shape_style,
            }),
            _ => None,
        }
    }

    fn paint(&mut self) {
        if self.ensure_surface().is_err() {
            return;
        }
        let layout = self.layout();
        let settings_view = self.config.to_view();
        let draft = self.draft_annotation();
        let ocr_marquee = match self.drag {
            DragState::OcrMarquee { start, current } => {
                Some(RectF::new(start.x, start.y, current.x, current.y).normalized())
            }
            _ => None,
        };
        let state = EditorRenderState {
            layout,
            palette: self.palette,
            has_image: self.base_frame.is_some(),
            scene: self.scene.as_ref(),
            draft_annotation: draft.as_ref(),
            draft_crop: self.draft_crop,
            viewport: self.viewport,
            media_mode: self.config.media_mode,
            capture_mode: self.config.capture_mode,
            delay: self.config.delay,
            active_tool: self.active_tool,
            tool_settings: self.tool_settings,
            hovered_button: self.hovered_button,
            hover_rect: self.hover_rect_anim.map(|a| a.current()),
            hover_alpha: self.hover_alpha_anim.current(),
            pressed_button: self.pressed_button,
            press_alpha: self.press_alpha_anim.current(),
            media_pill_rect: Some(self.media_pill_anim.current()),
            tool_pill_rect: Some(self.tool_pill_anim.current()),
            dropdown: self.dropdown.as_ref(),
            active_popover: self.active_popover,
            popover_progress: self.popover_anim.current(),
            hovered_popover: self.hovered_popover,
            popover_swatch_scales: [
                self.popover_swatch_scales[0].current(),
                self.popover_swatch_scales[1].current(),
                self.popover_swatch_scales[2].current(),
                self.popover_swatch_scales[3].current(),
                self.popover_swatch_scales[4].current(),
                self.popover_swatch_scales[5].current(),
            ],
            popover_sel_swatch_rect: self.popover_sel_swatch_anim.map(|a| a.current()),
            popover_sel_size_rect: self.popover_sel_size_anim.map(|a| a.current()),
            popover_sel_shape_rect: self.popover_sel_shape_anim.map(|a| a.current()),
            popover_sel_fill_rect: self.popover_sel_fill_anim.map(|a| a.current()),
            center_notice: self.center_notice.as_deref(),
            center_notice_alpha: self.center_notice_anim.current(),
            show_settings: self.show_settings,
            settings_view: &settings_view,
            toast: self.toast.as_deref(),
            show_header: false,
            dpi: self.dpi,
            ocr_active: self.ocr_active,
            ocr_result: self.ocr_result.as_ref(),
            ocr_sensitive_count: self.ocr_sensitive.len(),
            ocr_selected_words: &self.ocr_selected_words,
            ocr_marquee,
        };
        let bmp = self.img_bmp.as_ref();
        let d2d = &self.d2d;
        let res = if let Some(surf) = self.surface.as_mut() {
            surf.render_and_present(0, |rt| {
                let _ = render_editor(rt, d2d, bmp, &state);
            })
        } else {
            return;
        };
        if res.is_err() {
            self.img_bmp = None;
            self.surface = None;
            self.surface_fail_count = self.surface_fail_count.saturating_add(1);
            self.needs_frame = false;
            return;
        }
        self.surface_fail_count = 0;
        self.needs_frame = false;
        self.last_present = Instant::now();
    }

    fn active_view_bounds(&self) -> Option<RectI> {
        let sc = self.scene.as_ref()?;
        Some(if self.active_tool == AnnotationTool::Crop {
            sc.full_bounds()
        } else {
            sc.effective_bounds()
        })
    }

    fn screen_to_image(&self, sx: i32, sy: i32) -> Option<PointF> {
        let bounds = self.active_view_bounds()?;
        let layout = self.layout();
        let pad = CANVAS_PAD_DIP * layout.scale;
        Some(self.viewport.screen_to_image(
            PointF::new(sx as f32, sy as f32),
            layout.canvas_rect_f(),
            bounds,
            pad,
        ))
    }

    fn handle_tool_popover_click(&mut self, hit: PopoverHit) {
        let layout = self.layout();
        let pop_opt = ToolPopoverLayout::compute(self.active_popover, &layout, self.dpi);
        match (self.active_popover, hit) {
            (ActivePopover::Pen, PopoverHit::Swatch(i)) if i < PEN_SWATCHES.len() => {
                self.tool_settings.pen_color = PEN_SWATCHES[i];
                if let Some(r) = pop_opt.as_ref().and_then(|p| p.swatches.get(i)) {
                    let rf = rect_i_to_f(*r);
                    match self.popover_sel_swatch_anim.as_mut() {
                        Some(a) => a.retarget(rf, SWATCH_SELECT_SLIDE_MS),
                        None => self.popover_sel_swatch_anim = Some(RectTransition::snap(rf)),
                    }
                }
            }
            (ActivePopover::Pen, PopoverHit::Size(i)) if i < PEN_SIZES.len() => {
                self.tool_settings.pen_width = PEN_SIZES[i];
                if let Some(r) = pop_opt.as_ref().and_then(|p| p.sizes.get(i)) {
                    let rf = rect_i_to_f(*r);
                    match self.popover_sel_size_anim.as_mut() {
                        Some(a) => a.retarget(rf, SWATCH_SELECT_SLIDE_MS),
                        None => self.popover_sel_size_anim = Some(RectTransition::snap(rf)),
                    }
                }
            }
            (ActivePopover::Highlighter, PopoverHit::Swatch(i))
                if i < HIGHLIGHTER_SWATCHES.len() =>
            {
                self.tool_settings.highlighter_color = HIGHLIGHTER_SWATCHES[i];
                if let Some(r) = pop_opt.as_ref().and_then(|p| p.swatches.get(i)) {
                    let rf = rect_i_to_f(*r);
                    match self.popover_sel_swatch_anim.as_mut() {
                        Some(a) => a.retarget(rf, SWATCH_SELECT_SLIDE_MS),
                        None => self.popover_sel_swatch_anim = Some(RectTransition::snap(rf)),
                    }
                }
            }
            (ActivePopover::Highlighter, PopoverHit::Size(i)) if i < HIGHLIGHTER_SIZES.len() => {
                self.tool_settings.highlighter_width = HIGHLIGHTER_SIZES[i];
                if let Some(r) = pop_opt.as_ref().and_then(|p| p.sizes.get(i)) {
                    let rf = rect_i_to_f(*r);
                    match self.popover_sel_size_anim.as_mut() {
                        Some(a) => a.retarget(rf, SWATCH_SELECT_SLIDE_MS),
                        None => self.popover_sel_size_anim = Some(RectTransition::snap(rf)),
                    }
                }
            }
            (ActivePopover::Shapes, PopoverHit::ShapeKind(kind)) => {
                self.tool_settings.shape_kind = kind;
                if let Some((_, r)) = pop_opt
                    .as_ref()
                    .and_then(|p| p.shape_kinds.iter().find(|(k, _)| *k == kind))
                {
                    let rf = rect_i_to_f(*r);
                    match self.popover_sel_shape_anim.as_mut() {
                        Some(a) => a.retarget(rf, SWATCH_SELECT_SLIDE_MS),
                        None => self.popover_sel_shape_anim = Some(RectTransition::snap(rf)),
                    }
                }
            }
            (ActivePopover::Shapes, PopoverHit::ShapeFillToggle(filled)) => {
                self.tool_settings.shape_style = if filled {
                    ShapeStyle::Filled
                } else {
                    ShapeStyle::Outline
                };
                if let Some(pop) = pop_opt.as_ref() {
                    let r = if filled { pop.filled_btn } else { pop.outline_btn };
                    let rf = rect_i_to_f(r);
                    match self.popover_sel_fill_anim.as_mut() {
                        Some(a) => a.retarget(rf, SWATCH_SELECT_SLIDE_MS),
                        None => self.popover_sel_fill_anim = Some(RectTransition::snap(rf)),
                    }
                }
            }
            (ActivePopover::Shapes, PopoverHit::Swatch(i)) if i < PEN_SWATCHES.len() => {
                self.tool_settings.shape_color = PEN_SWATCHES[i];
                if let Some(r) = pop_opt.as_ref().and_then(|p| p.swatches.get(i)) {
                    let rf = rect_i_to_f(*r);
                    match self.popover_sel_swatch_anim.as_mut() {
                        Some(a) => a.retarget(rf, SWATCH_SELECT_SLIDE_MS),
                        None => self.popover_sel_swatch_anim = Some(RectTransition::snap(rf)),
                    }
                }
            }
            _ => {}
        }
        self.request_redraw();
    }

    fn commit_crop(&mut self) -> bool {
        if let (Some(sc), Some(crop)) = (self.scene.as_mut(), self.draft_crop.take()) {
            let clamped = clamp_crop_rect(crop, sc.image_width(), sc.image_height());
            let changed = sc.set_crop(Some(clamped));
            self.active_tool = AnnotationTool::Pen;
            self.viewport.set_fit();
            self.invalidate_ocr();
            self.ocr_active = false;
            self.slide_active_tool_pill();
            self.show_toast("Crop applied");
            return changed;
        }
        false
    }

    fn should_auto_copy_after_edit(&self) -> bool {
        auto_copy_after_edit_enabled(self.config.auto_copy, self.base_frame.is_some())
    }

    fn cancel_crop(&mut self) {
        self.draft_crop = None;
        self.active_tool = AnnotationTool::Pen;
        self.slide_active_tool_pill();
        self.request_redraw();
    }

    fn zoom_in(&mut self) {
        if let Some(bounds) = self.active_view_bounds() {
            let layout = self.layout();
            let eff = self
                .viewport
                .effective_zoom(layout.canvas_rect_f(), bounds, CANVAS_PAD_DIP * layout.scale);
            self.viewport.step_zoom_in(eff);
            self.viewport
                .clamp_pan(layout.canvas_rect_f(), bounds, CANVAS_PAD_DIP * layout.scale);
            self.request_redraw();
        }
    }

    fn zoom_out(&mut self) {
        if let Some(bounds) = self.active_view_bounds() {
            let layout = self.layout();
            let eff = self
                .viewport
                .effective_zoom(layout.canvas_rect_f(), bounds, CANVAS_PAD_DIP * layout.scale);
            self.viewport.step_zoom_out(eff);
            self.viewport
                .clamp_pan(layout.canvas_rect_f(), bounds, CANVAS_PAD_DIP * layout.scale);
            self.request_redraw();
        }
    }

    fn rasterized_frame(&self) -> Result<FrameBuffer, CaptureError> {
        let base = self.base_frame.as_ref().ok_or(CaptureError::InvalidRegion)?;
        let scene = self.scene.as_ref().ok_or(CaptureError::InvalidRegion)?;
        rasterize_scene(base, scene)
    }
}

/// Modeless handle for the Main Editor Window driven by the tray daemon's message loop.
#[derive(Clone)]
pub struct EditorHandle {
    inner: Rc<RefCell<EditorInner>>,
}

impl EditorHandle {
    pub fn hwnd(&self) -> HWND {
        self.inner.borrow().hwnd
    }

    /// Reliably brings the Editor straight to the foreground, defeating the Windows
    /// foreground-lock timeout after hotkeys/overlay close: AttachThreadInput to the
    /// foreground thread, BringWindowToTop, a brief topmost -> normal Z-order bump,
    /// then SetForegroundWindow/SetFocus and an immediate clean normal Z-order restore.
    pub fn show(&self) {
        if let Ok(mut s) = self.inner.try_borrow_mut() {
            s.surface_fail_count = 0;
            s.needs_frame = true;
        }
        let hwnd = self.hwnd();
        if hwnd.0 == 0 {
            return;
        }
        unsafe {
            let cmd = if IsIconic(hwnd).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            };
            let _ = ShowWindow(hwnd, cmd);

            let fg = GetForegroundWindow();
            let cur_thread = GetCurrentThreadId();
            let fg_thread = if fg.0 != 0 {
                GetWindowThreadProcessId(fg, None)
            } else {
                0
            };
            let attached = fg_thread != 0
                && fg_thread != cur_thread
                && AttachThreadInput(cur_thread, fg_thread, true).as_bool();

            let _ = BringWindowToTop(hwnd);
            let show_flags = SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW;
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, show_flags);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetActiveWindow(hwnd);
            let _ = SetFocus(hwnd);
            let _ = SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);

            if attached {
                let _ = AttachThreadInput(cur_thread, fg_thread, false);
            }
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    pub fn open_settings(&self) {
        if let Ok(mut s) = self.inner.try_borrow_mut() {
            s.active_popover = ActivePopover::None;
            s.show_settings = true;
            s.request_redraw();
        }
        self.show();
    }

    pub fn is_visible(&self) -> bool {
        let hwnd = self.hwnd();
        hwnd.0 != 0 && unsafe { IsWindowVisible(hwnd).as_bool() }
    }

    pub fn hide(&self) {
        let hwnd = self.hwnd();
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        if let Ok(mut s) = self.inner.try_borrow_mut() {
            s.release_gpu_surfaces();
        }
    }

    pub fn force_paint(&self) {
        if let Ok(mut s) = self.inner.try_borrow_mut() {
            s.paint();
        }
    }

    pub fn load_frame_and_show(&self, frame: FrameBuffer) {
        self.load_frame_and_show_with_toast(frame, None);
    }

    /// Loads a fresh capture and optionally shows a toast (e.g. "Copied to clipboard").
    pub fn load_frame_and_show_with_toast(&self, frame: FrameBuffer, toast: Option<String>) {
        if let Ok(mut s) = self.inner.try_borrow_mut() {
            s.load_frame(frame, None);
            if let Some(msg) = toast {
                s.show_toast(msg);
            }
        }
        self.show();
    }

    pub fn load_frame_and_run_ocr(&self, frame: FrameBuffer) {
        self.load_frame_and_run_ocr_with_toast(frame, None);
    }

    pub fn load_frame_and_run_ocr_with_toast(&self, frame: FrameBuffer, toast: Option<String>) {
        if let Ok(mut s) = self.inner.try_borrow_mut() {
            s.load_frame(frame, None);
            let capture_toast = toast.clone();
            if let Some(msg) = toast {
                s.show_toast(msg);
            }
            s.enter_ocr_mode();
            if let Some(cap) = capture_toast {
                let merged = match s.toast.take() {
                    Some(ocr) if ocr != cap => format!("{cap} · {ocr}"),
                    _ => cap,
                };
                s.show_toast(merged);
            }
        }
        self.show();
    }

    pub fn sync_config(&self, cfg: EditorConfigSnapshot) {
        if let Ok(mut s) = self.inner.try_borrow_mut() {
            s.palette = Palette::resolve(cfg.theme);
            s.config = cfg;
            s.apply_dwm_chrome();
            s.request_redraw();
        }
    }

    pub fn destroy(&self) {
        if let Ok(mut s) = self.inner.try_borrow_mut() {
            s.release_gpu_surfaces();
        }
        let hwnd = self.hwnd();
        unsafe {
            if hwnd.0 != 0 {
                let raw = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if raw != 0 {
                    drop(Rc::from_raw(raw as *const RefCell<EditorInner>));
                }
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

/// Creates a modeless Main Editor Window integrated cleanly with the caller's message loop.
pub fn create_editor_window(
    config: EditorConfigSnapshot,
    initial_frame: Option<FrameBuffer>,
    initial_scene: Option<AnnotationScene>,
    callbacks: EditorCallbacks,
    standalone: bool,
    auto_close_ms: Option<u32>,
) -> Result<EditorHandle, CaptureError> {
    let d2d = EditorD2dResources::new()?;
    let palette = Palette::resolve(config.theme);
    let class_name = w!("RustSnipEditorWindow");
    let hinstance: HINSTANCE = unsafe {
        GetModuleHandleW(None)
            .map_err(|e| CaptureError::Win32(format!("GetModuleHandleW failed: {e}")))?
            .into()
    };

    unsafe {
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(editor_wndproc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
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
            WS_OVERLAPPEDWINDOW,
            120,
            80,
            1280,
            800,
            None,
            None,
            hinstance,
            None,
        )
    };
    if hwnd.0 == 0 {
        return Err(CaptureError::Win32("CreateWindowExW editor failed".into()));
    }

    let dpi = unsafe {
        let d = GetDpiForWindow(hwnd);
        if d == 0 { DEFAULT_DPI } else { d }
    };
    apply_window_icons(hwnd, dpi);
    let hz = query_primary_refresh_hz();
    let min_frame_us = frame_interval_us(hz);
    let frame_timer_ms = ((1000.0 / hz as f32).round() as u32).clamp(4, 16);
    let mut crc = windows::Win32::Foundation::RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut crc);
    }
    let init_w = (crc.right - crc.left).max(1);
    let init_h = (crc.bottom - crc.top).max(1);
    let init_layout = EditorLayout::compute(init_w, init_h, dpi, false);
    let init_media_r = rect_i_to_f(if config.media_mode == CaptureMediaMode::Video {
        init_layout.video_btn
    } else {
        init_layout.camera_btn
    });
    let init_tool_r = rect_i_to_f(init_layout.pen_btn);

    let inner = Rc::new(RefCell::new(EditorInner {
        hwnd,
        standalone,
        client_w: init_w,
        client_h: init_h,
        dpi,
        config,
        palette,
        base_frame: None,
        scene: None,
        viewport: ViewportTransform::default(),
        active_tool: AnnotationTool::Pen,
        tool_settings: ToolSettings::default(),
        hovered_button: None,
        hover_rect_anim: None,
        hover_alpha_anim: AnimValue::settled(0.0),
        pressed_button: None,
        press_alpha_anim: AnimValue::settled(0.0),
        media_pill_anim: RectTransition::snap(init_media_r),
        tool_pill_anim: RectTransition::snap(init_tool_r),
        dropdown: None,
        ocr_context_indices: Vec::new(),
        active_cursor: IDC_ARROW,
        active_popover: ActivePopover::None,
        popover_anim: AnimValue::settled(1.0),
        hovered_popover: None,
        popover_swatch_scales: [
            AnimValue::settled(1.0),
            AnimValue::settled(1.0),
            AnimValue::settled(1.0),
            AnimValue::settled(1.0),
            AnimValue::settled(1.0),
            AnimValue::settled(1.0),
        ],
        popover_sel_swatch_anim: None,
        popover_sel_size_anim: None,
        popover_sel_shape_anim: None,
        popover_sel_fill_anim: None,
        center_notice: None,
        center_notice_anim: AnimValue::settled(0.0),
        last_cursor_client: None,
        show_settings: false,
        draft_crop: None,
        drag: DragState::None,
        erased_in_drag: false,
        toast: None,
        ocr_active: false,
        ocr_result: None,
        ocr_sensitive: Vec::new(),
        ocr_selected_words: Vec::new(),
        last_move_time: 0,
        min_frame_us,
        frame_timer_ms,
        timer_running: false,
        needs_frame: true,
        surface_fail_count: 0,
        last_present: Instant::now(),
        d2d,
        surface: None,
        img_bmp: None,
        callbacks: Rc::new(RefCell::new(callbacks)),
        closed: false,
    }));

    if let Some(frame) = initial_frame {
        inner.borrow_mut().load_frame(frame, initial_scene);
    }
    inner.borrow().apply_dwm_chrome();

    let ptr = Rc::into_raw(inner.clone());
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        if let Some(ms) = auto_close_ms {
            let _ = SetTimer(hwnd, PREVIEW_EXIT_TIMER_ID, ms.max(100), None);
        }
    }

    Ok(EditorHandle { inner })
}

/// Opens a standalone Editor window and runs its message loop until closed.
pub fn run_editor_standalone(
    config: EditorConfigSnapshot,
    initial_frame: Option<FrameBuffer>,
    initial_scene: Option<AnnotationScene>,
    callbacks: EditorCallbacks,
    auto_close_ms: Option<u32>,
) -> Result<(), CaptureError> {
    let handle = create_editor_window(
        config,
        initial_frame,
        initial_scene,
        callbacks,
        true,
        auto_close_ms,
    )?;
    handle.show();
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if handle.inner.borrow().closed {
                break;
            }
        }
    }
    handle.destroy();
    Ok(())
}

fn run_save_dialog(
    hwnd: HWND,
    default_name: &str,
    default_format: CaptureFormat,
) -> Option<(PathBuf, ExportFormat)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dlg: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let filters = [
            COMDLG_FILTERSPEC { pszName: w!("PNG Image (*.png)"), pszSpec: w!("*.png") },
            COMDLG_FILTERSPEC { pszName: w!("JPEG Image (*.jpg)"), pszSpec: w!("*.jpg;*.jpeg") },
            COMDLG_FILTERSPEC { pszName: w!("Bitmap Image (*.bmp)"), pszSpec: w!("*.bmp") },
        ];
        let _ = dlg.SetFileTypes(&filters);
        match default_format {
            CaptureFormat::Png => {
                let _ = dlg.SetFileTypeIndex(1);
                let _ = dlg.SetDefaultExtension(w!("png"));
            }
            CaptureFormat::Jpeg => {
                let _ = dlg.SetFileTypeIndex(2);
                let _ = dlg.SetDefaultExtension(w!("jpg"));
            }
        }
        let wide_name: Vec<u16> = default_name.encode_utf16().chain(std::iter::once(0)).collect();
        let _ = dlg.SetFileName(PCWSTR(wide_name.as_ptr()));
        let opts = dlg.GetOptions().unwrap_or_default();
        let _ = dlg.SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM);
        if dlg.Show(hwnd).is_err() {
            return None;
        }
        let item = dlg.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok()?;
        windows::Win32::System::Com::CoTaskMemFree(Some(pwstr.0 as *const _));
        let path = PathBuf::from(path_str);
        let ft = dlg.GetFileTypeIndex().unwrap_or(1);
        let fmt = path
            .extension()
            .and_then(|e| e.to_str())
            .map(ExportFormat::from_extension)
            .unwrap_or(match ft {
                2 => ExportFormat::Jpeg,
                3 => ExportFormat::Bmp,
                _ => ExportFormat::Png,
            });
        Some((path, fmt))
    }
}

fn run_open_image_dialog(hwnd: HWND) -> Option<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dlg: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let filters = [COMDLG_FILTERSPEC {
            pszName: w!("Images (*.png;*.jpg;*.bmp)"),
            pszSpec: w!("*.png;*.jpg;*.jpeg;*.bmp"),
        }];
        let _ = dlg.SetFileTypes(&filters);
        let opts = dlg.GetOptions().unwrap_or_default();
        let _ = dlg.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST);
        if dlg.Show(hwnd).is_err() {
            return None;
        }
        let item = dlg.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = pwstr.to_string().ok()?;
        windows::Win32::System::Com::CoTaskMemFree(Some(pwstr.0 as *const _));
        Some(PathBuf::from(s))
    }
}

fn run_pick_folder_dialog(hwnd: HWND) -> Option<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dlg: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().unwrap_or_default();
        let _ = dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST);
        if dlg.Show(hwnd).is_err() {
            return None;
        }
        let item = dlg.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = pwstr.to_string().ok()?;
        windows::Win32::System::Com::CoTaskMemFree(Some(pwstr.0 as *const _));
        Some(PathBuf::from(s))
    }
}

fn crop_cursor_for(handle: CropHandle) -> PCWSTR {
    match handle {
        CropHandle::Nw | CropHandle::Se => IDC_SIZENWSE,
        CropHandle::Ne | CropHandle::Sw => IDC_SIZENESW,
        CropHandle::N | CropHandle::S => IDC_SIZENS,
        CropHandle::E | CropHandle::W => IDC_SIZEWE,
        CropHandle::Move => IDC_SIZEALL,
    }
}

unsafe extern "system" fn editor_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let raw = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if raw == 0 {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state_rc = Rc::from_raw(raw as *const RefCell<EditorInner>);

    let (handled, action, callbacks_rc) = {
        let Ok(mut s) = state_rc.try_borrow_mut() else {
            std::mem::forget(state_rc);
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        let cb_rc = s.callbacks.clone();
        let (h, act) = match msg {
            WM_GETMINMAXINFO => {
                let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                let scale = s.dpi as f32 / 96.0;
                mmi.ptMinTrackSize.x = (820.0 * scale) as i32;
                mmi.ptMinTrackSize.y = (500.0 * scale) as i32;
                (true, EditorAction::None)
            }
            WM_ERASEBKGND => (true, EditorAction::None),
            WM_SIZE => {
                let w = (lparam.0 & 0xFFFF) as i32;
                let h = ((lparam.0 >> 16) & 0xFFFF) as i32;
                s.client_w = w.max(1);
                s.client_h = h.max(1);
                let (cw, ch) = (s.client_w as u32, s.client_h as u32);
                if let Some(surf) = s.surface.as_mut() {
                    let _ = surf.resize(cw, ch);
                }
                s.paint();
                (true, EditorAction::None)
            }
            WM_DPICHANGED => {
                s.dpi = (wparam.0 & 0xFFFF) as u32;
                apply_window_icons(hwnd, s.dpi);
                s.request_redraw();
                (true, EditorAction::None)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                s.paint();
                let _ = EndPaint(hwnd, &ps);
                s.sync_frame_timer();
                (true, EditorAction::None)
            }
            WM_TIMER => {
                if wparam.0 == FRAME_TIMER_ID {
                    // Paint unconditionally so the final settled (1.0) animation frame always renders.
                    if s.surface_fail_count < 3 {
                        s.paint();
                    } else {
                        s.needs_frame = false;
                    }
                    s.sync_frame_timer();
                } else if wparam.0 == TOAST_TIMER_ID {
                    let _ = KillTimer(hwnd, TOAST_TIMER_ID);
                    s.toast = None;
                    s.request_redraw();
                } else if wparam.0 == CENTER_NOTICE_TIMER_ID {
                    let _ = KillTimer(hwnd, CENTER_NOTICE_TIMER_ID);
                    s.center_notice_anim.set_target(0.0, CENTER_NOTICE_FADE_MS);
                    s.request_redraw();
                } else if wparam.0 == PREVIEW_EXIT_TIMER_ID {
                    let _ = KillTimer(hwnd, PREVIEW_EXIT_TIMER_ID);
                    s.closed = true;
                    return {
                        if s.standalone {
                            PostQuitMessage(0);
                        }
                        drop(s);
                        std::mem::forget(state_rc);
                        LRESULT(0)
                    };
                }
                (true, EditorAction::None)
            }
            WM_CAPTURECHANGED => {
                if lparam.0 != hwnd.0 && !matches!(s.drag, DragState::None) {
                    s.drag = DragState::None;
                    s.request_redraw();
                }
                (true, EditorAction::None)
            }
            WM_SETCURSOR => {
                let hit = (lparam.0 & 0xFFFF) as u32;
                if hit == HTCLIENT {
                    let layout = s.layout();
                    let over_dd = s
                        .last_cursor_client
                        .and_then(|p| s.dropdown.as_ref().map(|d| d.contains(p)))
                        .unwrap_or(false);
                    let over_pop = s
                        .last_cursor_client
                        .and_then(|p| {
                            ToolPopoverLayout::compute(s.active_popover, &layout, s.dpi)
                                .map(|pop| pop.box_rect.contains(p))
                        })
                        .unwrap_or(false);
                    let show_pan = matches!(s.drag, DragState::Panning { .. })
                        || (should_start_canvas_pan(is_ctrl_down(0), is_space_down(), s.base_frame.is_some())
                            && s.last_cursor_client
                                .map(|p| layout.canvas.contains(p))
                                .unwrap_or(false)
                            && !s.show_settings
                            && !over_dd
                            && !over_pop);
                    if show_pan {
                        if let Ok(c) = LoadCursorW(None, IDC_SIZEALL) {
                            let _ = SetCursor(c);
                        }
                    } else if let Ok(c) = LoadCursorW(None, s.active_cursor) {
                        let _ = SetCursor(c);
                    }
                    (true, EditorAction::None)
                } else {
                    (false, EditorAction::None)
                }
            }
            WM_CLOSE => (true, EditorAction::HideOrClose),
            WM_DESTROY => {
                s.closed = true;
                if s.standalone {
                    PostQuitMessage(0);
                }
                (true, EditorAction::None)
            }
            WM_MOUSEWHEEL => {
                let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                if ctrl && s.base_frame.is_some() && delta != 0 {
                    let mut cp = POINT {
                        x: (lparam.0 & 0xFFFF) as i16 as i32,
                        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                    };
                    let _ = ScreenToClient(hwnd, &mut cp);
                    if let Some(bounds) = s.active_view_bounds() {
                        let layout = s.layout();
                        let factor = 1.18f32.powf(delta as f32 / 120.0);
                        s.viewport.zoom_at_cursor(
                            factor,
                            PointF::new(cp.x as f32, cp.y as f32),
                            layout.canvas_rect_f(),
                            bounds,
                            CANVAS_PAD_DIP * layout.scale,
                        );
                        s.request_redraw();
                    }
                    (true, EditorAction::None)
                } else {
                    (false, EditorAction::None)
                }
            }
            WM_KEYDOWN => {
                let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                let vk = wparam.0 as u32;
                let mut act = EditorAction::None;
                if s.dropdown.is_some() {
                    if vk == VK_ESCAPE.0 as u32 {
                        s.dropdown = None;
                        s.request_redraw();
                    } else if vk == VK_UP.0 as u32 {
                        if let Some(dd) = s.dropdown.as_mut() {
                            dd.move_focus_up();
                        }
                        s.request_redraw();
                    } else if vk == VK_DOWN.0 as u32 {
                        if let Some(dd) = s.dropdown.as_mut() {
                            dd.move_focus_down();
                        }
                        s.request_redraw();
                    } else if vk == VK_RETURN.0 as u32 {
                        let chosen = s
                            .dropdown
                            .as_ref()
                            .and_then(|dd| dd.focused_id().map(|id| (dd.kind, id)));
                        if let Some((kind, id)) = chosen {
                            act = s.apply_dropdown_selection(kind, id);
                        } else {
                            s.dropdown = None;
                            s.request_redraw();
                        }
                    }
                } else if vk == VK_ESCAPE.0 as u32 {
                    if s.show_settings {
                        s.show_settings = false;
                        s.request_redraw();
                    } else if s.active_popover != ActivePopover::None {
                        s.active_popover = ActivePopover::None;
                        s.request_redraw();
                    } else if s.ocr_active {
                        if !s.ocr_selected_words.is_empty() {
                            s.ocr_selected_words.clear();
                            s.request_redraw();
                        } else {
                            s.exit_ocr_mode();
                        }
                    } else if s.active_tool == AnnotationTool::Crop {
                        s.cancel_crop();
                    }
                } else if vk == VK_RETURN.0 as u32 && s.active_tool == AnnotationTool::Crop {
                    if s.commit_crop() && s.should_auto_copy_after_edit() {
                        act = EditorAction::CopyRasterized { async_fast: true };
                    }
                } else if ctrl && vk == b'Z' as u32 {
                    let mut crop_changed = false;
                    let mut changed = false;
                    if let Some(sc) = s.scene.as_mut() {
                        let before = sc.crop();
                        changed = if shift { sc.redo() } else { sc.undo() };
                        crop_changed = sc.crop() != before;
                    }
                    if crop_changed {
                        s.invalidate_ocr();
                        s.ocr_active = false;
                    }
                    if changed && s.should_auto_copy_after_edit() {
                        act = EditorAction::CopyRasterized { async_fast: true };
                    }
                    s.request_redraw();
                } else if ctrl && vk == b'Y' as u32 {
                    let mut crop_changed = false;
                    let mut changed = false;
                    if let Some(sc) = s.scene.as_mut() {
                        let before = sc.crop();
                        changed = sc.redo();
                        crop_changed = sc.crop() != before;
                    }
                    if crop_changed {
                        s.invalidate_ocr();
                        s.ocr_active = false;
                    }
                    if changed && s.should_auto_copy_after_edit() {
                        act = EditorAction::CopyRasterized { async_fast: true };
                    }
                    s.request_redraw();
                } else if ctrl && vk == b'A' as u32 && s.ocr_active {
                    if let Some(ocr) = s.ocr_result.as_ref() {
                        s.ocr_selected_words = (0..ocr.word_count()).collect();
                        s.request_redraw();
                    }
                } else if ctrl && vk == b'C' as u32 && s.base_frame.is_some() {
                    if s.ocr_active && !s.ocr_selected_words.is_empty() {
                        if let Some(ocr) = s.ocr_result.as_ref() {
                            let text = ocr.selected_text(&s.ocr_selected_words);
                            if !text.is_empty() {
                                act = EditorAction::CopyText {
                                    text,
                                    toast: "Copied selected text",
                                };
                            }
                        }
                    } else {
                        act = EditorAction::CopyRasterized { async_fast: false };
                    }
                } else if ctrl && vk == b'S' as u32 && s.base_frame.is_some() {
                    act = EditorAction::SaveDialog;
                } else if ctrl && vk == b'O' as u32 {
                    act = EditorAction::OpenImageDialog;
                } else if ctrl && vk == b'N' as u32 {
                    act = EditorAction::RequestNewCapture {
                        mode: s.config.capture_mode,
                        media_mode: s.config.media_mode,
                        delay: s.config.delay,
                    };
                } else if ctrl && vk == b'0' as u32 {
                    s.viewport.set_fit();
                    s.request_redraw();
                } else if ctrl && vk == b'1' as u32 {
                    s.viewport.set_manual_zoom(1.0);
                    s.request_redraw();
                } else if ctrl && (vk == 0xBB || vk == 0x6B) {
                    s.zoom_in();
                } else if ctrl && (vk == 0xBD || vk == 0x6D) {
                    s.zoom_out();
                } else if vk == VK_CONTROL.0 as u32 || vk == VK_SPACE.0 as u32 {
                    s.refresh_cursor_for_current_modifiers();
                }
                (true, act)
            }
            WM_KEYUP => {
                let vk = wparam.0 as u32;
                if vk == VK_CONTROL.0 as u32 || vk == VK_SPACE.0 as u32 {
                    s.refresh_cursor_for_current_modifiers();
                }
                (false, EditorAction::None)
            }
            WM_MBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                s.drag = DragState::Panning {
                    start_x: x,
                    start_y: y,
                    initial_pan_x: s.viewport.pan_x,
                    initial_pan_y: s.viewport.pan_y,
                };
                let _ = SetCapture(hwnd);
                (true, EditorAction::None)
            }
            WM_MBUTTONUP => {
                if matches!(s.drag, DragState::Panning { .. }) {
                    s.drag = DragState::None;
                    (true, EditorAction::ReleaseCapture)
                } else {
                    (true, EditorAction::None)
                }
            }
            WM_RBUTTONUP => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if s.dropdown.is_some() {
                    s.dropdown = None;
                    s.request_redraw();
                } else if s.ocr_active && !s.show_settings {
                    if let Some(img_pt) = s.screen_to_image(x, y) {
                        let hit_idx = s.ocr_result.as_ref().and_then(|o| o.hit_test_word(img_pt));
                        let indices = if let Some(idx) = hit_idx {
                            if s.ocr_selected_words.contains(&idx) {
                                s.ocr_selected_words.clone()
                            } else {
                                s.ocr_selected_words = vec![idx];
                                vec![idx]
                            }
                        } else if !s.ocr_selected_words.is_empty() {
                            s.ocr_selected_words.clone()
                        } else {
                            Vec::new()
                        };
                        if !indices.is_empty() {
                            s.open_ocr_context_dropdown(x, y, indices);
                            s.request_redraw();
                        }
                    }
                }
                (true, EditorAction::None)
            }
            WM_MOUSEMOVE => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let pt = crate::capture::PointI::new(x, y);
                s.last_cursor_client = Some(pt);
                let layout = s.layout();

                if !matches!(s.drag, DragState::None) {
                    match &mut s.drag {
                        DragState::Panning {
                            start_x,
                            start_y,
                            initial_pan_x,
                            initial_pan_y,
                        } => {
                            let dx = (x - *start_x) as f32;
                            let dy = (y - *start_y) as f32;
                            let (nx, ny) = (*initial_pan_x + dx, *initial_pan_y + dy);
                            s.viewport.pan_x = nx;
                            s.viewport.pan_y = ny;
                            if let Some(bounds) = s.active_view_bounds() {
                                s.viewport.clamp_pan_interactive(
                                    layout.canvas_rect_f(),
                                    bounds,
                                    CANVAS_PAD_DIP * layout.scale,
                                );
                            }
                            s.apply_cursor(CursorChoice::System(IDC_SIZEALL));
                            s.request_redraw();
                        }
                        DragState::DrawingPen(_) | DragState::DrawingHighlighter(_) => {
                            let samples = s.read_coalesced_image_points(x, y);
                            if !samples.is_empty() {
                                match &mut s.drag {
                                    DragState::DrawingPen(pts)
                                    | DragState::DrawingHighlighter(pts) => {
                                        for img_pt in samples {
                                            if pts
                                                .last()
                                                .map(|last| last.dist(img_pt) >= 0.8)
                                                .unwrap_or(true)
                                            {
                                                pts.push(img_pt);
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                                s.request_redraw();
                            }
                        }
                        DragState::DrawingShape { .. } => {
                            if let Some(img_pt) = s.screen_to_image(x, y) {
                                if let DragState::DrawingShape { current, .. } = &mut s.drag {
                                    *current = img_pt;
                                }
                                s.request_redraw();
                            }
                        }
                        DragState::Erasing => {
                            if let Some(img_pt) = s.screen_to_image(x, y) {
                                let radius = s.tool_settings.eraser_radius;
                                if let Some(sc) = s.scene.as_mut() {
                                    if sc.erase_at(img_pt, radius).is_some() {
                                        s.erased_in_drag = true;
                                        s.request_redraw();
                                    }
                                }
                            }
                        }
                        DragState::CropHandle {
                            handle,
                            start_img,
                            initial,
                        } => {
                            let (h_kind, s_img, init) = (*handle, *start_img, *initial);
                            if let (Some(img_pt), Some(sc)) = (s.screen_to_image(x, y), s.scene.as_ref()) {
                                let dx = (img_pt.x - s_img.x).round() as i32;
                                let dy = (img_pt.y - s_img.y).round() as i32;
                                s.draft_crop = Some(apply_crop_handle_drag(
                                    init,
                                    h_kind,
                                    dx,
                                    dy,
                                    sc.image_width(),
                                    sc.image_height(),
                                ));
                                s.request_redraw();
                            }
                        }
                        DragState::OcrSelecting { anchor } => {
                            let anchor_idx = *anchor;
                            if let Some(img_pt) = s.screen_to_image(x, y) {
                                if let Some(ocr) = s.ocr_result.as_ref() {
                                    if let Some(cur_idx) = ocr.hit_test_word(img_pt) {
                                        s.ocr_selected_words =
                                            ocr.words_in_range(anchor_idx, cur_idx);
                                        s.request_redraw();
                                    }
                                }
                            }
                        }
                        DragState::OcrMarquee { start, .. } => {
                            let st = *start;
                            if let Some(img_pt) = s.screen_to_image(x, y) {
                                let marq = RectF::new(st.x, st.y, img_pt.x, img_pt.y);
                                if let Some(ocr) = s.ocr_result.as_ref() {
                                    s.ocr_selected_words = ocr.words_in_rect(marq);
                                }
                                s.drag = DragState::OcrMarquee {
                                    start: st,
                                    current: img_pt,
                                };
                                s.request_redraw();
                            }
                        }
                        DragState::None => {}
                    }
                } else {
                    let prev_hover = s.hovered_button;
                    let mut dd_changed = false;
                    let dd_hit = s.dropdown.as_ref().and_then(|dd| dd.hit_index(pt));
                    let over_dd = s.dropdown.as_ref().map(|dd| dd.contains(pt)).unwrap_or(false);
                    if let Some(dd) = s.dropdown.as_mut() {
                        dd_changed = dd.set_hover(dd_hit);
                    }
                    let pop_layout = ToolPopoverLayout::compute(s.active_popover, &layout, s.dpi);
                    let pop_hit = pop_layout.as_ref().and_then(|pop| pop.hit_test(pt));
                    let over_popover = pop_layout
                        .as_ref()
                        .map(|pop| pop.box_rect.contains(pt))
                        .unwrap_or(false);
                    if !over_dd && !s.show_settings {
                        s.set_hovered_popover(pop_hit);
                    } else {
                        s.set_hovered_popover(None);
                    }
                    let mut hover = if over_dd {
                        None
                    } else {
                        layout.hit_test_chrome(pt, s.base_frame.is_some())
                    };
                    let mut cursor_choice = if over_dd {
                        if dd_hit.is_some() {
                            CursorChoice::System(IDC_HAND)
                        } else {
                            CursorChoice::System(IDC_ARROW)
                        }
                    } else if hover.is_some() {
                        CursorChoice::System(IDC_HAND)
                    } else if over_popover {
                        if pop_hit.is_some() {
                            CursorChoice::System(IDC_HAND)
                        } else {
                            CursorChoice::System(IDC_ARROW)
                        }
                    } else {
                        CursorChoice::System(IDC_ARROW)
                    };
                    if hover.is_none() && !over_dd && !over_popover && !s.show_settings && s.ocr_active {
                        if let Some(pill) = s.ocr_pill_layout() {
                            hover = pill.hit_test(pt);
                            if hover.is_some() {
                                cursor_choice = CursorChoice::System(IDC_HAND);
                            }
                        }
                    }
                    if hover.is_none()
                        && !over_dd
                        && !over_popover
                        && !s.show_settings
                        && layout.canvas.contains(pt)
                        && should_start_canvas_pan(is_ctrl_down(wparam.0), is_space_down(), s.base_frame.is_some())
                    {
                        cursor_choice = CursorChoice::System(IDC_SIZEALL);
                    } else if hover.is_none() && !over_dd && !over_popover && !s.show_settings && s.active_tool == AnnotationTool::Crop {
                        if let (Some(sc), Some(crop)) = (s.scene.as_ref(), s.draft_crop) {
                            let bounds = sc.full_bounds();
                            let pad = CANVAS_PAD_DIP * layout.scale;
                            let dr = s.viewport.display_rect(layout.canvas_rect_f(), bounds, pad);
                            let z = s.viewport.effective_zoom(layout.canvas_rect_f(), bounds, pad);
                            let cr = RectF::new(
                                dr.left + crop.left as f32 * z,
                                dr.top + crop.top as f32 * z,
                                dr.left + crop.right as f32 * z,
                                dr.top + crop.bottom as f32 * z,
                            );
                            let cbar = CropBarLayout::compute(cr, layout.canvas, s.dpi);
                            if cbar.apply_btn.contains(pt) {
                                hover = Some(EditorButton::CropApply);
                                cursor_choice = CursorChoice::System(IDC_HAND);
                            } else if cbar.cancel_btn.contains(pt) {
                                hover = Some(EditorButton::CropCancel);
                                cursor_choice = CursorChoice::System(IDC_HAND);
                            } else if let Some(img_pt) = s.screen_to_image(x, y) {
                                if let Some(ch) = hit_test_crop_handle(crop, img_pt, 9.0 / z.max(0.2)) {
                                    cursor_choice = CursorChoice::System(crop_cursor_for(ch));
                                }
                            }
                        }
                    } else if hover.is_none()
                        && !over_dd
                        && !over_popover
                        && layout.canvas.contains(pt)
                        && s.base_frame.is_some()
                        && !s.show_settings
                    {
                        cursor_choice = s.compute_canvas_cursor(x, y, &layout);
                    }
                    s.apply_cursor(cursor_choice);
                    s.set_hover_button(hover, &layout);
                    if prev_hover != hover || dd_changed {
                        s.request_redraw();
                    }
                }
                (true, EditorAction::None)
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let pt = crate::capture::PointI::new(x, y);
                let layout = s.layout();
                let mut act = EditorAction::None;
                s.erased_in_drag = false;

                // 1. Settings sheet intercepts all clicks when open
                if s.show_settings {
                    let sheet = SettingsSheetLayout::compute(s.client_w, s.client_h, s.dpi);
                    if let Some(hit) = sheet.hit_test(pt) {
                        match hit {
                            SettingsHit::Close => {
                                s.show_settings = false;
                                s.request_redraw();
                            }
                            SettingsHit::ToggleAutoCopy => {
                                s.config.auto_copy = !s.config.auto_copy;
                                act = EditorAction::NotifySettingsChanged;
                                s.request_redraw();
                            }
                            SettingsHit::ToggleAutoSave => {
                                s.config.auto_save = !s.config.auto_save;
                                act = EditorAction::NotifySettingsChanged;
                                s.request_redraw();
                            }
                            SettingsHit::ToggleOpenEditor => {
                                s.config.open_editor_after_capture =
                                    !s.config.open_editor_after_capture;
                                act = EditorAction::NotifySettingsChanged;
                                s.request_redraw();
                            }
                            SettingsHit::ToggleStartup => {
                                act = EditorAction::ToggleStartup;
                            }
                            SettingsHit::FormatPng => {
                                s.config.default_format = CaptureFormat::Png;
                                act = EditorAction::NotifySettingsChanged;
                                s.request_redraw();
                            }
                            SettingsHit::FormatJpeg => {
                                s.config.default_format = CaptureFormat::Jpeg;
                                act = EditorAction::NotifySettingsChanged;
                                s.request_redraw();
                            }
                            SettingsHit::BrowseFolder => act = EditorAction::BrowseSaveFolder,
                            SettingsHit::ThemeSystem => {
                                s.config.theme = ThemeMode::System;
                                s.palette = Palette::resolve(s.config.theme);
                                s.apply_dwm_chrome();
                                act = EditorAction::NotifySettingsChanged;
                                s.request_redraw();
                            }
                            SettingsHit::ThemeDark => {
                                s.config.theme = ThemeMode::Dark;
                                s.palette = Palette::resolve(s.config.theme);
                                s.apply_dwm_chrome();
                                act = EditorAction::NotifySettingsChanged;
                                s.request_redraw();
                            }
                            SettingsHit::ThemeLight => {
                                s.config.theme = ThemeMode::Light;
                                s.palette = Palette::resolve(s.config.theme);
                                s.apply_dwm_chrome();
                                act = EditorAction::NotifySettingsChanged;
                                s.request_redraw();
                            }
                        }
                    } else if !sheet.card.contains(pt) {
                        s.show_settings = false;
                        s.request_redraw();
                    }
                    return {
                        drop(s);
                        dispatch_deferred_editor_action(hwnd, act, &state_rc, &cb_rc);
                        std::mem::forget(state_rc);
                        LRESULT(0)
                    };
                }

                // 1b. Active custom Direct2D Fluent dropdown intercepts clicks
                if let Some((kind, id, inside)) = s
                    .dropdown
                    .as_ref()
                    .map(|dd| (dd.kind, dd.hit_id(pt), dd.contains(pt)))
                {
                    if let Some(item_id) = id {
                        act = s.apply_dropdown_selection(kind, item_id);
                        return {
                            drop(s);
                            dispatch_deferred_editor_action(hwnd, act, &state_rc, &cb_rc);
                            std::mem::forget(state_rc);
                            LRESULT(0)
                        };
                    } else if inside {
                        return {
                            drop(s);
                            std::mem::forget(state_rc);
                            LRESULT(0)
                        };
                    } else {
                        s.dropdown = None;
                        s.request_redraw();
                        // Fall through so clicking another toolbar button opens it immediately!
                    }
                }

                // 2. Active tool popover intercepts clicks inside its box
                if let Some(pop) = ToolPopoverLayout::compute(s.active_popover, &layout, s.dpi) {
                    if pop.box_rect.contains(pt) {
                        if let Some(hit) = pop.hit_test(pt) {
                            s.handle_tool_popover_click(hit);
                        }
                        return {
                            drop(s);
                            std::mem::forget(state_rc);
                            LRESULT(0)
                        };
                    }
                }

                // 3. Command bar & status strip buttons
                if let Some(btn) = layout.hit_test_chrome(pt, s.base_frame.is_some()) {
                    s.trigger_press(btn);
                    match btn {
                        EditorButton::NewCapture => {
                            s.active_popover = ActivePopover::None;
                            s.dropdown = None;
                            act = EditorAction::RequestNewCapture {
                                mode: s.config.capture_mode,
                                media_mode: s.config.media_mode,
                                delay: s.config.delay,
                            };
                        }
                        EditorButton::Camera => {
                            s.dropdown = None;
                            s.config.media_mode = CaptureMediaMode::Camera;
                            s.clear_center_notice();
                            s.slide_media_pill();
                            act = EditorAction::NotifySettingsChanged;
                            s.request_redraw();
                        }
                        EditorButton::Video => {
                            s.dropdown = None;
                            s.config.media_mode = CaptureMediaMode::Video;
                            s.slide_media_pill();
                            if s.base_frame.is_some() {
                                s.show_center_notice("Video mode ready. Click + New to record.");
                            } else {
                                s.clear_center_notice();
                                s.request_redraw();
                            }
                            act = EditorAction::NotifySettingsChanged;
                        }
                        EditorButton::CaptureMode => {
                            s.active_popover = ActivePopover::None;
                            let already_open = matches!(
                                s.dropdown.as_ref().map(|d| d.kind),
                                Some(DropdownKind::EditorMode)
                            );
                            if already_open {
                                s.dropdown = None;
                            } else {
                                s.open_mode_dropdown();
                            }
                            s.request_redraw();
                        }
                        EditorButton::Delay => {
                            s.active_popover = ActivePopover::None;
                            let already_open = matches!(
                                s.dropdown.as_ref().map(|d| d.kind),
                                Some(DropdownKind::EditorDelay)
                            );
                            if already_open {
                                s.dropdown = None;
                            } else {
                                s.open_delay_dropdown();
                            }
                            s.request_redraw();
                        }
                        EditorButton::Pen => {
                            s.dropdown = None;
                            s.exit_ocr_mode();
                            let next_pop = if s.active_tool == AnnotationTool::Pen {
                                if s.active_popover == ActivePopover::Pen {
                                    ActivePopover::None
                                } else {
                                    ActivePopover::Pen
                                }
                            } else {
                                s.active_tool = AnnotationTool::Pen;
                                s.draft_crop = None;
                                s.slide_active_tool_pill();
                                ActivePopover::Pen
                            };
                            s.set_popover(next_pop);
                        }
                        EditorButton::Highlighter => {
                            s.dropdown = None;
                            s.exit_ocr_mode();
                            let next_pop = if s.active_tool == AnnotationTool::Highlighter {
                                if s.active_popover == ActivePopover::Highlighter {
                                    ActivePopover::None
                                } else {
                                    ActivePopover::Highlighter
                                }
                            } else {
                                s.active_tool = AnnotationTool::Highlighter;
                                s.draft_crop = None;
                                s.slide_active_tool_pill();
                                ActivePopover::Highlighter
                            };
                            s.set_popover(next_pop);
                        }
                        EditorButton::Eraser => {
                            s.dropdown = None;
                            s.exit_ocr_mode();
                            s.active_tool = AnnotationTool::Eraser;
                            s.active_popover = ActivePopover::None;
                            s.draft_crop = None;
                            s.slide_active_tool_pill();
                            s.request_redraw();
                        }
                        EditorButton::Shapes => {
                            s.dropdown = None;
                            s.exit_ocr_mode();
                            let next_pop = if s.active_tool == AnnotationTool::Shape {
                                if s.active_popover == ActivePopover::Shapes {
                                    ActivePopover::None
                                } else {
                                    ActivePopover::Shapes
                                }
                            } else {
                                s.active_tool = AnnotationTool::Shape;
                                s.draft_crop = None;
                                s.slide_active_tool_pill();
                                ActivePopover::Shapes
                            };
                            s.set_popover(next_pop);
                        }
                        EditorButton::Crop => {
                            s.dropdown = None;
                            s.exit_ocr_mode();
                            s.active_popover = ActivePopover::None;
                            if s.active_tool == AnnotationTool::Crop {
                                s.cancel_crop();
                            } else if let Some(eff) = s.scene.as_ref().map(|sc| sc.effective_bounds()) {
                                s.active_tool = AnnotationTool::Crop;
                                s.draft_crop = Some(eff);
                                s.viewport.set_fit();
                                s.slide_active_tool_pill();
                                s.request_redraw();
                            }
                        }
                        EditorButton::TextActions => {
                            s.dropdown = None;
                            if s.ocr_active {
                                s.exit_ocr_mode();
                            } else {
                                s.enter_ocr_mode();
                            }
                        }
                        EditorButton::Undo => {
                            s.dropdown = None;
                            s.active_popover = ActivePopover::None;
                            let mut crop_changed = false;
                            let mut changed = false;
                            if let Some(sc) = s.scene.as_mut() {
                                let before = sc.crop();
                                changed = sc.undo();
                                crop_changed = sc.crop() != before;
                            }
                            if crop_changed {
                                s.invalidate_ocr();
                                s.ocr_active = false;
                            }
                            if changed && s.should_auto_copy_after_edit() {
                                act = EditorAction::CopyRasterized { async_fast: true };
                            }
                            s.request_redraw();
                        }
                        EditorButton::Redo => {
                            s.dropdown = None;
                            s.active_popover = ActivePopover::None;
                            let mut crop_changed = false;
                            let mut changed = false;
                            if let Some(sc) = s.scene.as_mut() {
                                let before = sc.crop();
                                changed = sc.redo();
                                crop_changed = sc.crop() != before;
                            }
                            if crop_changed {
                                s.invalidate_ocr();
                                s.ocr_active = false;
                            }
                            if changed && s.should_auto_copy_after_edit() {
                                act = EditorAction::CopyRasterized { async_fast: true };
                            }
                            s.request_redraw();
                        }
                        EditorButton::Copy => {
                            s.dropdown = None;
                            s.active_popover = ActivePopover::None;
                            act = EditorAction::CopyRasterized { async_fast: false };
                        }
                        EditorButton::Save => {
                            s.dropdown = None;
                            s.active_popover = ActivePopover::None;
                            act = EditorAction::SaveDialog;
                        }
                        EditorButton::Overflow => {
                            s.active_popover = ActivePopover::None;
                            let already_open = matches!(
                                s.dropdown.as_ref().map(|d| d.kind),
                                Some(DropdownKind::EditorOverflow)
                            );
                            if already_open {
                                s.dropdown = None;
                            } else {
                                s.open_overflow_dropdown();
                            }
                            s.request_redraw();
                        }
                        EditorButton::ZoomOut => s.zoom_out(),
                        EditorButton::ZoomIn => s.zoom_in(),
                        EditorButton::ZoomLabel => {
                            if s.viewport.fit_mode {
                                s.viewport.set_manual_zoom(1.0);
                            } else {
                                s.viewport.set_fit();
                            }
                            s.request_redraw();
                        }
                        EditorButton::CropApply => {
                            if s.commit_crop() && s.should_auto_copy_after_edit() {
                                act = EditorAction::CopyRasterized { async_fast: true };
                            }
                        }
                        EditorButton::CropCancel => s.cancel_crop(),
                        EditorButton::OcrCopyAll => {
                            if let Some(ocr) = s.ocr_result.as_ref() {
                                let text = ocr.full_text();
                                if !text.is_empty() {
                                    act = EditorAction::CopyText {
                                        text,
                                        toast: "Copied all text",
                                    };
                                } else {
                                    s.show_toast("No text found in image");
                                }
                            }
                        }
                        EditorButton::OcrQuickRedact => {
                            if s.apply_quick_redact() && s.should_auto_copy_after_edit() {
                                act = EditorAction::CopyRasterized { async_fast: true };
                            }
                        }
                    }
                } else if s.ocr_active
                    && s.ocr_pill_layout().map(|p| p.pill.contains(pt)).unwrap_or(false)
                {
                    if let Some(btn) = s.ocr_pill_layout().and_then(|p| p.hit_test(pt)) {
                        match btn {
                            EditorButton::OcrCopyAll => {
                                if let Some(ocr) = s.ocr_result.as_ref() {
                                    let text = ocr.full_text();
                                    if !text.is_empty() {
                                        act = EditorAction::CopyText {
                                            text,
                                            toast: "Copied all text",
                                        };
                                    } else {
                                        s.show_toast("No text found in image");
                                    }
                                }
                            }
                            EditorButton::OcrQuickRedact => {
                                if s.apply_quick_redact() && s.should_auto_copy_after_edit() {
                                    act = EditorAction::CopyRasterized { async_fast: true };
                                }
                            }
                            _ => {}
                        }
                    }
                } else if layout.canvas.contains(pt) && s.base_frame.is_some() {
                    s.active_popover = ActivePopover::None;
                    s.hovered_popover = None;
                    // Ctrl + Left-Drag (or Space + Left-Drag) ALWAYS pans the canvas,
                    // regardless of which markup/OCR/Crop tool is selected (zero accidental strokes).
                    if should_start_canvas_pan(is_ctrl_down(wparam.0), is_space_down(), true) {
                        s.drag = DragState::Panning {
                            start_x: x,
                            start_y: y,
                            initial_pan_x: s.viewport.pan_x,
                            initial_pan_y: s.viewport.pan_y,
                        };
                        s.apply_cursor(CursorChoice::System(IDC_SIZEALL));
                        let _ = SetCapture(hwnd);
                    } else if s.ocr_active {
                        if let Some(img_pt) = s.screen_to_image(x, y) {
                            let hit = s.ocr_result.as_ref().and_then(|o| o.hit_test_word(img_pt));
                            if let Some(idx) = hit {
                                s.ocr_selected_words = vec![idx];
                                s.drag = DragState::OcrSelecting { anchor: idx };
                                let _ = SetCapture(hwnd);
                            } else {
                                s.ocr_selected_words.clear();
                                s.drag = DragState::OcrMarquee {
                                    start: img_pt,
                                    current: img_pt,
                                };
                                let _ = SetCapture(hwnd);
                            }
                            s.request_redraw();
                        }
                    } else if s.active_tool == AnnotationTool::Crop {
                        if let (Some(sc), Some(crop)) = (s.scene.as_ref(), s.draft_crop) {
                            let bounds = sc.full_bounds();
                            let pad = CANVAS_PAD_DIP * layout.scale;
                            let dr = s.viewport.display_rect(layout.canvas_rect_f(), bounds, pad);
                            let z = s.viewport.effective_zoom(layout.canvas_rect_f(), bounds, pad);
                            let cr = RectF::new(
                                dr.left + crop.left as f32 * z,
                                dr.top + crop.top as f32 * z,
                                dr.left + crop.right as f32 * z,
                                dr.top + crop.bottom as f32 * z,
                            );
                            let cbar = CropBarLayout::compute(cr, layout.canvas, s.dpi);
                            if cbar.apply_btn.contains(pt) {
                                if s.commit_crop() && s.should_auto_copy_after_edit() {
                                    act = EditorAction::CopyRasterized { async_fast: true };
                                }
                            } else if cbar.cancel_btn.contains(pt) {
                                s.cancel_crop();
                            } else if let Some(img_pt) = s.screen_to_image(x, y) {
                                if let Some(handle) =
                                    hit_test_crop_handle(crop, img_pt, 10.0 / z.max(0.2))
                                {
                                    s.drag = DragState::CropHandle {
                                        handle,
                                        start_img: img_pt,
                                        initial: crop,
                                    };
                                    let _ = SetCapture(hwnd);
                                }
                            }
                        }
                    } else if let Some(img_pt) = s.screen_to_image(x, y) {
                        match s.active_tool {
                            AnnotationTool::Pen => {
                                s.last_move_time = GetMessageTime() as u32;
                                s.drag = DragState::DrawingPen(vec![img_pt]);
                                let _ = SetCapture(hwnd);
                            }
                            AnnotationTool::Highlighter => {
                                s.last_move_time = GetMessageTime() as u32;
                                s.drag = DragState::DrawingHighlighter(vec![img_pt]);
                                let _ = SetCapture(hwnd);
                            }
                            AnnotationTool::Shape => {
                                s.drag = DragState::DrawingShape {
                                    start: img_pt,
                                    current: img_pt,
                                };
                                let _ = SetCapture(hwnd);
                            }
                            AnnotationTool::Eraser => {
                                s.drag = DragState::Erasing;
                                let radius = s.tool_settings.eraser_radius;
                                if let Some(sc) = s.scene.as_mut() {
                                    if sc.erase_at(img_pt, radius).is_some() {
                                        s.erased_in_drag = true;
                                    }
                                }
                                let _ = SetCapture(hwnd);
                            }
                            AnnotationTool::Crop => {}
                        }
                        s.request_redraw();
                    }
                } else {
                    s.active_popover = ActivePopover::None;
                    s.request_redraw();
                }
                (true, act)
            }
            WM_LBUTTONUP => {
                let mut act = EditorAction::None;
                let erased = s.erased_in_drag;
                s.erased_in_drag = false;
                let prev = std::mem::replace(&mut s.drag, DragState::None);
                match prev {
                    DragState::DrawingPen(pts) if !pts.is_empty() => {
                        let smooth_pts = finalize_stroke_points(&pts);
                        let (col, width) = (s.tool_settings.pen_color, s.tool_settings.pen_width);
                        if let Some(sc) = s.scene.as_mut() {
                            sc.push_annotation(Annotation::PenStroke {
                                id: 0,
                                points: smooth_pts,
                                color: col,
                                width,
                            });
                        }
                        s.request_redraw();
                        act = EditorAction::CommitEdit;
                    }
                    DragState::DrawingHighlighter(pts) if !pts.is_empty() => {
                        let smooth_pts = finalize_stroke_points(&pts);
                        let (col, width) = (
                            s.tool_settings.highlighter_color,
                            s.tool_settings.highlighter_width,
                        );
                        if let Some(sc) = s.scene.as_mut() {
                            sc.push_annotation(Annotation::HighlighterStroke {
                                id: 0,
                                points: smooth_pts,
                                color: col,
                                width,
                            });
                        }
                        s.request_redraw();
                        act = EditorAction::CommitEdit;
                    }
                    DragState::DrawingShape { start, current }
                        if start.dist(current) >= 2.0 =>
                    {
                        let ts = s.tool_settings;
                        if let Some(sc) = s.scene.as_mut() {
                            sc.push_annotation(Annotation::Shape {
                                id: 0,
                                kind: ts.shape_kind,
                                start,
                                end: current,
                                color: ts.shape_color,
                                stroke_width: ts.shape_width,
                                style: ts.shape_style,
                            });
                        }
                        s.request_redraw();
                        act = EditorAction::CommitEdit;
                    }
                    DragState::Erasing if erased => {
                        s.request_redraw();
                        act = EditorAction::CommitEdit;
                    }
                    DragState::Erasing | DragState::CropHandle { .. } | DragState::DrawingPen(_)
                    | DragState::DrawingHighlighter(_) | DragState::DrawingShape { .. }
                    | DragState::OcrSelecting { .. } | DragState::OcrMarquee { .. }
                    | DragState::Panning { .. } => {
                        s.refresh_cursor_for_current_modifiers();
                        s.request_redraw();
                        act = EditorAction::ReleaseCapture;
                    }
                    _ => {}
                }
                (true, act)
            }
            _ => (false, EditorAction::None),
        };
        (h, act, cb_rc)
    };

    dispatch_deferred_editor_action(hwnd, action, &state_rc, &callbacks_rc);
    std::mem::forget(state_rc);
    if handled {
        LRESULT(0)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

unsafe fn dispatch_deferred_editor_action(
    hwnd: HWND,
    action: EditorAction,
    state_rc: &Rc<RefCell<EditorInner>>,
    callbacks_rc: &Rc<RefCell<EditorCallbacks>>,
) {
    match action {
        EditorAction::None => {}
        EditorAction::ReleaseCapture => {
            let _ = ReleaseCapture();
        }
        EditorAction::CommitEdit => {
            let _ = ReleaseCapture();
            let want_auto_copy = state_rc
                .try_borrow()
                .ok()
                .map(|s| auto_copy_after_edit_enabled(s.config.auto_copy, s.base_frame.is_some()))
                .unwrap_or(false);
            if want_auto_copy {
                dispatch_deferred_editor_action(
                    hwnd,
                    EditorAction::CopyRasterized { async_fast: true },
                    state_rc,
                    callbacks_rc,
                );
            }
        }
        EditorAction::HideOrClose => {
            let standalone = state_rc.try_borrow().map(|s| s.standalone).unwrap_or(false);
            if standalone {
                if let Ok(mut s) = state_rc.try_borrow_mut() {
                    s.release_gpu_surfaces();
                    s.closed = true;
                }
                PostQuitMessage(0);
            } else {
                let _ = ShowWindow(hwnd, SW_HIDE);
                if let Ok(mut s) = state_rc.try_borrow_mut() {
                    s.release_gpu_surfaces();
                }
            }
        }
        EditorAction::RequestNewCapture {
            mode,
            media_mode,
            delay,
        } => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            if let Ok(mut s) = state_rc.try_borrow_mut() {
                s.release_gpu_surfaces();
            }
            // Single clean DWM flush lives inside tray.rs::begin_capture_session (max 2 VSyncs total).
            if let Ok(mut cb) = callbacks_rc.try_borrow_mut() {
                if let Some(f) = cb.on_new_capture.as_mut() {
                    f(mode, media_mode, delay);
                }
            }
        }
        EditorAction::CopyRasterized { async_fast } => {
            let raster = state_rc.try_borrow().ok().and_then(|s| s.rasterized_frame().ok());
            let copied = if let Some(frame) = raster {
                if let Ok(mut cb) = callbacks_rc.try_borrow_mut() {
                    if async_fast {
                        if let Some(f) = cb.on_copy_image_async.as_mut() {
                            f(hwnd, frame).is_ok()
                        } else if let Some(f) = cb.on_copy_image.as_mut() {
                            f(hwnd, &frame).is_ok()
                        } else {
                            false
                        }
                    } else if let Some(f) = cb.on_copy_image.as_mut() {
                        f(hwnd, &frame).is_ok()
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };
            let status = if copied {
                "Copied to clipboard"
            } else {
                "Copy failed"
            };
            if let Ok(mut s) = state_rc.try_borrow_mut() {
                let merged = merge_auto_copy_toast(s.toast.as_deref(), status);
                s.show_toast(merged);
            }
        }
        EditorAction::CopyText { text, toast } => {
            let res = if let Ok(mut cb) = callbacks_rc.try_borrow_mut() {
                if let Some(f) = cb.on_copy_text.as_mut() {
                    f(hwnd, &text)
                } else {
                    Ok(())
                }
            } else {
                Ok(())
            };
            if let Ok(mut s) = state_rc.try_borrow_mut() {
                s.show_toast(if res.is_ok() { toast } else { "Copy failed" });
            }
        }
        EditorAction::SaveDialog => {
            let default_fmt = state_rc
                .try_borrow()
                .map(|s| s.config.default_format)
                .unwrap_or(CaptureFormat::Png);
            let default_name = format!("RustSnip_Capture.{}", default_fmt.extension());
            let chosen = run_save_dialog(hwnd, &default_name, default_fmt);
            if let Some((path, fmt)) = chosen {
                let raster = state_rc.try_borrow().ok().and_then(|s| s.rasterized_frame().ok());
                if let Some(frame) = raster {
                    let res = save_image_file(&frame, &path, fmt);
                    if let Ok(mut s) = state_rc.try_borrow_mut() {
                        if res.is_ok() {
                            if let Some(sc) = s.scene.as_mut() {
                                sc.mark_clean();
                            }
                            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("image");
                            s.show_toast(format!("Saved {name}"));
                        } else {
                            s.show_toast("Save failed");
                        }
                    }
                }
            }
        }
        EditorAction::OpenImageDialog => {
            if let Some(path) = run_open_image_dialog(hwnd) {
                match decode_image_file(&path) {
                    Ok(frame) => {
                        if let Ok(mut s) = state_rc.try_borrow_mut() {
                            s.load_frame(frame, None);
                            s.show_toast("Image loaded");
                        }
                    }
                    Err(_) => {
                        if let Ok(mut s) = state_rc.try_borrow_mut() {
                            s.show_toast("Could not open image");
                        }
                    }
                }
            }
        }
        EditorAction::BrowseSaveFolder => {
            if let Some(folder) = run_pick_folder_dialog(hwnd) {
                let snap = if let Ok(mut s) = state_rc.try_borrow_mut() {
                    s.config.save_dir = folder;
                    s.request_redraw();
                    Some(s.config.clone())
                } else {
                    None
                };
                if let (Some(cfg), Ok(mut cb)) = (snap, callbacks_rc.try_borrow_mut()) {
                    if let Some(f) = cb.on_settings_changed.as_mut() {
                        f(&cfg);
                    }
                }
            }
        }
        EditorAction::ToggleStartup => {
            let desired = state_rc
                .try_borrow()
                .map(|s| !s.config.start_with_windows)
                .unwrap_or(false);
            let outcome = if let Ok(mut cb) = callbacks_rc.try_borrow_mut() {
                if let Some(f) = cb.on_toggle_startup.as_mut() {
                    Some(f(desired))
                } else {
                    None
                }
            } else {
                None
            };
            if let Ok(mut s) = state_rc.try_borrow_mut() {
                match outcome {
                    Some(Ok(enabled)) => {
                        s.config.start_with_windows = enabled;
                        s.show_toast(if enabled {
                            "Startup enabled (background tray)"
                        } else {
                            "Startup disabled"
                        });
                    }
                    Some(Err(_)) => s.show_toast("Could not update startup setting"),
                    None => s.show_toast("Startup setting unavailable"),
                }
            }
        }
        EditorAction::NotifySettingsChanged => {
            let snap = state_rc.try_borrow().ok().map(|s| s.config.clone());
            if let (Some(cfg), Ok(mut cb)) = (snap, callbacks_rc.try_borrow_mut()) {
                if let Some(f) = cb.on_settings_changed.as_mut() {
                    f(&cfg);
                }
            }
        }
        EditorAction::OpenScreenshotsFolder => {
            let dir = state_rc.try_borrow().ok().map(|s| s.config.save_dir.clone());
            if let (Some(d), Ok(mut cb)) = (dir, callbacks_rc.try_borrow_mut()) {
                if let Some(f) = cb.on_open_folder.as_mut() {
                    f(&d);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_edit_auto_copy_requires_enabled_flag_and_loaded_frame() {
        assert!(auto_copy_after_edit_enabled(true, true));
        assert!(!auto_copy_after_edit_enabled(false, true));
        assert!(!auto_copy_after_edit_enabled(true, false));
        assert!(!auto_copy_after_edit_enabled(false, false));
    }

    #[test]
    fn auto_copy_toast_merges_edit_feedback_and_avoids_duplicate_suffix() {
        assert_eq!(
            merge_auto_copy_toast(None, "Copied to clipboard"),
            "Copied to clipboard"
        );
        assert_eq!(
            merge_auto_copy_toast(Some("Crop applied"), "Copied to clipboard"),
            "Crop applied · Copied to clipboard"
        );
        assert_eq!(
            merge_auto_copy_toast(Some("Redacted 2 sensitive items"), "Copy failed"),
            "Redacted 2 sensitive items · Copy failed"
        );
        assert_eq!(
            merge_auto_copy_toast(Some("Crop applied · Copied to clipboard"), "Copied to clipboard"),
            "Copied to clipboard"
        );
        assert_eq!(
            merge_auto_copy_toast(Some("Copied to clipboard"), "Copy failed"),
            "Copy failed"
        );
        assert_eq!(
            merge_auto_copy_toast(Some("Copied to clipboard · Found 28 words"), "Copied to clipboard"),
            "Found 28 words · Copied to clipboard"
        );
    }

    #[test]
    fn ctrl_left_drag_pan_guard_blocks_strokes_for_all_tools() {
        assert!(should_start_canvas_pan(true, false, true));
        assert!(should_start_canvas_pan(false, true, true));
        assert!(should_start_canvas_pan(true, true, true));
        assert!(!should_start_canvas_pan(false, false, true));
        assert!(!should_start_canvas_pan(true, false, false));

        // Verify unzoomed canvas panning moves cleanly without clipping offscreen.
        let canvas = RectF::from_xywh(0.0, 0.0, 1280.0, 720.0);
        let img = RectI::from_xywh(0, 0, 960, 520);
        let mut vp = ViewportTransform::default();
        vp.pan_x = 120.0;
        vp.pan_y = -60.0;
        vp.clamp_pan_interactive(canvas, img, 32.0);
        assert_eq!(vp.pan_x, 120.0);
        assert_eq!(vp.pan_y, -60.0);
        // Huge drag clamps cleanly inside viewport.
        vp.pan_x = 9999.0;
        vp.clamp_pan_interactive(canvas, img, 32.0);
        assert!(vp.pan_x < 600.0 && vp.pan_x > 100.0);
    }

    #[test]
    fn no_em_dashes_or_double_dashes_in_ui_and_app_code_strings() {
        let em = '\u{2014}';
        let dd = [' ', '-', '-', ' '].iter().collect::<String>();
        let files = [
            ("src/app/config.rs", include_str!("../app/config.rs")),
            ("src/app/tray.rs", include_str!("../app/tray.rs")),
            ("src/ui/editor_draw.rs", include_str!("editor_draw.rs")),
            ("src/ui/editor_window.rs", include_str!("editor_window.rs")),
            ("src/ui/overlay_draw.rs", include_str!("overlay_draw.rs")),
            ("src/ui/overlay_window.rs", include_str!("overlay_window.rs")),
        ];
        for (name, content) in files {
            for (idx, line) in content.lines().enumerate() {
                let t = line.trim();
                if t.starts_with("//") || t.starts_with("///") {
                    continue;
                }
                assert!(
                    !line.contains(em),
                    "em-dash found in {name}:{}: {t}",
                    idx + 1
                );
                assert!(
                    !line.contains(&dd),
                    "double-dash found in {name}:{}: {t}",
                    idx + 1
                );
            }
        }
    }

    #[test]
    fn truncate_path_display_handles_multibyte_utf8_without_panic() {
        let short = "Pictures\\Screenshots";
        assert_eq!(truncate_path_display(short, 35), short);

        let accented = "C:\\Users\\Sören_Müller\\Bilder\\Bildschirmfotos\\Überblick_2027\\Capture";
        let out_a = truncate_path_display(accented, 35);
        assert!(out_a.starts_with("..."));
        assert_eq!(out_a.chars().count(), 38);

        let cjk = "C:\\Users\\用户名称测试目录\\图片\\スクリーンショット\\キャプチャ保存先フォルダ\\test";
        let out_c = truncate_path_display(cjk, 35);
        assert!(out_c.starts_with("..."));
        assert_eq!(out_c.chars().count(), 38);
    }
}
