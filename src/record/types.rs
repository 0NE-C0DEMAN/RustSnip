use crate::capture::{CaptureError, RectI};
use std::path::PathBuf;

pub const DEFAULT_FPS: u32 = 30;
pub const HNS_PER_SEC: i64 = 10_000_000;
pub const HNS_PER_MS: i64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordState {
    Idle,
    Countdown(u8),
    Recording,
    Paused,
    Finalizing,
    Stopped,
}

#[derive(Debug, Clone)]
pub struct RecordConfig {
    pub region: RectI,
    pub fps: u32,
    pub video_bitrate_bps: u32,
    pub audio_bitrate_bps: u32,
    pub capture_system_audio: bool,
    pub capture_mic: bool,
    pub start_system_muted: bool,
    pub start_mic_muted: bool,
    pub output_path: PathBuf,
}

impl RecordConfig {
    pub fn new(region: RectI, output_path: PathBuf) -> Self {
        let even = clamp_even_dimensions(region);
        let fps = DEFAULT_FPS;
        let bitrate = compute_video_bitrate(even.width().max(2) as u32, even.height().max(2) as u32, fps);
        Self {
            region: even,
            fps,
            video_bitrate_bps: bitrate,
            audio_bitrate_bps: 192_000,
            capture_system_audio: true,
            capture_mic: true,
            start_system_muted: false,
            start_mic_muted: false,
            output_path,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RecordStats {
    pub output_path: PathBuf,
    pub duration_ms: u64,
    pub wall_duration_ms: u64,
    pub paused_ms: u64,
    pub video_frames: u64,
    pub audio_frames_48k: u64,
    pub width: u32,
    pub height: u32,
    pub file_bytes: u64,
    pub hardware_transforms_requested: bool,
    pub has_audio_stream: bool,
    pub system_audio_available: bool,
    pub mic_available: bool,
}

#[derive(Debug, Clone)]
pub struct RecordVerifyReport {
    pub output_path: String,
    pub file_bytes: u64,
    pub width: u32,
    pub height: u32,
    pub encoded_video_frames: u64,
    pub encoded_audio_frames_48k: u64,
    pub duration_ms: u64,
    pub wall_duration_ms: u64,
    pub paused_ms: u64,
    pub hardware_transforms_requested: bool,
    pub has_audio_stream: bool,
    pub system_audio_available: bool,
    pub mic_available: bool,
    pub has_ftyp: bool,
    pub has_moov: bool,
    pub has_avc1: bool,
    pub has_mp4a: bool,
    pub decoded_video_frames: u64,
    pub decoded_non_black_frames: u64,
    pub first_pts_ms: f64,
    pub last_pts_ms: f64,
    pub max_pts_step_ms: f64,
    pub monotonic_timestamps: bool,
    pub sample_non_black_pixels: String,
    pub decode_error: Option<String>,
}

/// Computes a sensible H.264 average bitrate (bps) scaled by area and framerate.
pub fn compute_video_bitrate(width: u32, height: u32, fps: u32) -> u32 {
    let pixels_per_sec = (width as u64)
        .saturating_mul(height as u64)
        .saturating_mul(fps.max(1) as u64);
    // ~0.12 bits per pixel yields crisp UI text without bloated MP4 files.
    let raw = (pixels_per_sec * 12) / 100;
    raw.clamp(1_500_000, 16_000_000) as u32
}

/// Clamps width and height to even positive integers (>= 2) required for H.264 YUV420 (NV12).
pub fn clamp_even_dimensions(rect: RectI) -> RectI {
    let w = (rect.width().max(2)) & !1;
    let h = (rect.height().max(2)) & !1;
    RectI::from_xywh(rect.left, rect.top, w.max(2), h.max(2))
}

/// Intersects `rect` with `bounds` and clamps width & height to even integers >= 2.
pub fn clamp_even_rect_in_bounds(rect: RectI, bounds: RectI) -> Result<RectI, CaptureError> {
    let clipped = rect.intersect(bounds);
    if clipped.width() < 2 || clipped.height() < 2 {
        return Err(CaptureError::InvalidRegion);
    }
    let w = (clipped.width() & !1).max(2);
    let h = (clipped.height() & !1).max(2);
    Ok(RectI::from_xywh(clipped.left, clipped.top, w, h))
}

/// Formats elapsed milliseconds as tabular `MM:SS` (or `H:MM:SS` for recordings >= 1 hour).
pub fn format_mmss(elapsed_ms: u64) -> String {
    let total_secs = elapsed_ms / 1000;
    let hrs = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hrs > 0 {
        format!("{hrs}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

/// Default Windows screen recordings directory (`%USERPROFILE%\Videos\Screen Recordings`).
pub fn default_recordings_dir() -> PathBuf {
    let base = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Videos").join("Screen Recordings")
}

/// Converts Unix epoch seconds into a sortable `RustSnip_Recording_YYYYMMDD_HHMMSS.mp4` filename
/// using Howard Hinnant's civil-from-days algorithm (zero external date crates).
pub fn generate_recording_filename(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let sod = unix_secs % 86_400;
    let hour = sod / 3600;
    let min = (sod % 3600) / 60;
    let sec = sod % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!("RustSnip_Recording_{year:04}{m:02}{d:02}_{hour:02}{min:02}{sec:02}.mp4")
}

/// Monotonic Pause/Resume PTS clock measured in Media Foundation 100-nanosecond (HNS) units.
/// Paused intervals are subtracted cleanly so output timestamps have zero frozen gaps or drift.
#[derive(Debug, Clone)]
pub struct PtsClock {
    start_hns: i64,
    pause_started_hns: Option<i64>,
    accumulated_pause_hns: i64,
    last_emitted_hns: i64,
}

impl PtsClock {
    pub fn start(now_hns: i64) -> Self {
        Self {
            start_hns: now_hns,
            pause_started_hns: None,
            accumulated_pause_hns: 0,
            last_emitted_hns: -1,
        }
    }

    pub fn is_paused(&self) -> bool {
        self.pause_started_hns.is_some()
    }

    pub fn pause(&mut self, now_hns: i64) {
        if self.pause_started_hns.is_none() {
            self.pause_started_hns = Some(now_hns.max(self.start_hns));
        }
    }

    pub fn resume(&mut self, now_hns: i64) {
        if let Some(p_start) = self.pause_started_hns.take() {
            let delta = (now_hns - p_start).max(0);
            self.accumulated_pause_hns = self.accumulated_pause_hns.saturating_add(delta);
        }
    }

    /// Raw active duration in HNS excluding all completed and in-progress pause intervals.
    pub fn active_hns(&self, now_hns: i64) -> i64 {
        let effective_now = self.pause_started_hns.unwrap_or(now_hns);
        (effective_now - self.start_hns - self.accumulated_pause_hns).max(0)
    }

    /// Returns a strictly monotonic PTS in HNS (at least `last_emitted_hns + min_step_hns` when active).
    pub fn next_monotonic_pts(&mut self, now_hns: i64, min_step_hns: i64) -> i64 {
        let raw = self.active_hns(now_hns);
        let pts = if self.last_emitted_hns < 0 {
            raw
        } else {
            raw.max(self.last_emitted_hns.saturating_add(min_step_hns.max(1)))
        };
        self.last_emitted_hns = pts;
        pts
    }

    pub fn total_paused_hns(&self, now_hns: i64) -> i64 {
        let open_pause = self
            .pause_started_hns
            .map(|p| (now_hns - p).max(0))
            .unwrap_or(0);
        self.accumulated_pause_hns.saturating_add(open_pause)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_odd_dimensions_to_even_h264_bounds() {
        let odd = RectI::from_xywh(101, 55, 841, 521);
        let even = clamp_even_dimensions(odd);
        assert_eq!(even.left, 101);
        assert_eq!(even.top, 55);
        assert_eq!(even.width(), 840);
        assert_eq!(even.height(), 520);

        let tiny = RectI::from_xywh(0, 0, 1, 1);
        let clamped = clamp_even_dimensions(tiny);
        assert_eq!(clamped.width(), 2);
        assert_eq!(clamped.height(), 2);

        let bounds = RectI::from_xywh(0, 0, 1920, 1080);
        let clipped = clamp_even_rect_in_bounds(RectI::from_xywh(1900, 1050, 50, 50), bounds)
            .expect("clip succeeds");
        assert_eq!(clipped.width(), 20);
        assert_eq!(clipped.height(), 30);
        assert!(clamp_even_rect_in_bounds(RectI::from_xywh(2000, 0, 10, 10), bounds).is_err());
    }

    #[test]
    fn pts_clock_subtracts_paused_intervals_monotonically() {
        let mut clock = PtsClock::start(1_000_000);
        let p0 = clock.next_monotonic_pts(1_000_000, 10_000);
        assert_eq!(p0, 0);
        let p1 = clock.next_monotonic_pts(10_000_000 + 1_000_000, 10_000);
        assert_eq!(p1, 10_000_000); // 1.0s

        // Pause for 5.0 seconds.
        clock.pause(11_000_000);
        assert!(clock.is_paused());
        assert_eq!(clock.active_hns(41_000_000), 10_000_000);
        assert_eq!(clock.total_paused_hns(41_000_000), 30_000_000);
        clock.resume(61_000_000);
        assert!(!clock.is_paused());
        assert_eq!(clock.total_paused_hns(61_000_000), 50_000_000);

        // Immediately after resume, active PTS stays right at ~1.0s + 33.3ms (zero 5s jump!).
        let p2 = clock.next_monotonic_pts(61_333_333, 10_000);
        assert!((p2 - 10_333_333).abs() <= 1, "got {p2}");
        assert!(p2 > p1);
    }

    #[test]
    fn formats_mmss_and_recording_filenames() {
        assert_eq!(format_mmss(0), "00:00");
        assert_eq!(format_mmss(14_999), "00:14");
        assert_eq!(format_mmss(65_000), "01:05");
        assert_eq!(format_mmss(3_661_000), "1:01:01");

        // 2027-01-01 08:30:45 UTC = 1798792245
        assert_eq!(
            generate_recording_filename(1_798_792_245),
            "RustSnip_Recording_20270101_083045.mp4"
        );
    }
}
