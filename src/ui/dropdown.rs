use super::motion::{AnimValue, RectTransition, FLYOUT_REVEAL_MS, HOVER_FADE_MS, HOVER_SLIDE_MS};
use super::theme::Palette;
use crate::annotate::RectF;
use crate::capture::{logical_to_physical, CaptureError, PointI, RectI};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Factory, ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{IDWriteTextFormat, DWRITE_MEASURING_MODE_NATURAL};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropdownKind {
    EditorMode,
    EditorDelay,
    EditorOverflow,
    EditorOcrContext,
    OverlayMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropdownIcon {
    None,
    ModeRect,
    ModeWindow,
    ModeFull,
    ModeFreeform,
    Clock,
    OpenImage,
    Folder,
    Copy,
    Save,
    Settings,
    Info,
    Redact,
}

#[derive(Debug, Clone)]
pub struct DropdownItem {
    pub id: usize,
    pub label: &'static str,
    pub icon: DropdownIcon,
    pub checked: bool,
    pub separator_before: bool,
}

impl DropdownItem {
    pub const fn new(
        id: usize,
        label: &'static str,
        icon: DropdownIcon,
        checked: bool,
        separator_before: bool,
    ) -> Self {
        Self {
            id,
            label,
            icon,
            checked,
            separator_before,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FluentDropdown {
    pub kind: DropdownKind,
    pub items: Vec<DropdownItem>,
    pub box_rect: RectI,
    pub item_rects: Vec<RectI>,
    pub separators_y: Vec<i32>,
    pub hovered_index: Option<usize>,
    pub focused_index: usize,
    pub open_anim: AnimValue,
    pub hover_rect: Option<RectTransition>,
    pub hover_alpha: AnimValue,
    pub press_alpha: AnimValue,
    pub pressed_index: Option<usize>,
    pub dpi: u32,
}

impl FluentDropdown {
    /// Creates a DPI-scaled Direct2D Fluent rounded flyout anchored at `(anchor_left, anchor_top)`
    /// and clamped safely inside `viewport_bounds`.
    pub fn open(
        kind: DropdownKind,
        items: Vec<DropdownItem>,
        anchor_left: i32,
        anchor_top: i32,
        min_width_dip: f32,
        viewport_bounds: RectI,
        dpi: u32,
    ) -> Self {
        let s = |v: f32| logical_to_physical(v, dpi);
        let pad_x = s(4.0);
        let pad_y = s(4.0);
        let row_h = s(32.0);
        let sep_h = s(9.0);
        let margin = s(6.0);

        let max_label_chars = items.iter().map(|it| it.label.chars().count()).max().unwrap_or(8);
        let has_icons = items.iter().any(|it| it.icon != DropdownIcon::None);
        let has_checks = items.iter().any(|it| it.checked);
        let base_dip = 24.0
            + if has_icons { 24.0 } else { 0.0 }
            + if has_checks { 20.0 } else { 0.0 }
            + max_label_chars as f32 * 6.9;
        let width = s(base_dip.max(min_width_dip)).min((viewport_bounds.width() - margin * 2).max(s(120.0)));

        let mut content_h = pad_y * 2;
        for it in &items {
            if it.separator_before {
                content_h += sep_h;
            }
            content_h += row_h;
        }

        let max_left = (viewport_bounds.right - width - margin).max(viewport_bounds.left + margin);
        let left = anchor_left.clamp(viewport_bounds.left + margin, max_left);
        let max_top = (viewport_bounds.bottom - content_h - margin).max(viewport_bounds.top + margin);
        let top = anchor_top.clamp(viewport_bounds.top + margin, max_top);
        let box_rect = RectI::from_xywh(left, top, width, content_h);

        let mut y = top + pad_y;
        let mut item_rects = Vec::with_capacity(items.len());
        let mut separators_y = Vec::new();
        for it in &items {
            if it.separator_before {
                separators_y.push(y + sep_h / 2);
                y += sep_h;
            }
            item_rects.push(RectI::from_xywh(left + pad_x, y, width - pad_x * 2, row_h));
            y += row_h;
        }

        let focused_index = items.iter().position(|it| it.checked).unwrap_or(0);
        Self {
            kind,
            items,
            box_rect,
            item_rects,
            separators_y,
            hovered_index: None,
            focused_index,
            open_anim: AnimValue::trigger(0.0, 1.0, FLYOUT_REVEAL_MS),
            hover_rect: None,
            hover_alpha: AnimValue::settled(0.0),
            press_alpha: AnimValue::settled(0.0),
            pressed_index: None,
            dpi,
        }
    }

    pub fn contains(&self, pt: PointI) -> bool {
        self.box_rect.contains(pt)
    }

    pub fn hit_index(&self, pt: PointI) -> Option<usize> {
        if !self.box_rect.contains(pt) {
            return None;
        }
        self.item_rects.iter().position(|r| r.contains(pt))
    }

    pub fn hit_id(&self, pt: PointI) -> Option<usize> {
        self.hit_index(pt).map(|i| self.items[i].id)
    }

    pub fn set_hover(&mut self, next: Option<usize>) -> bool {
        if self.hovered_index == next {
            return false;
        }
        self.hovered_index = next;
        if let Some(idx) = next {
            self.focused_index = idx;
            let rf = rect_i_to_f(self.item_rects[idx]);
            match self.hover_rect.as_mut() {
                Some(rt) => rt.retarget(rf, HOVER_SLIDE_MS),
                None => self.hover_rect = Some(RectTransition::snap(rf)),
            }
            self.hover_alpha.set_target(1.0, HOVER_FADE_MS);
        } else {
            self.hover_alpha.set_target(0.0, HOVER_FADE_MS);
        }
        true
    }

    pub fn move_focus_up(&mut self) {
        if self.items.is_empty() {
            return;
        }
        let next = if self.focused_index == 0 {
            self.items.len() - 1
        } else {
            self.focused_index - 1
        };
        self.set_hover(Some(next));
    }

    pub fn move_focus_down(&mut self) {
        if self.items.is_empty() {
            return;
        }
        let next = (self.focused_index + 1) % self.items.len();
        self.set_hover(Some(next));
    }

    pub fn focused_id(&self) -> Option<usize> {
        self.items.get(self.focused_index).map(|it| it.id)
    }

    pub fn is_animating(&self) -> bool {
        self.open_anim.is_active()
            || self.hover_alpha.is_active()
            || self.press_alpha.is_active()
            || self.hover_rect.as_ref().map(|r| r.is_active()).unwrap_or(false)
    }

    /// Forces animations to settled state (used for deterministic offscreen proof renders).
    pub fn settle(&mut self) {
        self.open_anim = AnimValue::settled(1.0);
        if let Some(idx) = self.hovered_index {
            self.hover_rect = Some(RectTransition::snap(rect_i_to_f(self.item_rects[idx])));
            self.hover_alpha = AnimValue::settled(1.0);
        } else {
            self.hover_alpha = AnimValue::settled(0.0);
        }
        self.press_alpha = AnimValue::settled(0.0);
    }
}

#[inline]
fn rect_i_to_f(r: RectI) -> RectF {
    RectF::new(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32)
}

#[inline]
fn to_d2d_rect(r: RectI, ox: f32, oy: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left as f32 - ox,
        top: r.top as f32 - oy,
        right: r.right as f32 - ox,
        bottom: r.bottom as f32 - oy,
    }
}

#[inline]
fn with_alpha(mut c: D2D1_COLOR_F, mul: f32) -> D2D1_COLOR_F {
    c.a *= mul.clamp(0.0, 1.0);
    c
}

/// Renders a custom Direct2D Fluent rounded dropdown flyout using exact `docs/DESIGN.md` tokens.
/// `origin` is `(viewport.left, viewport.top)` (pass `PointI::default()` for client-space Editor).
pub unsafe fn draw_fluent_dropdown(
    rt: &ID2D1RenderTarget,
    factory: &ID2D1Factory,
    round_stroke: &ID2D1StrokeStyle,
    dashed_stroke: &ID2D1StrokeStyle,
    text_fmt: &IDWriteTextFormat,
    pal: Palette,
    origin: PointI,
    dd: &FluentDropdown,
) -> Result<(), CaptureError> {
    let s = if dd.dpi == 0 { 1.0 } else { dd.dpi as f32 / 96.0 };
    let prog = dd.open_anim.current().clamp(0.0, 1.0);
    let slide_dy = (1.0 - prog) * 6.0 * s;
    let ox = origin.x as f32;
    let oy = origin.y as f32 + slide_dy;

    let br = to_d2d_rect(dd.box_rect, ox, oy);
    let radius = 8.0 * s;

    let Ok(brush) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }, None) else {
        return Ok(());
    };

    // Soft ambient drop shadow (single reused brush mutated via SetColor).
    let base_sh = if pal.is_dark { 0.095 } else { 0.042 } * prog;
    for i in (1..=6).rev() {
        let spread = i as f32 * 2.2 * s;
        let dy = i as f32 * 1.3 * s;
        let alpha = base_sh * (1.0 - (i as f32 - 1.0) / 7.2);
        brush.SetColor(&D2D1_COLOR_F {
            r: pal.shadow_rgb.0,
            g: pal.shadow_rgb.1,
            b: pal.shadow_rgb.2,
            a: alpha,
        });
        let srr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: br.left - spread * 0.6,
                top: br.top - spread * 0.15 + dy,
                right: br.right + spread * 0.6,
                bottom: br.bottom + spread * 0.7 + dy,
            },
            radiusX: radius + spread * 0.35,
            radiusY: radius + spread * 0.35,
        };
        rt.FillRoundedRectangle(&srr, &brush);
    }

    // Elevated acrylic surface + 1px hairline border.
    let rr = D2D1_ROUNDED_RECT { rect: br, radiusX: radius, radiusY: radius };
    let mut bg = pal.overlay_pill;
    bg.a = (if pal.is_dark { 0.98 } else { 0.99 }) * prog;
    brush.SetColor(&bg);
    rt.FillRoundedRectangle(&rr, &brush);
    brush.SetColor(&with_alpha(pal.border_hairline, prog));
    rt.DrawRoundedRectangle(&rr, &brush, 1.0 * s.max(1.0), None);

    // Gliding hover highlight pill.
    let h_alpha = dd.hover_alpha.current() * prog;
    if h_alpha > 0.01 {
        if let Some(hr_anim) = dd.hover_rect {
            let hr = hr_anim.current();
            let hrect = D2D_RECT_F {
                left: hr.left - ox,
                top: hr.top - oy,
                right: hr.right - ox,
                bottom: hr.bottom - oy,
            };
            let hcol = if pal.is_dark {
                if dd.pressed_index.is_some() {
                    pal.control_active
                } else {
                    pal.control_hover
                }
            } else if dd.pressed_index.is_some() {
                D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.095 }
            } else {
                D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.055 }
            };
            brush.SetColor(&with_alpha(hcol, h_alpha));
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: hrect,
                    radiusX: 4.0 * s,
                    radiusY: 4.0 * s,
                },
                &brush,
            );
        }
    }

    // Separators.
    brush.SetColor(&with_alpha(pal.border_divider, prog));
    for &sy in &dd.separators_y {
        let fy = sy as f32 - oy + 0.5;
        rt.DrawLine(
            D2D_POINT_2F { x: br.left + 10.0 * s, y: fy },
            D2D_POINT_2F { x: br.right - 10.0 * s, y: fy },
            &brush,
            1.0,
            None,
        );
    }

    // Items: optional active pill accent bar, icon, label, checkmark.
    let mat = Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: 0.0, M32: 0.0 };
    for (idx, item) in dd.items.iter().enumerate() {
        let ir = to_d2d_rect(dd.item_rects[idx], ox, oy);
        let is_hov = dd.hovered_index == Some(idx);

        // Active vertical 3x16px Fluent indicator bar on checked item.
        if item.checked {
            brush.SetColor(&with_alpha(pal.accent_primary, prog));
            let bh = 16.0 * s;
            let bw = 3.0 * s;
            let by = (ir.top + ir.bottom - bh) * 0.5;
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ir.left + 2.0 * s,
                        top: by,
                        right: ir.left + 2.0 * s + bw,
                        bottom: by + bh,
                    },
                    radiusX: bw * 0.5,
                    radiusY: bw * 0.5,
                },
                &brush,
            );
        }

        let icon_color = if item.checked {
            pal.accent_primary
        } else if is_hov {
            pal.text_primary
        } else {
            pal.text_secondary
        };
        brush.SetColor(&with_alpha(icon_color, prog));
        let mut text_left = ir.left + 12.0 * s;
        if item.icon != DropdownIcon::None {
            let icon_rect = D2D_RECT_F {
                left: ir.left + 10.0 * s,
                top: ir.top,
                right: ir.left + 28.0 * s,
                bottom: ir.bottom,
            };
            draw_dropdown_icon(rt, factory, round_stroke, dashed_stroke, icon_rect, item.icon, &brush, s);
            text_left = ir.left + 34.0 * s;
        }

        // Checkmark on right for active item.
        let text_right = if item.checked {
            let ck_x = ir.right - 14.0 * s;
            let ck_y = (ir.top + ir.bottom) * 0.5;
            brush.SetColor(&with_alpha(pal.accent_primary, prog));
            rt.DrawLine(
                D2D_POINT_2F { x: ck_x - 4.0 * s, y: ck_y + 0.5 * s },
                D2D_POINT_2F { x: ck_x - 1.0 * s, y: ck_y + 3.5 * s },
                &brush,
                1.5 * s,
                Some(round_stroke),
            );
            rt.DrawLine(
                D2D_POINT_2F { x: ck_x - 1.0 * s, y: ck_y + 3.5 * s },
                D2D_POINT_2F { x: ck_x + 4.5 * s, y: ck_y - 3.0 * s },
                &brush,
                1.5 * s,
                Some(round_stroke),
            );
            ir.right - 26.0 * s
        } else {
            ir.right - 10.0 * s
        };

        let text_col = if item.checked || is_hov {
            pal.text_primary
        } else {
            pal.text_secondary
        };
        brush.SetColor(&with_alpha(text_col, prog));
        let wide: Vec<u16> = item.label.encode_utf16().collect();
        rt.SetTransform(&mat);
        let lr = D2D_RECT_F {
            left: text_left / s,
            top: ir.top / s,
            right: text_right / s,
            bottom: ir.bottom / s,
        };
        rt.DrawText(
            &wide,
            text_fmt,
            &lr,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
        rt.SetTransform(&Matrix3x2::identity());
    }

    Ok(())
}

unsafe fn draw_dropdown_icon(
    rt: &ID2D1RenderTarget,
    factory: &ID2D1Factory,
    round_stroke: &ID2D1StrokeStyle,
    dashed_stroke: &ID2D1StrokeStyle,
    rect: D2D_RECT_F,
    icon: DropdownIcon,
    brush: &ID2D1SolidColorBrush,
    s: f32,
) {
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    let ox = cx - 7.5 * s;
    let oy = cy - 7.5 * s;
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * s, y: oy + y * s };
    let sw = 1.35 * s;
    match icon {
        DropdownIcon::None => {}
        DropdownIcon::ModeRect => {
            rt.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: ox + 2.0 * s, top: oy + 2.5 * s, right: ox + 11.5 * s, bottom: oy + 10.5 * s },
                    radiusX: 1.4 * s,
                    radiusY: 1.4 * s,
                },
                brush,
                sw,
                None,
            );
            rt.DrawLine(p(12.2, 9.5), p(12.2, 13.5), brush, sw, Some(round_stroke));
            rt.DrawLine(p(10.2, 11.5), p(14.2, 11.5), brush, sw, Some(round_stroke));
        }
        DropdownIcon::ModeWindow => {
            rt.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: ox + 1.8 * s, top: oy + 2.5 * s, right: ox + 13.2 * s, bottom: oy + 12.2 * s },
                    radiusX: 1.3 * s,
                    radiusY: 1.3 * s,
                },
                brush,
                sw,
                None,
            );
            rt.DrawLine(p(1.8, 5.5), p(13.2, 5.5), brush, sw, None);
        }
        DropdownIcon::ModeFull => {
            rt.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: ox + 1.5 * s, top: oy + 2.5 * s, right: ox + 13.5 * s, bottom: oy + 11.0 * s },
                    radiusX: 1.2 * s,
                    radiusY: 1.2 * s,
                },
                brush,
                sw,
                None,
            );
            rt.DrawLine(p(4.8, 13.2), p(10.2, 13.2), brush, sw, Some(round_stroke));
        }
        DropdownIcon::ModeFreeform => {
            if let Ok(path) = factory.CreatePathGeometry() {
                if let Ok(sink) = path.Open() {
                    sink.BeginFigure(p(3.2, 10.2), D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddLine(p(2.6, 5.4));
                    sink.AddLine(p(6.8, 2.4));
                    sink.AddLine(p(12.2, 4.6));
                    sink.AddLine(p(11.6, 10.6));
                    sink.AddLine(p(7.5, 12.4));
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    let _ = sink.Close();
                    rt.DrawGeometry(&path, brush, sw, Some(dashed_stroke));
                }
            }
        }
        DropdownIcon::Clock => {
            rt.DrawEllipse(&D2D1_ELLIPSE { point: p(7.5, 7.5), radiusX: 5.4 * s, radiusY: 5.4 * s }, brush, sw, None);
            rt.DrawLine(p(7.5, 4.2), p(7.5, 7.6), brush, sw, Some(round_stroke));
            rt.DrawLine(p(7.5, 7.6), p(10.2, 8.8), brush, sw, Some(round_stroke));
        }
        DropdownIcon::OpenImage => {
            rt.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: ox + 1.8 * s, top: oy + 2.6 * s, right: ox + 13.2 * s, bottom: oy + 12.4 * s },
                    radiusX: 1.4 * s,
                    radiusY: 1.4 * s,
                },
                brush,
                sw,
                None,
            );
            rt.DrawLine(p(3.5, 10.5), p(6.2, 7.6), brush, sw, Some(round_stroke));
            rt.DrawLine(p(6.2, 7.6), p(8.6, 9.6), brush, sw, Some(round_stroke));
            rt.DrawLine(p(8.6, 9.6), p(11.0, 6.8), brush, sw, Some(round_stroke));
        }
        DropdownIcon::Folder => {
            if let Ok(path) = factory.CreatePathGeometry() {
                if let Ok(sink) = path.Open() {
                    sink.BeginFigure(p(1.8, 4.0), D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddLine(p(5.8, 4.0));
                    sink.AddLine(p(7.2, 5.4));
                    sink.AddLine(p(13.2, 5.4));
                    sink.AddLine(p(13.2, 12.0));
                    sink.AddLine(p(1.8, 12.0));
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    let _ = sink.Close();
                    rt.DrawGeometry(&path, brush, sw, Some(round_stroke));
                }
            }
        }
        DropdownIcon::Copy => {
            rt.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: ox + 5.0 * s, top: oy + 2.0 * s, right: ox + 12.6 * s, bottom: oy + 10.6 * s },
                    radiusX: 1.2 * s,
                    radiusY: 1.2 * s,
                },
                brush,
                sw,
                None,
            );
            rt.DrawLine(p(3.0, 4.5), p(3.0, 12.5), brush, sw, Some(round_stroke));
            rt.DrawLine(p(3.0, 12.5), p(10.0, 12.5), brush, sw, Some(round_stroke));
        }
        DropdownIcon::Save => {
            rt.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: ox + 2.2 * s, top: oy + 2.2 * s, right: ox + 12.8 * s, bottom: oy + 12.8 * s },
                    radiusX: 1.2 * s,
                    radiusY: 1.2 * s,
                },
                brush,
                sw,
                None,
            );
            rt.DrawRectangle(
                &D2D_RECT_F { left: ox + 4.5 * s, top: oy + 2.2 * s, right: ox + 10.0 * s, bottom: oy + 6.0 * s },
                brush,
                sw * 0.9,
                None,
            );
        }
        DropdownIcon::Settings => {
            rt.DrawEllipse(&D2D1_ELLIPSE { point: p(7.5, 7.5), radiusX: 4.5 * s, radiusY: 4.5 * s }, brush, sw, None);
            rt.DrawEllipse(&D2D1_ELLIPSE { point: p(7.5, 7.5), radiusX: 1.9 * s, radiusY: 1.9 * s }, brush, sw, None);
        }
        DropdownIcon::Info => {
            rt.DrawEllipse(&D2D1_ELLIPSE { point: p(7.5, 7.5), radiusX: 5.5 * s, radiusY: 5.5 * s }, brush, sw, None);
            rt.DrawLine(p(7.5, 6.8), p(7.5, 10.6), brush, sw, Some(round_stroke));
            rt.FillEllipse(&D2D1_ELLIPSE { point: p(7.5, 4.7), radiusX: 0.9 * s, radiusY: 0.9 * s }, brush);
        }
        DropdownIcon::Redact => {
            rt.DrawEllipse(&D2D1_ELLIPSE { point: p(7.5, 7.5), radiusX: 5.2 * s, radiusY: 2.9 * s }, brush, sw, None);
            rt.DrawLine(p(2.6, 2.8), p(12.4, 12.2), brush, sw, Some(round_stroke));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropdown_clamps_within_viewport_and_handles_keyboard_and_hit_testing() {
        let items = vec![
            DropdownItem::new(1, "Rectangle", DropdownIcon::ModeRect, true, false),
            DropdownItem::new(2, "Window", DropdownIcon::ModeWindow, false, false),
            DropdownItem::new(3, "Fullscreen", DropdownIcon::ModeFull, false, false),
            DropdownItem::new(4, "Freeform", DropdownIcon::ModeFreeform, false, true),
        ];
        let vp = RectI::from_xywh(0, 0, 400, 300);
        // Anchor near bottom-right corner — dropdown must clamp cleanly inside viewport!
        let mut dd = FluentDropdown::open(DropdownKind::EditorMode, items, 380, 290, 150.0, vp, 96);
        assert!(dd.box_rect.left >= vp.left && dd.box_rect.right <= vp.right);
        assert!(dd.box_rect.top >= vp.top && dd.box_rect.bottom <= vp.bottom);
        assert_eq!(dd.item_rects.len(), 4);
        assert_eq!(dd.separators_y.len(), 1);
        assert_eq!(dd.focused_id(), Some(1));

        // Hit-test center of each item.
        for (i, r) in dd.item_rects.iter().enumerate() {
            let pt = PointI::new((r.left + r.right) / 2, (r.top + r.bottom) / 2);
            assert_eq!(dd.hit_id(pt), Some(i + 1));
        }
        // Outside returns None.
        assert_eq!(dd.hit_id(PointI::new(0, 0)), None);

        // Keyboard wraparound navigation.
        dd.move_focus_up();
        assert_eq!(dd.focused_id(), Some(4));
        dd.move_focus_down();
        assert_eq!(dd.focused_id(), Some(1));
        dd.move_focus_down();
        assert_eq!(dd.focused_id(), Some(2));
    }

    #[test]
    fn dropdown_scales_cleanly_at_125_and_150_dpi() {
        let items = vec![
            DropdownItem::new(1, "No delay", DropdownIcon::Clock, true, false),
            DropdownItem::new(2, "3 seconds", DropdownIcon::Clock, false, false),
        ];
        let vp = RectI::from_xywh(0, 0, 1920, 1080);
        let d96 = FluentDropdown::open(DropdownKind::EditorDelay, items.clone(), 100, 80, 140.0, vp, 96);
        let d120 = FluentDropdown::open(DropdownKind::EditorDelay, items.clone(), 100, 80, 140.0, vp, 120);
        let d144 = FluentDropdown::open(DropdownKind::EditorDelay, items, 100, 80, 140.0, vp, 144);
        assert!(d120.box_rect.height() > d96.box_rect.height());
        assert!(d144.box_rect.height() > d120.box_rect.height());
        assert!(d144.box_rect.width() > d120.box_rect.width());
    }
}
