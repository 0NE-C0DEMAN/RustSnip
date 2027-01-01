use super::audio::{
    resample_and_mix_stereo_i16, AudioSource, WasapiCaptureStream, TARGET_SAMPLE_RATE,
};
use super::encoder::{verify_mp4_file, H264SinkWriter, MfGuard};
use super::types::{
    clamp_even_rect_in_bounds, PtsClock, RecordConfig, RecordStats, RecordVerifyReport,
    HNS_PER_MS, HNS_PER_SEC,
};
use crate::capture::{crop_frame, CaptureError, DxgiSession, FrameBuffer, RectI};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

const AUDIO_CHUNK_FRAMES: usize = 960; // 20 ms at 48 kHz
const AUDIO_CHUNK_HNS: i64 = (AUDIO_CHUNK_FRAMES as i64 * HNS_PER_SEC) / TARGET_SAMPLE_RATE as i64;

/// Lock-free handle shared with the floating Recording Pill UI thread.
#[derive(Clone)]
pub struct RecordingHandle {
    paused: Arc<AtomicBool>,
    stop_requested: Arc<AtomicBool>,
    mic_muted: Arc<AtomicBool>,
    system_muted: Arc<AtomicBool>,
    elapsed_ms: Arc<AtomicU64>,
    system_audio_available: Arc<AtomicBool>,
    mic_available: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
}

impl RecordingHandle {
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }

    pub fn toggle_paused(&self) -> bool {
        let next = !self.is_paused();
        self.set_paused(next);
        next
    }

    pub fn is_mic_muted(&self) -> bool {
        self.mic_muted.load(Ordering::Acquire)
    }

    pub fn toggle_mic_muted(&self) -> bool {
        let next = !self.is_mic_muted();
        self.mic_muted.store(next, Ordering::Release);
        next
    }

    pub fn is_system_muted(&self) -> bool {
        self.system_muted.load(Ordering::Acquire)
    }

    pub fn toggle_system_muted(&self) -> bool {
        let next = !self.is_system_muted();
        self.system_muted.store(next, Ordering::Release);
        next
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.elapsed_ms.load(Ordering::Acquire)
    }

    pub fn system_audio_available(&self) -> bool {
        self.system_audio_available.load(Ordering::Acquire)
    }

    pub fn mic_available(&self) -> bool {
        self.mic_available.load(Ordering::Acquire)
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    pub fn request_stop(&self) {
        self.stop_requested.store(true, Ordering::Release);
    }
}

/// Active native DXGI + Media Foundation H.264/AAC recording session running on a dedicated thread.
pub struct RecordingSession {
    handle: RecordingHandle,
    worker: Option<JoinHandle<Result<RecordStats, CaptureError>>>,
}

impl RecordingSession {
    pub fn start(cfg: RecordConfig) -> Result<Self, CaptureError> {
        let paused = Arc::new(AtomicBool::new(false));
        let stop_requested = Arc::new(AtomicBool::new(false));
        let mic_muted = Arc::new(AtomicBool::new(cfg.start_mic_muted));
        let system_muted = Arc::new(AtomicBool::new(cfg.start_system_muted));
        let elapsed_ms = Arc::new(AtomicU64::new(0));
        let system_audio_available = Arc::new(AtomicBool::new(false));
        let mic_available = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));

        let handle = RecordingHandle {
            paused: paused.clone(),
            stop_requested: stop_requested.clone(),
            mic_muted: mic_muted.clone(),
            system_muted: system_muted.clone(),
            elapsed_ms: elapsed_ms.clone(),
            system_audio_available: system_audio_available.clone(),
            mic_available: mic_available.clone(),
            finished: finished.clone(),
        };

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), CaptureError>>();
        let worker = std::thread::Builder::new()
            .name("rustsnip-recorder".into())
            .spawn(move || {
                let res = run_recording_loop(
                    cfg,
                    paused,
                    stop_requested,
                    mic_muted,
                    system_muted,
                    elapsed_ms,
                    system_audio_available,
                    mic_available,
                    ready_tx,
                );
                finished.store(true, Ordering::Release);
                res
            })
            .map_err(|e| CaptureError::Win32(format!("spawn recorder thread failed: {e}")))?;

        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                handle,
                worker: Some(worker),
            }),
            Ok(Err(e)) => {
                let _ = worker.join();
                Err(e)
            }
            Err(_) => {
                handle.request_stop();
                let _ = worker.join();
                Err(CaptureError::Win32("recorder startup timed out".into()))
            }
        }
    }

    pub fn handle(&self) -> RecordingHandle {
        self.handle.clone()
    }

    pub fn finish(mut self) -> Result<RecordStats, CaptureError> {
        self.handle.request_stop();
        if let Some(jh) = self.worker.take() {
            jh.join()
                .map_err(|_| CaptureError::Win32("recorder thread panicked".into()))?
        } else {
            Err(CaptureError::Win32("recorder already finalized".into()))
        }
    }
}

impl Drop for RecordingSession {
    fn drop(&mut self) {
        self.handle.request_stop();
        if let Some(jh) = self.worker.take() {
            let _ = jh.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_recording_loop(
    cfg: RecordConfig,
    paused: Arc<AtomicBool>,
    stop_requested: Arc<AtomicBool>,
    mic_muted: Arc<AtomicBool>,
    system_muted: Arc<AtomicBool>,
    elapsed_ms: Arc<AtomicU64>,
    sys_avail_out: Arc<AtomicBool>,
    mic_avail_out: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::Sender<Result<(), CaptureError>>,
) -> Result<RecordStats, CaptureError> {
    let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let res = (|| -> Result<RecordStats, CaptureError> {
        let _mf = MfGuard::startup()?;
        let mut dxgi = DxgiSession::prewarm()?;
        let vb = dxgi.virtual_bounds();
        let region = clamp_even_rect_in_bounds(cfg.region, vb)?;
        let out_w = region.width() as u32;
        let out_h = region.height() as u32;
        let mut eff_cfg = cfg.clone();
        eff_cfg.region = region;

        // Open WASAPI audio streams (gracefully falling back to video-only if none available).
        let sys_stream = if eff_cfg.capture_system_audio {
            WasapiCaptureStream::try_start(
                AudioSource::SystemLoopback,
                system_muted.clone(),
                paused.clone(),
            )
        } else {
            None
        };
        let mic_stream = if eff_cfg.capture_mic {
            WasapiCaptureStream::try_start(
                AudioSource::Microphone,
                mic_muted.clone(),
                paused.clone(),
            )
        } else {
            None
        };
        let has_sys = sys_stream.is_some();
        let has_mic = mic_stream.is_some();
        sys_avail_out.store(has_sys, Ordering::Release);
        mic_avail_out.store(has_mic, Ordering::Release);
        let enable_audio = has_sys || has_mic;

        let mut writer = match H264SinkWriter::create(&eff_cfg, enable_audio) {
            Ok(w) => w,
            Err(_audio_err) if enable_audio => {
                // Retry video-only if AAC encoder MFT is unavailable on this machine.
                H264SinkWriter::create(&eff_cfg, false)?
            }
            Err(e) => return Err(e),
        };
        let hw_requested = writer.hardware_transforms_requested;
        let has_audio_stream = writer.has_audio_stream();

        let (mut full_frame, _) = dxgi.freeze_desktop()?;
        let fps = eff_cfg.fps.max(1);
        let frame_interval_hns = HNS_PER_SEC / fps as i64;
        let frame_interval_dur = Duration::from_nanos((frame_interval_hns * 100) as u64);

        // Discard pre-recording WASAPI samples captured during MFT/DXGI startup so t=0 stays lip-synced.
        if let Some(s) = sys_stream.as_ref() {
            s.clear();
        }
        if let Some(m) = mic_stream.as_ref() {
            m.clear();
        }

        let wall_start = Instant::now();
        let mut clock = PtsClock::start(0);
        let mut video_frames = 0u64;
        let mut audio_frames_48k = 0u64;
        let mut next_frame_due = wall_start;
        let mut crop_buf = FrameBuffer::new(out_w, out_h, region.left, region.top);

        let _ = ready_tx.send(Ok(()));

        let mut loop_err: Option<CaptureError> = None;
        while !stop_requested.load(Ordering::Acquire) {
            let now_hns = (wall_start.elapsed().as_nanos() / 100) as i64;
            let want_pause = paused.load(Ordering::Acquire);

            if want_pause && !clock.is_paused() {
                clock.pause(now_hns);
                if let Some(s) = sys_stream.as_ref() {
                    s.clear();
                }
                if let Some(m) = mic_stream.as_ref() {
                    m.clear();
                }
            } else if !want_pause && clock.is_paused() {
                clock.resume(now_hns);
                if let Some(s) = sys_stream.as_ref() {
                    s.clear();
                }
                if let Some(m) = mic_stream.as_ref() {
                    m.clear();
                }
                next_frame_due = Instant::now();
            }

            let active_hns = clock.active_hns(now_hns);
            elapsed_ms.store((active_hns / HNS_PER_MS).max(0) as u64, Ordering::Release);

            if clock.is_paused() {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }

            // Capture and encode next video frame on cadence.
            let now_inst = Instant::now();
            if now_inst >= next_frame_due {
                let _ = dxgi.freeze_desktop_into(&mut full_frame);
                let frame_slice = if region == full_frame.bounds() {
                    &full_frame
                } else {
                    match crop_frame_into(&full_frame, region, &mut crop_buf) {
                        Ok(()) => &crop_buf,
                        Err(e) => {
                            loop_err = Some(e);
                            break;
                        }
                    }
                };
                let pts = clock.next_monotonic_pts(
                    (wall_start.elapsed().as_nanos() / 100) as i64,
                    frame_interval_hns / 4,
                );
                if let Err(e) = writer.write_video_frame_bgra(
                    &frame_slice.pixels,
                    frame_slice.width as usize,
                    frame_slice.height as usize,
                    pts,
                    frame_interval_hns,
                ) {
                    loop_err = Some(e);
                    break;
                }
                video_frames += 1;
                next_frame_due += frame_interval_dur;
                if next_frame_due < Instant::now() {
                    next_frame_due = Instant::now() + frame_interval_dur;
                }
            }

            // Emit aligned 20 ms AAC chunks synced to active PTS clock (zero drift on silent desktop).
            if has_audio_stream {
                let target_audio_frames = ((active_hns as i128 * TARGET_SAMPLE_RATE as i128)
                    / HNS_PER_SEC as i128) as u64;
                let s_muted = system_muted.load(Ordering::Acquire);
                let m_muted = mic_muted.load(Ordering::Acquire);
                while audio_frames_48k + (AUDIO_CHUNK_FRAMES as u64) <= target_audio_frames {
                    let sys_pcm = sys_stream
                        .as_ref()
                        .map(|s| s.drain_stereo(AUDIO_CHUNK_FRAMES))
                        .unwrap_or_default();
                    let mic_pcm = mic_stream
                        .as_ref()
                        .map(|m| m.drain_stereo(AUDIO_CHUNK_FRAMES))
                        .unwrap_or_default();
                    let mixed = resample_and_mix_stereo_i16(
                        &sys_pcm,
                        &mic_pcm,
                        s_muted,
                        m_muted,
                        AUDIO_CHUNK_FRAMES,
                    );
                    let a_pts = ((audio_frames_48k as i128 * HNS_PER_SEC as i128)
                        / TARGET_SAMPLE_RATE as i128) as i64;
                    if let Err(e) = writer.write_audio_pcm_i16(&mixed, a_pts, AUDIO_CHUNK_HNS) {
                        loop_err = Some(e);
                        break;
                    }
                    audio_frames_48k += AUDIO_CHUNK_FRAMES as u64;
                }
                if loop_err.is_some() {
                    break;
                }
            }

            let wait = next_frame_due
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(8));
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
        }

        // Flush final clock & always finalize if at least one video frame was written (otherwise remove partial file).
        let end_hns = (wall_start.elapsed().as_nanos() / 100) as i64;
        if clock.is_paused() {
            clock.resume(end_hns);
        }
        let active_end_hns = clock.active_hns(end_hns);
        elapsed_ms.store((active_end_hns / HNS_PER_MS).max(0) as u64, Ordering::Release);

        drop(sys_stream);
        drop(mic_stream);
        if video_frames > 0 {
            let fin_res = writer.finalize();
            if let Some(err) = loop_err {
                return Err(err);
            }
            fin_res?;
        } else {
            drop(writer);
            let _ = std::fs::remove_file(&eff_cfg.output_path);
            return Err(loop_err.unwrap_or_else(|| {
                CaptureError::Win32("recording stopped before any video frame was captured".into())
            }));
        }

        let file_bytes = std::fs::metadata(&eff_cfg.output_path)
            .map(|m| m.len())
            .unwrap_or(0);

        Ok(RecordStats {
            output_path: eff_cfg.output_path,
            duration_ms: (active_end_hns / HNS_PER_MS).max(0) as u64,
            wall_duration_ms: (end_hns / HNS_PER_MS).max(0) as u64,
            paused_ms: (clock.total_paused_hns(end_hns) / HNS_PER_MS).max(0) as u64,
            video_frames,
            audio_frames_48k,
            width: out_w,
            height: out_h,
            file_bytes,
            hardware_transforms_requested: hw_requested,
            has_audio_stream,
            system_audio_available: has_sys,
            mic_available: has_mic,
        })
    })();

    if let Err(ref e) = res {
        let _ = ready_tx.send(Err(CaptureError::Win32(e.to_string())));
    }
    if com_ok {
        unsafe { CoUninitialize() };
    }
    res
}

fn crop_frame_into(
    src: &FrameBuffer,
    region: RectI,
    dst: &mut FrameBuffer,
) -> Result<(), CaptureError> {
    let rw = region.width() as usize;
    let rh = region.height() as usize;
    if dst.width as usize != rw || dst.height as usize != rh {
        *dst = crop_frame(src, region)?;
        return Ok(());
    }
    let sx0 = (region.left - src.origin_x).max(0) as usize;
    let sy0 = (region.top - src.origin_y).max(0) as usize;
    if sx0 + rw > src.width as usize || sy0 + rh > src.height as usize {
        return Err(CaptureError::InvalidRegion);
    }
    let src_stride = src.width as usize * 4;
    let dst_stride = rw * 4;
    for y in 0..rh {
        let s_off = (sy0 + y) * src_stride + sx0 * 4;
        let d_off = y * dst_stride;
        dst.pixels[d_off..d_off + dst_stride].copy_from_slice(&src.pixels[s_off..s_off + dst_stride]);
    }
    dst.origin_x = region.left;
    dst.origin_y = region.top;
    Ok(())
}

/// Runs the live end-to-end 5-second region recording self-test with a 1-second Pause/Resume cycle,
/// then verifies MP4 container boxes (`ftyp`/`moov`/`avc1`) and Media Foundation decode-back.
pub fn run_record_self_test(out_path: &Path) -> Result<RecordVerifyReport, CaptureError> {
    let dxgi = DxgiSession::prewarm()?;
    let vb = dxgi.virtual_bounds();
    // Deliberately use odd origin/size inputs to verify even-dimension H.264 clamping in production.
    let raw_region = RectI::from_xywh(
        vb.left + 81,
        vb.top + 81,
        (vb.width() / 2).clamp(320, 961),
        (vb.height() / 2).clamp(240, 541),
    );
    drop(dxgi);

    let cfg = RecordConfig::new(raw_region, out_path.to_path_buf());
    let session = RecordingSession::start(cfg)?;
    let handle = session.handle();

    // 2.0s recording -> 1.0s pause -> 2.0s recording = ~5.0s wall, ~4.0s active media.
    std::thread::sleep(Duration::from_millis(2000));
    handle.set_paused(true);
    std::thread::sleep(Duration::from_millis(1000));
    handle.set_paused(false);
    std::thread::sleep(Duration::from_millis(2000));

    let stats = session.finish()?;
    let mut report = verify_mp4_file(&stats.output_path)?;
    if report.decode_error.is_none() && (report.width != stats.width || report.height != stats.height) {
        report.decode_error = Some(format!(
            "decoded dimensions {}x{} do not match encoded {}x{}",
            report.width, report.height, stats.width, stats.height
        ));
    }
    report.encoded_video_frames = stats.video_frames;
    report.encoded_audio_frames_48k = stats.audio_frames_48k;
    report.duration_ms = stats.duration_ms;
    report.wall_duration_ms = stats.wall_duration_ms;
    report.paused_ms = stats.paused_ms;
    report.hardware_transforms_requested = stats.hardware_transforms_requested;
    report.has_audio_stream = stats.has_audio_stream;
    report.system_audio_available = stats.system_audio_available;
    report.mic_available = stats.mic_available;
    Ok(report)
}
