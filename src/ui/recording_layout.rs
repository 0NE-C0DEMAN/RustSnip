use crate::capture::{logical_to_physical, PointI, RectI};

/// Design tokens matching docs/DESIGN.md & Stitch node_5074361115089408094.
pub const REC_PILL_HEIGHT_DIP: f32 = 44.0;
pub const REC_PILL_WIDTH_DIP: f32 = 258.0;
pub const REC_PILL_CORNER_RADIUS_DIP: f32 = 8.0;
pub const REC_PILL_BTN_DIP: f32 = 30.0;
pub const REC_PILL_GAP_FROM_REGION_DIP: f32 = 14.0;

pub const TOAST_WIDTH_DIP: f32 = 360.0;
pub const TOAST_HEIGHT_DIP: f32 = 44.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordPillButton {
    PauseResume,
    Stop,
    MicMute,
    SystemMute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedToastButton {
    Open,
    Reveal,
    Close,
}

#[derive(Debug, Clone, Copy)]
pub struct RecordPillLayout {
    pub pill: RectI,
    pub dot_cx: f32,
    pub dot_cy: f32,
    pub dot_radius: f32,
    pub timer_rect: RectI,
    pub divider_left_x: i32,
    pub divider_right_x: i32,
    pub divider_top: i32,
    pub divider_bottom: i32,
    pub pause_btn: RectI,
    pub stop_btn: RectI,
    pub mic_btn: RectI,
    pub sys_btn: RectI,
    pub scale: f32,
}

impl RecordPillLayout {
    /// Computes physical-pixel layout inside a standalone pill window starting at `(origin_x, origin_y)`.
    pub fn compute_at(origin_x: i32, origin_y: i32, dpi: u32) -> Self {
        let s = |v: f32| logical_to_physical(v, dpi);
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };

        let pill_w = s(REC_PILL_WIDTH_DIP);
        let pill_h = s(REC_PILL_HEIGHT_DIP);
        let pill = RectI::from_xywh(origin_x, origin_y, pill_w, pill_h);

        let pad_x = s(12.0);
        let gap = s(10.0);
        let btn_gap = s(4.0);
        let btn_sz = s(REC_PILL_BTN_DIP);
        let btn_y = pill.top + (pill_h - btn_sz) / 2;

        let div_h = s(20.0);
        let div_top = pill.top + (pill_h - div_h) / 2;
        let div_bottom = div_top + div_h;

        let mut x = pill.left + pad_x;
        let dot_r = 5.0 * scale;
        let dot_cx = x as f32 + dot_r;
        let dot_cy = pill.top as f32 + pill_h as f32 * 0.5;
        x += (dot_r * 2.0).round() as i32 + s(8.0);

        let timer_w = s(46.0);
        let timer_rect = RectI::from_xywh(x, pill.top, timer_w, pill_h);
        x = timer_rect.right + gap;

        let divider_left_x = x;
        x += 1 + gap;

        let pause_btn = RectI::from_xywh(x, btn_y, btn_sz, btn_sz);
        x = pause_btn.right + btn_gap;

        let stop_btn = RectI::from_xywh(x, btn_y, btn_sz, btn_sz);
        x = stop_btn.right + gap;

        let divider_right_x = x;
        x += 1 + gap;

        let mic_btn = RectI::from_xywh(x, btn_y, btn_sz, btn_sz);
        x = mic_btn.right + btn_gap;

        let sys_btn = RectI::from_xywh(x, btn_y, btn_sz, btn_sz);

        Self {
            pill,
            dot_cx,
            dot_cy,
            dot_radius: dot_r,
            timer_rect,
            divider_left_x,
            divider_right_x,
            divider_top: div_top,
            divider_bottom: div_bottom,
            pause_btn,
            stop_btn,
            mic_btn,
            sys_btn,
            scale,
        }
    }

    /// Places the pill centered directly below `region`, clamping inside `bounds` (falling back
    /// inside bottom-center of `region` when recording fullscreen).
    pub fn anchor_below_region(region: RectI, bounds: RectI, dpi: u32) -> Self {
        let s = |v: f32| logical_to_physical(v, dpi);
        let w = s(REC_PILL_WIDTH_DIP);
        let h = s(REC_PILL_HEIGHT_DIP);
        let margin = s(REC_PILL_GAP_FROM_REGION_DIP);
        let edge = s(12.0);

        let mut x = region.left + (region.width() - w) / 2;
        let mut y = region.bottom + margin;

        if y + h > bounds.bottom - edge {
            // Try above region before placing inside bottom-center (fullscreen case).
            let above = region.top - h - margin;
            if above >= bounds.top + edge {
                y = above;
            } else {
                y = (bounds.bottom - h - s(56.0)).max(bounds.top + edge);
            }
        }
        x = x.clamp(bounds.left + edge, (bounds.right - w - edge).max(bounds.left + edge));
        Self::compute_at(x, y, dpi)
    }

    pub fn hit_test(&self, pt: PointI) -> Option<RecordPillButton> {
        if !self.pill.contains(pt) {
            return None;
        }
        if self.pause_btn.contains(pt) {
            Some(RecordPillButton::PauseResume)
        } else if self.stop_btn.contains(pt) {
            Some(RecordPillButton::Stop)
        } else if self.mic_btn.contains(pt) {
            Some(RecordPillButton::MicMute)
        } else if self.sys_btn.contains(pt) {
            Some(RecordPillButton::SystemMute)
        } else {
            None
        }
    }

    pub fn button_rect(&self, btn: RecordPillButton) -> RectI {
        match btn {
            RecordPillButton::PauseResume => self.pause_btn,
            RecordPillButton::Stop => self.stop_btn,
            RecordPillButton::MicMute => self.mic_btn,
            RecordPillButton::SystemMute => self.sys_btn,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SavedToastLayout {
    pub pill: RectI,
    pub label_rect: RectI,
    pub open_btn: RectI,
    pub reveal_btn: RectI,
    pub close_btn: RectI,
    pub scale: f32,
}

impl SavedToastLayout {
    pub fn compute_at(origin_x: i32, origin_y: i32, dpi: u32) -> Self {
        let s = |v: f32| logical_to_physical(v, dpi);
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        let w = s(TOAST_WIDTH_DIP);
        let h = s(TOAST_HEIGHT_DIP);
        let pill = RectI::from_xywh(origin_x, origin_y, w, h);

        let pad_x = s(12.0);
        let btn_h = s(28.0);
        let btn_y = pill.top + (h - btn_h) / 2;
        let gap = s(6.0);

        let close_w = s(26.0);
        let reveal_w = s(96.0);
        let open_w = s(52.0);

        let mut rx = pill.right - pad_x;
        let close_btn = RectI::from_xywh(rx - close_w, btn_y, close_w, btn_h);
        rx = close_btn.left - gap;
        let reveal_btn = RectI::from_xywh(rx - reveal_w, btn_y, reveal_w, btn_h);
        rx = reveal_btn.left - gap;
        let open_btn = RectI::from_xywh(rx - open_w, btn_y, open_w, btn_h);

        let label_rect = RectI::from_xywh(
            pill.left + pad_x,
            pill.top,
            (open_btn.left - pill.left - pad_x - gap).max(60),
            h,
        );

        Self {
            pill,
            label_rect,
            open_btn,
            reveal_btn,
            close_btn,
            scale,
        }
    }

    pub fn hit_test(&self, pt: PointI) -> Option<SavedToastButton> {
        if !self.pill.contains(pt) {
            return None;
        }
        if self.open_btn.contains(pt) {
            Some(SavedToastButton::Open)
        } else if self.reveal_btn.contains(pt) {
            Some(SavedToastButton::Reveal)
        } else if self.close_btn.contains(pt) {
            Some(SavedToastButton::Close)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_pill_controls_do_not_overlap_across_dpis() {
        let bounds = RectI::from_xywh(0, 0, 1440, 900);
        let region = RectI::from_xywh(290, 210, 860, 520);
        for dpi in [96u32, 120, 144] {
            let layout = RecordPillLayout::anchor_below_region(region, bounds, dpi);
            assert!(layout.pill.left >= bounds.left && layout.pill.right <= bounds.right);
            assert!(layout.pill.top >= bounds.top && layout.pill.bottom <= bounds.bottom);
            assert!(layout.timer_rect.right < layout.divider_left_x);
            assert!(layout.divider_left_x < layout.pause_btn.left);
            assert!(layout.pause_btn.right <= layout.stop_btn.left);
            assert!(layout.stop_btn.right < layout.divider_right_x);
            assert!(layout.divider_right_x < layout.mic_btn.left);
            assert!(layout.mic_btn.right <= layout.sys_btn.left);
            assert!(layout.sys_btn.right <= layout.pill.right);

            for (btn, rect) in [
                (RecordPillButton::PauseResume, layout.pause_btn),
                (RecordPillButton::Stop, layout.stop_btn),
                (RecordPillButton::MicMute, layout.mic_btn),
                (RecordPillButton::SystemMute, layout.sys_btn),
            ] {
                let cx = rect.left + rect.width() / 2;
                let cy = rect.top + rect.height() / 2;
                assert_eq!(layout.hit_test(PointI::new(cx, cy)), Some(btn));
            }
        }
    }

    #[test]
    fn fullscreen_recording_pill_clamps_inside_monitor_bounds() {
        let full = RectI::from_xywh(0, 0, 1920, 1080);
        let layout = RecordPillLayout::anchor_below_region(full, full, 96);
        assert!(layout.pill.top >= full.top && layout.pill.bottom <= full.bottom);
        assert!(layout.pill.left >= full.left && layout.pill.right <= full.right);
    }

    #[test]
    fn saved_toast_hit_tests_all_three_actions() {
        let toast = SavedToastLayout::compute_at(100, 200, 96);
        assert!(toast.label_rect.right <= toast.open_btn.left);
        assert!(toast.open_btn.right <= toast.reveal_btn.left);
        assert!(toast.reveal_btn.right <= toast.close_btn.left);
        for (btn, r) in [
            (SavedToastButton::Open, toast.open_btn),
            (SavedToastButton::Reveal, toast.reveal_btn),
            (SavedToastButton::Close, toast.close_btn),
        ] {
            let pt = PointI::new(r.left + r.width() / 2, r.top + r.height() / 2);
            assert_eq!(toast.hit_test(pt), Some(btn));
        }
    }
}
