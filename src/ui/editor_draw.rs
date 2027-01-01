use super::dropdown::{draw_fluent_dropdown, DropdownIcon, DropdownItem, DropdownKind, FluentDropdown};
use super::editor_layout::{
    ActivePopover, CropBarLayout, EditorButton, EditorLayout, OcrPillLayout, PopoverHit,
    SettingsSheetLayout, ToolPopoverLayout, CANVAS_PAD_DIP,
};
use super::theme::Palette;
use crate::annotate::{
    draw_annotations_d2d, Annotation, AnnotationScene, AnnotationTool, ColorRgba, PointF, RectF,
    ShapeKind, ShapeStyle, ToolSettings, ViewportTransform, HIGHLIGHTER_SIZES,
    HIGHLIGHTER_SWATCHES, PEN_SIZES, PEN_SWATCHES,
};
use crate::capture::{
    force_opaque_alpha, save_png_file, CaptureDelay, CaptureError, CaptureFormat, CaptureMediaMode,
    CaptureMode, FrameBuffer, PointI, RectI, ThemeMode,
};
use crate::ocr::{detect_sensitive_spans, recognize_frame, OcrResult};
use std::path::Path;
use windows::core::{w, Interface};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1Factory, ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_ROUND,
    D2D1_DASH_STYLE_CUSTOM, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_LINE_JOIN_ROUND,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_REGULAR, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapCacheOnLoad,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};

pub struct EditorD2dResources {
    pub factory: ID2D1Factory,
    pub dwrite: IDWriteFactory,
    pub label_fmt: IDWriteTextFormat,
    pub label_left_fmt: IDWriteTextFormat,
    pub new_btn_fmt: IDWriteTextFormat,
    pub title_fmt: IDWriteTextFormat,
    pub heading_fmt: IDWriteTextFormat,
    pub empty_fmt: IDWriteTextFormat,
    pub badge_fmt: IDWriteTextFormat,
    pub badge_left_fmt: IDWriteTextFormat,
    pub round_stroke: ID2D1StrokeStyle,
    pub dashed_stroke: ID2D1StrokeStyle,
}

impl EditorD2dResources {
    pub fn new() -> Result<Self, CaptureError> {
        unsafe {
            let factory: ID2D1Factory = super::dxgi_surface::shared_d2d_factory()?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| CaptureError::Win32(format!("DWriteCreateFactory failed: {e}")))?;

            let make_fmt = |size: f32,
                            weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
                            align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT|
             -> Result<IDWriteTextFormat, CaptureError> {
                let fmt = dwrite
                    .CreateTextFormat(
                        w!("Segoe UI Variable Text"),
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        w!("en-us"),
                    )
                    .or_else(|_| {
                        dwrite.CreateTextFormat(
                            w!("Segoe UI"),
                            None,
                            weight,
                            DWRITE_FONT_STYLE_NORMAL,
                            DWRITE_FONT_STRETCH_NORMAL,
                            size,
                            w!("en-us"),
                        )
                    })
                    .map_err(|e| CaptureError::Win32(format!("CreateTextFormat failed: {e}")))?;
                let _ = fmt.SetTextAlignment(align);
                let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                Ok(fmt)
            };

            let label_fmt = make_fmt(13.0, DWRITE_FONT_WEIGHT_REGULAR, DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let label_left_fmt =
                make_fmt(13.0, DWRITE_FONT_WEIGHT_REGULAR, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let new_btn_fmt =
                make_fmt(14.0, DWRITE_FONT_WEIGHT_REGULAR, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let title_fmt =
                make_fmt(12.0, DWRITE_FONT_WEIGHT_REGULAR, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let heading_fmt =
                make_fmt(16.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let empty_fmt =
                make_fmt(14.0, DWRITE_FONT_WEIGHT_REGULAR, DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let badge_fmt =
                make_fmt(12.0, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let badge_left_fmt =
                make_fmt(12.0, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_LEADING)?;

            let round_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 2.0,
                ..Default::default()
            };
            let round_stroke = factory
                .CreateStrokeStyle(&round_props, None)
                .map_err(|e| CaptureError::Win32(format!("CreateStrokeStyle failed: {e}")))?;

            let dash_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                dashStyle: D2D1_DASH_STYLE_CUSTOM,
                miterLimit: 2.0,
                ..Default::default()
            };
            let dashes = [3.5f32, 2.5f32];
            let dashed_stroke = factory
                .CreateStrokeStyle(&dash_props, Some(&dashes))
                .map_err(|e| CaptureError::Win32(format!("CreateStrokeStyle dash failed: {e}")))?;

            Ok(Self {
                factory,
                dwrite,
                label_fmt,
                label_left_fmt,
                new_btn_fmt,
                title_fmt,
                heading_fmt,
                empty_fmt,
                badge_fmt,
                badge_left_fmt,
                round_stroke,
                dashed_stroke,
            })
        }
    }
}

/// Snapshot of settings displayed inside the pure-Direct2D Settings sheet.
#[derive(Debug, Clone)]
pub struct EditorSettingsView {
    pub auto_copy: bool,
    pub auto_save: bool,
    pub save_dir_display: String,
    pub default_format: CaptureFormat,
    pub theme: ThemeMode,
    pub open_editor_after_capture: bool,
    pub start_with_windows: bool,
    pub hotkey_label: String,
}

pub struct EditorRenderState<'a> {
    pub layout: EditorLayout,
    pub palette: Palette,
    pub has_image: bool,
    pub scene: Option<&'a AnnotationScene>,
    pub draft_annotation: Option<&'a Annotation>,
    pub draft_crop: Option<RectI>,
    pub viewport: ViewportTransform,
    pub media_mode: CaptureMediaMode,
    pub capture_mode: CaptureMode,
    pub delay: CaptureDelay,
    pub active_tool: AnnotationTool,
    pub tool_settings: ToolSettings,
    pub hovered_button: Option<EditorButton>,
    pub hover_rect: Option<RectF>,
    pub hover_alpha: f32,
    pub pressed_button: Option<EditorButton>,
    pub press_alpha: f32,
    pub media_pill_rect: Option<RectF>,
    pub tool_pill_rect: Option<RectF>,
    pub dropdown: Option<&'a FluentDropdown>,
    pub active_popover: ActivePopover,
    pub popover_progress: f32,
    pub hovered_popover: Option<PopoverHit>,
    pub popover_swatch_scales: [f32; 6],
    pub popover_sel_swatch_rect: Option<RectF>,
    pub popover_sel_size_rect: Option<RectF>,
    pub popover_sel_shape_rect: Option<RectF>,
    pub popover_sel_fill_rect: Option<RectF>,
    pub center_notice: Option<&'a str>,
    pub center_notice_alpha: f32,
    pub show_settings: bool,
    pub settings_view: &'a EditorSettingsView,
    pub toast: Option<&'a str>,
    pub show_header: bool,
    pub dpi: u32,
    pub ocr_active: bool,
    pub ocr_result: Option<&'a OcrResult>,
    pub ocr_sensitive_count: usize,
    pub ocr_selected_words: &'a [usize],
    pub ocr_marquee: Option<RectF>,
}

fn to_d2d_rect(r: RectI) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left as f32,
        top: r.top as f32,
        right: r.right as f32,
        bottom: r.bottom as f32,
    }
}

fn rf_to_d2d(r: RectF) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn make_brush(rt: &ID2D1RenderTarget, color: D2D1_COLOR_F) -> Result<ID2D1SolidColorBrush, CaptureError> {
    unsafe {
        rt.CreateSolidColorBrush(&color, None)
            .map_err(|e| CaptureError::Win32(format!("CreateSolidColorBrush failed: {e}")))
    }
}

unsafe fn draw_text_scaled(
    rt: &ID2D1RenderTarget,
    fmt: &IDWriteTextFormat,
    text: &str,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
    s: f32,
) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mat = Matrix3x2 {
        M11: s,
        M12: 0.0,
        M21: 0.0,
        M22: s,
        M31: 0.0,
        M32: 0.0,
    };
    rt.SetTransform(&mat);
    let lr = D2D_RECT_F {
        left: rect.left / s,
        top: rect.top / s,
        right: rect.right / s,
        bottom: rect.bottom / s,
    };
    rt.DrawText(
        &wide,
        fmt,
        &lr,
        brush,
        D2D1_DRAW_TEXT_OPTIONS_CLIP,
        DWRITE_MEASURING_MODE_NATURAL,
    );
    rt.SetTransform(&Matrix3x2::identity());
}

unsafe fn draw_accent_pill(rt: &ID2D1RenderTarget, btn: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let w = 16.0 * s;
    let h = 3.0 * s;
    let cx = (btn.left + btn.right) * 0.5;
    let bottom = btn.bottom - 2.0 * s;
    let rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: cx - w * 0.5,
            top: bottom - h,
            right: cx + w * 0.5,
            bottom,
        },
        radiusX: h * 0.5,
        radiusY: h * 0.5,
    };
    rt.FillRoundedRectangle(&rr, brush);
}

unsafe fn draw_shadow(rt: &ID2D1RenderTarget, rect: D2D_RECT_F, radius: f32, is_dark: bool, s: f32) {
    let base = if is_dark { 0.08 } else { 0.035 };
    let Ok(b) = make_brush(rt, D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }) else {
        return;
    };
    for i in (1..=6).rev() {
        let spread = i as f32 * 2.5 * s;
        let dy = i as f32 * 1.4 * s;
        let alpha = base * (1.0 - (i as f32 - 1.0) / 7.5);
        b.SetColor(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: alpha });
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rect.left - spread * 0.6,
                top: rect.top - spread * 0.2 + dy,
                right: rect.right + spread * 0.6,
                bottom: rect.bottom + spread * 0.7 + dy,
            },
            radiusX: radius + spread * 0.35,
            radiusY: radius + spread * 0.35,
        };
        rt.FillRoundedRectangle(&rr, &b);
    }
}

pub fn render_editor(
    rt: &ID2D1RenderTarget,
    res: &EditorD2dResources,
    image_bmp: Option<&ID2D1Bitmap>,
    state: &EditorRenderState<'_>,
) -> Result<(), CaptureError> {
    let l = state.layout;
    let pal = state.palette;
    let s = l.scale;

    unsafe {
        rt.SetTransform(&Matrix3x2::identity());
        rt.Clear(Some(&pal.canvas));

        let titlebar_bg = make_brush(rt, pal.titlebar)?;
        let hairline = make_brush(rt, pal.border_hairline)?;
        let divider = make_brush(rt, pal.border_divider)?;
        let fg_primary = make_brush(rt, pal.text_primary)?;
        let fg_secondary = make_brush(rt, pal.text_secondary)?;
        let fg_disabled = make_brush(rt, pal.text_disabled)?;
        let ctrl_bg = make_brush(rt, pal.control)?;
        let hover_bg = make_brush(rt, pal.control_hover)?;
        let active_bg = make_brush(rt, pal.control_active)?;
        let accent = make_brush(rt, pal.accent_primary)?;

        // 1. Optional 32px Title bar (for offscreen proof matching Stitch)
        if state.show_header && l.header_bar.height() > 0 {
            rt.FillRectangle(&to_d2d_rect(l.header_bar), &titlebar_bg);
            draw_titlebar_icon(rt, res, 12.0 * s, 8.0 * s, 16.0 * s, pal.is_dark);
            draw_text_scaled(
                rt,
                &res.title_fmt,
                "RustSnip",
                D2D_RECT_F {
                    left: 34.0 * s,
                    top: 0.0,
                    right: 200.0 * s,
                    bottom: l.header_bar.height() as f32,
                },
                &fg_primary,
                s,
            );
            // Minimal window caption glyphs (min, max, close)
            let w_ctl = 46.0 * s;
            let hy = l.header_bar.height() as f32 * 0.5;
            let rx = l.width as f32;
            // Close X
            let cx = rx - w_ctl * 0.5;
            rt.DrawLine(
                D2D_POINT_2F { x: cx - 4.5 * s, y: hy - 4.5 * s },
                D2D_POINT_2F { x: cx + 4.5 * s, y: hy + 4.5 * s },
                &fg_secondary,
                1.1 * s,
                Some(&res.round_stroke),
            );
            rt.DrawLine(
                D2D_POINT_2F { x: cx + 4.5 * s, y: hy - 4.5 * s },
                D2D_POINT_2F { x: cx - 4.5 * s, y: hy + 4.5 * s },
                &fg_secondary,
                1.1 * s,
                Some(&res.round_stroke),
            );
            // Max box
            let mx = rx - w_ctl * 1.5;
            rt.DrawRectangle(
                &D2D_RECT_F { left: mx - 4.5 * s, top: hy - 4.5 * s, right: mx + 4.5 * s, bottom: hy + 4.5 * s },
                &fg_secondary,
                1.0 * s,
                None,
            );
            // Min dash
            let nx = rx - w_ctl * 2.5;
            rt.DrawLine(
                D2D_POINT_2F { x: nx - 4.5 * s, y: hy },
                D2D_POINT_2F { x: nx + 4.5 * s, y: hy },
                &fg_secondary,
                1.1 * s,
                None,
            );
        }

        // 2. Canvas contents (clipped strictly to canvas rect)
        let canvas_rf = l.canvas_rect_f();
        let canvas_d2d = rf_to_d2d(canvas_rf);
        rt.PushAxisAlignedClip(
            &canvas_d2d,
            windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );
        if state.has_image {
            if let (Some(bmp), Some(scene)) = (image_bmp, state.scene) {
                let cropping = state.active_tool == AnnotationTool::Crop;
                let view_bounds = if cropping {
                    scene.full_bounds()
                } else {
                    scene.effective_bounds()
                };
                let pad = CANVAS_PAD_DIP * s;
                let dr = state.viewport.display_rect(canvas_rf, view_bounds, pad);
                let z = state.viewport.effective_zoom(canvas_rf, view_bounds, pad);
                let d2d_dr = rf_to_d2d(dr);

                draw_shadow(rt, d2d_dr, 6.0 * s, pal.is_dark, s);

                // Source rectangle in original image bitmap coordinates
                let src_rect = D2D_RECT_F {
                    left: view_bounds.left as f32,
                    top: view_bounds.top as f32,
                    right: view_bounds.right as f32,
                    bottom: view_bounds.bottom as f32,
                };
                rt.DrawBitmap(
                    bmp,
                    Some(&d2d_dr),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    Some(&src_rect),
                );

                // Draw OCR word highlights & annotations clipped cleanly to image display rect
                rt.PushAxisAlignedClip(
                    &d2d_dr,
                    windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                );
                let ox = dr.left - view_bounds.left as f32 * z;
                let oy = dr.top - view_bounds.top as f32 * z;
                if state.ocr_active {
                    if let Some(ocr) = state.ocr_result {
                        draw_ocr_highlights(
                            rt,
                            ocr,
                            state.ocr_selected_words,
                            ox,
                            oy,
                            z,
                            pal,
                            s,
                        )?;
                    }
                }
                draw_annotations_d2d(
                    rt,
                    &res.factory,
                    &res.round_stroke,
                    scene.annotations(),
                    ox,
                    oy,
                    z,
                );
                if let Some(draft) = state.draft_annotation {
                    draw_annotations_d2d(
                        rt,
                        &res.factory,
                        &res.round_stroke,
                        std::slice::from_ref(draft),
                        ox,
                        oy,
                        z,
                    );
                }
                if state.ocr_active {
                    if let Some(marq) = state.ocr_marquee {
                        let m = marq.normalized();
                        let mr = D2D_RECT_F {
                            left: ox + m.left * z,
                            top: oy + m.top * z,
                            right: ox + m.right * z,
                            bottom: oy + m.bottom * z,
                        };
                        let mfill = make_brush(rt, pal.ocr_highlight_fill)?;
                        let mbd = make_brush(rt, pal.ocr_selected_border)?;
                        rt.FillRectangle(&mr, &mfill);
                        rt.DrawRectangle(&mr, &mbd, 1.0 * s.max(1.0), None);
                    }
                }
                rt.PopAxisAlignedClip();

                // Hairline frame around displayed image
                rt.DrawRectangle(&d2d_dr, &hairline, 1.0 * s.max(1.0), None);

                // Minimal 2-button floating OCR pill directly above image (Stitch node_9410904507551616586)
                if state.ocr_active && !cropping {
                    let pill_layout = OcrPillLayout::compute(dr, l.canvas, state.dpi, state.ocr_sensitive_count);
                    draw_ocr_pill(rt, res, &pill_layout, state)?;
                }

                // Interactive Crop overlay (dim outside + 8 handles + Apply/Cancel bar)
                if cropping {
                    let crop_i = state.draft_crop.unwrap_or_else(|| scene.effective_bounds());
                    let cr = RectF::new(
                        dr.left + crop_i.left as f32 * z,
                        dr.top + crop_i.top as f32 * z,
                        dr.left + crop_i.right as f32 * z,
                        dr.top + crop_i.bottom as f32 * z,
                    );
                    let scrim = make_brush(rt, D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.50 })?;
                    if cr.top > dr.top {
                        rt.FillRectangle(&D2D_RECT_F { left: dr.left, top: dr.top, right: dr.right, bottom: cr.top }, &scrim);
                    }
                    if cr.bottom < dr.bottom {
                        rt.FillRectangle(&D2D_RECT_F { left: dr.left, top: cr.bottom, right: dr.right, bottom: dr.bottom }, &scrim);
                    }
                    if cr.left > dr.left {
                        rt.FillRectangle(&D2D_RECT_F { left: dr.left, top: cr.top, right: cr.left, bottom: cr.bottom }, &scrim);
                    }
                    if cr.right < dr.right {
                        rt.FillRectangle(&D2D_RECT_F { left: cr.right, top: cr.top, right: dr.right, bottom: cr.bottom }, &scrim);
                    }
                    rt.DrawRectangle(&rf_to_d2d(cr), &accent, 1.5 * s.max(1.0), None);

                    // 8 crop handles
                    let hs = 8.0 * s;
                    let half = hs * 0.5;
                    let cx = (cr.left + cr.right) * 0.5;
                    let cy = (cr.top + cr.bottom) * 0.5;
                    let hfill = make_brush(rt, pal.handle_fill)?;
                    let hborder = make_brush(rt, pal.handle_border)?;
                    for (hx, hy) in [
                        (cr.left, cr.top),
                        (cx, cr.top),
                        (cr.right, cr.top),
                        (cr.right, cy),
                        (cr.right, cr.bottom),
                        (cx, cr.bottom),
                        (cr.left, cr.bottom),
                        (cr.left, cy),
                    ] {
                        let hrect = D2D_RECT_F {
                            left: hx - half,
                            top: hy - half,
                            right: hx + half,
                            bottom: hy + half,
                        };
                        rt.FillRectangle(&hrect, &hfill);
                        rt.DrawRectangle(&hrect, &hborder, 1.0 * s.max(1.0), None);
                    }

                    // Apply / Cancel floating pill
                    let cbar = CropBarLayout::compute(cr, l.canvas, state.dpi);
                    draw_shadow(rt, to_d2d_rect(cbar.bar), 6.0 * s, pal.is_dark, s);
                    let bar_rr = D2D1_ROUNDED_RECT {
                        rect: to_d2d_rect(cbar.bar),
                        radiusX: 6.0 * s,
                        radiusY: 6.0 * s,
                    };
                    let pill_bg = make_brush(rt, pal.overlay_pill)?;
                    rt.FillRoundedRectangle(&bar_rr, &pill_bg);
                    rt.DrawRoundedRectangle(&bar_rr, &hairline, 1.0 * s.max(1.0), None);

                    let apply_rr = D2D1_ROUNDED_RECT {
                        rect: to_d2d_rect(cbar.apply_btn),
                        radiusX: 4.0 * s,
                        radiusY: 4.0 * s,
                    };
                    rt.FillRoundedRectangle(&apply_rr, &accent);
                    let accent_fg = make_brush(rt, pal.accent_text)?;
                    draw_text_scaled(rt, &res.badge_fmt, "Apply", to_d2d_rect(cbar.apply_btn), &accent_fg, s);

                    let cancel_d2d = to_d2d_rect(cbar.cancel_btn);
                    if state.hovered_button == Some(EditorButton::CropCancel) {
                        rt.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT { rect: cancel_d2d, radiusX: 4.0 * s, radiusY: 4.0 * s },
                            &hover_bg,
                        );
                    }
                    draw_text_scaled(rt, &res.badge_fmt, "Cancel", cancel_d2d, &fg_primary, s);
                }
            }
        } else {
            // Exact Windows 11 Snipping Tool clean centered empty state
            let hint = if state.media_mode == CaptureMediaMode::Video {
                "Click + New to record"
            } else {
                "Press Ctrl + Alt + S to start a snip"
            };
            draw_text_scaled(rt, &res.empty_fmt, hint, canvas_d2d, &fg_secondary, s);
        }
        // Minimal centered floating pill when toggling Video mode with an image open
        if state.has_image && state.center_notice_alpha > 0.01 {
            if let Some(msg) = state.center_notice {
                let a = state.center_notice_alpha.clamp(0.0, 1.0);
                let tw = (36.0 + msg.len() as f32 * 6.9).max(200.0) * s;
                let th = 36.0 * s;
                let cx = (canvas_rf.left + canvas_rf.right) * 0.5;
                let cy = (canvas_rf.top + canvas_rf.bottom) * 0.5;
                let rect = D2D_RECT_F {
                    left: cx - tw * 0.5,
                    top: cy - th * 0.5,
                    right: cx + tw * 0.5,
                    bottom: cy + th * 0.5,
                };
                if a > 0.25 {
                    draw_shadow(rt, rect, 8.0 * s, pal.is_dark, s);
                }
                let mut pbg = pal.overlay_pill;
                pbg.a *= a;
                let mut phl = pal.border_hairline;
                phl.a *= a;
                let mut pfg = pal.text_primary;
                pfg.a *= a;
                let bg_b = make_brush(rt, pbg)?;
                let hl_b = make_brush(rt, phl)?;
                let fg_b = make_brush(rt, pfg)?;
                let rr = D2D1_ROUNDED_RECT { rect, radiusX: 8.0 * s, radiusY: 8.0 * s };
                rt.FillRoundedRectangle(&rr, &bg_b);
                rt.DrawRoundedRectangle(&rr, &hl_b, 1.0 * s.max(1.0), None);
                draw_text_scaled(rt, &res.empty_fmt, msg, rect, &fg_b, s);
            }
        }
        rt.PopAxisAlignedClip();

        // 3. Single 48px Command Bar
        let cb_d2d = to_d2d_rect(l.command_bar);
        rt.FillRectangle(&cb_d2d, &titlebar_bg);
        rt.DrawLine(
            D2D_POINT_2F { x: 0.0, y: l.command_bar.bottom as f32 - 0.5 },
            D2D_POINT_2F { x: l.width as f32, y: l.command_bar.bottom as f32 - 0.5 },
            &hairline,
            1.0,
            None,
        );

        let cr = 4.0 * s;
        // Gliding hover highlight pill across command bar buttons (skip NewCapture which has its own elevated fill).
        if state.hover_alpha > 0.01 && state.hovered_button != Some(EditorButton::NewCapture) {
            if let Some(hr) = state.hover_rect {
                let is_chrome_hover = matches!(
                    state.hovered_button,
                    Some(
                        EditorButton::Camera
                            | EditorButton::Video
                            | EditorButton::CaptureMode
                            | EditorButton::Delay
                            | EditorButton::Pen
                            | EditorButton::Highlighter
                            | EditorButton::Eraser
                            | EditorButton::Shapes
                            | EditorButton::Crop
                            | EditorButton::TextActions
                            | EditorButton::Undo
                            | EditorButton::Redo
                            | EditorButton::Copy
                            | EditorButton::Save
                            | EditorButton::Overflow
                    )
                );
                if is_chrome_hover && hr.bottom <= l.command_bar.bottom as f32 + 2.0 {
                    let mut hc = pal.control_hover;
                    hc.a *= state.hover_alpha.clamp(0.0, 1.0);
                    let hb = make_brush(rt, hc)?;
                    rt.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: rf_to_d2d(hr), radiusX: cr, radiusY: cr },
                        &hb,
                    );
                }
            }
        }

        // Pixel-faithful Windows 11 + New button (78 DIP, elevated Fluent surface + top rim hairline)
        let new_r = to_d2d_rect(l.new_btn);
        let new_hovered = state.hovered_button == Some(EditorButton::NewCapture);
        let new_fill = if new_hovered { &hover_bg } else { &ctrl_bg };
        let new_rr = D2D1_ROUNDED_RECT { rect: new_r, radiusX: cr, radiusY: cr };
        rt.FillRoundedRectangle(&new_rr, new_fill);
        let rim_color = if pal.is_dark {
            D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.09 }
        } else {
            D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.08 }
        };
        let rim_brush = make_brush(rt, rim_color)?;
        rt.DrawRoundedRectangle(&new_rr, &hairline, 1.0 * s.max(1.0), None);
        // Subtle Fluent top specular hairline inside the button perimeter
        let top_y = new_r.top + 0.5 * s.max(1.0);
        rt.DrawLine(
            D2D_POINT_2F { x: new_r.left + cr, y: top_y },
            D2D_POINT_2F { x: new_r.right - cr, y: top_y },
            &rim_brush,
            1.0,
            None,
        );
        // Optically centered 10.5 DIP accent '+' + 7.5 DIP gap + 'New' (14 DIP Regular)
        let new_cy = (new_r.top + new_r.bottom) * 0.5;
        let plus_half = 5.25 * s;
        let plus_cx = new_r.left + 16.0 * s + plus_half;
        rt.DrawLine(
            D2D_POINT_2F { x: plus_cx, y: new_cy - plus_half },
            D2D_POINT_2F { x: plus_cx, y: new_cy + plus_half },
            &accent,
            1.6 * s,
            Some(&res.round_stroke),
        );
        rt.DrawLine(
            D2D_POINT_2F { x: plus_cx - plus_half, y: new_cy },
            D2D_POINT_2F { x: plus_cx + plus_half, y: new_cy },
            &accent,
            1.6 * s,
            Some(&res.round_stroke),
        );
        draw_text_scaled(
            rt,
            &res.new_btn_fmt,
            "New",
            D2D_RECT_F {
                left: new_r.left + 34.0 * s,
                top: new_r.top,
                right: new_r.right - 6.0 * s,
                bottom: new_r.bottom,
            },
            &fg_primary,
            s,
        );

        // [Camera | Video] segmented toggle with gliding active pill + accent bar (140ms ease_out_cubic).
        let seg_rr = D2D1_ROUNDED_RECT { rect: to_d2d_rect(l.segmented_frame), radiusX: cr, radiusY: cr };
        rt.FillRoundedRectangle(&seg_rr, &ctrl_bg);
        rt.DrawRoundedRectangle(&seg_rr, &hairline, 1.0 * s.max(1.0), None);

        let cam_r = to_d2d_rect(l.camera_btn);
        let vid_r = to_d2d_rect(l.video_btn);
        let active_media_r = state.media_pill_rect.map(rf_to_d2d).unwrap_or_else(|| {
            if state.media_mode == CaptureMediaMode::Camera { cam_r } else { vid_r }
        });
        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: active_media_r, radiusX: 3.0 * s, radiusY: 3.0 * s }, &active_bg);
        draw_accent_pill(rt, active_media_r, &accent, s);

        draw_camera_icon(rt, res, cam_r, if state.media_mode == CaptureMediaMode::Camera { &fg_primary } else { &fg_secondary }, s);
        draw_video_icon(rt, res, vid_r, if state.media_mode == CaptureMediaMode::Video { &fg_primary } else { &fg_secondary }, s);

        // Capture Mode dropdown
        let mode_r = to_d2d_rect(l.mode_btn);
        let mode_open = matches!(state.dropdown.map(|d| d.kind), Some(DropdownKind::EditorMode));
        if mode_open {
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: mode_r, radiusX: cr, radiusY: cr }, &active_bg);
        }
        draw_capture_mode_icon(rt, res, D2D_RECT_F { left: mode_r.left + 2.0 * s, top: mode_r.top, right: mode_r.left + 24.0 * s, bottom: mode_r.bottom }, state.capture_mode, &fg_primary, s);
        draw_chevron_down(rt, res, D2D_RECT_F { left: mode_r.left + 25.0 * s, top: mode_r.top, right: mode_r.right - 2.0 * s, bottom: mode_r.bottom }, &fg_secondary, s);

        // Delay timer dropdown
        let delay_r = to_d2d_rect(l.delay_btn);
        let delay_open = matches!(state.dropdown.map(|d| d.kind), Some(DropdownKind::EditorDelay));
        if delay_open {
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: delay_r, radiusX: cr, radiusY: cr }, &active_bg);
        }
        let delay_brush = if state.delay != CaptureDelay::Zero { &accent } else { &fg_primary };
        draw_timer_icon(rt, res, D2D_RECT_F { left: delay_r.left + 2.0 * s, top: delay_r.top, right: delay_r.left + 24.0 * s, bottom: delay_r.bottom }, delay_brush, s);
        draw_chevron_down(rt, res, D2D_RECT_F { left: delay_r.left + 25.0 * s, top: delay_r.top, right: delay_r.right - 2.0 * s, bottom: delay_r.bottom }, &fg_secondary, s);

        // Center markup tools with gliding active-tool pill + bottom accent bar (140ms ease_out_cubic).
        if state.has_image {
            let active_tool_target = if state.ocr_active {
                l.ocr_btn
            } else {
                match state.active_tool {
                    AnnotationTool::Pen => l.pen_btn,
                    AnnotationTool::Highlighter => l.highlighter_btn,
                    AnnotationTool::Eraser => l.eraser_btn,
                    AnnotationTool::Shape => l.shapes_btn,
                    AnnotationTool::Crop => l.crop_btn,
                }
            };
            let tool_pill_d2d = state
                .tool_pill_rect
                .map(rf_to_d2d)
                .unwrap_or_else(|| to_d2d_rect(active_tool_target));
            let tool_rr = D2D1_ROUNDED_RECT { rect: tool_pill_d2d, radiusX: cr, radiusY: cr };
            rt.FillRoundedRectangle(&tool_rr, &active_bg);
            rt.DrawRoundedRectangle(&tool_rr, &hairline, 1.0 * s.max(1.0), None);
            draw_accent_pill(rt, tool_pill_d2d, &accent, s);

            let pen_active = !state.ocr_active && state.active_tool == AnnotationTool::Pen;
            let pen_r = to_d2d_rect(l.pen_btn);
            draw_pen_icon(rt, res, pen_r, if pen_active { &fg_primary } else { &fg_secondary }, s);
            // Tiny active ink color swatch bar under pen nib
            let pc = make_brush(rt, state.tool_settings.pen_color.to_d2d())?;
            if !pen_active {
                rt.FillRectangle(
                    &D2D_RECT_F { left: pen_r.left + 10.0 * s, top: pen_r.bottom - 5.0 * s, right: pen_r.right - 10.0 * s, bottom: pen_r.bottom - 3.0 * s },
                    &pc,
                );
            }

            let hi_active = !state.ocr_active && state.active_tool == AnnotationTool::Highlighter;
            let hi_r = to_d2d_rect(l.highlighter_btn);
            draw_highlighter_icon(rt, res, hi_r, if hi_active { &fg_primary } else { &fg_secondary }, s);

            let er_active = !state.ocr_active && state.active_tool == AnnotationTool::Eraser;
            let er_r = to_d2d_rect(l.eraser_btn);
            draw_eraser_icon(rt, res, er_r, if er_active { &fg_primary } else { &fg_secondary }, s);

            let sh_active = !state.ocr_active && state.active_tool == AnnotationTool::Shape;
            let sh_r = to_d2d_rect(l.shapes_btn);
            draw_shapes_icon(rt, res, D2D_RECT_F { left: sh_r.left + 3.0 * s, top: sh_r.top, right: sh_r.left + 26.0 * s, bottom: sh_r.bottom }, if sh_active { &fg_primary } else { &fg_secondary }, s);
            draw_chevron_down(rt, res, D2D_RECT_F { left: sh_r.left + 27.0 * s, top: sh_r.top, right: sh_r.right - 2.0 * s, bottom: sh_r.bottom }, &fg_secondary, s);

            let cr_active = !state.ocr_active && state.active_tool == AnnotationTool::Crop;
            let cr_r = to_d2d_rect(l.crop_btn);
            draw_crop_icon(rt, res, cr_r, if cr_active { &fg_primary } else { &fg_secondary }, s);

            let ocr_r = to_d2d_rect(l.ocr_btn);
            draw_ocr_icon(
                rt,
                res,
                ocr_r,
                if state.ocr_active { &fg_primary } else { &fg_secondary },
                s,
            );

            // Vertical divider
            let dx = l.center_divider_x as f32 + 0.5;
            rt.DrawLine(
                D2D_POINT_2F { x: dx, y: l.center_divider_top as f32 },
                D2D_POINT_2F { x: dx, y: l.center_divider_bottom as f32 },
                &divider,
                1.0,
                None,
            );

            let can_undo = state.scene.map(|sc| sc.can_undo()).unwrap_or(false);
            let can_redo = state.scene.map(|sc| sc.can_redo()).unwrap_or(false);
            let undo_r = to_d2d_rect(l.undo_btn);
            draw_undo_icon(rt, res, undo_r, if can_undo { &fg_secondary } else { &fg_disabled }, s);

            let redo_r = to_d2d_rect(l.redo_btn);
            draw_redo_icon(rt, res, redo_r, if can_redo { &fg_secondary } else { &fg_disabled }, s);

            // Right group: Copy, Save
            let copy_r = to_d2d_rect(l.copy_btn);
            draw_copy_icon(rt, res, copy_r, &fg_secondary, s);

            let save_r = to_d2d_rect(l.save_btn);
            draw_save_icon(rt, res, save_r, &fg_secondary, s);
        }

        // Overflow ... button (always enabled: Settings, Open image, Open screenshots folder)
        let ov_r = to_d2d_rect(l.overflow_btn);
        let ov_open = matches!(state.dropdown.map(|d| d.kind), Some(DropdownKind::EditorOverflow));
        if ov_open {
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: ov_r, radiusX: cr, radiusY: cr }, &active_bg);
        }
        draw_overflow_icon(rt, ov_r, &fg_secondary, s);

        // Micro-press darkening feedback (~60ms).
        if state.press_alpha > 0.01 {
            if let Some(pb) = state.pressed_button {
                let pr_i = l.button_rect(pb);
                if !pr_i.is_empty() {
                    let pc = D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: (if pal.is_dark { 0.20 } else { 0.08 }) * state.press_alpha.clamp(0.0, 1.0),
                    };
                    let pb_brush = make_brush(rt, pc)?;
                    rt.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT { rect: to_d2d_rect(pr_i), radiusX: cr, radiusY: cr },
                        &pb_brush,
                    );
                }
            }
        }

        // 4. Bottom 28px Status Strip
        rt.FillRectangle(&to_d2d_rect(l.status_bar), &titlebar_bg);
        rt.DrawLine(
            D2D_POINT_2F { x: 0.0, y: l.status_bar.top as f32 + 0.5 },
            D2D_POINT_2F { x: l.width as f32, y: l.status_bar.top as f32 + 0.5 },
            &hairline,
            1.0,
            None,
        );
        if state.has_image {
            if let Some(scene) = state.scene {
                let cropping = state.active_tool == AnnotationTool::Crop;
                let view_bounds = if cropping {
                    scene.full_bounds()
                } else {
                    scene.effective_bounds()
                };
                let display_dims = if cropping {
                    state.draft_crop.unwrap_or_else(|| scene.effective_bounds())
                } else {
                    view_bounds
                };
                let dims_text = format!("{} x {} px", display_dims.width(), display_dims.height());
                draw_text_scaled(rt, &res.badge_left_fmt, &dims_text, to_d2d_rect(l.dims_rect), &fg_secondary, s);

                let z = state.viewport.effective_zoom(canvas_rf, view_bounds, CANVAS_PAD_DIP * s);
                let z_label = if state.viewport.fit_mode {
                    format!("{:.0}%", (z * 100.0).round())
                } else {
                    format!("{:.0}%", (state.viewport.zoom * 100.0).round())
                };
                let zo_r = to_d2d_rect(l.zoom_out_btn);
                let zl_r = to_d2d_rect(l.zoom_label_btn);
                let zi_r = to_d2d_rect(l.zoom_in_btn);
                if state.hovered_button == Some(EditorButton::ZoomOut) {
                    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: zo_r, radiusX: 3.0 * s, radiusY: 3.0 * s }, &hover_bg);
                }
                if state.hovered_button == Some(EditorButton::ZoomLabel) {
                    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: zl_r, radiusX: 3.0 * s, radiusY: 3.0 * s }, &hover_bg);
                }
                if state.hovered_button == Some(EditorButton::ZoomIn) {
                    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: zi_r, radiusX: 3.0 * s, radiusY: 3.0 * s }, &hover_bg);
                }
                draw_minus_icon(rt, res, (zo_r.left + zo_r.right) * 0.5, (zo_r.top + zo_r.bottom) * 0.5, 4.0 * s, &fg_secondary);
                draw_text_scaled(rt, &res.badge_fmt, &z_label, zl_r, &fg_secondary, s);
                draw_plus_icon(rt, res, (zi_r.left + zi_r.right) * 0.5, (zi_r.top + zi_r.bottom) * 0.5, 4.0 * s, &fg_secondary);
            }
        }

        // 5. Optional tool popover (Pen / Highlighter / Shapes)
        if let Some(pop) = ToolPopoverLayout::compute(state.active_popover, &l, state.dpi) {
            draw_tool_popover(rt, res, &pop, state)?;
        }

        // 5b. Optional custom Direct2D Fluent dropdown flyout (Mode / Delay / Overflow / OCR)
        if let Some(dd) = state.dropdown {
            draw_fluent_dropdown(
                rt,
                &res.factory,
                &res.round_stroke,
                &res.dashed_stroke,
                &res.label_left_fmt,
                pal,
                PointI::default(),
                dd,
            )?;
        }

        // 6. Optional transient toast pill
        if let Some(msg) = state.toast {
            let tw = (28.0 + msg.len() as f32 * 6.8).max(120.0) * s;
            let th = 28.0 * s;
            let cx = l.width as f32 * 0.5;
            let rect = D2D_RECT_F {
                left: cx - tw * 0.5,
                top: l.status_bar.top as f32 - th - 12.0 * s,
                right: cx + tw * 0.5,
                bottom: l.status_bar.top as f32 - 12.0 * s,
            };
            draw_shadow(rt, rect, 6.0 * s, pal.is_dark, s);
            let pill_bg = make_brush(rt, pal.overlay_pill)?;
            let rr = D2D1_ROUNDED_RECT { rect, radiusX: 6.0 * s, radiusY: 6.0 * s };
            rt.FillRoundedRectangle(&rr, &pill_bg);
            rt.DrawRoundedRectangle(&rr, &hairline, 1.0 * s.max(1.0), None);
            draw_text_scaled(rt, &res.badge_fmt, msg, rect, &fg_primary, s);
        }

        // 7. Optional Settings modal sheet
        if state.show_settings {
            draw_settings_sheet(rt, res, state)?;
        }
    }

    Ok(())
}

unsafe fn draw_ocr_highlights(
    rt: &ID2D1RenderTarget,
    ocr: &OcrResult,
    selected_words: &[usize],
    ox: f32,
    oy: f32,
    z: f32,
    pal: Palette,
    s: f32,
) -> Result<(), CaptureError> {
    let hl_fill = make_brush(rt, pal.ocr_highlight_fill)?;
    let hl_border = make_brush(rt, pal.ocr_highlight_border)?;
    let sel_fill = make_brush(rt, pal.ocr_selected_fill)?;
    let sel_border = make_brush(rt, pal.ocr_selected_border)?;
    let mut flat_idx = 0usize;
    let r = 2.0 * s;
    for line in &ocr.lines {
        for word in &line.words {
            let selected = selected_words.contains(&flat_idx);
            let pad = 1.5 * s;
            let wr = D2D_RECT_F {
                left: ox + word.rect.left * z - pad,
                top: oy + word.rect.top * z - pad * 0.5,
                right: ox + word.rect.right * z + pad,
                bottom: oy + word.rect.bottom * z + pad * 0.5,
            };
            let rr = D2D1_ROUNDED_RECT { rect: wr, radiusX: r, radiusY: r };
            if selected {
                rt.FillRoundedRectangle(&rr, &sel_fill);
                rt.DrawRoundedRectangle(&rr, &sel_border, 1.2 * s.max(1.0), None);
            } else {
                rt.FillRoundedRectangle(&rr, &hl_fill);
                rt.DrawRoundedRectangle(&rr, &hl_border, 0.8 * s.max(0.8), None);
            }
            flat_idx += 1;
        }
    }
    Ok(())
}

unsafe fn draw_ocr_pill(
    rt: &ID2D1RenderTarget,
    res: &EditorD2dResources,
    pill: &OcrPillLayout,
    state: &EditorRenderState<'_>,
) -> Result<(), CaptureError> {
    let pal = state.palette;
    let s = state.layout.scale;
    let pr = to_d2d_rect(pill.pill);
    let corner = (pr.bottom - pr.top) * 0.5;
    draw_shadow(rt, pr, corner, pal.is_dark, s);

    let pill_bg = make_brush(rt, pal.control)?;
    let hairline = make_brush(rt, pal.border_hairline)?;
    let divider = make_brush(rt, pal.border_divider)?;
    let hover_bg = make_brush(rt, pal.control_hover)?;
    let accent = make_brush(rt, pal.accent_primary)?;
    let accent_fg = make_brush(rt, pal.accent_text)?;
    let fg = make_brush(rt, pal.text_primary)?;

    let rr = D2D1_ROUNDED_RECT { rect: pr, radiusX: corner, radiusY: corner };
    rt.FillRoundedRectangle(&rr, &pill_bg);
    rt.DrawRoundedRectangle(&rr, &hairline, 1.0 * s.max(1.0), None);

    // Button 1: Copy all text
    let copy_r = to_d2d_rect(pill.copy_all_btn);
    if state.hovered_button == Some(EditorButton::OcrCopyAll) {
        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: copy_r, radiusX: 4.0 * s, radiusY: 4.0 * s }, &hover_bg);
    }
    draw_copy_icon(
        rt,
        res,
        D2D_RECT_F { left: copy_r.left + 8.0 * s, top: copy_r.top, right: copy_r.left + 26.0 * s, bottom: copy_r.bottom },
        &accent,
        s,
    );
    draw_text_scaled(
        rt,
        &res.label_left_fmt,
        "Copy all text",
        D2D_RECT_F { left: copy_r.left + 30.0 * s, top: copy_r.top, right: copy_r.right - 6.0 * s, bottom: copy_r.bottom },
        &fg,
        s,
    );

    // Divider
    let dx = pill.divider_x as f32 + 0.5;
    rt.DrawLine(
        D2D_POINT_2F { x: dx, y: pill.divider_top as f32 },
        D2D_POINT_2F { x: dx, y: pill.divider_bottom as f32 },
        &divider,
        1.0,
        None,
    );

    // Button 2: Quick redact + optional sensitive count badge
    let red_r = to_d2d_rect(pill.quick_redact_btn);
    if state.hovered_button == Some(EditorButton::OcrQuickRedact) {
        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: red_r, radiusX: 4.0 * s, radiusY: 4.0 * s }, &hover_bg);
    }
    draw_eye_off_icon(
        rt,
        res,
        D2D_RECT_F { left: red_r.left + 8.0 * s, top: red_r.top, right: red_r.left + 26.0 * s, bottom: red_r.bottom },
        &fg,
        s,
    );
    let label_right = pill
        .badge_rect
        .map(|b| b.left as f32 - 6.0 * s)
        .unwrap_or(red_r.right - 6.0 * s);
    draw_text_scaled(
        rt,
        &res.label_left_fmt,
        "Quick redact",
        D2D_RECT_F { left: red_r.left + 30.0 * s, top: red_r.top, right: label_right, bottom: red_r.bottom },
        &fg,
        s,
    );
    if let Some(br) = pill.badge_rect {
        let bd = to_d2d_rect(br);
        let bh = (bd.bottom - bd.top) * 0.5;
        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: bd, radiusX: bh, radiusY: bh }, &accent);
        let cnt = state.ocr_sensitive_count.to_string();
        draw_text_scaled(rt, &res.badge_fmt, &cnt, bd, &accent_fg, s);
    }
    Ok(())
}

unsafe fn draw_eye_off_icon(
    rt: &ID2D1RenderTarget,
    res: &EditorD2dResources,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
    s: f32,
) {
    let (ox, oy, u) = icon_origin(rect, 16.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    rt.DrawEllipse(
        &D2D1_ELLIPSE { point: p(8.0, 8.0), radiusX: 5.5 * u, radiusY: 3.1 * u },
        brush,
        sw,
        None,
    );
    rt.DrawLine(p(3.0, 3.0), p(13.0, 13.0), brush, sw, Some(&res.round_stroke));
}

unsafe fn draw_tool_popover(
    rt: &ID2D1RenderTarget,
    res: &EditorD2dResources,
    pop: &ToolPopoverLayout,
    state: &EditorRenderState<'_>,
) -> Result<(), CaptureError> {
    let pal = state.palette;
    let s = state.layout.scale;
    let prog = state.popover_progress.clamp(0.0, 1.0);
    let dy = (1.0 - prog) * 6.0 * s;
    let mut br = to_d2d_rect(pop.box_rect);
    br.top -= dy;
    br.bottom -= dy;
    let shift_rect = |r: RectI| D2D_RECT_F {
        left: r.left as f32,
        top: r.top as f32 - dy,
        right: r.right as f32,
        bottom: r.bottom as f32 - dy,
    };
    draw_shadow(rt, br, 8.0 * s, pal.is_dark, s);
    let mut bg_c = pal.overlay_pill;
    bg_c.a *= prog;
    let mut hl_c = pal.border_hairline;
    hl_c.a *= prog;
    let bg = make_brush(rt, bg_c)?;
    let hairline = make_brush(rt, hl_c)?;
    let active_bg = make_brush(rt, pal.control_active)?;
    let hover_bg = make_brush(rt, pal.control_hover)?;
    let accent = make_brush(rt, pal.accent_primary)?;
    let fg = make_brush(rt, pal.text_primary)?;
    let fg_sec = make_brush(rt, pal.text_secondary)?;
    let hover_halo_c = if pal.is_dark {
        D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.42 * prog }
    } else {
        D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.22 * prog }
    };
    let hover_halo_fill_c = if pal.is_dark {
        D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.14 * prog }
    } else {
        D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.08 * prog }
    };
    let hover_halo_b = make_brush(rt, hover_halo_c)?;
    let hover_halo_fill_b = make_brush(rt, hover_halo_fill_c)?;

    let rr = D2D1_ROUNDED_RECT { rect: br, radiusX: 8.0 * s, radiusY: 8.0 * s };
    rt.FillRoundedRectangle(&rr, &bg);
    rt.DrawRoundedRectangle(&rr, &hairline, 1.0 * s.max(1.0), None);

    let ts = state.tool_settings;
    // Draws each swatch circle with animated hover scale (1.0 -> 1.14) and soft frosted hover halo
    // clearly distinct from the crisp gliding active accent selection ring.
    let draw_swatch = |idx: usize, r: D2D_RECT_F, col: ColorRgba, selected: bool| {
        let cx = (r.left + r.right) * 0.5;
        let cy = (r.top + r.bottom) * 0.5;
        let base_rad = (r.right - r.left) * 0.5 - 2.0 * s;
        let scale_k = state.popover_swatch_scales.get(idx).copied().unwrap_or(1.0).clamp(0.95, 1.25);
        let hovered = state.hovered_popover == Some(PopoverHit::Swatch(idx));
        let rad = base_rad * scale_k;

        // Distinct soft frosted halo behind hovered unselected swatch
        if !selected && (hovered || scale_k > 1.01) {
            let halo_r = rad + 3.2 * s;
            rt.FillEllipse(
                &D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: halo_r, radiusY: halo_r },
                &hover_halo_fill_b,
            );
            rt.DrawEllipse(
                &D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: halo_r, radiusY: halo_r },
                &hover_halo_b,
                1.2 * s,
                None,
            );
        }

        let opaque = ColorRgba::rgb(col.r, col.g, col.b);
        if let Ok(b) = make_brush(rt, opaque.to_d2d()) {
            rt.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: rad, radiusY: rad }, &b);
        }
        if !selected {
            rt.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: rad, radiusY: rad }, &hairline, 1.0 * s, None);
        }
    };

    // Draws the bold gliding active selection ring (always clearly separated from hover halo)
    let draw_selected_swatch_ring = |fallback_rect: Option<RectI>| {
        let target = state.popover_sel_swatch_rect.or_else(|| {
            fallback_rect.map(|r| RectF::new(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32))
        });
        if let Some(sr) = target {
            let cx = (sr.left + sr.right) * 0.5;
            let cy = (sr.top + sr.bottom) * 0.5 - dy;
            let rad = (sr.right - sr.left) * 0.5 + 1.0 * s;
            rt.DrawEllipse(
                &D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: rad, radiusY: rad },
                &accent,
                2.0 * s,
                None,
            );
        }
    };

    match pop.kind {
        ActivePopover::Pen => {
            let mut sel_rect = None;
            for (i, r) in pop.swatches.iter().enumerate() {
                let sel = ts.pen_color == PEN_SWATCHES[i];
                if sel {
                    sel_rect = Some(*r);
                }
                draw_swatch(i, shift_rect(*r), PEN_SWATCHES[i], sel);
            }
            draw_selected_swatch_ring(sel_rect);

            let sel_sz_idx = PEN_SIZES.iter().position(|&sz| (ts.pen_width - sz).abs() < 0.6);
            let sel_sz_rf = state.popover_sel_size_rect.or_else(|| {
                sel_sz_idx.and_then(|i| pop.sizes.get(i)).map(|r| RectF::new(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32))
            });
            if let Some(sr) = sel_sz_rf {
                let d2d = D2D_RECT_F { left: sr.left, top: sr.top - dy, right: sr.right, bottom: sr.bottom - dy };
                rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: d2d, radiusX: 4.0 * s, radiusY: 4.0 * s }, &active_bg);
            }
            for (i, r) in pop.sizes.iter().enumerate() {
                let d2d = shift_rect(*r);
                let sel = sel_sz_idx == Some(i);
                let hovered = state.hovered_popover == Some(PopoverHit::Size(i));
                if !sel && hovered {
                    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: d2d, radiusX: 4.0 * s, radiusY: 4.0 * s }, &hover_bg);
                }
                let cx = (d2d.left + d2d.right) * 0.5;
                let cy = (d2d.top + d2d.bottom) * 0.5;
                let rad = (PEN_SIZES[i] * 0.65 + 1.5).clamp(2.0, 8.0) * s;
                rt.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: rad, radiusY: rad }, &fg);
            }
        }
        ActivePopover::Highlighter => {
            let mut sel_rect = None;
            for (i, r) in pop.swatches.iter().enumerate() {
                let sel = ts.highlighter_color == HIGHLIGHTER_SWATCHES[i];
                if sel {
                    sel_rect = Some(*r);
                }
                draw_swatch(i, shift_rect(*r), HIGHLIGHTER_SWATCHES[i], sel);
            }
            draw_selected_swatch_ring(sel_rect);

            let sel_sz_idx = HIGHLIGHTER_SIZES.iter().position(|&sz| (ts.highlighter_width - sz).abs() < 1.0);
            let sel_sz_rf = state.popover_sel_size_rect.or_else(|| {
                sel_sz_idx.and_then(|i| pop.sizes.get(i)).map(|r| RectF::new(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32))
            });
            if let Some(sr) = sel_sz_rf {
                let d2d = D2D_RECT_F { left: sr.left, top: sr.top - dy, right: sr.right, bottom: sr.bottom - dy };
                rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: d2d, radiusX: 4.0 * s, radiusY: 4.0 * s }, &active_bg);
            }
            for (i, r) in pop.sizes.iter().enumerate() {
                let d2d = shift_rect(*r);
                let sel = sel_sz_idx == Some(i);
                let hovered = state.hovered_popover == Some(PopoverHit::Size(i));
                if !sel && hovered {
                    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: d2d, radiusX: 4.0 * s, radiusY: 4.0 * s }, &hover_bg);
                }
                let lbl = format!("{}px", HIGHLIGHTER_SIZES[i] as u32);
                draw_text_scaled(rt, &res.badge_fmt, &lbl, d2d, if sel { &fg } else { &fg_sec }, s);
            }
        }
        ActivePopover::Shapes => {
            let sel_sh_rf = state.popover_sel_shape_rect.or_else(|| {
                pop.shape_kinds
                    .iter()
                    .find(|(k, _)| *k == ts.shape_kind)
                    .map(|(_, r)| RectF::new(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32))
            });
            if let Some(sr) = sel_sh_rf {
                let d2d = D2D_RECT_F { left: sr.left, top: sr.top - dy, right: sr.right, bottom: sr.bottom - dy };
                rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: d2d, radiusX: 4.0 * s, radiusY: 4.0 * s }, &active_bg);
                draw_accent_pill(rt, d2d, &accent, s);
            }
            for (kind, r) in &pop.shape_kinds {
                let d2d = shift_rect(*r);
                let sel = ts.shape_kind == *kind;
                let hovered = state.hovered_popover == Some(PopoverHit::ShapeKind(*kind));
                if !sel && hovered {
                    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: d2d, radiusX: 4.0 * s, radiusY: 4.0 * s }, &hover_bg);
                }
                let br_fg = if sel { &fg } else { &fg_sec };
                let cx = (d2d.left + d2d.right) * 0.5;
                let cy = (d2d.top + d2d.bottom) * 0.5 - 1.5 * s;
                match kind {
                    ShapeKind::Arrow => {
                        rt.DrawLine(D2D_POINT_2F { x: cx - 6.0 * s, y: cy + 4.0 * s }, D2D_POINT_2F { x: cx + 6.0 * s, y: cy - 4.0 * s }, br_fg, 1.5 * s, Some(&res.round_stroke));
                        rt.DrawLine(D2D_POINT_2F { x: cx + 1.0 * s, y: cy - 4.0 * s }, D2D_POINT_2F { x: cx + 6.0 * s, y: cy - 4.0 * s }, br_fg, 1.5 * s, Some(&res.round_stroke));
                        rt.DrawLine(D2D_POINT_2F { x: cx + 6.0 * s, y: cy - 4.0 * s }, D2D_POINT_2F { x: cx + 5.0 * s, y: cy + 1.0 * s }, br_fg, 1.5 * s, Some(&res.round_stroke));
                    }
                    ShapeKind::Line => {
                        rt.DrawLine(D2D_POINT_2F { x: cx - 6.0 * s, y: cy + 4.0 * s }, D2D_POINT_2F { x: cx + 6.0 * s, y: cy - 4.0 * s }, br_fg, 1.6 * s, Some(&res.round_stroke));
                    }
                    ShapeKind::Rectangle => {
                        rt.DrawRectangle(&D2D_RECT_F { left: cx - 6.5 * s, top: cy - 4.5 * s, right: cx + 6.5 * s, bottom: cy + 4.5 * s }, br_fg, 1.4 * s, None);
                    }
                    ShapeKind::Oval => {
                        rt.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: 6.5 * s, radiusY: 4.5 * s }, br_fg, 1.4 * s, None);
                    }
                }
            }
            let out_r = shift_rect(pop.outline_btn);
            let fil_r = shift_rect(pop.filled_btn);
            let sel_fill_rf = state.popover_sel_fill_rect.unwrap_or_else(|| {
                let r = if ts.shape_style == ShapeStyle::Outline { pop.outline_btn } else { pop.filled_btn };
                RectF::new(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32)
            });
            let sel_fill_d2d = D2D_RECT_F {
                left: sel_fill_rf.left,
                top: sel_fill_rf.top - dy,
                right: sel_fill_rf.right,
                bottom: sel_fill_rf.bottom - dy,
            };
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: sel_fill_d2d, radiusX: 4.0 * s, radiusY: 4.0 * s }, &active_bg);
            if ts.shape_style != ShapeStyle::Outline && state.hovered_popover == Some(PopoverHit::ShapeFillToggle(false)) {
                rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: out_r, radiusX: 4.0 * s, radiusY: 4.0 * s }, &hover_bg);
            }
            if ts.shape_style != ShapeStyle::Filled && state.hovered_popover == Some(PopoverHit::ShapeFillToggle(true)) {
                rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: fil_r, radiusX: 4.0 * s, radiusY: 4.0 * s }, &hover_bg);
            }
            draw_text_scaled(rt, &res.badge_fmt, "Outline", out_r, if ts.shape_style == ShapeStyle::Outline { &fg } else { &fg_sec }, s);
            draw_text_scaled(rt, &res.badge_fmt, "Fill", fil_r, if ts.shape_style == ShapeStyle::Filled { &fg } else { &fg_sec }, s);
            let mut sel_rect = None;
            for (i, r) in pop.swatches.iter().enumerate() {
                let sel = ts.shape_color == PEN_SWATCHES[i];
                if sel {
                    sel_rect = Some(*r);
                }
                draw_swatch(i, shift_rect(*r), PEN_SWATCHES[i], sel);
            }
            draw_selected_swatch_ring(sel_rect);
        }
        ActivePopover::None => {}
    }
    Ok(())
}

unsafe fn draw_settings_sheet(
    rt: &ID2D1RenderTarget,
    res: &EditorD2dResources,
    state: &EditorRenderState<'_>,
) -> Result<(), CaptureError> {
    let pal = state.palette;
    let s = state.layout.scale;
    let sv = state.settings_view;
    let sheet = SettingsSheetLayout::compute(state.layout.width, state.layout.height, state.dpi);

    // Dim backdrop
    let scrim = make_brush(rt, D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.45 })?;
    rt.FillRectangle(&D2D_RECT_F { left: 0.0, top: 0.0, right: state.layout.width as f32, bottom: state.layout.height as f32 }, &scrim);

    let card_r = to_d2d_rect(sheet.card);
    draw_shadow(rt, card_r, 8.0 * s, pal.is_dark, s);
    let mut modal_bg = pal.overlay_pill;
    modal_bg.a = 0.99;
    let bg = make_brush(rt, modal_bg)?;
    let hairline = make_brush(rt, pal.border_hairline)?;
    let ctrl_bg = make_brush(rt, pal.control)?;
    let active_bg = make_brush(rt, pal.control_active)?;
    let accent = make_brush(rt, pal.accent_primary)?;
    let accent_fg = make_brush(rt, pal.accent_text)?;
    let fg = make_brush(rt, pal.text_primary)?;
    let fg_sec = make_brush(rt, pal.text_secondary)?;

    let card_rr = D2D1_ROUNDED_RECT { rect: card_r, radiusX: 8.0 * s, radiusY: 8.0 * s };
    rt.FillRoundedRectangle(&card_rr, &bg);
    rt.DrawRoundedRectangle(&card_rr, &hairline, 1.0 * s.max(1.0), None);

    draw_text_scaled(
        rt,
        &res.heading_fmt,
        "Settings",
        D2D_RECT_F { left: card_r.left + 20.0 * s, top: card_r.top + 12.0 * s, right: card_r.right - 60.0 * s, bottom: card_r.top + 44.0 * s },
        &fg,
        s,
    );
    draw_close_icon(rt, res, to_d2d_rect(sheet.close_btn), &fg_sec, s);

    let draw_toggle = |row: RectI, label: &str, on: bool| {
        let rr = to_d2d_rect(row);
        draw_text_scaled(
            rt,
            &res.label_left_fmt,
            label,
            D2D_RECT_F { left: rr.left, top: rr.top, right: rr.right - 56.0 * s, bottom: rr.bottom },
            &fg,
            s,
        );
        let tw = 40.0 * s;
        let th = 20.0 * s;
        let tr = D2D_RECT_F {
            left: rr.right - tw,
            top: (rr.top + rr.bottom - th) * 0.5,
            right: rr.right,
            bottom: (rr.top + rr.bottom + th) * 0.5,
        };
        let track = D2D1_ROUNDED_RECT { rect: tr, radiusX: th * 0.5, radiusY: th * 0.5 };
        if on {
            rt.FillRoundedRectangle(&track, &accent);
            rt.FillEllipse(
                &D2D1_ELLIPSE { point: D2D_POINT_2F { x: tr.right - 10.0 * s, y: (tr.top + tr.bottom) * 0.5 }, radiusX: 6.0 * s, radiusY: 6.0 * s },
                &accent_fg,
            );
        } else {
            rt.FillRoundedRectangle(&track, &ctrl_bg);
            rt.DrawRoundedRectangle(&track, &hairline, 1.0 * s.max(1.0), None);
            rt.FillEllipse(
                &D2D1_ELLIPSE { point: D2D_POINT_2F { x: tr.left + 10.0 * s, y: (tr.top + tr.bottom) * 0.5 }, radiusX: 6.0 * s, radiusY: 6.0 * s },
                &fg_sec,
            );
        }
    };

    draw_toggle(sheet.auto_copy_row, "Auto-copy capture to clipboard", sv.auto_copy);
    draw_toggle(sheet.auto_save_row, "Auto-save capture to folder", sv.auto_save);

    // Save folder row + Browse button
    let browse_r = to_d2d_rect(sheet.browse_btn);
    draw_text_scaled(
        rt,
        &res.badge_left_fmt,
        &sv.save_dir_display,
        D2D_RECT_F { left: card_r.left + 20.0 * s, top: browse_r.top, right: browse_r.left - 10.0 * s, bottom: browse_r.bottom },
        &fg_sec,
        s,
    );
    let br_rr = D2D1_ROUNDED_RECT { rect: browse_r, radiusX: 4.0 * s, radiusY: 4.0 * s };
    rt.FillRoundedRectangle(&br_rr, &ctrl_bg);
    rt.DrawRoundedRectangle(&br_rr, &hairline, 1.0 * s.max(1.0), None);
    draw_text_scaled(rt, &res.badge_fmt, "Browse...", browse_r, &fg, s);

    // Default capture format [PNG | JPEG] selector
    let fm_top = sheet.format_png_btn.top as f32;
    let fm_bot = sheet.format_png_btn.bottom as f32;
    draw_text_scaled(
        rt,
        &res.label_left_fmt,
        "Default format",
        D2D_RECT_F { left: card_r.left + 20.0 * s, top: fm_top, right: sheet.format_png_btn.left as f32 - 8.0 * s, bottom: fm_bot },
        &fg,
        s,
    );
    let fm_box = D2D_RECT_F {
        left: sheet.format_png_btn.left as f32,
        top: fm_top,
        right: sheet.format_jpeg_btn.right as f32,
        bottom: fm_bot,
    };
    let fm_rr = D2D1_ROUNDED_RECT { rect: fm_box, radiusX: 4.0 * s, radiusY: 4.0 * s };
    rt.FillRoundedRectangle(&fm_rr, &ctrl_bg);
    rt.DrawRoundedRectangle(&fm_rr, &hairline, 1.0 * s.max(1.0), None);
    for (label, rect, fmt) in [
        ("PNG", sheet.format_png_btn, CaptureFormat::Png),
        ("JPEG", sheet.format_jpeg_btn, CaptureFormat::Jpeg),
    ] {
        let d2d = to_d2d_rect(rect);
        let active = sv.default_format == fmt;
        if active {
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: d2d, radiusX: 3.0 * s, radiusY: 3.0 * s }, &active_bg);
            draw_accent_pill(rt, d2d, &accent, s);
        }
        draw_text_scaled(rt, &res.badge_fmt, label, d2d, if active { &fg } else { &fg_sec }, s);
    }

    // Theme selector
    let th_top = sheet.theme_sys_btn.top as f32;
    let th_bot = sheet.theme_sys_btn.bottom as f32;
    draw_text_scaled(
        rt,
        &res.label_left_fmt,
        "Theme",
        D2D_RECT_F { left: card_r.left + 20.0 * s, top: th_top, right: sheet.theme_sys_btn.left as f32 - 8.0 * s, bottom: th_bot },
        &fg,
        s,
    );
    let seg_box = D2D_RECT_F {
        left: sheet.theme_sys_btn.left as f32,
        top: th_top,
        right: sheet.theme_light_btn.right as f32,
        bottom: th_bot,
    };
    let seg_rr = D2D1_ROUNDED_RECT { rect: seg_box, radiusX: 4.0 * s, radiusY: 4.0 * s };
    rt.FillRoundedRectangle(&seg_rr, &ctrl_bg);
    rt.DrawRoundedRectangle(&seg_rr, &hairline, 1.0 * s.max(1.0), None);
    for (label, rect, mode) in [
        ("System", sheet.theme_sys_btn, ThemeMode::System),
        ("Dark", sheet.theme_dark_btn, ThemeMode::Dark),
        ("Light", sheet.theme_light_btn, ThemeMode::Light),
    ] {
        let d2d = to_d2d_rect(rect);
        let active = sv.theme == mode;
        if active {
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: d2d, radiusX: 3.0 * s, radiusY: 3.0 * s }, &active_bg);
            draw_accent_pill(rt, d2d, &accent, s);
        }
        draw_text_scaled(rt, &res.badge_fmt, label, d2d, if active { &fg } else { &fg_sec }, s);
    }

    draw_toggle(sheet.open_editor_row, "Open editor after capture", sv.open_editor_after_capture);
    draw_toggle(sheet.startup_row, "Start with Windows (background tray)", sv.start_with_windows);

    // Hotkey read-only display (explicitly zero Win+Shift+S / PrtSc override)
    let hk_y = sheet.startup_row.bottom as f32 + 10.0 * s;
    let hk_txt = "Snip: Ctrl+Alt+S or Win+Alt · Fullscreen: Ctrl+Alt+F or Win+Alt+Space";
    draw_text_scaled(
        rt,
        &res.badge_left_fmt,
        hk_txt,
        D2D_RECT_F { left: card_r.left + 20.0 * s, top: hk_y, right: card_r.right - 20.0 * s, bottom: hk_y + 22.0 * s },
        &fg,
        s,
    );
    let hk_fallback = format!(
        "Fallback: {} (Win+Shift+S & PrtSc untouched)",
        sv.hotkey_label
    );
    draw_text_scaled(
        rt,
        &res.badge_left_fmt,
        &hk_fallback,
        D2D_RECT_F { left: card_r.left + 20.0 * s, top: hk_y + 20.0 * s, right: card_r.right - 20.0 * s, bottom: hk_y + 42.0 * s },
        &fg_sec,
        s,
    );

    // Done button
    let done_r = to_d2d_rect(sheet.done_btn);
    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: done_r, radiusX: 4.0 * s, radiusY: 4.0 * s }, &accent);
    draw_text_scaled(rt, &res.badge_fmt, "Done", done_r, &accent_fg, s);
    Ok(())
}

// --- Clean 1.5px Fluent vector icons matching Stitch RustSnipEditorDark/Light ---

fn icon_origin(rect: D2D_RECT_F, box_dip: f32, s: f32) -> (f32, f32, f32) {
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    let half = box_dip * 0.5 * s;
    (cx - half, cy - half, s)
}

/// Sleek electric-scissor titlebar icon matching `assets/rustsnip_icon_256.png`.
unsafe fn draw_titlebar_icon(
    rt: &ID2D1RenderTarget,
    res: &EditorD2dResources,
    x: f32,
    y: f32,
    size: f32,
    is_dark: bool,
) {
    let u = size / 16.0;
    let tile_c = if is_dark {
        D2D1_COLOR_F { r: 0.145, g: 0.175, b: 0.215, a: 1.0 }
    } else {
        D2D1_COLOR_F { r: 0.12, g: 0.15, b: 0.20, a: 1.0 }
    };
    let rim_c = D2D1_COLOR_F { r: 0.45, g: 0.62, b: 0.80, a: 0.45 };
    let blade_c = D2D1_COLOR_F { r: 0.376, g: 0.804, b: 1.0, a: 1.0 };
    let blade_dark_c = D2D1_COLOR_F { r: 0.08, g: 0.50, b: 0.88, a: 1.0 };
    let gold_c = D2D1_COLOR_F { r: 0.96, g: 0.72, b: 0.22, a: 1.0 };

    let Ok(tile_b) = make_brush(rt, tile_c) else { return; };
    let Ok(rim_b) = make_brush(rt, rim_c) else { return; };
    let Ok(blade_b) = make_brush(rt, blade_c) else { return; };
    let Ok(blade_db) = make_brush(rt, blade_dark_c) else { return; };
    let Ok(gold_b) = make_brush(rt, gold_c) else { return; };

    let rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F { left: x + 0.5 * u, top: y + 0.5 * u, right: x + 15.5 * u, bottom: y + 15.5 * u },
        radiusX: 3.6 * u,
        radiusY: 3.6 * u,
    };
    rt.FillRoundedRectangle(&rr, &tile_b);
    rt.DrawRoundedRectangle(&rr, &rim_b, 0.75 * u, None);

    // Scissor handle loops (bottom-left)
    rt.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: x + 4.8 * u, y: y + 10.6 * u }, radiusX: 1.65 * u, radiusY: 1.65 * u }, &blade_b, 1.1 * u, None);
    rt.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: x + 7.2 * u, y: y + 12.6 * u }, radiusX: 1.65 * u, radiusY: 1.65 * u }, &blade_db, 1.1 * u, None);

    // Crossed electric-blue scissor blades (pointing up-right)
    rt.DrawLine(D2D_POINT_2F { x: x + 6.0 * u, y: y + 9.4 * u }, D2D_POINT_2F { x: x + 10.6 * u, y: y + 2.8 * u }, &blade_b, 1.4 * u, Some(&res.round_stroke));
    rt.DrawLine(D2D_POINT_2F { x: x + 7.6 * u, y: y + 10.9 * u }, D2D_POINT_2F { x: x + 12.9 * u, y: y + 5.6 * u }, &blade_db, 1.4 * u, Some(&res.round_stroke));

    // Gold pivot pin
    rt.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: x + 8.0 * u, y: y + 8.1 * u }, radiusX: 0.9 * u, radiusY: 0.9 * u }, &gold_b);
}

unsafe fn draw_plus_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, cx: f32, cy: f32, r: f32, brush: &ID2D1SolidColorBrush) {
    rt.DrawLine(D2D_POINT_2F { x: cx, y: cy - r }, D2D_POINT_2F { x: cx, y: cy + r }, brush, 1.5, Some(&res.round_stroke));
    rt.DrawLine(D2D_POINT_2F { x: cx - r, y: cy }, D2D_POINT_2F { x: cx + r, y: cy }, brush, 1.5, Some(&res.round_stroke));
}

unsafe fn draw_minus_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, cx: f32, cy: f32, r: f32, brush: &ID2D1SolidColorBrush) {
    rt.DrawLine(D2D_POINT_2F { x: cx - r, y: cy }, D2D_POINT_2F { x: cx + r, y: cy }, brush, 1.4, Some(&res.round_stroke));
}

unsafe fn draw_camera_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    if let Ok(path) = res.factory.CreatePathGeometry() {
        if let Ok(sink) = path.Open() {
            sink.BeginFigure(p(2.5, 6.2), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(p(2.5, 13.0));
            sink.AddLine(p(4.0, 14.5));
            sink.AddLine(p(14.0, 14.5));
            sink.AddLine(p(15.5, 13.0));
            sink.AddLine(p(15.5, 6.2));
            sink.AddLine(p(14.0, 4.7));
            sink.AddLine(p(12.2, 4.7));
            sink.AddLine(p(11.2, 3.0));
            sink.AddLine(p(6.8, 3.0));
            sink.AddLine(p(5.8, 4.7));
            sink.AddLine(p(4.0, 4.7));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            rt.DrawGeometry(&path, brush, sw, Some(&res.round_stroke));
        }
    }
    rt.DrawEllipse(&D2D1_ELLIPSE { point: p(9.0, 9.5), radiusX: 2.5 * u, radiusY: 2.5 * u }, brush, sw, None);
}

unsafe fn draw_video_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: ox + 2.2 * u, top: oy + 4.5 * u, right: ox + 11.8 * u, bottom: oy + 13.5 * u }, radiusX: 1.6 * u, radiusY: 1.6 * u }, brush, sw, None);
    if let Ok(path) = res.factory.CreatePathGeometry() {
        if let Ok(sink) = path.Open() {
            sink.BeginFigure(p(11.8, 7.5), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(p(15.6, 5.3));
            sink.AddLine(p(15.6, 12.7));
            sink.AddLine(p(11.8, 10.5));
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            rt.DrawGeometry(&path, brush, sw, Some(&res.round_stroke));
        }
    }
}

unsafe fn draw_capture_mode_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, rect: D2D_RECT_F, mode: CaptureMode, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    match mode {
        CaptureMode::Rectangle => {
            rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: ox + 2.5 * u, top: oy + 3.5 * u, right: ox + 13.5 * u, bottom: oy + 12.5 * u }, radiusX: 1.6 * u, radiusY: 1.6 * u }, brush, sw, None);
            rt.DrawLine(p(14.5, 11.2), p(14.5, 15.6), brush, sw, Some(&res.round_stroke));
            rt.DrawLine(p(12.3, 13.4), p(16.7, 13.4), brush, sw, Some(&res.round_stroke));
        }
        CaptureMode::Window => {
            rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: ox + 2.2 * u, top: oy + 3.2 * u, right: ox + 15.8 * u, bottom: oy + 14.5 * u }, radiusX: 1.5 * u, radiusY: 1.5 * u }, brush, sw, None);
            rt.DrawLine(p(2.2, 6.6), p(15.8, 6.6), brush, sw, None);
        }
        CaptureMode::Fullscreen => {
            rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: ox + 2.0 * u, top: oy + 3.0 * u, right: ox + 16.0 * u, bottom: oy + 13.0 * u }, radiusX: 1.2 * u, radiusY: 1.2 * u }, brush, sw, None);
            rt.DrawLine(p(6.0, 15.5), p(12.0, 15.5), brush, sw, Some(&res.round_stroke));
        }
        CaptureMode::Freeform => {
            if let Ok(path) = res.factory.CreatePathGeometry() {
                if let Ok(sink) = path.Open() {
                    sink.BeginFigure(p(4.0, 12.0), D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddLine(p(3.2, 6.5));
                    sink.AddLine(p(8.0, 3.0));
                    sink.AddLine(p(14.5, 5.5));
                    sink.AddLine(p(13.8, 12.5));
                    sink.AddLine(p(9.0, 14.5));
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    let _ = sink.Close();
                    rt.DrawGeometry(&path, brush, sw, Some(&res.dashed_stroke));
                }
            }
        }
    }
}

unsafe fn draw_timer_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    rt.DrawEllipse(&D2D1_ELLIPSE { point: p(9.0, 9.8), radiusX: 5.5 * u, radiusY: 5.5 * u }, brush, sw, None);
    rt.DrawLine(p(9.0, 7.0), p(9.0, 10.0), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(9.0, 10.0), p(11.0, 11.2), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(7.2, 2.5), p(10.8, 2.5), brush, sw, Some(&res.round_stroke));
}

unsafe fn draw_chevron_down(rt: &ID2D1RenderTarget, res: &EditorD2dResources, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 12.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.35 * s;
    rt.DrawLine(p(3.0, 4.5), p(6.0, 7.5), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(6.0, 7.5), p(9.0, 4.5), brush, sw, Some(&res.round_stroke));
}

unsafe fn draw_pen_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    if let Ok(path) = res.factory.CreatePathGeometry() {
        if let Ok(sink) = path.Open() {
            sink.BeginFigure(p(12.5, 2.8), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(p(15.2, 5.5));
            sink.AddLine(p(7.0, 13.7));
            sink.AddLine(p(3.5, 14.5));
            sink.AddLine(p(4.3, 11.0));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            rt.DrawGeometry(&path, brush, sw, Some(&res.round_stroke));
        }
    }
    rt.DrawLine(p(10.7, 4.6), p(13.4, 7.3), brush, sw, Some(&res.round_stroke));
}

unsafe fn draw_highlighter_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    if let Ok(path) = res.factory.CreatePathGeometry() {
        if let Ok(sink) = path.Open() {
            sink.BeginFigure(p(10.8, 3.2), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(p(14.8, 7.2));
            sink.AddLine(p(8.4, 13.6));
            sink.AddLine(p(4.6, 13.6));
            sink.AddLine(p(3.2, 12.2));
            sink.AddLine(p(3.2, 9.6));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            rt.DrawGeometry(&path, brush, sw, Some(&res.round_stroke));
        }
    }
    rt.DrawLine(p(3.0, 15.5), p(14.0, 15.5), brush, sw, Some(&res.round_stroke));
}

unsafe fn draw_eraser_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    if let Ok(path) = res.factory.CreatePathGeometry() {
        if let Ok(sink) = path.Open() {
            sink.BeginFigure(p(10.2, 3.2), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(p(14.8, 7.8));
            sink.AddLine(p(8.4, 14.2));
            sink.AddLine(p(4.2, 14.2));
            sink.AddLine(p(2.4, 12.4));
            sink.AddLine(p(2.4, 10.7));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            rt.DrawGeometry(&path, brush, sw, Some(&res.round_stroke));
        }
    }
    rt.DrawLine(p(6.4, 7.0), p(11.0, 11.6), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(8.0, 14.2), p(15.0, 14.2), brush, sw, Some(&res.round_stroke));
}

unsafe fn draw_shapes_icon(rt: &ID2D1RenderTarget, _res: &EditorD2dResources, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let sw = 1.4 * s;
    rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: ox + 2.8 * u, top: oy + 6.2 * u, right: ox + 10.0 * u, bottom: oy + 13.4 * u }, radiusX: 1.0 * u, radiusY: 1.0 * u }, brush, sw, None);
    rt.DrawEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: ox + 11.8 * u, y: oy + 6.4 * u }, radiusX: 3.4 * u, radiusY: 3.4 * u }, brush, sw, None);
}

unsafe fn draw_crop_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    rt.DrawLine(p(5.5, 2.5), p(5.5, 12.5), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(5.5, 12.5), p(15.5, 12.5), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(2.5, 5.5), p(12.5, 5.5), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(12.5, 5.5), p(12.5, 15.5), brush, sw, Some(&res.round_stroke));
}

unsafe fn draw_ocr_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    for (a, b, c) in [
        ((2.8, 6.0), (2.8, 2.8), (6.0, 2.8)),
        ((12.0, 2.8), (15.2, 2.8), (15.2, 6.0)),
        ((15.2, 12.0), (15.2, 15.2), (12.0, 15.2)),
        ((6.0, 15.2), (2.8, 15.2), (2.8, 12.0)),
    ] {
        rt.DrawLine(p(a.0, a.1), p(b.0, b.1), brush, sw, Some(&res.round_stroke));
        rt.DrawLine(p(b.0, b.1), p(c.0, c.1), brush, sw, Some(&res.round_stroke));
    }
    rt.DrawLine(p(6.0, 6.8), p(12.0, 6.8), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(6.0, 9.2), p(12.0, 9.2), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(6.0, 11.6), p(9.8, 11.6), brush, sw, Some(&res.round_stroke));
}

unsafe fn draw_undo_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 16.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    rt.DrawLine(p(5.2, 4.5), p(2.5, 7.2), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(2.5, 7.2), p(5.2, 9.9), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(3.0, 7.2), p(10.0, 7.2), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(10.0, 7.2), p(12.5, 8.6), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(12.5, 8.6), p(12.5, 11.8), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(12.5, 11.8), p(10.0, 13.4), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(10.0, 13.4), p(7.5, 13.4), brush, sw, Some(&res.round_stroke));
}

unsafe fn draw_redo_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 16.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    rt.DrawLine(p(10.8, 4.5), p(13.5, 7.2), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(13.5, 7.2), p(10.8, 9.9), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(13.0, 7.2), p(6.0, 7.2), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(6.0, 7.2), p(3.5, 8.6), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(3.5, 8.6), p(3.5, 11.8), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(3.5, 11.8), p(6.0, 13.4), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(6.0, 13.4), p(8.5, 13.4), brush, sw, Some(&res.round_stroke));
}

unsafe fn draw_copy_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 16.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: ox + 5.5 * u, top: oy + 5.5 * u, right: ox + 13.5 * u, bottom: oy + 13.5 * u }, radiusX: 1.2 * u, radiusY: 1.2 * u }, brush, sw, None);
    rt.DrawLine(p(10.5, 5.5), p(10.5, 3.0), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(10.5, 3.0), p(3.0, 3.0), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(3.0, 3.0), p(3.0, 10.5), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(3.0, 10.5), p(5.5, 10.5), brush, sw, Some(&res.round_stroke));
}

unsafe fn draw_save_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 16.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    if let Ok(path) = res.factory.CreatePathGeometry() {
        if let Ok(sink) = path.Open() {
            sink.BeginFigure(p(2.5, 2.5), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(p(11.2, 2.5));
            sink.AddLine(p(13.5, 4.8));
            sink.AddLine(p(13.5, 13.5));
            sink.AddLine(p(2.5, 13.5));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            rt.DrawGeometry(&path, brush, sw, Some(&res.round_stroke));
        }
    }
    rt.DrawRectangle(&D2D_RECT_F { left: ox + 5.0 * u, top: oy + 2.5 * u, right: ox + 10.5 * u, bottom: oy + 6.0 * u }, brush, sw, None);
    rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: ox + 4.8 * u, top: oy + 9.5 * u, right: ox + 11.2 * u, bottom: oy + 13.5 * u }, radiusX: 0.5 * u, radiusY: 0.5 * u }, brush, sw, None);
}

unsafe fn draw_overflow_icon(rt: &ID2D1RenderTarget, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    let r = 1.2 * s;
    for dx in [-4.5 * s, 0.0, 4.5 * s] {
        rt.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx + dx, y: cy }, radiusX: r, radiusY: r }, brush);
    }
}

unsafe fn draw_close_icon(rt: &ID2D1RenderTarget, res: &EditorD2dResources, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush, s: f32) {
    let (ox, oy, u) = icon_origin(rect, 14.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    rt.DrawLine(p(2.5, 2.5), p(11.5, 11.5), brush, 1.4 * s, Some(&res.round_stroke));
    rt.DrawLine(p(11.5, 2.5), p(2.5, 11.5), brush, 1.4 * s, Some(&res.round_stroke));
}

/// Builds a crisp sample telemetry screenshot matching Stitch `RustSnipEditorDark` / `Light`
/// so offscreen proof renders and tests show realistic annotated output.
pub fn build_sample_editor_frame(width: u32, height: u32, palette: Palette) -> FrameBuffer {
    let mut frame = FrameBuffer::new(width, height, 0, 0);
    let (bg_r, bg_g, bg_b) = if palette.is_dark { (0x1B, 0x1B, 0x1B) } else { (0xFF, 0xFF, 0xFF) };
    let (hdr_r, hdr_g, hdr_b) = if palette.is_dark { (0x24, 0x24, 0x24) } else { (0xF5, 0xF5, 0xF5) };
    let (card_r, card_g, card_b) = if palette.is_dark { (0x26, 0x26, 0x26) } else { (0xFA, 0xFA, 0xFA) };
    let (bd_r, bd_g, bd_b) = if palette.is_dark { (0x3F, 0x3F, 0x3F) } else { (0xE0, 0xE0, 0xE0) };
    let (acc_r, acc_g, acc_b) = if palette.is_dark { (0x60, 0xCD, 0xFF) } else { (0x00, 0x67, 0xC0) };
    let (fg_r, fg_g, fg_b) = if palette.is_dark { (0xD8, 0xD8, 0xD8) } else { (0x33, 0x33, 0x33) };

    let w = width as i32;
    let h = height as i32;
    let card_w = (w - 96) / 3;
    let card_top = 84;
    let card_bot = 210.min(h - 40);
    let chart_top = (card_bot + 24).min(h - 40);
    let chart_bot = (h - 32).max(chart_top + 10);

    for y in 0..h {
        for x in 0..w {
            let mut rgb = (bg_r, bg_g, bg_b);
            if y < 56 {
                rgb = if y == 55 { (bd_r, bd_g, bd_b) } else { (hdr_r, hdr_g, hdr_b) };
                if (22..32).contains(&x) && (23..33).contains(&y) {
                    rgb = (acc_r, acc_g, acc_b);
                } else if (44..260).contains(&x) && (24..32).contains(&y) {
                    rgb = (fg_r, fg_g, fg_b);
                }
            } else if y >= card_top && y < card_bot {
                for ci in 0..3 {
                    let cl = 32 + ci * (card_w + 16);
                    let cr = cl + card_w;
                    if x >= cl && x < cr {
                        let border = x == cl || x == cr - 1 || y == card_top || y == card_bot - 1;
                        rgb = if border { (bd_r, bd_g, bd_b) } else { (card_r, card_g, card_b) };
                        if !border && x >= cl + 18 && x < cl + 120 && y >= card_top + 22 && y < card_top + 29 {
                            rgb = (bd_r, bd_g, bd_b);
                        }
                        if !border && x >= cl + 18 && x < cl + 96 && y >= card_top + 52 && y < card_top + 68 {
                            rgb = (fg_r, fg_g, fg_b);
                        }
                    }
                }
            } else if y >= chart_top && y < chart_bot && x >= 32 && x < w - 32 {
                let border = x == 32 || x == w - 33 || y == chart_top || y == chart_bot - 1;
                rgb = if border { (bd_r, bd_g, bd_b) } else { (card_r, card_g, card_b) };
                // Subtle horizontal chart baseline
                let base_y = chart_bot - 48;
                if y == base_y && x > 64 && x < w - 64 {
                    rgb = (bd_r, bd_g, bd_b);
                }
                // Crisp telemetry sparkline with a single peak spike
                let rel_x = (x - 64) as f32 / (w - 128).max(1) as f32;
                if rel_x >= 0.0 && rel_x <= 1.0 {
                    let spike = if (rel_x - 0.68).abs() < 0.08 {
                        (1.0 - (rel_x - 0.68).abs() / 0.08) * 110.0
                    } else {
                        (rel_x * 20.0).sin() * 10.0
                    };
                    let ly = (base_y as f32 - 36.0 - spike) as i32;
                    if (y - ly).abs() <= 1 {
                        rgb = (acc_r, acc_g, acc_b);
                    }
                }
            }

            let off = (y as usize * width as usize + x as usize) * 4;
            frame.pixels[off] = rgb.2;
            frame.pixels[off + 1] = rgb.1;
            frame.pixels[off + 2] = rgb.0;
            frame.pixels[off + 3] = 255;
        }
    }
    frame
}

pub fn build_sample_annotations() -> AnnotationScene {
    let mut scene = AnnotationScene::new(960, 520);
    // Clean red annotation arrow pointing to the p99 spike (matches Stitch Dark)
    scene.push_annotation(Annotation::Shape {
        id: 0,
        kind: ShapeKind::Arrow,
        start: PointF::new(760.0, 290.0),
        end: PointF::new(668.0, 326.0),
        color: ColorRgba::rgb(0xE8, 0x11, 0x23),
        stroke_width: 4.0,
        style: ShapeStyle::Outline,
    });
    // Translucent yellow highlighter callout on card #1
    scene.push_annotation(Annotation::HighlighterStroke {
        id: 0,
        points: vec![PointF::new(50.0, 144.0), PointF::new(150.0, 144.0)],
        color: HIGHLIGHTER_SWATCHES[0],
        width: 24.0,
    });
    // Subtle blue rectangle outline around card #2
    scene.push_annotation(Annotation::Shape {
        id: 0,
        kind: ShapeKind::Rectangle,
        start: PointF::new(340.0, 88.0),
        end: PointF::new(618.0, 206.0),
        color: ColorRgba::rgb(0x00, 0x78, 0xD4),
        stroke_width: 2.5,
        style: ShapeStyle::Outline,
    });
    scene
}

/// Renders the exact Direct2D Main Editor pipeline to an offscreen WIC bitmap and saves PNG proof.
pub fn render_editor_to_png_proof(
    out_path: &Path,
    width: u32,
    height: u32,
    palette: Palette,
    annotated: bool,
    show_settings: bool,
    dpi: u32,
) -> Result<(), CaptureError> {
    render_editor_to_png_proof_ex(out_path, width, height, palette, annotated, show_settings, false, dpi)
}

/// Extended proof renderer optionally showing a custom Direct2D Fluent dropdown + Pen popover.
pub fn render_editor_to_png_proof_ex(
    out_path: &Path,
    width: u32,
    height: u32,
    palette: Palette,
    annotated: bool,
    show_settings: bool,
    show_fluent_flyouts: bool,
    dpi: u32,
) -> Result<(), CaptureError> {
    render_editor_to_png_proof_full(
        out_path,
        width,
        height,
        palette,
        annotated,
        show_settings,
        show_fluent_flyouts,
        CaptureMediaMode::Camera,
        None,
        dpi,
    )
}

/// Full proof renderer supporting Video empty prompt, centered Video notice pill, and
/// swatch hover-halo vs active-ring visualization.
pub fn render_editor_to_png_proof_full(
    out_path: &Path,
    width: u32,
    height: u32,
    palette: Palette,
    annotated: bool,
    show_settings: bool,
    show_fluent_flyouts: bool,
    media_mode: CaptureMediaMode,
    center_notice: Option<&str>,
    dpi: u32,
) -> Result<(), CaptureError> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| CaptureError::Win32(format!("WIC init failed: {e}")))?;
        let wic_bmp = wic
            .CreateBitmap(width, height, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)
            .map_err(|e| CaptureError::Win32(format!("CreateBitmap failed: {e}")))?;

        let res = EditorD2dResources::new()?;
        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let rt: ID2D1RenderTarget = res
            .factory
            .CreateWicBitmapRenderTarget(&wic_bmp, &rt_props)
            .map_err(|e| CaptureError::Win32(format!("CreateWicBitmapRenderTarget failed: {e}")))?;

        let sample_frame = if annotated {
            Some(build_sample_editor_frame(960, 520, palette))
        } else {
            None
        };
        let bmp_props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let d2d_bmp = sample_frame.as_ref().and_then(|fb| {
            rt.CreateBitmap(
                D2D_SIZE_U { width: fb.width, height: fb.height },
                Some(fb.pixels.as_ptr() as *const _),
                fb.stride() as u32,
                &bmp_props,
            )
            .ok()
        });
        let scene = if annotated {
            Some(build_sample_annotations())
        } else {
            None
        };

        let settings_view = EditorSettingsView {
            auto_copy: true,
            auto_save: true,
            save_dir_display: "Pictures\\Screenshots".into(),
            default_format: CaptureFormat::Png,
            theme: if palette.is_dark { ThemeMode::Dark } else { ThemeMode::Light },
            open_editor_after_capture: true,
            start_with_windows: false,
            hotkey_label: "Alt+Shift+S".into(),
        };
        let layout = EditorLayout::compute(width as i32, height as i32, dpi, true);
        let dd = if show_fluent_flyouts {
            let items = vec![
                DropdownItem::new(1, "Rectangle", DropdownIcon::ModeRect, true, false),
                DropdownItem::new(2, "Window", DropdownIcon::ModeWindow, false, false),
                DropdownItem::new(3, "Fullscreen", DropdownIcon::ModeFull, false, false),
                DropdownItem::new(4, "Freeform", DropdownIcon::ModeFreeform, false, false),
            ];
            let mut d = FluentDropdown::open(
                DropdownKind::EditorMode,
                items,
                layout.mode_btn.left,
                layout.command_bar.bottom + 6,
                156.0,
                RectI::from_xywh(0, 0, width as i32, height as i32),
                dpi,
            );
            d.set_hover(Some(2));
            d.settle();
            Some(d)
        } else {
            None
        };
        let mut swatch_scales = [1.0f32; 6];
        let hovered_popover = if show_fluent_flyouts {
            // Show swatch #2 (blue) hovered with scale-up + soft frosted halo while swatch #0 (red) has the crisp active ring.
            swatch_scales[2] = 1.14;
            Some(PopoverHit::Swatch(2))
        } else {
            None
        };
        let state = EditorRenderState {
            layout,
            palette,
            has_image: annotated,
            scene: scene.as_ref(),
            draft_annotation: None,
            draft_crop: None,
            viewport: ViewportTransform::default(),
            media_mode,
            capture_mode: CaptureMode::Rectangle,
            delay: CaptureDelay::Zero,
            active_tool: AnnotationTool::Pen,
            tool_settings: ToolSettings::default(),
            hovered_button: if show_fluent_flyouts { Some(EditorButton::Highlighter) } else { None },
            hover_rect: None,
            hover_alpha: 0.0,
            pressed_button: None,
            press_alpha: 0.0,
            media_pill_rect: None,
            tool_pill_rect: None,
            dropdown: dd.as_ref(),
            active_popover: if show_fluent_flyouts { ActivePopover::Pen } else { ActivePopover::None },
            popover_progress: 1.0,
            hovered_popover,
            popover_swatch_scales: swatch_scales,
            popover_sel_swatch_rect: None,
            popover_sel_size_rect: None,
            popover_sel_shape_rect: None,
            popover_sel_fill_rect: None,
            center_notice,
            center_notice_alpha: if center_notice.is_some() { 1.0 } else { 0.0 },
            show_settings,
            settings_view: &settings_view,
            toast: None,
            show_header: true,
            dpi,
            ocr_active: false,
            ocr_result: None,
            ocr_sensitive_count: 0,
            ocr_selected_words: &[],
            ocr_marquee: None,
        };

        rt.BeginDraw();
        let draw_res = render_editor(&rt, &res, d2d_bmp.as_ref(), &state);
        let end_res = rt.EndDraw(None, None);
        draw_res?;
        end_res.map_err(|e| CaptureError::Win32(format!("EndDraw failed: {e}")))?;

        let mut frame = FrameBuffer::new(width, height, 0, 0);
        let _ = wic_bmp.cast::<windows::Win32::Graphics::Imaging::IWICBitmapSource>();
        wic_bmp
            .CopyPixels(std::ptr::null(), width * 4, &mut frame.pixels)
            .map_err(|e| CaptureError::Win32(format!("WIC CopyPixels failed: {e}")))?;
        force_opaque_alpha(&mut frame.pixels);
        save_png_file(&frame, out_path)?;
        Ok(())
    }
}

/// Renders a crisp synthetic Northwind Cloud invoice & API credentials screenshot via Direct2D +
/// DirectWrite so live Windows `OcrEngine` recognizes real text cleanly for tests and proofs.
pub fn build_sample_invoice_frame(palette: Palette) -> Result<FrameBuffer, CaptureError> {
    let width = 760u32;
    let height = 340u32;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| CaptureError::Win32(format!("WIC init failed: {e}")))?;
        let wic_bmp = wic
            .CreateBitmap(width, height, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)
            .map_err(|e| CaptureError::Win32(format!("CreateBitmap failed: {e}")))?;
        let res = EditorD2dResources::new()?;
        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let rt: ID2D1RenderTarget = res
            .factory
            .CreateWicBitmapRenderTarget(&wic_bmp, &rt_props)
            .map_err(|e| CaptureError::Win32(format!("CreateWicBitmapRenderTarget failed: {e}")))?;

        let make_text = |size: f32, weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT| {
            res.dwrite
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )
                .map(|f| {
                    let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                    let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                    f
                })
                .map_err(|e| CaptureError::Win32(format!("CreateTextFormat failed: {e}")))
        };
        let fmt_title = make_text(16.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        let fmt_body = make_text(14.0, DWRITE_FONT_WEIGHT_REGULAR)?;
        let fmt_mono = res
            .dwrite
            .CreateTextFormat(
                w!("Consolas"),
                None,
                DWRITE_FONT_WEIGHT_REGULAR,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                14.0,
                w!("en-us"),
            )
            .map(|f| {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                f
            })
            .map_err(|e| CaptureError::Win32(format!("CreateTextFormat mono failed: {e}")))?;
        let fmt_price = make_text(22.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;

        let (win_bg, subtle_bg, border_c, fg_c, sec_c) = if palette.is_dark {
            (
                D2D1_COLOR_F { r: 0.125, g: 0.125, b: 0.125, a: 1.0 },
                D2D1_COLOR_F { r: 0.165, g: 0.165, b: 0.165, a: 1.0 },
                D2D1_COLOR_F { r: 0.25, g: 0.25, b: 0.25, a: 1.0 },
                D2D1_COLOR_F { r: 0.96, g: 0.96, b: 0.96, a: 1.0 },
                D2D1_COLOR_F { r: 0.72, g: 0.72, b: 0.72, a: 1.0 },
            )
        } else {
            (
                D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
                D2D1_COLOR_F { r: 0.97, g: 0.97, b: 0.98, a: 1.0 },
                D2D1_COLOR_F { r: 0.87, g: 0.87, b: 0.89, a: 1.0 },
                D2D1_COLOR_F { r: 0.10, g: 0.10, b: 0.10, a: 1.0 },
                D2D1_COLOR_F { r: 0.36, g: 0.36, b: 0.38, a: 1.0 },
            )
        };

        rt.BeginDraw();
        rt.Clear(Some(&win_bg));
        let b_subtle = make_brush(&rt, subtle_bg)?;
        let b_border = make_brush(&rt, border_c)?;
        let b_fg = make_brush(&rt, fg_c)?;
        let b_sec = make_brush(&rt, sec_c)?;

        // Header strip
        let hdr = D2D_RECT_F { left: 0.0, top: 0.0, right: width as f32, bottom: 54.0 };
        rt.FillRectangle(&hdr, &b_subtle);
        rt.DrawLine(D2D_POINT_2F { x: 0.0, y: 54.0 }, D2D_POINT_2F { x: width as f32, y: 54.0 }, &b_border, 1.0, None);
        draw_text_scaled(&rt, &fmt_title, "Northwind Cloud: Billing & API Credentials", D2D_RECT_F { left: 24.0, top: 8.0, right: 560.0, bottom: 46.0 }, &b_fg, 1.0);
        draw_text_scaled(&rt, &fmt_mono, "INV-2026-8841", D2D_RECT_F { left: 590.0, top: 10.0, right: 736.0, bottom: 44.0 }, &b_fg, 1.0);

        // Two info cards
        let c1 = D2D_RECT_F { left: 24.0, top: 76.0, right: 370.0, bottom: 184.0 };
        let c2 = D2D_RECT_F { left: 390.0, top: 76.0, right: 736.0, bottom: 184.0 };
        for c in [c1, c2] {
            let rr = D2D1_ROUNDED_RECT { rect: c, radiusX: 6.0, radiusY: 6.0 };
            rt.FillRoundedRectangle(&rr, &b_subtle);
            rt.DrawRoundedRectangle(&rr, &b_border, 1.0, None);
        }
        draw_text_scaled(&rt, &fmt_body, "Account Owner", D2D_RECT_F { left: 40.0, top: 88.0, right: 350.0, bottom: 112.0 }, &b_sec, 1.0);
        draw_text_scaled(&rt, &fmt_title, "Hannah Lindqvist", D2D_RECT_F { left: 40.0, top: 114.0, right: 350.0, bottom: 142.0 }, &b_fg, 1.0);
        draw_text_scaled(&rt, &fmt_mono, "billing@northwind.dev", D2D_RECT_F { left: 40.0, top: 146.0, right: 350.0, bottom: 172.0 }, &b_fg, 1.0);

        draw_text_scaled(&rt, &fmt_body, "Statement Total", D2D_RECT_F { left: 406.0, top: 88.0, right: 716.0, bottom: 112.0 }, &b_sec, 1.0);
        draw_text_scaled(&rt, &fmt_price, "$428.50", D2D_RECT_F { left: 406.0, top: 114.0, right: 716.0, bottom: 146.0 }, &b_fg, 1.0);
        draw_text_scaled(&rt, &fmt_body, "Due Jan 15, 2027", D2D_RECT_F { left: 406.0, top: 148.0, right: 716.0, bottom: 174.0 }, &b_sec, 1.0);

        // API credentials card
        let c3 = D2D_RECT_F { left: 24.0, top: 204.0, right: 736.0, bottom: 314.0 };
        let rr3 = D2D1_ROUNDED_RECT { rect: c3, radiusX: 6.0, radiusY: 6.0 };
        rt.FillRoundedRectangle(&rr3, &b_subtle);
        rt.DrawRoundedRectangle(&rr3, &b_border, 1.0, None);
        rt.DrawLine(D2D_POINT_2F { x: 40.0, y: 259.0 }, D2D_POINT_2F { x: 720.0, y: 259.0 }, &b_border, 1.0, None);

        draw_text_scaled(&rt, &fmt_body, "Production Webhook Endpoint", D2D_RECT_F { left: 40.0, top: 214.0, right: 350.0, bottom: 248.0 }, &b_fg, 1.0);
        draw_text_scaled(&rt, &fmt_mono, "https://api.northwind.dev/v2/hooks", D2D_RECT_F { left: 378.0, top: 214.0, right: 720.0, bottom: 248.0 }, &b_fg, 1.0);

        draw_text_scaled(&rt, &fmt_body, "Secret Signing Key", D2D_RECT_F { left: 40.0, top: 268.0, right: 350.0, bottom: 302.0 }, &b_fg, 1.0);
        draw_text_scaled(&rt, &fmt_mono, "sk-live-9fK2mP8qR4vW7xZ1aB3cD5eF", D2D_RECT_F { left: 378.0, top: 268.0, right: 720.0, bottom: 302.0 }, &b_fg, 1.0);

        rt.EndDraw(None, None)
            .map_err(|e| CaptureError::Win32(format!("EndDraw invoice failed: {e}")))?;

        let mut frame = FrameBuffer::new(width, height, 0, 0);
        wic_bmp
            .CopyPixels(std::ptr::null(), width * 4, &mut frame.pixels)
            .map_err(|e| CaptureError::Win32(format!("CopyPixels invoice failed: {e}")))?;
        force_opaque_alpha(&mut frame.pixels);
        Ok(frame)
    }
}

/// Renders the exact Direct2D Main Editor OCR proof using REAL live WinRT `OcrEngine` output
/// on the Northwind Cloud invoice screenshot, matching Stitch `node_9410904507551616586`.
pub fn render_editor_ocr_to_png_proof(
    out_path: &Path,
    width: u32,
    height: u32,
    palette: Palette,
    dpi: u32,
) -> Result<(usize, usize, f64), CaptureError> {
    let invoice = build_sample_invoice_frame(palette)?;
    let ocr = recognize_frame(&invoice)
        .map_err(|e| CaptureError::Win32(format!("OCR proof failed: {e}")))?;
    let sensitive = detect_sensitive_spans(&ocr);

    let mut scene = AnnotationScene::new(invoice.width, invoice.height);
    // Redact the detected API key bar in the proof (matching Stitch node_9410904507551616586
    // while keeping the email highlight and `Quick redact [2]` badge visible).
    for sp in &sensitive {
        if sp.kind == crate::ocr::SensitiveKind::ApiKey {
            scene.push_annotation(Annotation::Redaction { id: 0, rect: sp.rect });
        }
    }

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| CaptureError::Win32(format!("WIC init failed: {e}")))?;
        let wic_bmp = wic
            .CreateBitmap(width, height, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)
            .map_err(|e| CaptureError::Win32(format!("CreateBitmap failed: {e}")))?;

        let res = EditorD2dResources::new()?;
        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let rt: ID2D1RenderTarget = res
            .factory
            .CreateWicBitmapRenderTarget(&wic_bmp, &rt_props)
            .map_err(|e| CaptureError::Win32(format!("CreateWicBitmapRenderTarget failed: {e}")))?;

        let bmp_props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let d2d_bmp = rt
            .CreateBitmap(
                D2D_SIZE_U { width: invoice.width, height: invoice.height },
                Some(invoice.pixels.as_ptr() as *const _),
                invoice.stride() as u32,
                &bmp_props,
            )
            .ok();

        let settings_view = EditorSettingsView {
            auto_copy: true,
            auto_save: true,
            save_dir_display: "Pictures\\Screenshots".into(),
            default_format: CaptureFormat::Png,
            theme: if palette.is_dark { ThemeMode::Dark } else { ThemeMode::Light },
            open_editor_after_capture: true,
            start_with_windows: false,
            hotkey_label: "Alt+Shift+S".into(),
        };
        let layout = EditorLayout::compute(width as i32, height as i32, dpi, true);
        let state = EditorRenderState {
            layout,
            palette,
            has_image: true,
            scene: Some(&scene),
            draft_annotation: None,
            draft_crop: None,
            viewport: ViewportTransform::default(),
            media_mode: CaptureMediaMode::Camera,
            capture_mode: CaptureMode::Rectangle,
            delay: CaptureDelay::Zero,
            active_tool: AnnotationTool::Pen,
            tool_settings: ToolSettings::default(),
            hovered_button: None,
            hover_rect: None,
            hover_alpha: 0.0,
            pressed_button: None,
            press_alpha: 0.0,
            media_pill_rect: None,
            tool_pill_rect: None,
            dropdown: None,
            active_popover: ActivePopover::None,
            popover_progress: 1.0,
            hovered_popover: None,
            popover_swatch_scales: [1.0; 6],
            popover_sel_swatch_rect: None,
            popover_sel_size_rect: None,
            popover_sel_shape_rect: None,
            popover_sel_fill_rect: None,
            center_notice: None,
            center_notice_alpha: 0.0,
            show_settings: false,
            settings_view: &settings_view,
            toast: None,
            show_header: true,
            dpi,
            ocr_active: true,
            ocr_result: Some(&ocr),
            ocr_sensitive_count: sensitive.len(),
            ocr_selected_words: &[],
            ocr_marquee: None,
        };

        rt.BeginDraw();
        let draw_res = render_editor(&rt, &res, d2d_bmp.as_ref(), &state);
        let end_res = rt.EndDraw(None, None);
        draw_res?;
        end_res.map_err(|e| CaptureError::Win32(format!("EndDraw failed: {e}")))?;

        let mut frame = FrameBuffer::new(width, height, 0, 0);
        wic_bmp
            .CopyPixels(std::ptr::null(), width * 4, &mut frame.pixels)
            .map_err(|e| CaptureError::Win32(format!("WIC CopyPixels failed: {e}")))?;
        force_opaque_alpha(&mut frame.pixels);
        save_png_file(&frame, out_path)?;
        Ok((ocr.word_count(), sensitive.len(), ocr.duration_ms))
    }
}
