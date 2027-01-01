use crate::annotate::RectF;
use std::time::Instant;
use windows::Win32::Graphics::Gdi::{EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS};

pub const OVERLAY_REVEAL_MS: f32 = 120.0;
pub const WINDOW_HIGHLIGHT_MS: f32 = 110.0;
pub const POPOVER_REVEAL_MS: f32 = 120.0;
pub const ACTIVE_SLIDE_MS: f32 = 140.0;
pub const HOVER_SLIDE_MS: f32 = 90.0;
pub const HOVER_FADE_MS: f32 = 80.0;
pub const PRESS_FADE_MS: f32 = 60.0;
pub const FLYOUT_REVEAL_MS: f32 = 120.0;

#[inline]
pub fn clamp01(t: f32) -> f32 {
    if t.is_nan() {
        1.0
    } else {
        t.clamp(0.0, 1.0)
    }
}

/// Fluent ease-out cubic curve: snappy launch, smooth deceleration, zero overshoot.
#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let x = 1.0 - clamp01(t);
    1.0 - x * x * x
}

#[inline]
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
pub fn lerp_rect_f(a: RectF, b: RectF, t: f32) -> RectF {
    RectF::new(
        lerp(a.left, b.left, t),
        lerp(a.top, b.top, t),
        lerp(a.right, b.right, t),
        lerp(a.bottom, b.bottom, t),
    )
}

/// Lightweight monotonic animation value driven by `Instant` timestamps (zero allocations).
#[derive(Debug, Clone, Copy)]
pub struct AnimValue {
    from: f32,
    to: f32,
    start: Instant,
    duration_ms: f32,
}

impl AnimValue {
    pub fn settled(val: f32) -> Self {
        Self {
            from: val,
            to: val,
            start: Instant::now(),
            duration_ms: 0.0,
        }
    }

    pub fn trigger(from: f32, to: f32, duration_ms: f32) -> Self {
        Self {
            from,
            to,
            start: Instant::now(),
            duration_ms: duration_ms.max(0.0),
        }
    }

    pub fn set_target(&mut self, next: f32, duration_ms: f32) {
        let cur = self.current();
        if (next - self.to).abs() < 1e-4 {
            return;
        }
        self.from = cur;
        self.to = next;
        self.start = Instant::now();
        self.duration_ms = duration_ms.max(0.0);
    }

    #[inline]
    pub fn current(&self) -> f32 {
        self.sample(self.start.elapsed().as_secs_f32() * 1000.0)
    }

    #[inline]
    pub fn sample(&self, elapsed_ms: f32) -> f32 {
        if self.duration_ms <= 0.0 || elapsed_ms >= self.duration_ms {
            return self.to;
        }
        let t = ease_out_cubic(elapsed_ms / self.duration_ms);
        lerp(self.from, self.to, t)
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.duration_ms > 0.0 && (self.start.elapsed().as_secs_f32() * 1000.0) < self.duration_ms
    }

    #[inline]
    pub fn target(&self) -> f32 {
        self.to
    }
}

/// Smoothly interpolates highlighted window bounds in Window capture mode.
#[derive(Debug, Clone, Copy)]
pub struct RectTransition {
    from: RectF,
    to: RectF,
    start: Instant,
    duration_ms: f32,
}

impl RectTransition {
    pub fn snap(rect: RectF) -> Self {
        Self {
            from: rect,
            to: rect,
            start: Instant::now(),
            duration_ms: 0.0,
        }
    }

    pub fn retarget(&mut self, next: RectF, duration_ms: f32) {
        if (self.to.left - next.left).abs() < 0.5
            && (self.to.top - next.top).abs() < 0.5
            && (self.to.right - next.right).abs() < 0.5
            && (self.to.bottom - next.bottom).abs() < 0.5
        {
            return;
        }
        self.from = self.current();
        self.to = next;
        self.start = Instant::now();
        self.duration_ms = duration_ms.max(0.0);
    }

    #[inline]
    pub fn current(&self) -> RectF {
        if self.duration_ms <= 0.0 {
            return self.to;
        }
        let elapsed = self.start.elapsed().as_secs_f32() * 1000.0;
        if elapsed >= self.duration_ms {
            return self.to;
        }
        let t = ease_out_cubic(elapsed / self.duration_ms);
        lerp_rect_f(self.from, self.to, t)
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.duration_ms > 0.0 && (self.start.elapsed().as_secs_f32() * 1000.0) < self.duration_ms
    }
}

/// Returns the current primary display refresh rate in Hz (clamped to `[60, 360]`).
pub fn query_primary_refresh_hz() -> u32 {
    let mut dm = DEVMODEW::default();
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    let ok = unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut dm).as_bool() };
    if ok && dm.dmDisplayFrequency >= 30 && dm.dmDisplayFrequency <= 500 {
        dm.dmDisplayFrequency.clamp(60, 360)
    } else {
        120
    }
}

/// Recommended minimum interval between non-blocking interactive frames in microseconds.
pub fn frame_interval_us(refresh_hz: u32) -> u64 {
    let hz = refresh_hz.clamp(60, 360) as u64;
    1_000_000u64 / hz
}

/// Wraparound-safe filter for `GetMouseMovePointsEx` history entries.
/// Accepts only samples strictly after `prev_t` and at or before `msg_time` (within 500 ms).
#[inline]
pub fn should_accept_move_sample(sample_time: u32, prev_t: u32, msg_time: u32) -> bool {
    if sample_time == 0 {
        return false;
    }
    let after_prev = sample_time.wrapping_sub(prev_t) as i32;
    if after_prev <= 0 {
        return false;
    }
    let age_ms = msg_time.wrapping_sub(sample_time) as i32;
    (0..=500).contains(&age_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_out_cubic_is_monotonic_and_clamped() {
        assert_eq!(ease_out_cubic(-1.0), 0.0);
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert_eq!(ease_out_cubic(2.5), 1.0);
        assert!(ease_out_cubic(0.5) > 0.5, "ease-out must front-load progress");
        let mut prev = 0.0;
        for i in 1..=20 {
            let v = ease_out_cubic(i as f32 / 20.0);
            assert!(v >= prev && v <= 1.0);
            prev = v;
        }
    }

    #[test]
    fn anim_value_and_rect_transition_settle_cleanly() {
        let a = AnimValue::trigger(0.0, 1.0, 120.0);
        assert_eq!(a.sample(0.0), 0.0);
        assert!(a.sample(60.0) > 0.8);
        assert_eq!(a.sample(120.0), 1.0);
        assert_eq!(a.sample(500.0), 1.0);

        let mut rt = RectTransition::snap(RectF::new(0.0, 0.0, 100.0, 100.0));
        assert!(!rt.is_active());
        rt.retarget(RectF::new(200.0, 50.0, 400.0, 250.0), 110.0);
        assert!(rt.is_active());
        let mid = rt.current();
        assert!(mid.left >= 0.0 && mid.left <= 200.0);
    }

    #[test]
    fn refresh_hz_interval_covers_high_refresh_displays() {
        assert_eq!(frame_interval_us(60), 16_666);
        assert_eq!(frame_interval_us(120), 8_333);
        assert_eq!(frame_interval_us(240), 4_166);
    }

    #[test]
    fn move_sample_filter_rejects_pre_click_duplicates_stale_and_handles_wraparound() {
        // Normal window: prev=1000, msg=1020
        assert!(!should_accept_move_sample(999, 1000, 1020), "pre-click rejected");
        assert!(!should_accept_move_sample(1000, 1000, 1020), "duplicate rejected");
        assert!(should_accept_move_sample(1008, 1000, 1020), "intermediate accepted");
        assert!(should_accept_move_sample(1020, 1000, 1020), "current accepted");
        assert!(!should_accept_move_sample(1021, 1000, 1020), "future rejected");
        assert!(!should_accept_move_sample(0, 1000, 1020), "zero time rejected");
        // Stale > 500ms rejected
        assert!(!should_accept_move_sample(1100, 1000, 1700), "stale rejected");
        // Tick-count u32 wraparound across 0
        let prev = u32::MAX - 10;
        let sample = 5;
        let msg = 12;
        assert!(should_accept_move_sample(sample, prev, msg), "wraparound accepted");
        assert!(!should_accept_move_sample(prev.wrapping_sub(5), prev, msg), "pre-click wraparound rejected");
    }
}
