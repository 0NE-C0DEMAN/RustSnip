use super::overlay_draw::{draw_overlay_pill, D2dResources, OverlayRenderState};
use super::overlay_layout::{OverlayPillLayout, CONTROL_RADIUS_DIP};
use super::recording_layout::{
    RecordPillButton, RecordPillLayout, SavedToastButton, SavedToastLayout,
    REC_PILL_CORNER_RADIUS_DIP,
};
use super::theme::{rgba, Palette};
use crate::capture::{CaptureError, CaptureMediaMode, CaptureMode, FrameBuffer, PointI, RectI};
use crate::record::format_mmss;
use std::path::Path;
use windows::core::w;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_BITMAP_PROPERTIES, D2D1_ELLIPSE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapCacheOnLoad,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};

struct ComGuard(bool);
impl ComGuard {
    fn init_sta() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            self.0 = false;
            unsafe { CoUninitialize() };
        }
    }
}

pub struct RecordPillRenderState {
    pub layout: RecordPillLayout,
    pub palette: Palette,
    pub elapsed_ms: u64,
    pub paused: bool,
    pub mic_muted: bool,
    pub system_muted: bool,
    pub hovered: Option<RecordPillButton>,
}

fn make_brush(
    rt: &ID2D1RenderTarget,
    color: D2D1_COLOR_F,
) -> Result<ID2D1SolidColorBrush, CaptureError> {
    unsafe {
        rt.CreateSolidColorBrush(&color, None)
            .map_err(|e| CaptureError::Win32(format!("CreateSolidColorBrush failed: {e}")))
    }
}

fn paused_amber(pal: Palette) -> D2D1_COLOR_F {
    if pal.is_dark {
        rgba(0xFFB900, 1.0)
    } else {
        rgba(0x9D5D00, 1.0)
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

/// Renders the exact 5-control Fluent Recording Pill matching Stitch `node_5074361115089408094`.
pub fn draw_recording_pill(
    rt: &ID2D1RenderTarget,
    res: &D2dResources,
    origin: PointI,
    state: &RecordPillRenderState,
) -> Result<(), CaptureError> {
    let s = state.layout.scale;
    let pal = state.palette;
    let pill_r = REC_PILL_CORNER_RADIUS_DIP * s;
    let pill_rect = to_d2d_rect(state.layout.pill, origin);

    unsafe {
        // Ambient soft drop shadow (clean multi-pass alpha).
        for (spread, dy, alpha) in [(8.0, 6.0, 0.10), (4.0, 3.0, 0.14)] {
            let shadow_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: pill_rect.left - spread * s * 0.4,
                    top: pill_rect.top + dy * s * 0.5,
                    right: pill_rect.right + spread * s * 0.4,
                    bottom: pill_rect.bottom + dy * s,
                },
                radiusX: pill_r + spread * s * 0.25,
                radiusY: pill_r + spread * s * 0.25,
            };
            let sb = make_brush(
                rt,
                D2D1_COLOR_F {
                    r: pal.shadow_rgb.0,
                    g: pal.shadow_rgb.1,
                    b: pal.shadow_rgb.2,
                    a: if pal.is_dark { alpha * 1.4 } else { alpha },
                },
            )?;
            rt.FillRoundedRectangle(&shadow_rr, &sb);
        }

        // Pill body + hairline border.
        let pill_rr = D2D1_ROUNDED_RECT {
            rect: pill_rect,
            radiusX: pill_r,
            radiusY: pill_r,
        };
        let bg = make_brush(rt, pal.overlay_pill)?;
        let border = make_brush(rt, pal.border_hairline)?;
        rt.FillRoundedRectangle(&pill_rr, &bg);
        rt.DrawRoundedRectangle(&pill_rr, &border, 1.0 * s.max(1.0), None);

        // 1. Live red dot (or amber when paused) + tabular MM:SS timer.
        let dot_color = if state.paused {
            paused_amber(pal)
        } else {
            pal.accent_record
        };
        let dot_brush = make_brush(rt, dot_color)?;
        rt.FillEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F {
                    x: state.layout.dot_cx - origin.x as f32,
                    y: state.layout.dot_cy - origin.y as f32,
                },
                radiusX: state.layout.dot_radius,
                radiusY: state.layout.dot_radius,
            },
            &dot_brush,
        );

        let timer_text = format_mmss(state.elapsed_ms);
        let fg = make_brush(rt, pal.text_primary)?;
        let timer_d2d = to_d2d_rect(state.layout.timer_rect, origin);
        let wide: Vec<u16> = timer_text.encode_utf16().collect();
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
            left: timer_d2d.left / s,
            top: timer_d2d.top / s,
            right: timer_d2d.right / s,
            bottom: timer_d2d.bottom / s,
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

        // Vertical hairline dividers.
        let div_brush = make_brush(rt, pal.border_divider)?;
        for dx in [state.layout.divider_left_x, state.layout.divider_right_x] {
            let x = (dx - origin.x) as f32 + 0.5;
            rt.DrawLine(
                D2D_POINT_2F {
                    x,
                    y: (state.layout.divider_top - origin.y) as f32,
                },
                D2D_POINT_2F {
                    x,
                    y: (state.layout.divider_bottom - origin.y) as f32,
                },
                &div_brush,
                1.0,
                None,
            );
        }

        // Hover pill background helper.
        let hover_brush = make_brush(rt, pal.control_active)?;
        let ctrl_r = CONTROL_RADIUS_DIP * s;
        for btn in [
            RecordPillButton::PauseResume,
            RecordPillButton::Stop,
            RecordPillButton::MicMute,
            RecordPillButton::SystemMute,
        ] {
            if state.hovered == Some(btn) {
                let rr = D2D1_ROUNDED_RECT {
                    rect: to_d2d_rect(state.layout.button_rect(btn), origin),
                    radiusX: ctrl_r,
                    radiusY: ctrl_r,
                };
                rt.FillRoundedRectangle(&rr, &hover_brush);
            }
        }

        // 2. Pause / Resume button.
        let p_rect = to_d2d_rect(state.layout.pause_btn, origin);
        let pcx = (p_rect.left + p_rect.right) * 0.5;
        let pcy = (p_rect.top + p_rect.bottom) * 0.5;
        if state.paused {
            // Crisp Resume triangle.
            let path = res
                .factory
                .CreatePathGeometry()
                .map_err(|e| CaptureError::Win32(e.to_string()))?;
            let sink = path.Open().map_err(|e| CaptureError::Win32(e.to_string()))?;
            sink.BeginFigure(
                D2D_POINT_2F { x: pcx - 4.0 * s, y: pcy - 5.2 * s },
                D2D1_FIGURE_BEGIN_FILLED,
            );
            sink.AddLine(D2D_POINT_2F { x: pcx + 5.2 * s, y: pcy });
            sink.AddLine(D2D_POINT_2F { x: pcx - 4.0 * s, y: pcy + 5.2 * s });
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            rt.FillGeometry(&path, &fg, None);
        } else {
            // Two vertical pause bars (matching Stitch 2.5x9px).
            let bar_w = 2.5 * s;
            let bar_h = 9.5 * s;
            let bar_gap = 3.0 * s;
            for side in [-1.0f32, 1.0] {
                let bx = pcx + side * (bar_gap * 0.5 + bar_w * 0.5);
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: bx - bar_w * 0.5,
                        top: pcy - bar_h * 0.5,
                        right: bx + bar_w * 0.5,
                        bottom: pcy + bar_h * 0.5,
                    },
                    radiusX: 0.8 * s,
                    radiusY: 0.8 * s,
                };
                rt.FillRoundedRectangle(&rr, &fg);
            }
        }

        // 3. Red Stop square (12x12px rounded 2px).
        let s_rect = to_d2d_rect(state.layout.stop_btn, origin);
        let scx = (s_rect.left + s_rect.right) * 0.5;
        let scy = (s_rect.top + s_rect.bottom) * 0.5;
        let sq_half = 6.0 * s;
        let stop_brush = make_brush(rt, pal.accent_record)?;
        rt.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: scx - sq_half,
                    top: scy - sq_half,
                    right: scx + sq_half,
                    bottom: scy + sq_half,
                },
                radiusX: 2.0 * s,
                radiusY: 2.0 * s,
            },
            &stop_brush,
        );

        // 4. Mic mute toggle.
        let m_rect = to_d2d_rect(state.layout.mic_btn, origin);
        let mcx = (m_rect.left + m_rect.right) * 0.5;
        let mcy = (m_rect.top + m_rect.bottom) * 0.5;
        let mic_fg = make_brush(
            rt,
            if state.mic_muted {
                pal.text_disabled
            } else {
                pal.text_primary
            },
        )?;
        let sw = 1.45 * s;
        let capsule = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: mcx - 2.3 * s,
                top: mcy - 6.0 * s,
                right: mcx + 2.3 * s,
                bottom: mcy + 1.2 * s,
            },
            radiusX: 2.3 * s,
            radiusY: 2.3 * s,
        };
        rt.DrawRoundedRectangle(&capsule, &mic_fg, sw, Some(&res.round_stroke));
        let arc_path = res
            .factory
            .CreatePathGeometry()
            .map_err(|e| CaptureError::Win32(e.to_string()))?;
        let arc_sink = arc_path.Open().map_err(|e| CaptureError::Win32(e.to_string()))?;
        arc_sink.BeginFigure(
            D2D_POINT_2F { x: mcx - 4.5 * s, y: mcy - 0.5 * s },
            D2D1_FIGURE_BEGIN_HOLLOW,
        );
        arc_sink.AddArc(&windows::Win32::Graphics::Direct2D::D2D1_ARC_SEGMENT {
            point: D2D_POINT_2F { x: mcx + 4.5 * s, y: mcy - 0.5 * s },
            size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F {
                width: 4.5 * s,
                height: 4.2 * s,
            },
            rotationAngle: 0.0,
            sweepDirection: windows::Win32::Graphics::Direct2D::D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
            arcSize: windows::Win32::Graphics::Direct2D::D2D1_ARC_SIZE_SMALL,
        });
        arc_sink.EndFigure(D2D1_FIGURE_END_OPEN);
        let _ = arc_sink.Close();
        rt.DrawGeometry(&arc_path, &mic_fg, sw, Some(&res.round_stroke));
        rt.DrawLine(
            D2D_POINT_2F { x: mcx, y: mcy + 3.8 * s },
            D2D_POINT_2F { x: mcx, y: mcy + 6.2 * s },
            &mic_fg,
            sw,
            Some(&res.round_stroke),
        );
        rt.DrawLine(
            D2D_POINT_2F { x: mcx - 2.4 * s, y: mcy + 6.2 * s },
            D2D_POINT_2F { x: mcx + 2.4 * s, y: mcy + 6.2 * s },
            &mic_fg,
            sw,
            Some(&res.round_stroke),
        );
        if state.mic_muted {
            let slash = make_brush(rt, pal.accent_record)?;
            rt.DrawLine(
                D2D_POINT_2F { x: mcx - 5.5 * s, y: mcy + 5.5 * s },
                D2D_POINT_2F { x: mcx + 5.5 * s, y: mcy - 5.5 * s },
                &slash,
                1.5 * s,
                Some(&res.round_stroke),
            );
        }

        // 5. System audio toggle.
        let a_rect = to_d2d_rect(state.layout.sys_btn, origin);
        let acx = (a_rect.left + a_rect.right) * 0.5;
        let acy = (a_rect.top + a_rect.bottom) * 0.5;
        let sys_fg = make_brush(
            rt,
            if state.system_muted {
                pal.text_disabled
            } else {
                pal.text_primary
            },
        )?;
        let spk = res
            .factory
            .CreatePathGeometry()
            .map_err(|e| CaptureError::Win32(e.to_string()))?;
        let spk_sink = spk.Open().map_err(|e| CaptureError::Win32(e.to_string()))?;
        spk_sink.BeginFigure(
            D2D_POINT_2F { x: acx - 5.6 * s, y: acy - 1.9 * s },
            D2D1_FIGURE_BEGIN_HOLLOW,
        );
        spk_sink.AddLine(D2D_POINT_2F { x: acx - 3.3 * s, y: acy - 1.9 * s });
        spk_sink.AddLine(D2D_POINT_2F { x: acx + 0.0 * s, y: acy - 4.7 * s });
        spk_sink.AddLine(D2D_POINT_2F { x: acx + 0.0 * s, y: acy + 4.7 * s });
        spk_sink.AddLine(D2D_POINT_2F { x: acx - 3.3 * s, y: acy + 1.9 * s });
        spk_sink.AddLine(D2D_POINT_2F { x: acx - 5.6 * s, y: acy + 1.9 * s });
        spk_sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        let _ = spk_sink.Close();
        rt.DrawGeometry(&spk, &sys_fg, sw, Some(&res.round_stroke));

        if state.system_muted {
            let slash = make_brush(rt, pal.accent_record)?;
            rt.DrawLine(
                D2D_POINT_2F { x: acx + 2.3 * s, y: acy - 2.3 * s },
                D2D_POINT_2F { x: acx + 6.0 * s, y: acy + 2.3 * s },
                &slash,
                1.5 * s,
                Some(&res.round_stroke),
            );
            rt.DrawLine(
                D2D_POINT_2F { x: acx + 6.0 * s, y: acy - 2.3 * s },
                D2D_POINT_2F { x: acx + 2.3 * s, y: acy + 2.3 * s },
                &slash,
                1.5 * s,
                Some(&res.round_stroke),
            );
        } else {
            // Two crisp sound wave arcs.
            for (r_w, r_h) in [(2.6f32, 3.0f32), (5.2f32, 5.5f32)] {
                let wpath = res
                    .factory
                    .CreatePathGeometry()
                    .map_err(|e| CaptureError::Win32(e.to_string()))?;
                let wsink = wpath.Open().map_err(|e| CaptureError::Win32(e.to_string()))?;
                wsink.BeginFigure(
                    D2D_POINT_2F { x: acx + r_w * 0.72 * s, y: acy - r_h * 0.72 * s },
                    D2D1_FIGURE_BEGIN_HOLLOW,
                );
                wsink.AddArc(&windows::Win32::Graphics::Direct2D::D2D1_ARC_SEGMENT {
                    point: D2D_POINT_2F { x: acx + r_w * 0.72 * s, y: acy + r_h * 0.72 * s },
                    size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F {
                        width: r_w * s,
                        height: r_h * s,
                    },
                    rotationAngle: 0.0,
                    sweepDirection: windows::Win32::Graphics::Direct2D::D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: windows::Win32::Graphics::Direct2D::D2D1_ARC_SIZE_SMALL,
                });
                wsink.EndFigure(D2D1_FIGURE_END_OPEN);
                let _ = wsink.Close();
                rt.DrawGeometry(&wpath, &sys_fg, sw, Some(&res.round_stroke));
            }
        }
    }
    Ok(())
}

/// Draws the centered 3-2-1 Fluent Acrylic countdown badge.
pub fn draw_countdown_badge(
    rt: &ID2D1RenderTarget,
    res: &D2dResources,
    digit: u8,
    width: f32,
    height: f32,
    pal: Palette,
    scale: f32,
) -> Result<(), CaptureError> {
    unsafe {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 1.0,
                top: 1.0,
                right: width - 1.0,
                bottom: height - 1.0,
            },
            radiusX: 12.0 * scale,
            radiusY: 12.0 * scale,
        };
        let bg = make_brush(rt, pal.overlay_pill)?;
        let border = make_brush(rt, pal.border_hairline)?;
        let fg = make_brush(rt, pal.text_primary)?;
        let sec = make_brush(rt, pal.text_secondary)?;
        rt.FillRoundedRectangle(&rr, &bg);
        rt.DrawRoundedRectangle(&rr, &border, 1.5 * scale.max(1.0), None);

        let num_fmt: IDWriteTextFormat = res
            .dwrite
            .CreateTextFormat(
                w!("Segoe UI Variable Display"),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                48.0,
                w!("en-us"),
            )
            .or_else(|_| {
                res.dwrite.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    48.0,
                    w!("en-us"),
                )
            })
            .map_err(|e| CaptureError::Win32(format!("countdown font failed: {e}")))?;
        let _ = num_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = num_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        let mat = Matrix3x2 { M11: scale, M12: 0.0, M21: 0.0, M22: scale, M31: 0.0, M32: 0.0 };
        rt.SetTransform(&mat);
        let num_txt: Vec<u16> = digit.to_string().encode_utf16().collect();
        let num_rect = D2D_RECT_F {
            left: 0.0,
            top: 4.0,
            right: width / scale,
            bottom: height / scale - 22.0,
        };
        rt.DrawText(
            &num_txt,
            &num_fmt,
            &num_rect,
            &fg,
            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
        );
        let hint: Vec<u16> = "Esc to cancel".encode_utf16().collect();
        let hint_rect = D2D_RECT_F {
            left: 0.0,
            top: height / scale - 28.0,
            right: width / scale,
            bottom: height / scale - 6.0,
        };
        rt.DrawText(
            &hint,
            &res.toast_format,
            &hint_rect,
            &sec,
            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
        );
        rt.SetTransform(&Matrix3x2::identity());
    }
    Ok(())
}

/// Draws the compact non-intrusive "Recording saved" toast pill with Open / Show in folder / Close.
pub fn draw_saved_toast(
    rt: &ID2D1RenderTarget,
    res: &D2dResources,
    layout: &SavedToastLayout,
    pal: Palette,
    hovered: Option<SavedToastButton>,
) -> Result<(), CaptureError> {
    let s = layout.scale;
    let origin = PointI::new(layout.pill.left, layout.pill.top);
    unsafe {
        let rr = D2D1_ROUNDED_RECT {
            rect: to_d2d_rect(layout.pill, origin),
            radiusX: REC_PILL_CORNER_RADIUS_DIP * s,
            radiusY: REC_PILL_CORNER_RADIUS_DIP * s,
        };
        let bg = make_brush(rt, pal.overlay_pill)?;
        let border = make_brush(rt, pal.border_hairline)?;
        let fg = make_brush(rt, pal.text_primary)?;
        let ctrl_bg = make_brush(rt, pal.control)?;
        let ctrl_hover = make_brush(rt, pal.control_active)?;
        rt.FillRoundedRectangle(&rr, &bg);
        rt.DrawRoundedRectangle(&rr, &border, 1.0 * s.max(1.0), None);

        let left_fmt = res
            .dwrite
            .CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.5,
                w!("en-us"),
            )
            .map_err(|e| CaptureError::Win32(e.to_string()))?;
        let _ = left_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = left_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        let mat = Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: 0.0, M32: 0.0 };
        rt.SetTransform(&mat);
        let lbl = to_d2d_rect(layout.label_rect, origin);
        let lbl_log = D2D_RECT_F {
            left: lbl.left / s,
            top: lbl.top / s,
            right: lbl.right / s,
            bottom: lbl.bottom / s,
        };
        let saved_w: Vec<u16> = "Recording saved".encode_utf16().collect();
        rt.DrawText(
            &saved_w,
            &left_fmt,
            &lbl_log,
            &fg,
            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
        );
        rt.SetTransform(&Matrix3x2::identity());

        for (btn, r, text) in [
            (SavedToastButton::Open, layout.open_btn, "Open"),
            (SavedToastButton::Reveal, layout.reveal_btn, "Show in folder"),
            (SavedToastButton::Close, layout.close_btn, "×"),
        ] {
            let br = to_d2d_rect(r, origin);
            let brr = D2D1_ROUNDED_RECT {
                rect: br,
                radiusX: CONTROL_RADIUS_DIP * s,
                radiusY: CONTROL_RADIUS_DIP * s,
            };
            rt.FillRoundedRectangle(&brr, if hovered == Some(btn) { &ctrl_hover } else { &ctrl_bg });
            if btn != SavedToastButton::Close {
                rt.DrawRoundedRectangle(&brr, &border, 1.0 * s.max(1.0), None);
            }
            rt.SetTransform(&mat);
            let log = D2D_RECT_F {
                left: br.left / s,
                top: br.top / s,
                right: br.right / s,
                bottom: br.bottom / s,
            };
            let wtxt: Vec<u16> = text.encode_utf16().collect();
            rt.DrawText(
                &wtxt,
                &res.badge_format,
                &log,
                &fg,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
            rt.SetTransform(&Matrix3x2::identity());
        }
    }
    Ok(())
}

/// Renders a full-resolution Dark or Light proof PNG matching Stitch `node_5074361115089408094`:
/// clean mock desktop + scrim + crisp red dashed recording boundary + Capture Overlay Pill (Video active)
/// + floating 5-control Recording Pill directly below the boundary.
#[allow(clippy::too_many_arguments)]
pub fn render_recording_to_png_proof(
    out_path: &Path,
    width: u32,
    height: u32,
    palette: Palette,
    elapsed_ms: u64,
    paused: bool,
    mic_muted: bool,
    system_muted: bool,
    dpi: u32,
) -> Result<(), CaptureError> {
    let res = D2dResources::new()?;
    // Declared BEFORE WIC/D2D objects so COM interfaces release before CoUninitialize().
    let _com = ComGuard::init_sta();
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| CaptureError::Win32(format!("WIC factory failed: {e}")))?;
        let wic_bmp = wic
            .CreateBitmap(width, height, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)
            .map_err(|e| CaptureError::Win32(format!("WIC CreateBitmap failed: {e}")))?;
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
        let sel = RectI::from_xywh(290, 210, 860, 520);
        let pill_layout = OverlayPillLayout::compute(vp, dpi);
        let bg = build_recording_mock_desktop(width, height, palette);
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

        let overlay_state = OverlayRenderState {
            viewport: vp,
            pill_layout,
            palette,
            media_mode: CaptureMediaMode::Video,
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
            mode_dropdown: None,
            selection: Some(sel),
            selection_f: None,
            freeform_points: &[],
            cursor: None,
            sampled_hex: None,
            status_toast: None,
            reveal_progress: 1.0,
            dpi,
        };

        let rec_layout = RecordPillLayout::anchor_below_region(sel, vp, dpi);
        let rec_state = RecordPillRenderState {
            layout: rec_layout,
            palette,
            elapsed_ms,
            paused,
            mic_muted,
            system_muted,
            hovered: None,
        };

        let sel_d2d = D2D_RECT_F {
            left: sel.left as f32,
            top: sel.top as f32,
            right: sel.right as f32,
            bottom: sel.bottom as f32,
        };
        let vp_w = width as f32;
        let vp_h = height as f32;

        rt.BeginDraw();
        rt.SetTransform(&Matrix3x2::identity());
        if let Some(bmp) = d2d_bmp.as_ref() {
            let dst = D2D_RECT_F { left: 0.0, top: 0.0, right: vp_w, bottom: vp_h };
            rt.DrawBitmap(
                bmp,
                Some(&dst),
                1.0,
                windows::Win32::Graphics::Direct2D::D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
            );
        }
        // 4-rect outer scrim keeps the active recording region 100% crisp and un-dimmed.
        let scrim_b = make_brush(&rt, palette.scrim)?;
        rt.FillRectangle(&D2D_RECT_F { left: 0.0, top: 0.0, right: vp_w, bottom: sel_d2d.top }, &scrim_b);
        rt.FillRectangle(&D2D_RECT_F { left: 0.0, top: sel_d2d.bottom, right: vp_w, bottom: vp_h }, &scrim_b);
        rt.FillRectangle(&D2D_RECT_F { left: 0.0, top: sel_d2d.top, right: sel_d2d.left, bottom: sel_d2d.bottom }, &scrim_b);
        rt.FillRectangle(&D2D_RECT_F { left: sel_d2d.right, top: sel_d2d.top, right: vp_w, bottom: sel_d2d.bottom }, &scrim_b);

        // Crisp red dashed recording boundary (#C42B1C Light / #FF5C5C Dark).
        let border_b = make_brush(&rt, palette.accent_record)?;
        rt.DrawRectangle(&sel_d2d, &border_b, 2.0 * rec_layout.scale, Some(&res.dashed_stroke));

        // Floating Capture Overlay Bar (Video active) at top center.
        let r1 = draw_overlay_pill(&rt, &res, PointI::new(0, 0), &overlay_state);
        // Floating 5-control Recording Pill directly below boundary (zero badge overlap).
        let r2 = draw_recording_pill(&rt, &res, PointI::new(0, 0), &rec_state);
        let end = rt.EndDraw(None, None);
        r1?;
        r2?;
        end.map_err(|e| CaptureError::Win32(format!("EndDraw failed: {e}")))?;

        let mut frame = FrameBuffer::new(width, height, 0, 0);
        wic_bmp
            .CopyPixels(std::ptr::null(), width * 4, &mut frame.pixels)
            .map_err(|e| CaptureError::Win32(format!("WIC CopyPixels failed: {e}")))?;
        crate::capture::force_opaque_alpha(&mut frame.pixels);
        crate::capture::save_png_file(&frame, out_path)?;
        Ok(())
    }
}

fn build_recording_mock_desktop(width: u32, height: u32, pal: Palette) -> FrameBuffer {
    let mut frame = FrameBuffer::new(width, height, 0, 0);
    let (bg_r, bg_g, bg_b) = if pal.is_dark { (0x16, 0x18, 0x1C) } else { (0xE8, 0xED, 0xF5) };
    let (win_r, win_g, win_b) = if pal.is_dark { (0x24, 0x24, 0x24) } else { (0xFF, 0xFF, 0xFF) };
    let (tb_r, tb_g, tb_b) = if pal.is_dark { (0x20, 0x20, 0x20) } else { (0xF3, 0xF3, 0xF3) };
    let (bd_r, bd_g, bd_b) = if pal.is_dark { (0x3F, 0x3F, 0x3F) } else { (0xDC, 0xDC, 0xDC) };
    let (card_r, card_g, card_b) = if pal.is_dark { (0x2D, 0x2D, 0x2D) } else { (0xF5, 0xF6, 0xF8) };
    let (acc_r, acc_g, acc_b) = if pal.is_dark { (0x60, 0xCD, 0xFF) } else { (0x00, 0x67, 0xC0) };

    let w = width as i32;
    let h = height as i32;
    let win_rect = RectI::from_xywh(180, 110, w - 360, h - 240);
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
                    let card_l = RectI::from_xywh(win_rect.left + 32, win_rect.top + 68, 300, 110);
                    let card_l2 = RectI::from_xywh(win_rect.left + 32, win_rect.top + 194, 300, 120);
                    let card_r_box = RectI::from_xywh(win_rect.left + 360, win_rect.top + 68, win_rect.width() - 392, 246);
                    if card_l.contains(PointI::new(x, y))
                        || card_l2.contains(PointI::new(x, y))
                        || card_r_box.contains(PointI::new(x, y))
                    {
                        rgb = (card_r, card_g, card_b);
                        if y >= card_l2.top + 48 && y < card_l2.top + 56 && x >= card_l2.left + 20 && x < card_l2.left + 220 {
                            rgb = (acc_r, acc_g, acc_b);
                        }
                        if y >= card_l2.top + 70 && y < card_l2.top + 78 && x >= card_l2.left + 20 && x < card_l2.left + 155 {
                            rgb = (bd_r, bd_g, bd_b);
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
