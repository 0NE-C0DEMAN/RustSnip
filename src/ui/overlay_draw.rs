use super::dropdown::{draw_fluent_dropdown, DropdownIcon, DropdownItem, DropdownKind, FluentDropdown};
use super::overlay_layout::{
    dimensions_badge_rect, OverlayPillLayout, PillButton, ACCENT_BAR_H_DIP, ACCENT_BAR_W_DIP,
    CONTROL_RADIUS_DIP, HANDLE_SIZE_DIP, PILL_CORNER_RADIUS_DIP,
};
use super::theme::Palette;
use crate::annotate::RectF;
use crate::capture::{CaptureError, CaptureMediaMode, CaptureMode, FrameBuffer, PointI, RectI};
use std::path::Path;
use windows::core::{w, Interface};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1Factory, ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_CUSTOM, D2D1_LINE_JOIN_ROUND,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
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

pub struct OverlayRenderState<'a> {
    pub viewport: RectI,
    pub pill_layout: OverlayPillLayout,
    pub palette: Palette,
    pub media_mode: CaptureMediaMode,
    pub capture_mode: CaptureMode,
    pub quick_markup: bool,
    pub eyedropper_active: bool,
    pub ocr_active: bool,
    pub hovered_button: Option<PillButton>,
    pub hover_rect: Option<RectF>,
    pub hover_alpha: f32,
    pub pressed_button: Option<PillButton>,
    pub press_alpha: f32,
    pub media_pill_rect: Option<RectF>,
    pub mode_dropdown: Option<&'a FluentDropdown>,
    pub selection: Option<RectI>,
    pub selection_f: Option<RectF>,
    pub freeform_points: &'a [PointI],
    pub cursor: Option<PointI>,
    pub sampled_hex: Option<&'a str>,
    pub status_toast: Option<&'a str>,
    pub reveal_progress: f32,
    pub dpi: u32,
}

pub struct D2dResources {
    pub factory: ID2D1Factory,
    pub dwrite: IDWriteFactory,
    pub badge_format: IDWriteTextFormat,
    pub menu_format: IDWriteTextFormat,
    pub toast_format: IDWriteTextFormat,
    pub round_stroke: ID2D1StrokeStyle,
    pub dashed_stroke: ID2D1StrokeStyle,
}

impl D2dResources {
    pub fn new() -> Result<Self, CaptureError> {
        unsafe {
            let factory: ID2D1Factory = super::dxgi_surface::shared_d2d_factory()?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| CaptureError::Win32(format!("DWriteCreateFactory failed: {e}")))?;

            let badge_format = dwrite
                .CreateTextFormat(
                    w!("Segoe UI Variable Text"),
                    None,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    12.0,
                    w!("en-us"),
                )
                .or_else(|_| {
                    dwrite.CreateTextFormat(
                        w!("Segoe UI"),
                        None,
                        DWRITE_FONT_WEIGHT_MEDIUM,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        12.0,
                        w!("en-us"),
                    )
                })
                .map_err(|e| CaptureError::Win32(format!("CreateTextFormat failed: {e}")))?;
            let _ = badge_format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = badge_format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            let menu_format = dwrite
                .CreateTextFormat(
                    w!("Segoe UI Variable Text"),
                    None,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT_REGULAR,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    13.0,
                    w!("en-us"),
                )
                .or_else(|_| {
                    dwrite.CreateTextFormat(
                        w!("Segoe UI"),
                        None,
                        windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT_REGULAR,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        13.0,
                        w!("en-us"),
                    )
                })
                .map_err(|e| CaptureError::Win32(format!("CreateTextFormat menu failed: {e}")))?;
            let _ = menu_format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = menu_format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            let toast_format = dwrite
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    12.0,
                    w!("en-us"),
                )
                .map_err(|e| CaptureError::Win32(format!("CreateTextFormat toast failed: {e}")))?;
            let _ = toast_format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = toast_format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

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
                badge_format,
                menu_format,
                toast_format,
                round_stroke,
                dashed_stroke,
            })
        }
    }
}

fn to_d2d_rect(r: RectI, origin: PointI) -> D2D_RECT_F {
    D2D_RECT_F {
        left: (r.left - origin.x) as f32,
        top: (r.top - origin.y) as f32,
        right: (r.right - origin.x) as f32,
        bottom: (r.bottom - origin.y) as f32,
    }
}

fn make_brush(rt: &ID2D1RenderTarget, color: D2D1_COLOR_F) -> Result<ID2D1SolidColorBrush, CaptureError> {
    unsafe {
        rt.CreateSolidColorBrush(&color, None)
            .map_err(|e| CaptureError::Win32(format!("CreateSolidColorBrush failed: {e}")))
    }
}

/// Renders the entire capture overlay (frozen frame + dim scrim + marquee/handles/badge +
/// Fluent 6-item Capture Overlay Pill) into `rt` using physical pixel coordinates.
pub fn render_overlay(
    rt: &ID2D1RenderTarget,
    res: &D2dResources,
    bg_bitmap: Option<&ID2D1Bitmap>,
    state: &OverlayRenderState<'_>,
) -> Result<(), CaptureError> {
    let origin = PointI::new(state.viewport.left, state.viewport.top);
    let s = state.pill_layout.scale;
    let vp_w = state.viewport.width() as f32;
    let vp_h = state.viewport.height() as f32;
    let pal = state.palette;

    unsafe {
        rt.SetTransform(&Matrix3x2::identity());
        if let Some(bmp) = bg_bitmap {
            let dst = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: vp_w,
                bottom: vp_h,
            };
            rt.DrawBitmap(
                bmp,
                Some(&dst),
                1.0,
                windows::Win32::Graphics::Direct2D::D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
            );
        } else {
            rt.Clear(Some(&pal.titlebar));
        }

        // Dim scrim outside the active selection (4 outer rectangles keep selection 100% crisp!).
        let reveal = state.reveal_progress.clamp(0.0, 1.0);
        let mut scrim_col = pal.scrim;
        scrim_col.a *= reveal;
        let scrim_brush = make_brush(rt, scrim_col)?;
        let active_sel_f = state.selection_f.or_else(|| {
            state.selection.filter(|r| !r.is_empty()).map(|r| {
                RectF::new(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32)
            })
        });
        if let Some(sel_f) = active_sel_f.filter(|r| !r.is_empty()) {
            let sr = D2D_RECT_F {
                left: sel_f.left - origin.x as f32,
                top: sel_f.top - origin.y as f32,
                right: sel_f.right - origin.x as f32,
                bottom: sel_f.bottom - origin.y as f32,
            };
            let sel = state.selection.filter(|r| !r.is_empty()).unwrap_or_else(|| {
                RectI::new(
                    sel_f.left.round() as i32,
                    sel_f.top.round() as i32,
                    sel_f.right.round() as i32,
                    sel_f.bottom.round() as i32,
                )
            });
            if sr.top > 0.0 {
                rt.FillRectangle(
                    &D2D_RECT_F { left: 0.0, top: 0.0, right: vp_w, bottom: sr.top },
                    &scrim_brush,
                );
            }
            if sr.bottom < vp_h {
                rt.FillRectangle(
                    &D2D_RECT_F { left: 0.0, top: sr.bottom, right: vp_w, bottom: vp_h },
                    &scrim_brush,
                );
            }
            if sr.left > 0.0 {
                rt.FillRectangle(
                    &D2D_RECT_F { left: 0.0, top: sr.top, right: sr.left, bottom: sr.bottom },
                    &scrim_brush,
                );
            }
            if sr.right < vp_w {
                rt.FillRectangle(
                    &D2D_RECT_F { left: sr.right, top: sr.top, right: vp_w, bottom: sr.bottom },
                    &scrim_brush,
                );
            }

            // Selection marquee stroke (dashed red in Video mode, crisp solid in Camera mode).
            if state.media_mode == CaptureMediaMode::Video {
                let stroke = make_brush(rt, pal.accent_record)?;
                rt.DrawRectangle(&sr, &stroke, 2.0 * s, Some(&res.dashed_stroke));
            } else {
                let stroke = make_brush(rt, pal.marquee_stroke)?;
                rt.DrawRectangle(&sr, &stroke, 1.0 * s.max(1.0), None);

                // 4 corner resize handles (matching Stitch CaptureOverlayDark.html).
                let hs = HANDLE_SIZE_DIP * s;
                let half = hs * 0.5;
                let fill = make_brush(rt, pal.handle_fill)?;
                let border = make_brush(rt, pal.handle_border)?;
                for (hx, hy) in [
                    (sr.left, sr.top),
                    (sr.right, sr.top),
                    (sr.left, sr.bottom),
                    (sr.right, sr.bottom),
                ] {
                    let hrect = D2D_RECT_F {
                        left: hx - half,
                        top: hy - half,
                        right: hx + half,
                        bottom: hy + half,
                    };
                    rt.FillRectangle(&hrect, &fill);
                    rt.DrawRectangle(&hrect, &border, 1.0 * s.max(1.0), None);
                }
            }

            // Tabular dimensions badge.
            let badge_px = dimensions_badge_rect(sel, state.viewport, state.dpi);
            draw_badge(
                rt,
                res,
                to_d2d_rect(badge_px, origin),
                &format!("{} x {}", sel.width(), sel.height()),
                pal,
                s,
            )?;
        } else if state.capture_mode == CaptureMode::Fullscreen {
            // Subtle Fluent perimeter border showing full virtual desktop is ready;
            // click anywhere or press Enter for fullscreen, or drag >= 8px to select an area.
            let accent = make_brush(rt, pal.accent_primary)?;
            let inset = 1.5 * s;
            rt.DrawRectangle(
                &D2D_RECT_F {
                    left: inset,
                    top: inset,
                    right: (vp_w - inset).max(inset),
                    bottom: (vp_h - inset).max(inset),
                },
                &accent,
                3.0 * s,
                None,
            );
            let hint = "Click anywhere for fullscreen, or drag to select area";
            let tw = (hint.len() as f32 * 6.8 + 32.0) * s;
            let th = 32.0 * s;
            let cx = vp_w * 0.5;
            let cy = vp_h * 0.5;
            let hrect = D2D_RECT_F {
                left: cx - tw * 0.5,
                top: cy - th * 0.5,
                right: cx + tw * 0.5,
                bottom: cy + th * 0.5,
            };
            draw_badge(rt, res, hrect, hint, pal, s)?;
        } else {
            rt.FillRectangle(
                &D2D_RECT_F { left: 0.0, top: 0.0, right: vp_w, bottom: vp_h },
                &scrim_brush,
            );
        }

        // Freeform live lasso trace.
        if state.freeform_points.len() >= 2 {
            let path = res
                .factory
                .CreatePathGeometry()
                .map_err(|e| CaptureError::Win32(e.to_string()))?;
            let sink = path.Open().map_err(|e| CaptureError::Win32(e.to_string()))?;
            let p0 = state.freeform_points[0];
            sink.BeginFigure(
                D2D_POINT_2F {
                    x: (p0.x - origin.x) as f32,
                    y: (p0.y - origin.y) as f32,
                },
                D2D1_FIGURE_BEGIN_HOLLOW,
            );
            for pt in &state.freeform_points[1..] {
                sink.AddLine(D2D_POINT_2F {
                    x: (pt.x - origin.x) as f32,
                    y: (pt.y - origin.y) as f32,
                });
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            let accent = make_brush(rt, pal.accent_primary)?;
            rt.DrawGeometry(&path, &accent, 2.0 * s, Some(&res.round_stroke));
        }

        // Draw floating Fluent Capture Overlay Pill (subtle 10px rise during 120ms reveal).
        let pill_dy = ((1.0 - reveal) * 10.0 * s).round() as i32;
        let pill_origin = PointI::new(origin.x, origin.y + pill_dy);
        draw_overlay_pill(rt, res, pill_origin, state)?;

        // Subtle eyedropper hex readout or transient status toast below pill.
        if let Some(hex) = state.sampled_hex {
            let tw = 96.0 * s;
            let th = 26.0 * s;
            let pill_d2d = to_d2d_rect(state.pill_layout.pill, origin);
            let cx = (pill_d2d.left + pill_d2d.right) * 0.5;
            let rect = D2D_RECT_F {
                left: cx - tw * 0.5,
                top: pill_d2d.bottom + 8.0 * s,
                right: cx + tw * 0.5,
                bottom: pill_d2d.bottom + 8.0 * s + th,
            };
            draw_badge(rt, res, rect, hex, pal, s)?;
        } else if let Some(msg) = state.status_toast {
            let tw = (28.0 + msg.len() as f32 * 6.8).max(120.0) * s;
            let th = 28.0 * s;
            let pill_d2d = to_d2d_rect(state.pill_layout.pill, origin);
            let cx = (pill_d2d.left + pill_d2d.right) * 0.5;
            let rect = D2D_RECT_F {
                left: cx - tw * 0.5,
                top: pill_d2d.bottom + 8.0 * s,
                right: cx + tw * 0.5,
                bottom: pill_d2d.bottom + 8.0 * s + th,
            };
            draw_badge(rt, res, rect, msg, pal, s)?;
        }

        // Hardware IDC_CROSS renders at 0ms directly via Windows cursor plane (zero software lag).

        // Custom Direct2D Fluent Capture Mode dropdown flyout (replaces legacy Win32 TrackPopupMenu).
        if let Some(dd) = state.mode_dropdown {
            draw_fluent_dropdown(
                rt,
                &res.factory,
                &res.round_stroke,
                &res.dashed_stroke,
                &res.menu_format,
                pal,
                origin,
                dd,
            )?;
        }
    }

    Ok(())
}

unsafe fn draw_badge(
    rt: &ID2D1RenderTarget,
    res: &D2dResources,
    rect: D2D_RECT_F,
    text: &str,
    pal: Palette,
    s: f32,
) -> Result<(), CaptureError> {
    let r = CONTROL_RADIUS_DIP * s;
    let rr = D2D1_ROUNDED_RECT { rect, radiusX: r, radiusY: r };
    let bg = make_brush(rt, pal.overlay_pill)?;
    let border = make_brush(rt, pal.border_hairline)?;
    let fg = make_brush(rt, pal.text_primary)?;

    rt.FillRoundedRectangle(&rr, &bg);
    rt.DrawRoundedRectangle(&rr, &border, 1.0 * s.max(1.0), None);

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
    let logical_rect = D2D_RECT_F {
        left: rect.left / s,
        top: rect.top / s,
        right: rect.right / s,
        bottom: rect.bottom / s,
    };
    rt.DrawText(
        &wide,
        &res.badge_format,
        &logical_rect,
        &fg,
        windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
    );
    rt.SetTransform(&Matrix3x2::identity());
    Ok(())
}

pub(crate) unsafe fn draw_overlay_pill(
    rt: &ID2D1RenderTarget,
    res: &D2dResources,
    origin: PointI,
    state: &OverlayRenderState<'_>,
) -> Result<(), CaptureError> {
    let layout = state.pill_layout;
    let pal = state.palette;
    let s = layout.scale;
    let pr = to_d2d_rect(layout.pill, origin);
    let corner = PILL_CORNER_RADIUS_DIP * s;

    // Soft ambient drop shadow approximating CSS 0 8px 24px rgba(0,0,0,0.32) with one reused brush.
    let shadow_alpha_base = if pal.is_dark { 0.075 } else { 0.035 };
    let sbrush = make_brush(rt, D2D1_COLOR_F { r: pal.shadow_rgb.0, g: pal.shadow_rgb.1, b: pal.shadow_rgb.2, a: 0.0 })?;
    for i in (1..=6).rev() {
        let spread = i as f32 * 2.2 * s;
        let dy = (i as f32 * 1.1) * s;
        let alpha = shadow_alpha_base * (1.0 - (i as f32 - 1.0) / 7.5);
        sbrush.SetColor(&D2D1_COLOR_F {
            r: pal.shadow_rgb.0,
            g: pal.shadow_rgb.1,
            b: pal.shadow_rgb.2,
            a: alpha,
        });
        let srect = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: pr.left - spread * 0.7,
                top: pr.top - spread * 0.3 + dy,
                right: pr.right + spread * 0.7,
                bottom: pr.bottom + spread * 0.7 + dy,
            },
            radiusX: corner + spread * 0.4,
            radiusY: corner + spread * 0.4,
        };
        rt.FillRoundedRectangle(&srect, &sbrush);
    }

    // Pill container.
    let pill_rr = D2D1_ROUNDED_RECT { rect: pr, radiusX: corner, radiusY: corner };
    let pill_bg = make_brush(rt, pal.overlay_pill)?;
    let hairline = make_brush(rt, pal.border_hairline)?;
    rt.FillRoundedRectangle(&pill_rr, &pill_bg);
    rt.DrawRoundedRectangle(&pill_rr, &hairline, 1.0 * s.max(1.0), None);

    // 1. Segmented [Camera | Video] container.
    let seg_r = CONTROL_RADIUS_DIP * s;
    let seg_rect = to_d2d_rect(layout.segmented_frame, origin);
    let seg_rr = D2D1_ROUNDED_RECT { rect: seg_rect, radiusX: seg_r, radiusY: seg_r };
    let seg_bg = make_brush(rt, pal.control)?;
    rt.FillRoundedRectangle(&seg_rr, &seg_bg);
    rt.DrawRoundedRectangle(&seg_rr, &hairline, 1.0 * s.max(1.0), None);

    let active_bg = make_brush(rt, pal.control_active)?;
    let accent_brush = make_brush(rt, pal.accent_primary)?;
    let fg_primary = make_brush(rt, pal.text_primary)?;
    let fg_secondary = make_brush(rt, pal.text_secondary)?;
    let divider_brush = make_brush(rt, pal.border_divider)?;

    let cam_rect = to_d2d_rect(layout.camera, origin);
    let vid_rect = to_d2d_rect(layout.video, origin);
    let inner_r = 3.0 * s;

    // Gliding hover highlight pill across overlay controls (90ms slide + 80ms alpha fade).
    if state.hover_alpha > 0.01 {
        if let Some(hr) = state.hover_rect {
            let mut hc = pal.control_hover;
            hc.a *= state.hover_alpha.clamp(0.0, 1.0);
            let hbrush = make_brush(rt, hc)?;
            let dhr = D2D_RECT_F {
                left: hr.left - origin.x as f32,
                top: hr.top - origin.y as f32,
                right: hr.right - origin.x as f32,
                bottom: hr.bottom - origin.y as f32,
            };
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: dhr, radiusX: seg_r, radiusY: seg_r }, &hbrush);
        }
    }

    // Gliding active Camera <-> Video indicator pill + bottom accent bar (140ms ease_out_cubic).
    let active_media_d2d = match state.media_pill_rect {
        Some(r) => D2D_RECT_F {
            left: r.left - origin.x as f32,
            top: r.top - origin.y as f32,
            right: r.right - origin.x as f32,
            bottom: r.bottom - origin.y as f32,
        },
        None => if state.media_mode == CaptureMediaMode::Camera { cam_rect } else { vid_rect },
    };
    rt.FillRoundedRectangle(
        &D2D1_ROUNDED_RECT { rect: active_media_d2d, radiusX: inner_r, radiusY: inner_r },
        &active_bg,
    );
    draw_accent_pill_bar(rt, active_media_d2d, &accent_brush, s);

    // Subtle press darkening micro-feedback (~60ms).
    if state.press_alpha > 0.01 {
        if let Some(pb) = state.pressed_button {
            let pr_d2d = to_d2d_rect(layout.button_rect(pb), origin);
            let mut pc = D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: if pal.is_dark { 0.18 } else { 0.08 } };
            pc.a *= state.press_alpha.clamp(0.0, 1.0);
            let pbrush = make_brush(rt, pc)?;
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: pr_d2d, radiusX: seg_r, radiusY: seg_r }, &pbrush);
        }
    }

    let cam_brush = if state.media_mode == CaptureMediaMode::Camera { &fg_primary } else { &fg_secondary };
    draw_camera_icon(rt, res, cam_rect, cam_brush, s);

    let vid_brush = if state.media_mode == CaptureMediaMode::Video { &fg_primary } else { &fg_secondary };
    draw_video_icon(rt, res, vid_rect, vid_brush, s);

    // Helper for toggled button fills (hover is drawn by the gliding pill above).
    let fill_btn_bg = |_btn: PillButton, rect: D2D_RECT_F, active: bool| {
        if active {
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: seg_r, radiusY: seg_r }, &active_bg);
        }
    };

    // 2. Capture Mode dropdown (mode icon + chevron).
    let mode_rect = to_d2d_rect(layout.mode_dropdown, origin);
    fill_btn_bg(PillButton::CaptureMode, mode_rect, state.mode_dropdown.is_some());
    let icon_rect = D2D_RECT_F {
        left: mode_rect.left + 2.0 * s,
        top: mode_rect.top,
        right: mode_rect.left + 24.0 * s,
        bottom: mode_rect.bottom,
    };
    draw_capture_mode_icon(rt, res, icon_rect, state.capture_mode, &fg_primary, s);
    let chev_rect = D2D_RECT_F {
        left: mode_rect.left + 25.0 * s,
        top: mode_rect.top,
        right: mode_rect.right - 2.0 * s,
        bottom: mode_rect.bottom,
    };
    draw_chevron_down(rt, res, chev_rect, &fg_secondary, s);

    // 3. Quick Markup button.
    let qm_rect = to_d2d_rect(layout.quick_markup, origin);
    fill_btn_bg(PillButton::QuickMarkup, qm_rect, state.quick_markup);
    let qm_brush = if state.quick_markup {
        &accent_brush
    } else if pal.is_dark {
        &fg_primary
    } else {
        &fg_secondary
    };
    draw_quick_markup_icon(rt, res, qm_rect, qm_brush, s);

    // Left vertical divider
    let dlx = (layout.divider_left_x - origin.x) as f32 + 0.5;
    rt.DrawLine(
        D2D_POINT_2F { x: dlx, y: (layout.divider_top - origin.y) as f32 },
        D2D_POINT_2F { x: dlx, y: (layout.divider_bottom - origin.y) as f32 },
        &divider_brush,
        1.0 * s.max(1.0),
        None,
    );

    // 4. Eyedropper button.
    let eye_rect = to_d2d_rect(layout.eyedropper, origin);
    fill_btn_bg(PillButton::Eyedropper, eye_rect, state.eyedropper_active);
    let eye_brush = if state.eyedropper_active {
        &accent_brush
    } else if pal.is_dark {
        &fg_primary
    } else {
        &fg_secondary
    };
    draw_eyedropper_icon(rt, res, eye_rect, eye_brush, s);

    // 5. Text Actions (OCR) button.
    let ocr_rect = to_d2d_rect(layout.text_actions, origin);
    fill_btn_bg(PillButton::TextActions, ocr_rect, state.ocr_active);
    let ocr_brush = if state.ocr_active {
        &accent_brush
    } else if pal.is_dark {
        &fg_primary
    } else {
        &fg_secondary
    };
    draw_ocr_icon(rt, res, ocr_rect, ocr_brush, s);

    // Right vertical divider
    let drx = (layout.divider_right_x - origin.x) as f32 + 0.5;
    rt.DrawLine(
        D2D_POINT_2F { x: drx, y: (layout.divider_top - origin.y) as f32 },
        D2D_POINT_2F { x: drx, y: (layout.divider_bottom - origin.y) as f32 },
        &divider_brush,
        1.0 * s.max(1.0),
        None,
    );

    // 6. Close X button.
    let close_rect = to_d2d_rect(layout.close, origin);
    fill_btn_bg(PillButton::Close, close_rect, false);
    draw_close_icon(rt, res, close_rect, &fg_primary, s);

    Ok(())
}

unsafe fn draw_accent_pill_bar(
    rt: &ID2D1RenderTarget,
    btn: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
    s: f32,
) {
    let w = ACCENT_BAR_W_DIP * s;
    let h = ACCENT_BAR_H_DIP * s;
    let cx = (btn.left + btn.right) * 0.5;
    let bottom = btn.bottom - 2.0 * s;
    let rect = D2D_RECT_F {
        left: cx - w * 0.5,
        top: bottom - h,
        right: cx + w * 0.5,
        bottom,
    };
    let rr = D2D1_ROUNDED_RECT { rect, radiusX: h * 0.5, radiusY: h * 0.5 };
    rt.FillRoundedRectangle(&rr, brush);
}

fn icon_origin(rect: D2D_RECT_F, box_dip: f32, s: f32) -> (f32, f32, f32) {
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    let half = box_dip * 0.5 * s;
    (cx - half, cy - half, s)
}

unsafe fn draw_camera_icon(
    rt: &ID2D1RenderTarget,
    res: &D2dResources,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
    s: f32,
) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.45 * s;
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
    let ellipse = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
        point: p(9.0, 9.5),
        radiusX: 2.5 * u,
        radiusY: 2.5 * u,
    };
    rt.DrawEllipse(&ellipse, brush, sw, None);
}

unsafe fn draw_video_icon(
    rt: &ID2D1RenderTarget,
    res: &D2dResources,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
    s: f32,
) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.45 * s;
    let body = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F { left: ox + 2.2 * u, top: oy + 4.5 * u, right: ox + 11.8 * u, bottom: oy + 13.5 * u },
        radiusX: 1.6 * u,
        radiusY: 1.6 * u,
    };
    rt.DrawRoundedRectangle(&body, brush, sw, None);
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

unsafe fn draw_capture_mode_icon(
    rt: &ID2D1RenderTarget,
    res: &D2dResources,
    rect: D2D_RECT_F,
    mode: CaptureMode,
    brush: &ID2D1SolidColorBrush,
    s: f32,
) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.45 * s;
    match mode {
        CaptureMode::Rectangle => {
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: ox + 2.5 * u, top: oy + 3.5 * u, right: ox + 13.5 * u, bottom: oy + 12.5 * u },
                radiusX: 1.6 * u,
                radiusY: 1.6 * u,
            };
            rt.DrawRoundedRectangle(&rr, brush, sw, None);
            // Plus at bottom-right matching Win11 Snipping Tool overlay bar
            rt.DrawLine(p(14.5, 11.2), p(14.5, 15.6), brush, sw, Some(&res.round_stroke));
            rt.DrawLine(p(12.3, 13.4), p(16.7, 13.4), brush, sw, Some(&res.round_stroke));
        }
        CaptureMode::Window => {
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: ox + 2.2 * u, top: oy + 3.2 * u, right: ox + 15.8 * u, bottom: oy + 14.5 * u },
                radiusX: 1.5 * u,
                radiusY: 1.5 * u,
            };
            rt.DrawRoundedRectangle(&rr, brush, sw, None);
            rt.DrawLine(p(2.2, 6.6), p(15.8, 6.6), brush, sw, None);
        }
        CaptureMode::Fullscreen => {
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: ox + 2.0 * u, top: oy + 3.0 * u, right: ox + 16.0 * u, bottom: oy + 13.0 * u },
                radiusX: 1.2 * u,
                radiusY: 1.2 * u,
            };
            rt.DrawRoundedRectangle(&rr, brush, sw, None);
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

unsafe fn draw_chevron_down(
    rt: &ID2D1RenderTarget,
    res: &D2dResources,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
    s: f32,
) {
    let (ox, oy, u) = icon_origin(rect, 12.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    rt.DrawLine(p(3.0, 4.5), p(6.0, 7.5), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(6.0, 7.5), p(9.0, 4.5), brush, sw, Some(&res.round_stroke));
}

unsafe fn draw_quick_markup_icon(
    rt: &ID2D1RenderTarget,
    res: &D2dResources,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
    s: f32,
) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    let rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F { left: ox + 2.5 * u, top: oy + 3.0 * u, right: ox + 12.5 * u, bottom: oy + 13.0 * u },
        radiusX: 1.4 * u,
        radiusY: 1.4 * u,
    };
    rt.DrawRoundedRectangle(&rr, brush, sw, None);
    // Mountain stroke
    rt.DrawLine(p(4.5, 10.6), p(6.7, 8.3), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(6.7, 8.3), p(8.5, 9.8), brush, sw, Some(&res.round_stroke));
    // Sun dot
    rt.FillEllipse(
        &windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
            point: p(9.8, 5.8),
            radiusX: 0.9 * u,
            radiusY: 0.9 * u,
        },
        brush,
    );
    // Pencil overlay bottom-right
    if let Ok(path) = res.factory.CreatePathGeometry() {
        if let Ok(sink) = path.Open() {
            sink.BeginFigure(p(13.5, 9.5), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(p(15.5, 11.5));
            sink.AddLine(p(11.5, 15.5));
            sink.AddLine(p(9.5, 15.5));
            sink.AddLine(p(9.5, 13.5));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            rt.DrawGeometry(&path, brush, sw, Some(&res.round_stroke));
        }
    }
}

unsafe fn draw_eyedropper_icon(
    rt: &ID2D1RenderTarget,
    res: &D2dResources,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
    s: f32,
) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    if let Ok(path) = res.factory.CreatePathGeometry() {
        if let Ok(sink) = path.Open() {
            sink.BeginFigure(p(11.5, 3.5), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(p(14.5, 6.5));
            sink.AddLine(p(13.1, 7.9));
            sink.AddLine(p(10.1, 4.9));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);

            sink.BeginFigure(p(9.6, 5.4), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(p(12.6, 8.4));
            sink.AddLine(p(6.8, 14.2));
            sink.AddLine(p(3.8, 15.0));
            sink.AddLine(p(4.6, 12.0));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            rt.DrawGeometry(&path, brush, sw, Some(&res.round_stroke));
        }
    }
}

unsafe fn draw_ocr_icon(
    rt: &ID2D1RenderTarget,
    res: &D2dResources,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
    s: f32,
) {
    let (ox, oy, u) = icon_origin(rect, 18.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.4 * s;
    // 4 corner brackets
    for (a, b, c) in [
        ((2.8, 6.0), (2.8, 2.8), (6.0, 2.8)),
        ((12.0, 2.8), (15.2, 2.8), (15.2, 6.0)),
        ((15.2, 12.0), (15.2, 15.2), (12.0, 15.2)),
        ((6.0, 15.2), (2.8, 15.2), (2.8, 12.0)),
    ] {
        rt.DrawLine(p(a.0, a.1), p(b.0, b.1), brush, sw, Some(&res.round_stroke));
        rt.DrawLine(p(b.0, b.1), p(c.0, c.1), brush, sw, Some(&res.round_stroke));
    }
    // 3 text lines
    rt.DrawLine(p(6.0, 6.8), p(12.0, 6.8), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(6.0, 9.2), p(12.0, 9.2), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(6.0, 11.6), p(9.8, 11.6), brush, sw, Some(&res.round_stroke));
}

unsafe fn draw_close_icon(
    rt: &ID2D1RenderTarget,
    res: &D2dResources,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
    s: f32,
) {
    let (ox, oy, u) = icon_origin(rect, 16.0, s);
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * u, y: oy + y * u };
    let sw = 1.5 * s;
    rt.DrawLine(p(3.5, 3.5), p(12.5, 12.5), brush, sw, Some(&res.round_stroke));
    rt.DrawLine(p(12.5, 3.5), p(3.5, 12.5), brush, sw, Some(&res.round_stroke));
}

/// Renders the exact Direct2D overlay pipeline onto an offscreen WIC bitmap and saves a PNG proof.
pub fn render_overlay_to_png_proof(
    out_path: &Path,
    width: u32,
    height: u32,
    palette: Palette,
    media_mode: CaptureMediaMode,
    selection: RectI,
    dpi: u32,
) -> Result<(), CaptureError> {
    render_overlay_to_png_proof_ex(out_path, width, height, palette, media_mode, selection, dpi, false)
}

/// Renders the overlay proof optionally showing the custom Direct2D Fluent Capture Mode dropdown open.
pub fn render_overlay_to_png_proof_ex(
    out_path: &Path,
    width: u32,
    height: u32,
    palette: Palette,
    media_mode: CaptureMediaMode,
    selection: RectI,
    dpi: u32,
    open_mode_dropdown: bool,
) -> Result<(), CaptureError> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| CaptureError::Win32(format!("WIC init failed: {e}")))?;
        let wic_bmp = wic
            .CreateBitmap(width, height, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)
            .map_err(|e| CaptureError::Win32(format!("CreateBitmap failed: {e}")))?;

        let res = D2dResources::new()?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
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
            .CreateWicBitmapRenderTarget(&wic_bmp, &props)
            .map_err(|e| CaptureError::Win32(format!("CreateWicBitmapRenderTarget failed: {e}")))?;

        let vp = RectI::from_xywh(0, 0, width as i32, height as i32);
        let pill_layout = OverlayPillLayout::compute(vp, dpi);
        let bg = build_clean_mock_desktop_frame(width, height, palette);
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
                windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U { width, height },
                Some(bg.pixels.as_ptr() as *const _),
                bg.stride() as u32,
                &bmp_props,
            )
            .ok();

        let mode_dd = if open_mode_dropdown {
            let items = vec![
                DropdownItem::new(1, "Rectangle", DropdownIcon::ModeRect, true, false),
                DropdownItem::new(2, "Window", DropdownIcon::ModeWindow, false, false),
                DropdownItem::new(3, "Fullscreen", DropdownIcon::ModeFull, false, false),
                DropdownItem::new(4, "Freeform", DropdownIcon::ModeFreeform, false, false),
            ];
            let mut dd = FluentDropdown::open(
                DropdownKind::OverlayMode,
                items,
                pill_layout.mode_dropdown.left,
                pill_layout.pill.bottom + 6,
                148.0,
                vp,
                dpi,
            );
            dd.set_hover(Some(1));
            dd.settle();
            Some(dd)
        } else {
            None
        };

        let state = OverlayRenderState {
            viewport: vp,
            pill_layout,
            palette,
            media_mode,
            capture_mode: CaptureMode::Rectangle,
            quick_markup: false,
            eyedropper_active: false,
            ocr_active: false,
            hovered_button: None,
            hover_rect: None,
            hover_alpha: 0.0,
            pressed_button: None,
            press_alpha: 0.0,
            media_pill_rect: None,
            mode_dropdown: mode_dd.as_ref(),
            selection: Some(selection),
            selection_f: None,
            freeform_points: &[],
            cursor: None,
            sampled_hex: None,
            status_toast: None,
            reveal_progress: 1.0,
            dpi,
        };

        rt.BeginDraw();
        let draw_res = render_overlay(&rt, &res, d2d_bmp.as_ref(), &state);
        let end_res = rt.EndDraw(None, None);
        draw_res?;
        end_res.map_err(|e| CaptureError::Win32(format!("EndDraw failed: {e}")))?;

        let mut frame = FrameBuffer::new(width, height, 0, 0);
        let _ = wic_bmp.cast::<windows::Win32::Graphics::Imaging::IWICBitmapSource>();
        wic_bmp
            .CopyPixels(std::ptr::null(), width * 4, &mut frame.pixels)
            .map_err(|e| CaptureError::Win32(format!("WIC CopyPixels failed: {e}")))?;
        // Ensure opaque PNG
        crate::capture::force_opaque_alpha(&mut frame.pixels);
        crate::capture::save_png_file(&frame, out_path)?;
        Ok(())
    }
}

/// Clean subtle mock desktop background matching the Stitch mockup geometry for side-by-side comparison.
fn build_clean_mock_desktop_frame(width: u32, height: u32, palette: Palette) -> FrameBuffer {
    let mut frame = FrameBuffer::new(width, height, 0, 0);
    let (bg_r, bg_g, bg_b) = if palette.is_dark { (0x18, 0x18, 0x18) } else { (0xE9, 0xEE, 0xF5) };
    let (win_r, win_g, win_b) = if palette.is_dark { (0x24, 0x24, 0x24) } else { (0xFF, 0xFF, 0xFF) };
    let (tb_r, tb_g, tb_b) = if palette.is_dark { (0x20, 0x20, 0x20) } else { (0xF3, 0xF3, 0xF3) };
    let (bd_r, bd_g, bd_b) = if palette.is_dark { (0x3F, 0x3F, 0x3F) } else { (0xDC, 0xDC, 0xDC) };
    let (card_r, card_g, card_b) = if palette.is_dark { (0x2B, 0x2B, 0x2B) } else { (0xF5, 0xF6, 0xF8) };
    let (acc_r, acc_g, acc_b) = if palette.is_dark { (0x60, 0xCD, 0xFF) } else { (0x00, 0x67, 0xC0) };

    let w = width as i32;
    let h = height as i32;
    let win_rect = RectI::from_xywh(w / 8, h / 8, w * 3 / 4, h * 3 / 4);
    let tb_top = h - 44;

    for y in 0..h {
        for x in 0..w {
            let mut rgb = (bg_r, bg_g, bg_b);
            if win_rect.contains(PointI::new(x, y)) {
                let on_border = x == win_rect.left
                    || x == win_rect.right - 1
                    || y == win_rect.top
                    || y == win_rect.bottom - 1;
                if on_border {
                    rgb = (bd_r, bd_g, bd_b);
                } else if y < win_rect.top + 36 {
                    rgb = (tb_r, tb_g, tb_b);
                } else {
                    rgb = (win_r, win_g, win_b);
                    let card_l = RectI::from_xywh(win_rect.left + 32, win_rect.top + 68, 300, 120);
                    let card_r_box = RectI::from_xywh(win_rect.left + 364, win_rect.top + 68, win_rect.width() - 396, 260);
                    if card_l.contains(PointI::new(x, y)) || card_r_box.contains(PointI::new(x, y)) {
                        rgb = (card_r, card_g, card_b);
                        if y >= card_l.top + 64 && y < card_l.top + 72 && x >= card_l.left + 20 && x < card_l.left + 210 {
                            rgb = (acc_r, acc_g, acc_b);
                        }
                    }
                }
            }
            if y >= tb_top {
                rgb = if y == tb_top { (bd_r, bd_g, bd_b) } else { (tb_r, tb_g, tb_b) };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn d2d_resources_and_custom_dash_style_initialize() {
        let res = D2dResources::new().expect("D2dResources must initialize cleanly");
        let _ = res.dashed_stroke;
        let _ = res.round_stroke;
    }
}
