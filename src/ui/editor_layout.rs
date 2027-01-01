use crate::annotate::{
    RectF, ShapeKind, HIGHLIGHTER_SIZES, HIGHLIGHTER_SWATCHES, PEN_SIZES, PEN_SWATCHES,
};
use crate::capture::{logical_to_physical, PointI, RectI};

pub const TITLEBAR_H_DIP: f32 = 32.0;
pub const TOOLBAR_H_DIP: f32 = 48.0;
pub const STATUSBAR_H_DIP: f32 = 28.0;
pub const CANVAS_PAD_DIP: f32 = 32.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorButton {
    NewCapture,
    Camera,
    Video,
    CaptureMode,
    Delay,
    Pen,
    Highlighter,
    Eraser,
    Shapes,
    Crop,
    TextActions,
    Undo,
    Redo,
    Copy,
    Save,
    Overflow,
    ZoomOut,
    ZoomLabel,
    ZoomIn,
    CropApply,
    CropCancel,
    OcrCopyAll,
    OcrQuickRedact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivePopover {
    None,
    Pen,
    Highlighter,
    Shapes,
}

#[derive(Debug, Clone, Copy)]
pub struct EditorLayout {
    pub width: i32,
    pub height: i32,
    pub scale: f32,
    pub header_bar: RectI,
    pub command_bar: RectI,
    pub canvas: RectI,
    pub status_bar: RectI,
    // Left group
    pub new_btn: RectI,
    pub segmented_frame: RectI,
    pub camera_btn: RectI,
    pub video_btn: RectI,
    pub mode_btn: RectI,
    pub delay_btn: RectI,
    // Center group
    pub pen_btn: RectI,
    pub highlighter_btn: RectI,
    pub eraser_btn: RectI,
    pub shapes_btn: RectI,
    pub crop_btn: RectI,
    pub ocr_btn: RectI,
    pub center_divider_x: i32,
    pub center_divider_top: i32,
    pub center_divider_bottom: i32,
    pub undo_btn: RectI,
    pub redo_btn: RectI,
    // Right group
    pub copy_btn: RectI,
    pub save_btn: RectI,
    pub overflow_btn: RectI,
    // Status bar
    pub dims_rect: RectI,
    pub zoom_out_btn: RectI,
    pub zoom_label_btn: RectI,
    pub zoom_in_btn: RectI,
}

impl EditorLayout {
    /// Computes physical-pixel layout of the single-row 48px Fluent Editor Chrome.
    /// Pass `show_header = false` for the live Win32 window (DWM draws the native 32px caption)
    /// and `show_header = true` for full-frame offscreen proof renders matching Stitch.
    pub fn compute(width: i32, height: i32, dpi: u32, show_header: bool) -> Self {
        let s = |v: f32| logical_to_physical(v, dpi);
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };

        let hdr_h = if show_header { s(TITLEBAR_H_DIP) } else { 0 };
        let tb_h = s(TOOLBAR_H_DIP);
        let sb_h = s(STATUSBAR_H_DIP);

        let header_bar = RectI::from_xywh(0, 0, width, hdr_h);
        let command_bar = RectI::from_xywh(0, hdr_h, width, tb_h);
        let status_top = (height - sb_h).max(command_bar.bottom);
        let status_bar = RectI::from_xywh(0, status_top, width, (height - status_top).max(0));
        let canvas = RectI::from_xywh(0, command_bar.bottom, width, (status_top - command_bar.bottom).max(0));

        let pad_x = s(12.0);
        let ctrl_h = s(34.0);
        let ctrl_y = command_bar.top + (tb_h - ctrl_h) / 2;
        let gap = s(4.0);
        let left_gap = s(6.0);

        // Left group: + New, [Camera | Video], Mode, Delay
        let mut lx = pad_x;
        let new_btn = RectI::from_xywh(lx, ctrl_y, s(78.0), ctrl_h);
        lx = new_btn.right + left_gap;

        let seg_pad = s(2.0);
        let seg_btn_w = s(38.0);
        let seg_w = seg_btn_w * 2 + seg_pad * 2;
        let segmented_frame = RectI::from_xywh(lx, ctrl_y, seg_w, ctrl_h);
        let camera_btn = RectI::from_xywh(lx + seg_pad, ctrl_y + seg_pad, seg_btn_w, ctrl_h - seg_pad * 2);
        let video_btn = RectI::from_xywh(camera_btn.right, ctrl_y + seg_pad, seg_btn_w, ctrl_h - seg_pad * 2);
        lx = segmented_frame.right + left_gap;

        let mode_btn = RectI::from_xywh(lx, ctrl_y, s(46.0), ctrl_h);
        lx = mode_btn.right + left_gap;

        let delay_btn = RectI::from_xywh(lx, ctrl_y, s(46.0), ctrl_h);
        let left_end = delay_btn.right;

        // Right group: Copy, Save, Overflow ...
        let r_btn_w = s(34.0);
        let mut rx = width - pad_x;
        let overflow_btn = RectI::from_xywh(rx - r_btn_w, ctrl_y, r_btn_w, ctrl_h);
        rx = overflow_btn.left - gap;
        let save_btn = RectI::from_xywh(rx - r_btn_w, ctrl_y, r_btn_w, ctrl_h);
        rx = save_btn.left - gap;
        let copy_btn = RectI::from_xywh(rx - r_btn_w, ctrl_y, r_btn_w, ctrl_h);
        let right_start = copy_btn.left;

        // Center group: Pen, Highlighter, Eraser, Shapes, Crop, OCR, |, Undo, Redo
        let tool_w = s(36.0);
        let shapes_w = s(48.0);
        let div_margin = s(4.0);
        let div_w = 1;
        let ur_w = s(34.0);
        let center_total = tool_w * 5 + shapes_w + div_margin * 2 + div_w + ur_w * 2 + gap * 7;

        let ideal_cx = (width - center_total) / 2;
        let min_cx = left_end + s(12.0);
        let max_cx = (right_start - s(12.0) - center_total).max(min_cx);
        let mut cx = ideal_cx.clamp(min_cx, max_cx);

        let pen_btn = RectI::from_xywh(cx, ctrl_y, tool_w, ctrl_h);
        cx = pen_btn.right + gap;
        let highlighter_btn = RectI::from_xywh(cx, ctrl_y, tool_w, ctrl_h);
        cx = highlighter_btn.right + gap;
        let eraser_btn = RectI::from_xywh(cx, ctrl_y, tool_w, ctrl_h);
        cx = eraser_btn.right + gap;
        let shapes_btn = RectI::from_xywh(cx, ctrl_y, shapes_w, ctrl_h);
        cx = shapes_btn.right + gap;
        let crop_btn = RectI::from_xywh(cx, ctrl_y, tool_w, ctrl_h);
        cx = crop_btn.right + gap;
        let ocr_btn = RectI::from_xywh(cx, ctrl_y, tool_w, ctrl_h);
        cx = ocr_btn.right + gap + div_margin;
        let center_divider_x = cx;
        let div_h = s(20.0);
        let center_divider_top = command_bar.top + (tb_h - div_h) / 2;
        let center_divider_bottom = center_divider_top + div_h;
        cx += div_w + div_margin;
        let undo_btn = RectI::from_xywh(cx, ctrl_y, ur_w, ctrl_h);
        cx = undo_btn.right + gap;
        let redo_btn = RectI::from_xywh(cx, ctrl_y, ur_w, ctrl_h);

        // Status bar items
        let dims_rect = RectI::from_xywh(pad_x, status_bar.top, s(180.0), status_bar.height());
        let z_btn_w = s(24.0);
        let z_lbl_w = s(48.0);
        let mut zx = width - pad_x;
        let zoom_in_btn = RectI::from_xywh(zx - z_btn_w, status_bar.top + 2, z_btn_w, (status_bar.height() - 4).max(16));
        zx = zoom_in_btn.left - s(2.0);
        let zoom_label_btn = RectI::from_xywh(zx - z_lbl_w, status_bar.top + 2, z_lbl_w, (status_bar.height() - 4).max(16));
        zx = zoom_label_btn.left - s(2.0);
        let zoom_out_btn = RectI::from_xywh(zx - z_btn_w, status_bar.top + 2, z_btn_w, (status_bar.height() - 4).max(16));

        Self {
            width,
            height,
            scale,
            header_bar,
            command_bar,
            canvas,
            status_bar,
            new_btn,
            segmented_frame,
            camera_btn,
            video_btn,
            mode_btn,
            delay_btn,
            pen_btn,
            highlighter_btn,
            eraser_btn,
            shapes_btn,
            crop_btn,
            ocr_btn,
            center_divider_x,
            center_divider_top,
            center_divider_bottom,
            undo_btn,
            redo_btn,
            copy_btn,
            save_btn,
            overflow_btn,
            dims_rect,
            zoom_out_btn,
            zoom_label_btn,
            zoom_in_btn,
        }
    }

    pub fn canvas_rect_f(&self) -> RectF {
        RectF::new(
            self.canvas.left as f32,
            self.canvas.top as f32,
            self.canvas.right as f32,
            self.canvas.bottom as f32,
        )
    }

    pub fn hit_test_chrome(&self, pt: PointI, has_image: bool) -> Option<EditorButton> {
        // Left group (always active)
        if self.new_btn.contains(pt) {
            return Some(EditorButton::NewCapture);
        }
        if self.camera_btn.contains(pt) {
            return Some(EditorButton::Camera);
        }
        if self.video_btn.contains(pt) {
            return Some(EditorButton::Video);
        }
        if self.mode_btn.contains(pt) {
            return Some(EditorButton::CaptureMode);
        }
        if self.delay_btn.contains(pt) {
            return Some(EditorButton::Delay);
        }
        // Overflow is always active (Settings, Open image)
        if self.overflow_btn.contains(pt) {
            return Some(EditorButton::Overflow);
        }
        if !has_image {
            return None;
        }
        // Center group + Copy/Save + Zoom (when screenshot loaded)
        if self.pen_btn.contains(pt) {
            Some(EditorButton::Pen)
        } else if self.highlighter_btn.contains(pt) {
            Some(EditorButton::Highlighter)
        } else if self.eraser_btn.contains(pt) {
            Some(EditorButton::Eraser)
        } else if self.shapes_btn.contains(pt) {
            Some(EditorButton::Shapes)
        } else if self.crop_btn.contains(pt) {
            Some(EditorButton::Crop)
        } else if self.ocr_btn.contains(pt) {
            Some(EditorButton::TextActions)
        } else if self.undo_btn.contains(pt) {
            Some(EditorButton::Undo)
        } else if self.redo_btn.contains(pt) {
            Some(EditorButton::Redo)
        } else if self.copy_btn.contains(pt) {
            Some(EditorButton::Copy)
        } else if self.save_btn.contains(pt) {
            Some(EditorButton::Save)
        } else if self.zoom_out_btn.contains(pt) {
            Some(EditorButton::ZoomOut)
        } else if self.zoom_label_btn.contains(pt) {
            Some(EditorButton::ZoomLabel)
        } else if self.zoom_in_btn.contains(pt) {
            Some(EditorButton::ZoomIn)
        } else {
            None
        }
    }

    pub fn button_rect(&self, btn: EditorButton) -> RectI {
        match btn {
            EditorButton::NewCapture => self.new_btn,
            EditorButton::Camera => self.camera_btn,
            EditorButton::Video => self.video_btn,
            EditorButton::CaptureMode => self.mode_btn,
            EditorButton::Delay => self.delay_btn,
            EditorButton::Pen => self.pen_btn,
            EditorButton::Highlighter => self.highlighter_btn,
            EditorButton::Eraser => self.eraser_btn,
            EditorButton::Shapes => self.shapes_btn,
            EditorButton::Crop => self.crop_btn,
            EditorButton::TextActions => self.ocr_btn,
            EditorButton::Undo => self.undo_btn,
            EditorButton::Redo => self.redo_btn,
            EditorButton::Copy => self.copy_btn,
            EditorButton::Save => self.save_btn,
            EditorButton::Overflow => self.overflow_btn,
            EditorButton::ZoomOut => self.zoom_out_btn,
            EditorButton::ZoomLabel => self.zoom_label_btn,
            EditorButton::ZoomIn => self.zoom_in_btn,
            EditorButton::CropApply | EditorButton::CropCancel => RectI::default(),
            EditorButton::OcrCopyAll | EditorButton::OcrQuickRedact => RectI::default(),
        }
    }
}

/// Minimal 2-button floating OCR action pill centered directly above the displayed image,
/// matching Stitch node_9410904507551616586 ("Copy all text" | "Quick redact" + optional badge).
#[derive(Debug, Clone, Copy)]
pub struct OcrPillLayout {
    pub pill: RectI,
    pub copy_all_btn: RectI,
    pub divider_x: i32,
    pub divider_top: i32,
    pub divider_bottom: i32,
    pub quick_redact_btn: RectI,
    pub badge_rect: Option<RectI>,
}

impl OcrPillLayout {
    pub fn compute(image_screen: RectF, canvas: RectI, dpi: u32, sensitive_count: usize) -> Self {
        let s = |v: f32| logical_to_physical(v, dpi);
        let pad_x = s(6.0);
        let pad_y = s(4.0);
        let btn_h = s(30.0);
        let pill_h = btn_h + pad_y * 2;
        let copy_w = s(116.0);
        let badge_w = if sensitive_count > 0 {
            let digits = sensitive_count.to_string().len() as i32;
            s(18.0) + (digits - 1).max(0) * s(6.0)
        } else {
            0
        };
        let badge_gap = if sensitive_count > 0 { s(6.0) } else { 0 };
        let redact_w = s(118.0) + badge_gap + badge_w;
        let gap = s(4.0);
        let pill_w = pad_x * 2 + copy_w + gap + 1 + gap + redact_w;

        let img_cx = ((image_screen.left + image_screen.right) * 0.5) as i32;
        let min_left = canvas.left + s(8.0);
        let max_left = (canvas.right - pill_w - s(8.0)).max(min_left);
        let left = (img_cx - pill_w / 2).clamp(min_left, max_left);

        // Anchor directly above the image; clamp cleanly inside the canvas below command bar.
        let min_top = canvas.top + s(12.0);
        let ideal_top = image_screen.top as i32 - pill_h - s(14.0);
        let top = ideal_top.max(min_top);

        let pill = RectI::from_xywh(left, top, pill_w, pill_h);
        let btn_top = top + pad_y;
        let copy_all_btn = RectI::from_xywh(left + pad_x, btn_top, copy_w, btn_h);
        let divider_x = copy_all_btn.right + gap;
        let div_h = s(16.0);
        let divider_top = top + (pill_h - div_h) / 2;
        let divider_bottom = divider_top + div_h;
        let quick_redact_btn = RectI::from_xywh(divider_x + 1 + gap, btn_top, redact_w, btn_h);

        let badge_rect = if sensitive_count > 0 {
            let bh = s(18.0);
            let bx = quick_redact_btn.right - s(8.0) - badge_w;
            let by = btn_top + (btn_h - bh) / 2;
            Some(RectI::from_xywh(bx, by, badge_w, bh))
        } else {
            None
        };

        Self {
            pill,
            copy_all_btn,
            divider_x,
            divider_top,
            divider_bottom,
            quick_redact_btn,
            badge_rect,
        }
    }

    pub fn hit_test(&self, pt: PointI) -> Option<EditorButton> {
        if self.copy_all_btn.contains(pt) {
            Some(EditorButton::OcrCopyAll)
        } else if self.quick_redact_btn.contains(pt) {
            Some(EditorButton::OcrQuickRedact)
        } else {
            None
        }
    }
}

/// Floating Crop Apply / Cancel action bar anchored cleanly at top-center just below the command bar.
#[derive(Debug, Clone, Copy)]
pub struct CropBarLayout {
    pub bar: RectI,
    pub apply_btn: RectI,
    pub cancel_btn: RectI,
}

impl CropBarLayout {
    pub fn compute(_crop_screen: RectF, canvas: RectI, dpi: u32) -> Self {
        let s = |v: f32| logical_to_physical(v, dpi);
        let bar_w = s(172.0);
        let bar_h = s(38.0);
        let cx = (canvas.left + canvas.right) / 2;
        let left = (cx - bar_w / 2).clamp(
            canvas.left + s(8.0),
            (canvas.right - bar_w - s(8.0)).max(canvas.left + s(8.0)),
        );
        let top = canvas.top + s(10.0);
        let bar = RectI::from_xywh(left, top, bar_w, bar_h);
        let pad = s(4.0);
        let half = (bar_w - pad * 3) / 2;
        let apply_btn = RectI::from_xywh(bar.left + pad, bar.top + pad, half, bar_h - pad * 2);
        let cancel_btn = RectI::from_xywh(apply_btn.right + pad, bar.top + pad, half, bar_h - pad * 2);
        Self {
            bar,
            apply_btn,
            cancel_btn,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopoverHit {
    Swatch(usize),
    Size(usize),
    ShapeKind(ShapeKind),
    ShapeFillToggle(bool),
}

#[derive(Debug, Clone)]
pub struct ToolPopoverLayout {
    pub kind: ActivePopover,
    pub box_rect: RectI,
    pub swatches: Vec<RectI>,
    pub sizes: Vec<RectI>,
    pub shape_kinds: Vec<(ShapeKind, RectI)>,
    pub outline_btn: RectI,
    pub filled_btn: RectI,
}

impl ToolPopoverLayout {
    pub fn compute(kind: ActivePopover, editor: &EditorLayout, dpi: u32) -> Option<Self> {
        let s = |v: f32| logical_to_physical(v, dpi);
        let anchor = match kind {
            ActivePopover::None => return None,
            ActivePopover::Pen => editor.pen_btn,
            ActivePopover::Highlighter => editor.highlighter_btn,
            ActivePopover::Shapes => editor.shapes_btn,
        };

        let pad = s(10.0);
        let sw_d = s(22.0);
        let sw_gap = s(8.0);
        let w = match kind {
            ActivePopover::Shapes => s(224.0),
            _ => pad * 2 + sw_d * 6 + sw_gap * 5,
        };
        let h = match kind {
            ActivePopover::Shapes => s(126.0),
            _ => s(84.0),
        };
        let left = ((anchor.left + anchor.right - w) / 2)
            .clamp(s(8.0), (editor.width - w - s(8.0)).max(s(8.0)));
        let top = editor.command_bar.bottom + s(6.0);
        let box_rect = RectI::from_xywh(left, top, w, h);

        let mut swatches = Vec::new();
        let mut sizes = Vec::new();
        let mut shape_kinds = Vec::new();
        let mut outline_btn = RectI::default();
        let mut filled_btn = RectI::default();

        match kind {
            ActivePopover::Pen | ActivePopover::Highlighter => {
                let sw_count = if kind == ActivePopover::Pen {
                    PEN_SWATCHES.len()
                } else {
                    HIGHLIGHTER_SWATCHES.len()
                };
                for i in 0..sw_count {
                    let x = left + pad + i as i32 * (sw_d + sw_gap);
                    swatches.push(RectI::from_xywh(x, top + pad, sw_d, sw_d));
                }
                let sz_count = if kind == ActivePopover::Pen {
                    PEN_SIZES.len()
                } else {
                    HIGHLIGHTER_SIZES.len()
                };
                let sz_y = top + pad + sw_d + s(12.0);
                let sz_w = (w - pad * 2) / sz_count as i32;
                for i in 0..sz_count {
                    sizes.push(RectI::from_xywh(left + pad + i as i32 * sz_w, sz_y, sz_w - s(4.0), s(28.0)));
                }
            }
            ActivePopover::Shapes => {
                let row1_y = top + pad;
                let k_w = (w - pad * 2 - s(12.0)) / 4;
                for (i, sk) in ShapeKind::all().into_iter().enumerate() {
                    shape_kinds.push((
                        sk,
                        RectI::from_xywh(left + pad + i as i32 * (k_w + s(4.0)), row1_y, k_w, s(32.0)),
                    ));
                }
                let row2_y = row1_y + s(32.0) + s(8.0);
                let half = (w - pad * 2 - s(6.0)) / 2;
                outline_btn = RectI::from_xywh(left + pad, row2_y, half, s(28.0));
                filled_btn = RectI::from_xywh(outline_btn.right + s(6.0), row2_y, half, s(28.0));

                let row3_y = row2_y + s(28.0) + s(10.0);
                let sw_gap_s = (w - pad * 2 - sw_d * 6) / 5;
                for i in 0..PEN_SWATCHES.len() {
                    let x = left + pad + i as i32 * (sw_d + sw_gap_s);
                    swatches.push(RectI::from_xywh(x, row3_y, sw_d, sw_d));
                }
            }
            ActivePopover::None => {}
        }

        Some(Self {
            kind,
            box_rect,
            swatches,
            sizes,
            shape_kinds,
            outline_btn,
            filled_btn,
        })
    }

    pub fn hit_test(&self, pt: PointI) -> Option<PopoverHit> {
        if !self.box_rect.contains(pt) {
            return None;
        }
        for (i, r) in self.swatches.iter().enumerate() {
            if r.contains(pt) {
                return Some(PopoverHit::Swatch(i));
            }
        }
        for (i, r) in self.sizes.iter().enumerate() {
            if r.contains(pt) {
                return Some(PopoverHit::Size(i));
            }
        }
        for (sk, r) in &self.shape_kinds {
            if r.contains(pt) {
                return Some(PopoverHit::ShapeKind(*sk));
            }
        }
        if self.outline_btn.contains(pt) {
            return Some(PopoverHit::ShapeFillToggle(false));
        }
        if self.filled_btn.contains(pt) {
            return Some(PopoverHit::ShapeFillToggle(true));
        }
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsHit {
    ToggleAutoCopy,
    ToggleAutoSave,
    BrowseFolder,
    FormatPng,
    FormatJpeg,
    ThemeSystem,
    ThemeDark,
    ThemeLight,
    ToggleOpenEditor,
    ToggleStartup,
    Close,
}

#[derive(Debug, Clone, Copy)]
pub struct SettingsSheetLayout {
    pub card: RectI,
    pub close_btn: RectI,
    pub auto_copy_row: RectI,
    pub auto_save_row: RectI,
    pub browse_btn: RectI,
    pub format_png_btn: RectI,
    pub format_jpeg_btn: RectI,
    pub theme_sys_btn: RectI,
    pub theme_dark_btn: RectI,
    pub theme_light_btn: RectI,
    pub open_editor_row: RectI,
    pub startup_row: RectI,
    pub done_btn: RectI,
}

impl SettingsSheetLayout {
    pub fn compute(width: i32, height: i32, dpi: u32) -> Self {
        let s = |v: f32| logical_to_physical(v, dpi);
        let cw = s(488.0).min((width - s(32.0)).max(s(320.0)));
        let ch = s(468.0).min((height - s(32.0)).max(s(380.0)));
        let left = (width - cw) / 2;
        let top = (height - ch) / 2;
        let card = RectI::from_xywh(left, top, cw, ch);
        let pad = s(20.0);

        let close_btn = RectI::from_xywh(card.right - pad - s(28.0), card.top + s(14.0), s(28.0), s(28.0));
        let row_w = cw - pad * 2;
        let mut y = card.top + s(56.0);
        let row_h = s(38.0);

        let auto_copy_row = RectI::from_xywh(left + pad, y, row_w, row_h);
        y += row_h + s(4.0);
        let auto_save_row = RectI::from_xywh(left + pad, y, row_w, row_h);
        y += row_h + s(4.0);
        let browse_btn = RectI::from_xywh(card.right - pad - s(82.0), y, s(82.0), s(30.0));
        y += s(40.0);

        // Default format [PNG | JPEG] segmented selector
        let fmt_w = s(140.0);
        let fmt_x = card.right - pad - fmt_w;
        let fw = fmt_w / 2;
        let format_png_btn = RectI::from_xywh(fmt_x, y + s(4.0), fw, s(30.0));
        let format_jpeg_btn = RectI::from_xywh(fmt_x + fw, y + s(4.0), fmt_w - fw, s(30.0));
        y += row_h + s(4.0);

        let seg_w = s(210.0);
        let seg_x = card.right - pad - seg_w;
        let sw = seg_w / 3;
        let theme_sys_btn = RectI::from_xywh(seg_x, y + s(4.0), sw, s(30.0));
        let theme_dark_btn = RectI::from_xywh(seg_x + sw, y + s(4.0), sw, s(30.0));
        let theme_light_btn = RectI::from_xywh(seg_x + sw * 2, y + s(4.0), seg_w - sw * 2, s(30.0));
        y += row_h + s(4.0);

        let open_editor_row = RectI::from_xywh(left + pad, y, row_w, row_h);
        y += row_h + s(4.0);
        let startup_row = RectI::from_xywh(left + pad, y, row_w, row_h);
        let done_btn = RectI::from_xywh(card.right - pad - s(84.0), card.bottom - pad - s(32.0), s(84.0), s(32.0));

        Self {
            card,
            close_btn,
            auto_copy_row,
            auto_save_row,
            browse_btn,
            format_png_btn,
            format_jpeg_btn,
            theme_sys_btn,
            theme_dark_btn,
            theme_light_btn,
            open_editor_row,
            startup_row,
            done_btn,
        }
    }

    pub fn hit_test(&self, pt: PointI) -> Option<SettingsHit> {
        if self.close_btn.contains(pt) || self.done_btn.contains(pt) {
            Some(SettingsHit::Close)
        } else if self.auto_copy_row.contains(pt) {
            Some(SettingsHit::ToggleAutoCopy)
        } else if self.auto_save_row.contains(pt) {
            Some(SettingsHit::ToggleAutoSave)
        } else if self.browse_btn.contains(pt) {
            Some(SettingsHit::BrowseFolder)
        } else if self.format_png_btn.contains(pt) {
            Some(SettingsHit::FormatPng)
        } else if self.format_jpeg_btn.contains(pt) {
            Some(SettingsHit::FormatJpeg)
        } else if self.theme_sys_btn.contains(pt) {
            Some(SettingsHit::ThemeSystem)
        } else if self.theme_dark_btn.contains(pt) {
            Some(SettingsHit::ThemeDark)
        } else if self.theme_light_btn.contains(pt) {
            Some(SettingsHit::ThemeLight)
        } else if self.open_editor_row.contains(pt) {
            Some(SettingsHit::ToggleOpenEditor)
        } else if self.startup_row.contains(pt) {
            Some(SettingsHit::ToggleStartup)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_toolbar_controls_never_overlap_across_sizes_and_dpi() {
        for (w, h, dpi) in [
            (960, 600, 96u32),
            (1280, 720, 96),
            (1280, 884, 96),
            (1440, 900, 120),
            (1920, 1080, 144),
        ] {
            let l = EditorLayout::compute(w, h, dpi, true);
            let ordered = [
                ("New", l.new_btn),
                ("Camera", l.camera_btn),
                ("Video", l.video_btn),
                ("Mode", l.mode_btn),
                ("Delay", l.delay_btn),
                ("Pen", l.pen_btn),
                ("Highlighter", l.highlighter_btn),
                ("Eraser", l.eraser_btn),
                ("Shapes", l.shapes_btn),
                ("Crop", l.crop_btn),
                ("OCR", l.ocr_btn),
                ("Undo", l.undo_btn),
                ("Redo", l.redo_btn),
                ("Copy", l.copy_btn),
                ("Save", l.save_btn),
                ("Overflow", l.overflow_btn),
            ];
            for (i, (name, rect)) in ordered.iter().enumerate() {
                assert!(
                    rect.left >= 0 && rect.right <= w,
                    "{name} out of horizontal bounds at {w}x{h} dpi={dpi}: {rect:?}"
                );
                assert!(
                    rect.top >= l.command_bar.top && rect.bottom <= l.command_bar.bottom,
                    "{name} out of command bar vertical bounds"
                );
                if i > 0 {
                    assert!(
                        rect.left >= ordered[i - 1].1.right,
                        "{name} overlapped {} at {w}x{h} dpi={dpi}: {:?} vs {:?}",
                        ordered[i - 1].0,
                        ordered[i - 1].1,
                        rect
                    );
                }
            }
            assert!(l.canvas.height() > 200);
            assert!(l.status_bar.bottom == h);
        }
    }

    #[test]
    fn crop_bar_and_settings_sheet_clamp_inside_viewport() {
        let l = EditorLayout::compute(1000, 640, 96, false);
        let bar = CropBarLayout::compute(RectF::new(100.0, 100.0, 900.0, 600.0), l.canvas, 96);
        assert!(bar.bar.left >= l.canvas.left);
        assert!(bar.bar.right <= l.canvas.right);
        assert!(bar.bar.top >= l.canvas.top && bar.bar.top <= l.canvas.top + 16, "Crop Apply/Cancel bar must sit just below header");
        assert!(bar.bar.bottom <= l.canvas.bottom);

        let sheet = SettingsSheetLayout::compute(1000, 640, 96);
        assert!(sheet.card.left >= 0 && sheet.card.right <= 1000);
        assert!(sheet.card.top >= 0 && sheet.card.bottom <= 640);
        assert_eq!(
            sheet.hit_test(PointI::new(
                (sheet.theme_dark_btn.left + sheet.theme_dark_btn.right) / 2,
                (sheet.theme_dark_btn.top + sheet.theme_dark_btn.bottom) / 2
            )),
            Some(SettingsHit::ThemeDark)
        );
    }

    #[test]
    fn ocr_pill_clamps_inside_canvas_and_shows_badge_only_when_nonzero() {
        let l = EditorLayout::compute(1280, 884, 96, true);
        let img = RectF::from_xywh(270.0, 180.0, 740.0, 420.0);

        let pill0 = OcrPillLayout::compute(img, l.canvas, 96, 0);
        assert!(pill0.badge_rect.is_none());
        assert!(pill0.pill.top >= l.command_bar.bottom);
        assert!(pill0.copy_all_btn.right <= pill0.divider_x);
        assert!(pill0.divider_x < pill0.quick_redact_btn.left);

        let pill2 = OcrPillLayout::compute(img, l.canvas, 96, 2);
        assert!(pill2.badge_rect.is_some());
        assert!(pill2.pill.width() > pill0.pill.width());
        let badge = pill2.badge_rect.unwrap();
        assert!(pill2.quick_redact_btn.contains(PointI::new(badge.left + 1, badge.top + 1)));

        // Image touching top edge still keeps OCR pill strictly inside canvas.
        let top_img = RectF::from_xywh(100.0, l.canvas.top as f32, 800.0, 500.0);
        let clamped = OcrPillLayout::compute(top_img, l.canvas, 96, 12);
        assert!(clamped.pill.top >= l.canvas.top);
        assert!(clamped.pill.right <= l.canvas.right);
    }
}
