use crate::capture::{logical_to_physical, PointI, RectI};

/// Design tokens matching docs/DESIGN.md & Stitch node_11990455079713553250 / node_5074361115089408094.
pub const PILL_WIDTH_DIP: f32 = 336.0;
pub const PILL_HEIGHT_DIP: f32 = 54.0;
pub const PILL_TOP_MARGIN_DIP: f32 = 12.0;
pub const PILL_CORNER_RADIUS_DIP: f32 = 8.0;
pub const CONTROL_HEIGHT_DIP: f32 = 34.0;
pub const CONTROL_RADIUS_DIP: f32 = 4.0;
pub const ACCENT_BAR_W_DIP: f32 = 16.0;
pub const ACCENT_BAR_H_DIP: f32 = 3.0;
pub const HANDLE_SIZE_DIP: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillButton {
    Camera,
    Video,
    CaptureMode,
    QuickMarkup,
    Eyedropper,
    TextActions,
    Close,
}

#[derive(Debug, Clone, Copy)]
pub struct OverlayPillLayout {
    pub pill: RectI,
    pub segmented_frame: RectI,
    pub camera: RectI,
    pub video: RectI,
    pub mode_dropdown: RectI,
    pub quick_markup: RectI,
    pub divider_left_x: i32,
    pub divider_top: i32,
    pub divider_bottom: i32,
    pub eyedropper: RectI,
    pub text_actions: RectI,
    pub divider_right_x: i32,
    pub close: RectI,
    pub scale: f32,
}

impl OverlayPillLayout {
    /// Computes physical pixel layout of the exact 6-item Fluent Capture Overlay Pill
    /// centered 12 logical px from the top edge of `anchor_monitor`.
    pub fn compute(anchor_monitor: RectI, dpi: u32) -> Self {
        let s = |v: f32| logical_to_physical(v, dpi);
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };

        let pill_w = s(PILL_WIDTH_DIP);
        let pill_h = s(PILL_HEIGHT_DIP);
        let pill_left = anchor_monitor.left + (anchor_monitor.width() - pill_w) / 2;
        let pill_top = anchor_monitor.top + s(PILL_TOP_MARGIN_DIP);
        let pill = RectI::from_xywh(pill_left, pill_top, pill_w, pill_h);

        let pad_x = s(10.0);
        let ctrl_h = s(CONTROL_HEIGHT_DIP);
        let ctrl_top = pill.top + (pill_h - ctrl_h) / 2;
        let btn_w = s(32.0);
        let seg_pad = s(2.0);
        let seg_btn_w = s(36.0);
        let seg_w = seg_btn_w * 2 + seg_pad * 2;
        let mode_w = s(44.0);
        let div_h = s(24.0);
        let div_top = pill.top + (pill_h - div_h) / 2;
        let div_bottom = div_top + div_h;

        // Remaining horizontal space distributed evenly between the 7 slots matching justify-between.
        let fixed_w = seg_w + mode_w + btn_w + 1 + btn_w + btn_w + 1 + btn_w;
        let avail = (pill_w - pad_x * 2 - fixed_w).max(0);
        let gap = avail / 7;

        let mut x = pill.left + pad_x;
        let segmented_frame = RectI::from_xywh(x, ctrl_top, seg_w, ctrl_h);
        let camera = RectI::from_xywh(x + seg_pad, ctrl_top + seg_pad, seg_btn_w, ctrl_h - seg_pad * 2);
        let video = RectI::from_xywh(
            camera.right,
            ctrl_top + seg_pad,
            seg_btn_w,
            ctrl_h - seg_pad * 2,
        );
        x = segmented_frame.right + gap;

        let mode_dropdown = RectI::from_xywh(x, ctrl_top, mode_w, ctrl_h);
        x = mode_dropdown.right + gap;

        let quick_markup = RectI::from_xywh(x, ctrl_top, btn_w, ctrl_h);
        x = quick_markup.right + gap;

        let divider_left_x = x;
        x += 1 + gap;

        let eyedropper = RectI::from_xywh(x, ctrl_top, btn_w, ctrl_h);
        x = eyedropper.right + gap;

        let text_actions = RectI::from_xywh(x, ctrl_top, btn_w, ctrl_h);
        x = text_actions.right + gap;

        let divider_right_x = x;
        x += 1 + gap;

        // Pin close button cleanly against right inner padding.
        let close_left = x.min(pill.right - pad_x - btn_w);
        let close = RectI::from_xywh(close_left, ctrl_top, btn_w, ctrl_h);

        Self {
            pill,
            segmented_frame,
            camera,
            video,
            mode_dropdown,
            quick_markup,
            divider_left_x,
            divider_top: div_top,
            divider_bottom: div_bottom,
            eyedropper,
            text_actions,
            divider_right_x,
            close,
            scale,
        }
    }

    pub fn hit_test(&self, pt: PointI) -> Option<PillButton> {
        if !self.pill.contains(pt) {
            return None;
        }
        if self.camera.contains(pt) {
            Some(PillButton::Camera)
        } else if self.video.contains(pt) {
            Some(PillButton::Video)
        } else if self.mode_dropdown.contains(pt) {
            Some(PillButton::CaptureMode)
        } else if self.quick_markup.contains(pt) {
            Some(PillButton::QuickMarkup)
        } else if self.eyedropper.contains(pt) {
            Some(PillButton::Eyedropper)
        } else if self.text_actions.contains(pt) {
            Some(PillButton::TextActions)
        } else if self.close.contains(pt) {
            Some(PillButton::Close)
        } else {
            None
        }
    }

    pub fn button_rect(&self, btn: PillButton) -> RectI {
        match btn {
            PillButton::Camera => self.camera,
            PillButton::Video => self.video,
            PillButton::CaptureMode => self.mode_dropdown,
            PillButton::QuickMarkup => self.quick_markup,
            PillButton::Eyedropper => self.eyedropper,
            PillButton::TextActions => self.text_actions,
            PillButton::Close => self.close,
        }
    }
}

/// Computes position for the compact tabular dimensions badge (`W x H`) near `selection`,
/// keeping it cleanly visible inside `bounds`.
pub fn dimensions_badge_rect(selection: RectI, bounds: RectI, dpi: u32) -> RectI {
    let s = |v: f32| logical_to_physical(v, dpi);
    let label = format!("{} x {}", selection.width().max(0), selection.height().max(0));
    let badge_w = s(18.0 + label.len() as f32 * 6.8).max(s(66.0));
    let badge_h = s(22.0);
    let margin = s(8.0);

    let mut left = selection.right - badge_w;
    let mut top = selection.bottom + margin;

    if top + badge_h > bounds.bottom - s(4.0) {
        top = (selection.bottom - badge_h - margin).max(bounds.top + s(4.0));
    }
    if left < bounds.left + s(4.0) {
        left = selection.left.max(bounds.left + s(4.0));
    }
    if left + badge_w > bounds.right - s(4.0) {
        left = (bounds.right - badge_w - s(4.0)).max(bounds.left + s(4.0));
    }
    RectI::from_xywh(left, top, badge_w, badge_h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pill_layout_keeps_all_6_controls_non_overlapping_inside_336x54() {
        for dpi in [96u32, 120, 144, 192] {
            let mon = RectI::from_xywh(0, 0, 2560, 1440);
            let layout = OverlayPillLayout::compute(mon, dpi);
            assert!(layout.pill.width() > 0);
            assert!(layout.pill.height() > 0);

            let ordered = [
                (PillButton::Camera, layout.camera),
                (PillButton::Video, layout.video),
                (PillButton::CaptureMode, layout.mode_dropdown),
                (PillButton::QuickMarkup, layout.quick_markup),
                (PillButton::Eyedropper, layout.eyedropper),
                (PillButton::TextActions, layout.text_actions),
                (PillButton::Close, layout.close),
            ];
            for (i, (btn, rect)) in ordered.iter().enumerate() {
                assert!(layout.pill.contains(PointI::new(rect.left + 1, rect.top + 1)));
                assert!(layout.pill.contains(PointI::new(rect.right - 1, rect.bottom - 1)));
                assert_eq!(
                    layout.hit_test(PointI::new(
                        (rect.left + rect.right) / 2,
                        (rect.top + rect.bottom) / 2
                    )),
                    Some(*btn)
                );
                if i > 0 {
                    assert!(
                        rect.left >= ordered[i - 1].1.right,
                        "control {btn:?} overlapped previous at dpi {dpi}"
                    );
                }
            }
            // Centered horizontally
            let center_diff = ((layout.pill.left + layout.pill.right) - (mon.left + mon.right)).abs();
            assert!(center_diff <= 1);
        }
    }

    #[test]
    fn dimensions_badge_clamps_inside_viewport() {
        let vp = RectI::from_xywh(0, 0, 1440, 900);
        let badge = dimensions_badge_rect(RectI::new(100, 100, 1435, 895), vp, 96);
        assert!(badge.right <= vp.right);
        assert!(badge.bottom <= vp.bottom);
        assert!(badge.left >= vp.left);
        assert!(badge.top >= vp.top);
    }
}
