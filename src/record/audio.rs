use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use windows::core::GUID;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

pub const TARGET_SAMPLE_RATE: u32 = 48_000;
pub const TARGET_CHANNELS: u16 = 2;
/// Bounded audio ring capacity: 0.5s of stereo f32 samples (48_000 floats = 192 KB).
const MAX_RING_SAMPLES: usize = TARGET_SAMPLE_RATE as usize * TARGET_CHANNELS as usize / 2;

const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;

const KSDATAFORMAT_SUBTYPE_PCM_GUID: GUID =
    GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSource {
    SystemLoopback,
    Microphone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSampleFormat {
    Pcm16,
    Pcm24,
    Pcm32,
    Float32,
}

/// Decodes arbitrary PCM/IEEE-float multi-channel audio frames into interleaved stereo `f32` (`[-1, 1]`).
pub fn pcm_bytes_to_stereo_f32(
    bytes: &[u8],
    channels: usize,
    sample_format: AudioSampleFormat,
    silent: bool,
) -> Vec<f32> {
    if channels == 0 {
        return Vec::new();
    }
    let bytes_per_sample = match sample_format {
        AudioSampleFormat::Pcm16 => 2,
        AudioSampleFormat::Pcm24 => 3,
        AudioSampleFormat::Pcm32 | AudioSampleFormat::Float32 => 4,
    };
    let frame_stride = channels * bytes_per_sample;
    let frames = bytes.len() / frame_stride;
    if silent {
        return vec![0.0f32; frames * 2];
    }

    let read_sample = |off: usize| -> f32 {
        match sample_format {
            AudioSampleFormat::Pcm16 => {
                let s = i16::from_le_bytes([bytes[off], bytes[off + 1]]);
                s as f32 / 32768.0
            }
            AudioSampleFormat::Pcm24 => {
                let raw = ((bytes[off] as i32)
                    | ((bytes[off + 1] as i32) << 8)
                    | ((bytes[off + 2] as i32) << 16))
                    << 8
                    >> 8;
                raw as f32 / 8_388_608.0
            }
            AudioSampleFormat::Pcm32 => {
                let s = i32::from_le_bytes([
                    bytes[off],
                    bytes[off + 1],
                    bytes[off + 2],
                    bytes[off + 3],
                ]);
                s as f32 / 2_147_483_648.0
            }
            AudioSampleFormat::Float32 => {
                let v = f32::from_le_bytes([
                    bytes[off],
                    bytes[off + 1],
                    bytes[off + 2],
                    bytes[off + 3],
                ]);
                if v.is_finite() {
                    v
                } else {
                    0.0
                }
            }
        }
    };

    let mut out = Vec::with_capacity(frames * 2);
    for f in 0..frames {
        let base = f * frame_stride;
        let (l, r) = if channels == 1 {
            let m = read_sample(base);
            (m, m)
        } else {
            let l0 = read_sample(base);
            let r0 = read_sample(base + bytes_per_sample);
            if channels > 2 {
                // Fold remaining channels gently (center/surround downmix) without NaN/Inf.
                let mut extra = 0.0f32;
                for c in 2..channels {
                    extra += read_sample(base + c * bytes_per_sample);
                }
                let fold = extra * (0.25 / (channels - 2) as f32);
                (l0 + fold, r0 + fold)
            } else {
                (l0, r0)
            }
        };
        out.push(l);
        out.push(r);
    }
    out
}

/// Scoped RAII guard balancing `CoInitializeEx`/`CoUninitialize` strictly on `hr.is_ok()`.
struct ComGuard(bool);
impl ComGuard {
    fn init_mta() -> Self {
        let ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        Self(ok)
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

/// Stateful linear stereo resampler preserving fractional phase and trailing sample across packets.
pub struct StereoResampler {
    src_rate: u32,
    dst_rate: u32,
    phase: f64,
    prev_frame: [f32; 2],
    has_prev: bool,
}

impl StereoResampler {
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        Self {
            src_rate,
            dst_rate,
            phase: 0.0,
            prev_frame: [0.0, 0.0],
            has_prev: false,
        }
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.prev_frame = [0.0, 0.0];
        self.has_prev = false;
    }

    pub fn push_stereo(&mut self, src: &[f32]) -> Vec<f32> {
        let src_frames = src.len() / 2;
        if src_frames == 0 || self.src_rate == 0 || self.dst_rate == 0 {
            return Vec::new();
        }
        if self.src_rate == self.dst_rate {
            self.prev_frame = [src[(src_frames - 1) * 2], src[(src_frames - 1) * 2 + 1]];
            self.has_prev = true;
            return src.to_vec();
        }
        let step = self.src_rate as f64 / self.dst_rate as f64;
        let est = ((src_frames as f64 / step) + 2.0) as usize;
        let mut out = Vec::with_capacity(est * 2);

        let sample_at = |idx: isize| -> [f32; 2] {
            if idx < 0 {
                if self.has_prev {
                    self.prev_frame
                } else {
                    [src[0], src[1]]
                }
            } else {
                let u = (idx as usize).min(src_frames - 1);
                [src[u * 2], src[u * 2 + 1]]
            }
        };

        while self.phase < src_frames as f64 {
            let idx = self.phase.floor() as isize;
            let frac = (self.phase - idx as f64) as f32;
            let a = sample_at(idx - 1);
            let b = sample_at(idx);
            out.push(a[0] * (1.0 - frac) + b[0] * frac);
            out.push(a[1] * (1.0 - frac) + b[1] * frac);
            self.phase += step;
        }
        self.phase -= src_frames as f64;
        self.prev_frame = [src[(src_frames - 1) * 2], src[(src_frames - 1) * 2 + 1]];
        self.has_prev = true;
        out
    }
}

/// Linearly resamples interleaved stereo `f32` from `src_rate` to `dst_rate`.
pub fn resample_stereo_linear(src: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    let mut r = StereoResampler::new(src_rate, dst_rate);
    r.push_stereo(src)
}

/// Mixes system + mic interleaved stereo `f32` streams into `out_samples` interleaved `i16` values
/// with real-time mute zeroing and hard clipping to `[-1.0, 1.0]`.
pub fn resample_and_mix_stereo_i16(
    sys_stereo: &[f32],
    mic_stereo: &[f32],
    sys_muted: bool,
    mic_muted: bool,
    out_frames: usize,
) -> Vec<i16> {
    let mut out = Vec::with_capacity(out_frames * 2);
    for i in 0..(out_frames * 2) {
        let s = if sys_muted {
            0.0
        } else {
            sys_stereo.get(i).copied().unwrap_or(0.0)
        };
        let m = if mic_muted {
            0.0
        } else {
            mic_stereo.get(i).copied().unwrap_or(0.0)
        };
        let mixed = if s.is_finite() { s } else { 0.0 } + if m.is_finite() { m } else { 0.0 };
        let clamped = mixed.clamp(-1.0, 1.0);
        let q = (clamped * 32767.0).round() as i16;
        out.push(q);
    }
    out
}

fn parse_wave_format(pwfx: *const WAVEFORMATEX) -> Option<(u32, usize, AudioSampleFormat)> {
    if pwfx.is_null() {
        return None;
    }
    unsafe {
        let wf = &*pwfx;
        let rate = wf.nSamplesPerSec;
        let channels = wf.nChannels as usize;
        let bits = wf.wBitsPerSample;
        if rate == 0 || channels == 0 {
            return None;
        }
        let fmt = if wf.wFormatTag == WAVE_FORMAT_PCM as u16 {
            match bits {
                16 => AudioSampleFormat::Pcm16,
                24 => AudioSampleFormat::Pcm24,
                32 => AudioSampleFormat::Pcm32,
                _ => return None,
            }
        } else if wf.wFormatTag == WAVE_FORMAT_IEEE_FLOAT_TAG && bits == 32 {
            AudioSampleFormat::Float32
        } else if wf.wFormatTag == WAVE_FORMAT_EXTENSIBLE_TAG
            && wf.cbSize >= 22
        {
            let ext = &*(pwfx as *const WAVEFORMATEXTENSIBLE);
            let sub = ext.SubFormat;
            if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID && bits == 32 {
                AudioSampleFormat::Float32
            } else if sub == KSDATAFORMAT_SUBTYPE_PCM_GUID {
                match bits {
                    16 => AudioSampleFormat::Pcm16,
                    24 => AudioSampleFormat::Pcm24,
                    32 => AudioSampleFormat::Pcm32,
                    _ => return None,
                }
            } else {
                return None;
            }
        } else {
            return None;
        };
        Some((rate, channels, fmt))
    }
}

struct CoTaskMemGuard(*mut core::ffi::c_void);
impl Drop for CoTaskMemGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0)) };
        }
    }
}

/// Live WASAPI audio capture stream pumping resampled 48 kHz stereo `f32` samples into a bounded ring.
pub struct WasapiCaptureStream {
    source: AudioSource,
    ring: Arc<Mutex<VecDeque<f32>>>,
    muted: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl WasapiCaptureStream {
    /// Attempts to open and start a live WASAPI stream. Returns `None` gracefully if no audio device
    /// is available or initialization fails (allowing video-only recording fallback).
    pub fn try_start(
        source: AudioSource,
        muted: Arc<AtomicBool>,
        paused: Arc<AtomicBool>,
    ) -> Option<Self> {
        let ring = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_RING_SAMPLES / 2)));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();

        let ring_w = ring.clone();
        let muted_w = muted.clone();
        let paused_w = paused.clone();
        let stop_w = stop.clone();

        let worker = std::thread::Builder::new()
            .name(match source {
                AudioSource::SystemLoopback => "rustsnip-wasapi-loopback".into(),
                AudioSource::Microphone => "rustsnip-wasapi-mic".into(),
            })
            .spawn(move || {
                run_wasapi_worker(source, ring_w, muted_w, paused_w, stop_w, ready_tx);
            })
            .ok()?;

        match ready_rx.recv_timeout(std::time::Duration::from_millis(1200)) {
            Ok(true) => Some(Self {
                source,
                ring,
                muted,
                paused,
                stop,
                worker: Some(worker),
            }),
            _ => {
                stop.store(true, Ordering::Release);
                let _ = worker.join();
                None
            }
        }
    }

    pub fn source(&self) -> AudioSource {
        self.source
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Release);
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
        if paused {
            self.clear();
        }
    }

    pub fn clear(&self) {
        if let Ok(mut q) = self.ring.lock() {
            q.clear();
        }
    }

    /// Pulls up to `frames * 2` interleaved stereo `f32` samples from the ring buffer.
    pub fn drain_stereo(&self, frames: usize) -> Vec<f32> {
        let needed = frames * 2;
        let mut out = Vec::with_capacity(needed);
        if let Ok(mut q) = self.ring.lock() {
            let take = needed.min(q.len());
            for _ in 0..take {
                if let Some(v) = q.pop_front() {
                    out.push(v);
                }
            }
        }
        out
    }
}

impl Drop for WasapiCaptureStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(jh) = self.worker.take() {
            let _ = jh.join();
        }
    }
}

fn run_wasapi_worker(
    source: AudioSource,
    ring: Arc<Mutex<VecDeque<f32>>>,
    muted: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::Sender<bool>,
) {
    // Declared FIRST so capture_client & audio_client drop cleanly (LIFO) before CoUninitialize().
    let _com = ComGuard::init_mta();

    let setup = unsafe {
        let enumerator: Result<IMMDeviceEnumerator, _> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL);
        enumerator.and_then(|en| {
            let flow = match source {
                AudioSource::SystemLoopback => eRender,
                AudioSource::Microphone => eCapture,
            };
            let device = en.GetDefaultAudioEndpoint(flow, eConsole)?;
            let audio_client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let pwfx = audio_client.GetMixFormat()?;
            let _fmt_guard = CoTaskMemGuard(pwfx as *mut _);
            let Some((rate, channels, sample_fmt)) = parse_wave_format(pwfx) else {
                return Err(windows::core::Error::from_hresult(windows::core::HRESULT(-2147467259)));
            };
            let flags = match source {
                AudioSource::SystemLoopback => AUDCLNT_STREAMFLAGS_LOOPBACK,
                AudioSource::Microphone => 0,
            };
            // 100 ms shared buffer (1_000_000 HNS).
            audio_client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                1_000_000,
                0,
                pwfx,
                None,
            )?;
            let capture_client: IAudioCaptureClient = audio_client.GetService()?;
            audio_client.Start()?;
            Ok((audio_client, capture_client, rate, channels, sample_fmt))
        })
    };

    let Ok((audio_client, capture_client, rate, channels, sample_fmt)) = setup else {
        let _ = ready_tx.send(false);
        return;
    };

    let _ = ready_tx.send(true);
    let mut resampler = StereoResampler::new(rate, TARGET_SAMPLE_RATE);
    let bytes_per_frame = channels
        * match sample_fmt {
            AudioSampleFormat::Pcm16 => 2,
            AudioSampleFormat::Pcm24 => 3,
            AudioSampleFormat::Pcm32 | AudioSampleFormat::Float32 => 4,
        };

    while !stop.load(Ordering::Acquire) {
        unsafe {
            let mut next_pkt = capture_client.GetNextPacketSize().unwrap_or(0);
            if next_pkt == 0 {
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            }
            while next_pkt > 0 && !stop.load(Ordering::Acquire) {
                let mut data_ptr = std::ptr::null_mut();
                let mut frames_avail = 0u32;
                let mut flags = 0u32;
                if capture_client
                    .GetBuffer(&mut data_ptr, &mut frames_avail, &mut flags, None, None)
                    .is_err()
                {
                    break;
                }
                let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0;
                let is_muted = muted.load(Ordering::Acquire);
                let is_paused = paused.load(Ordering::Acquire);

                if is_paused {
                    resampler.reset();
                } else if frames_avail > 0 {
                    let stereo = if is_muted || is_silent || data_ptr.is_null() {
                        resampler.reset();
                        let out_frames = ((frames_avail as f64) * (TARGET_SAMPLE_RATE as f64 / rate as f64))
                            .round()
                            .max(1.0) as usize;
                        vec![0.0f32; out_frames * 2]
                    } else {
                        let byte_len = frames_avail as usize * bytes_per_frame;
                        let slice = std::slice::from_raw_parts(data_ptr, byte_len);
                        let raw_stereo = pcm_bytes_to_stereo_f32(slice, channels, sample_fmt, false);
                        resampler.push_stereo(&raw_stereo)
                    };
                    if let Ok(mut q) = ring.lock() {
                        for v in stereo {
                            if q.len() >= MAX_RING_SAMPLES {
                                q.pop_front();
                            }
                            q.push_back(v);
                        }
                    }
                }
                let _ = capture_client.ReleaseBuffer(frames_avail);
                next_pkt = capture_client.GetNextPacketSize().unwrap_or(0);
            }
        }
    }

    unsafe {
        let _ = audio_client.Stop();
    }
    drop(capture_client);
    drop(audio_client);
    // _com drops here AFTER all COM proxies are released.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_clips_and_mutes_stereo_pcm_cleanly() {
        let sys = [0.6f32, -0.7, 0.9, -0.9];
        let mic = [0.6f32, -0.7, 0.0, f32::NAN];

        let mixed = resample_and_mix_stereo_i16(&sys, &mic, false, false, 2);
        assert_eq!(mixed, vec![32767, -32767, 29490, -29490]);

        let sys_muted = resample_and_mix_stereo_i16(&sys, &mic, true, false, 2);
        assert_eq!(sys_muted[0], 19660);
        assert_eq!(sys_muted[3], 0);

        let both_muted = resample_and_mix_stereo_i16(&sys, &mic, true, true, 2);
        assert_eq!(both_muted, vec![0, 0, 0, 0]);
    }

    #[test]
    fn converts_pcm16_float32_mono_and_silent_buffers() {
        let mono_i16: [u8; 4] = [0x00, 0x40, 0x00, 0xC0]; // +0.5, -0.5
        let st = pcm_bytes_to_stereo_f32(&mono_i16, 1, AudioSampleFormat::Pcm16, false);
        assert_eq!(st.len(), 4);
        assert!((st[0] - 0.5).abs() < 1e-3 && (st[1] - 0.5).abs() < 1e-3);
        assert!((st[2] + 0.5).abs() < 1e-3 && (st[3] + 0.5).abs() < 1e-3);

        let silent = pcm_bytes_to_stereo_f32(&mono_i16, 1, AudioSampleFormat::Pcm16, true);
        assert_eq!(silent, vec![0.0, 0.0, 0.0, 0.0]);

        let mut flt = Vec::new();
        flt.extend_from_slice(&0.25f32.to_le_bytes());
        flt.extend_from_slice(&(-0.75f32).to_le_bytes());
        let st_f = pcm_bytes_to_stereo_f32(&flt, 2, AudioSampleFormat::Float32, false);
        assert_eq!(st_f, vec![0.25, -0.75]);
    }

    #[test]
    fn stateful_resampler_preserves_continuity_across_packets() {
        // 441 frames @ 44.1 kHz split into 2 packets should yield ~480 frames @ 48 kHz.
        let mut src = Vec::with_capacity(441 * 2);
        for i in 0..441 {
            let v = (i as f32 / 441.0).sin();
            src.push(v);
            src.push(-v);
        }
        let mut rs = StereoResampler::new(44_100, 48_000);
        let p1 = rs.push_stereo(&src[..400]);
        let p2 = rs.push_stereo(&src[400..]);
        let total_frames = (p1.len() + p2.len()) / 2;
        assert!(
            (total_frames as i32 - 480).abs() <= 1,
            "expected ~480 frames, got {total_frames}"
        );
        // Zero NaN/Inf across packet seam.
        assert!(p1.iter().chain(p2.iter()).all(|x| x.is_finite()));
    }

    #[test]
    fn parse_wave_format_rejects_zero_rate_and_channels() {
        let bad_rate = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: 0,
            nAvgBytesPerSec: 0,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        assert!(parse_wave_format(&bad_rate).is_none());

        let bad_ch = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 0,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 0,
            nBlockAlign: 0,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        assert!(parse_wave_format(&bad_ch).is_none());
    }
}
