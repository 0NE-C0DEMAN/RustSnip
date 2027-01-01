use super::audio::{TARGET_CHANNELS, TARGET_SAMPLE_RATE};
use super::types::{RecordConfig, RecordVerifyReport, HNS_PER_MS};
use crate::capture::CaptureError;
use std::path::Path;
use windows::core::{GUID, PCWSTR};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaBuffer, IMFMediaType, IMFSample, IMFSinkWriter, IMFSourceReader,
    MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateAttributes, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL, MFCreateSourceReaderFromURL,
    MFMediaType_Audio, MFMediaType_Video, MFShutdown, MFStartup, MFVideoFormat_H264,
    MFVideoFormat_NV12, MFVideoFormat_RGB32, MFVideoInterlace_Progressive, MFSTARTUP_NOSOCKET,
    MF_MT_AAC_PAYLOAD_TYPE, MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
    MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE,
    MF_MT_FIXED_SIZE_SAMPLES, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SAMPLE_SIZE, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SINK_WRITER_DISABLE_THROTTLING,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_VERSION,
};

const MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING_GUID: GUID =
    GUID::from_u128(0xfb394f3d_ccf1_42ee_bbb3_f9b845d5681d);

#[inline]
fn pack_u32_pair(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | (low as u64)
}

/// RAII guard for Windows Media Foundation lifetime.
pub struct MfGuard(bool);

impl MfGuard {
    pub fn startup() -> Result<Self, CaptureError> {
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
                .map_err(|e| CaptureError::Win32(format!("MFStartup failed: {e}")))?;
        }
        Ok(Self(true))
    }
}

impl Drop for MfGuard {
    fn drop(&mut self) {
        if self.0 {
            self.0 = false;
            unsafe {
                let _ = MFShutdown();
            }
        }
    }
}

use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

struct ComGuard(bool);
impl ComGuard {
    fn init_mta() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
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

/// Converts top-down 32-bit BGRA pixels (with row width `src_width`) into a tightly packed
/// `dst_width x height` top-down NV12 (YUV420p semi-planar) buffer for H.264 encoding.
pub fn bgra_to_nv12_into(
    bgra: &[u8],
    src_width: usize,
    dst_width: usize,
    height: usize,
    nv12_out: &mut Vec<u8>,
) {
    let w = dst_width & !1;
    let h = height & !1;
    let y_size = w * h;
    let uv_size = y_size / 2;
    let total = y_size + uv_size;
    if nv12_out.len() != total {
        nv12_out.resize(total, 0);
    }
    let src_stride = src_width * 4;
    let (y_plane, uv_plane) = nv12_out.split_at_mut(y_size);

    for row in 0..h {
        let src_row = row * src_stride;
        let dst_row = row * w;
        for col in 0..w {
            let p = src_row + col * 4;
            let b = bgra[p] as i32;
            let g = bgra[p + 1] as i32;
            let r = bgra[p + 2] as i32;
            let y = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(0, 255) as u8;
            y_plane[dst_row + col] = y;
        }
    }

    for row in (0..h).step_by(2) {
        let src_r0 = row * src_stride;
        let src_r1 = (row + 1) * src_stride;
        let uv_row = (row / 2) * w;
        for col in (0..w).step_by(2) {
            let p00 = src_r0 + col * 4;
            let p01 = p00 + 4;
            let p10 = src_r1 + col * 4;
            let p11 = p10 + 4;
            let b = (bgra[p00] as i32 + bgra[p01] as i32 + bgra[p10] as i32 + bgra[p11] as i32) >> 2;
            let g = (bgra[p00 + 1] as i32
                + bgra[p01 + 1] as i32
                + bgra[p10 + 1] as i32
                + bgra[p11 + 1] as i32)
                >> 2;
            let r = (bgra[p00 + 2] as i32
                + bgra[p01 + 2] as i32
                + bgra[p10 + 2] as i32
                + bgra[p11 + 2] as i32)
                >> 2;
            let u = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
            let v = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
            uv_plane[uv_row + col] = u;
            uv_plane[uv_row + col + 1] = v;
        }
    }
}

/// Hardware-preferred H.264 + AAC `.mp4` writer backed by Windows Media Foundation `IMFSinkWriter`.
pub struct H264SinkWriter {
    writer: IMFSinkWriter,
    video_stream: u32,
    audio_stream: Option<u32>,
    width: u32,
    height: u32,
    nv12_scratch: Vec<u8>,
    pub hardware_transforms_requested: bool,
}

impl H264SinkWriter {
    pub fn create(cfg: &RecordConfig, enable_audio: bool) -> Result<Self, CaptureError> {
        if let Some(parent) = cfg.output_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| CaptureError::Codec(format!("create output dir failed: {e}")))?;
            }
        }
        let width = (cfg.region.width().max(2) as u32) & !1;
        let height = (cfg.region.height().max(2) as u32) & !1;
        let fps = cfg.fps.max(1);

        // Try hardware transforms first, falling back cleanly to software MFT if driver refuses.
        match Self::init_writer(&cfg.output_path, width, height, fps, cfg.video_bitrate_bps, cfg.audio_bitrate_bps, enable_audio, true) {
            Ok(w) => Ok(w),
            Err(_hw_err) => Self::init_writer(
                &cfg.output_path,
                width,
                height,
                fps,
                cfg.video_bitrate_bps,
                cfg.audio_bitrate_bps,
                enable_audio,
                false,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn init_writer(
        out_path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        video_bitrate_bps: u32,
        audio_bitrate_bps: u32,
        enable_audio: bool,
        enable_hw: bool,
    ) -> Result<Self, CaptureError> {
        let wide: Vec<u16> = out_path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 2)
                .map_err(|e| CaptureError::Win32(format!("MFCreateAttributes failed: {e}")))?;
            let attrs = attrs.ok_or_else(|| CaptureError::Win32("null IMFAttributes".into()))?;
            attrs
                .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, if enable_hw { 1 } else { 0 })
                .map_err(|e| CaptureError::Win32(format!("SetUINT32 hw transforms failed: {e}")))?;
            let _ = attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1);

            let writer: IMFSinkWriter =
                MFCreateSinkWriterFromURL(PCWSTR(wide.as_ptr()), None, &attrs).map_err(|e| {
                    CaptureError::Win32(format!("MFCreateSinkWriterFromURL failed: {e}"))
                })?;

            // Output video: H.264 progressive
            let out_vid: IMFMediaType = MFCreateMediaType()
                .map_err(|e| CaptureError::Win32(format!("MFCreateMediaType out_vid: {e}")))?;
            out_vid.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(mf_err)?;
            out_vid.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).map_err(mf_err)?;
            out_vid.SetUINT32(&MF_MT_AVG_BITRATE, video_bitrate_bps).map_err(mf_err)?;
            out_vid
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(mf_err)?;
            out_vid
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(width, height))
                .map_err(mf_err)?;
            out_vid
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1))
                .map_err(mf_err)?;
            out_vid
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
                .map_err(mf_err)?;

            let video_stream = writer.AddStream(&out_vid).map_err(|e| {
                CaptureError::Win32(format!("AddStream(H264) failed: {e}"))
            })?;

            // Input video: NV12 top-down (zero orientation ambiguity across all GPU/SW encoders).
            let in_vid: IMFMediaType = MFCreateMediaType()
                .map_err(|e| CaptureError::Win32(format!("MFCreateMediaType in_vid: {e}")))?;
            in_vid.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(mf_err)?;
            in_vid.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).map_err(mf_err)?;
            in_vid
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(mf_err)?;
            in_vid
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(width, height))
                .map_err(mf_err)?;
            in_vid
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1))
                .map_err(mf_err)?;
            in_vid
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
                .map_err(mf_err)?;
            let _ = in_vid.SetUINT32(&MF_MT_DEFAULT_STRIDE, width);
            let _ = in_vid.SetUINT32(&MF_MT_FIXED_SIZE_SAMPLES, 1);
            let _ = in_vid.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1);
            let _ = in_vid.SetUINT32(&MF_MT_SAMPLE_SIZE, width * height * 3 / 2);

            writer.SetInputMediaType(video_stream, &in_vid, None).map_err(|e| {
                CaptureError::Win32(format!("SetInputMediaType(NV12) failed: {e}"))
            })?;

            let audio_stream = if enable_audio {
                let avg_bytes_aac = (audio_bitrate_bps / 8).clamp(12_000, 32_000);
                let out_aud: IMFMediaType = MFCreateMediaType().map_err(mf_err)?;
                out_aud.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(mf_err)?;
                out_aud.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC).map_err(mf_err)?;
                out_aud
                    .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, TARGET_CHANNELS as u32)
                    .map_err(mf_err)?;
                out_aud
                    .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, TARGET_SAMPLE_RATE)
                    .map_err(mf_err)?;
                out_aud.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(mf_err)?;
                out_aud
                    .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, avg_bytes_aac)
                    .map_err(mf_err)?;
                let _ = out_aud.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0);

                match writer.AddStream(&out_aud) {
                    Ok(a_idx) => {
                        let in_aud: IMFMediaType = MFCreateMediaType().map_err(mf_err)?;
                        in_aud.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(mf_err)?;
                        in_aud.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).map_err(mf_err)?;
                        in_aud
                            .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, TARGET_CHANNELS as u32)
                            .map_err(mf_err)?;
                        in_aud
                            .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, TARGET_SAMPLE_RATE)
                            .map_err(mf_err)?;
                        in_aud.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(mf_err)?;
                        let block_align = TARGET_CHANNELS as u32 * 2;
                        in_aud
                            .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)
                            .map_err(mf_err)?;
                        in_aud
                            .SetUINT32(
                                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                                TARGET_SAMPLE_RATE * block_align,
                            )
                            .map_err(mf_err)?;
                        writer.SetInputMediaType(a_idx, &in_aud, None).map_err(|e| {
                            CaptureError::Win32(format!("SetInputMediaType(PCM) failed: {e}"))
                        })?;
                        Some(a_idx)
                    }
                    Err(e) => {
                        return Err(CaptureError::Win32(format!("AddStream(AAC) failed: {e}")));
                    }
                }
            } else {
                None
            };

            writer
                .BeginWriting()
                .map_err(|e| CaptureError::Win32(format!("BeginWriting failed: {e}")))?;

            let nv12_scratch = vec![0u8; (width as usize) * (height as usize) * 3 / 2];
            Ok(Self {
                writer,
                video_stream,
                audio_stream,
                width,
                height,
                nv12_scratch,
                hardware_transforms_requested: enable_hw,
            })
        }
    }

    pub fn has_audio_stream(&self) -> bool {
        self.audio_stream.is_some()
    }

    pub fn write_video_frame_bgra(
        &mut self,
        bgra: &[u8],
        src_width: usize,
        src_height: usize,
        timestamp_hns: i64,
        duration_hns: i64,
    ) -> Result<(), CaptureError> {
        let w = self.width as usize;
        let h = self.height as usize;
        if src_width < w || src_height < h || bgra.len() < src_width * src_height * 4 {
            return Err(CaptureError::InvalidRegion);
        }
        bgra_to_nv12_into(bgra, src_width, w, h, &mut self.nv12_scratch);
        let expected_len = w * h * 3 / 2;
        if self.nv12_scratch.len() != expected_len {
            return Err(CaptureError::InvalidRegion);
        }
        self.write_buffer(self.video_stream, &self.nv12_scratch, expected_len, timestamp_hns, duration_hns)
    }

    pub fn write_audio_pcm_i16(
        &mut self,
        pcm_stereo_i16: &[i16],
        timestamp_hns: i64,
        duration_hns: i64,
    ) -> Result<(), CaptureError> {
        let Some(stream_idx) = self.audio_stream else {
            return Ok(());
        };
        if pcm_stereo_i16.is_empty() {
            return Ok(());
        }
        let bytes = unsafe {
            std::slice::from_raw_parts(
                pcm_stereo_i16.as_ptr() as *const u8,
                pcm_stereo_i16.len() * 2,
            )
        };
        self.write_buffer(stream_idx, bytes, bytes.len(), timestamp_hns, duration_hns)
    }

    fn write_buffer(
        &self,
        stream_index: u32,
        data: &[u8],
        len: usize,
        timestamp_hns: i64,
        duration_hns: i64,
    ) -> Result<(), CaptureError> {
        unsafe {
            let buf: IMFMediaBuffer =
                MFCreateMemoryBuffer(len as u32).map_err(mf_err)?;
            let mut ptr = std::ptr::null_mut();
            buf.Lock(&mut ptr, None, None).map_err(mf_err)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, len);
            let _ = buf.Unlock();
            buf.SetCurrentLength(len as u32).map_err(mf_err)?;

            let sample: IMFSample = MFCreateSample().map_err(mf_err)?;
            sample.AddBuffer(&buf).map_err(mf_err)?;
            sample.SetSampleTime(timestamp_hns).map_err(mf_err)?;
            sample.SetSampleDuration(duration_hns.max(1)).map_err(mf_err)?;

            self.writer
                .WriteSample(stream_index, &sample)
                .map_err(|e| CaptureError::Win32(format!("WriteSample({stream_index}) failed: {e}")))
        }
    }

    pub fn finalize(self) -> Result<(), CaptureError> {
        unsafe {
            self.writer
                .Finalize()
                .map_err(|e| CaptureError::Win32(format!("IMFSinkWriter::Finalize failed: {e}")))
        }
    }
}

fn mf_err(e: windows::core::Error) -> CaptureError {
    CaptureError::Win32(format!("Media Foundation error: {e}"))
}

#[derive(Debug, Clone, Default)]
pub struct Mp4BoxSummary {
    pub has_ftyp: bool,
    pub has_moov: bool,
    pub has_avc1: bool,
    pub has_mp4a: bool,
}

/// Scans ISO BMFF MP4 boxes recursively to confirm container + codec tags exist on disk.
pub fn inspect_mp4_boxes(bytes: &[u8]) -> Mp4BoxSummary {
    let mut summary = Mp4BoxSummary::default();
    scan_boxes(bytes, &mut summary, 0);
    summary
}

fn scan_boxes(bytes: &[u8], out: &mut Mp4BoxSummary, depth: u32) {
    if depth > 8 {
        return;
    }
    let mut off = 0usize;
    while off + 8 <= bytes.len() {
        let size32 = u32::from_be_bytes([
            bytes[off],
            bytes[off + 1],
            bytes[off + 2],
            bytes[off + 3],
        ]) as u64;
        let kind = &bytes[off + 4..off + 8];
        let (header_len, box_len) = if size32 == 1 {
            if off + 16 > bytes.len() {
                break;
            }
            let sz64 = u64::from_be_bytes([
                bytes[off + 8],
                bytes[off + 9],
                bytes[off + 10],
                bytes[off + 11],
                bytes[off + 12],
                bytes[off + 13],
                bytes[off + 14],
                bytes[off + 15],
            ]);
            (16usize, sz64)
        } else if size32 == 0 {
            (8usize, (bytes.len() - off) as u64)
        } else {
            (8usize, size32)
        };
        if box_len < header_len as u64 {
            break;
        }
        let end = off.saturating_add(box_len as usize).min(bytes.len());
        match kind {
            b"ftyp" => out.has_ftyp = true,
            b"moov" => {
                out.has_moov = true;
                scan_boxes(&bytes[off + header_len..end], out, depth + 1);
            }
            b"trak" | b"mdia" | b"minf" | b"stbl" => {
                scan_boxes(&bytes[off + header_len..end], out, depth + 1);
            }
            b"stsd" => {
                // FullBox (4 bytes version/flags + 4 bytes entry_count) before SampleEntry boxes.
                if off + header_len + 8 <= end {
                    scan_boxes(&bytes[off + header_len + 8..end], out, depth + 1);
                }
            }
            b"avc1" => out.has_avc1 = true,
            b"mp4a" => out.has_mp4a = true,
            _ => {}
        }
        if end <= off {
            break;
        }
        off = end;
    }
}

/// Decodes a recorded `.mp4` back through Windows Media Foundation `IMFSourceReader` to verify
/// playable frames, non-black pixel data, and monotonic timestamps.
pub fn verify_mp4_file(path: &Path) -> Result<RecordVerifyReport, CaptureError> {
    let bytes = std::fs::read(path)
        .map_err(|e| CaptureError::Codec(format!("read mp4 failed: {e}")))?;
    let boxes = inspect_mp4_boxes(&bytes);

    let mut report = RecordVerifyReport {
        output_path: path.to_string_lossy().replace('\\', "/"),
        file_bytes: bytes.len() as u64,
        width: 0,
        height: 0,
        encoded_video_frames: 0,
        encoded_audio_frames_48k: 0,
        duration_ms: 0,
        wall_duration_ms: 0,
        paused_ms: 0,
        hardware_transforms_requested: false,
        has_audio_stream: boxes.has_mp4a,
        system_audio_available: false,
        mic_available: false,
        has_ftyp: boxes.has_ftyp,
        has_moov: boxes.has_moov,
        has_avc1: boxes.has_avc1,
        has_mp4a: boxes.has_mp4a,
        decoded_video_frames: 0,
        decoded_non_black_frames: 0,
        first_pts_ms: 0.0,
        last_pts_ms: 0.0,
        max_pts_step_ms: 0.0,
        monotonic_timestamps: true,
        sample_non_black_pixels: "0/0".into(),
        decode_error: None,
    };

    // Declared BEFORE MfGuard & reader so COM proxies drop before CoUninitialize().
    let _com = ComGuard::init_mta();
    let _mf = MfGuard::startup()?;
    let wide: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let decode_res: Result<(), CaptureError> = unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1).map_err(mf_err)?;
        let attrs = attrs.ok_or_else(|| CaptureError::Win32("null reader attrs".into()))?;
        let _ = attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING_GUID, 1);

        let reader: IMFSourceReader =
            MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), &attrs).map_err(|e| {
                CaptureError::Win32(format!("MFCreateSourceReaderFromURL failed: {e}"))
            })?;

        let out_type: IMFMediaType = MFCreateMediaType().map_err(mf_err)?;
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(mf_err)?;
        out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).map_err(mf_err)?;
        reader
            .SetCurrentMediaType(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                None,
                &out_type,
            )
            .map_err(|e| CaptureError::Win32(format!("SetCurrentMediaType(RGB32) failed: {e}")))?;

        let actual = reader
            .GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
            .map_err(mf_err)?;
        let frame_size = actual.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
        report.width = (frame_size >> 32) as u32;
        report.height = (frame_size & 0xFFFF_FFFF) as u32;

        let mut prev_ts: Option<i64> = None;
        let mut sampled_nb = 0usize;
        let mut sampled_tot = 0usize;

        loop {
            let mut stream_flags = 0u32;
            let mut timestamp = 0i64;
            let mut sample_opt: Option<IMFSample> = None;
            reader
                .ReadSample(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    0,
                    None,
                    Some(&mut stream_flags),
                    Some(&mut timestamp),
                    Some(&mut sample_opt),
                )
                .map_err(|e| CaptureError::Win32(format!("ReadSample failed: {e}")))?;

            if (stream_flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32)) != 0 {
                break;
            }
            let Some(sample) = sample_opt else {
                continue;
            };

            if report.decoded_video_frames == 0 {
                report.first_pts_ms = timestamp as f64 / HNS_PER_MS as f64;
            }
            if let Some(prev) = prev_ts {
                if timestamp < prev {
                    report.monotonic_timestamps = false;
                }
                let step_ms = (timestamp - prev) as f64 / HNS_PER_MS as f64;
                if step_ms > report.max_pts_step_ms {
                    report.max_pts_step_ms = step_ms;
                }
            }
            prev_ts = Some(timestamp);
            report.last_pts_ms = timestamp as f64 / HNS_PER_MS as f64;
            report.decoded_video_frames += 1;

            // Sample pixels on first & subsequent frames to confirm non-black video output.
            if let Ok(buf) = sample.ConvertToContiguousBuffer() {
                let mut ptr = std::ptr::null_mut();
                let mut cur_len = 0u32;
                if buf.Lock(&mut ptr, None, Some(&mut cur_len)).is_ok() {
                    let pixels = std::slice::from_raw_parts(ptr, cur_len as usize);
                    let px_count = cur_len as usize / 4;
                    let step = (px_count / 200).max(1);
                    let mut nb = 0usize;
                    let mut tot = 0usize;
                    for px_idx in (0..px_count).step_by(step) {
                        let o = px_idx * 4;
                        if o + 2 < pixels.len() {
                            tot += 1;
                            if pixels[o] > 4 || pixels[o + 1] > 4 || pixels[o + 2] > 4 {
                                nb += 1;
                            }
                        }
                    }
                    let _ = buf.Unlock();
                    if nb > 0 {
                        report.decoded_non_black_frames += 1;
                    }
                    if report.decoded_video_frames == 1 {
                        sampled_nb = nb;
                        sampled_tot = tot;
                    }
                }
            }
        }
        report.sample_non_black_pixels = format!("{sampled_nb}/{sampled_tot}");
        Ok(())
    };

    if let Err(err) = decode_res {
        report.decode_error = Some(err.to_string());
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_to_nv12_converts_colors_and_dimensions() {
        // 4x2 frame: top row pure red, bottom row pure blue (tests top-down orientation).
        let mut bgra = vec![0u8; 4 * 2 * 4];
        for x in 0..4 {
            // top row: R=255, G=0, B=0
            let t = x * 4;
            bgra[t] = 0;
            bgra[t + 1] = 0;
            bgra[t + 2] = 255;
            bgra[t + 3] = 255;
            // bottom row: B=255, G=0, R=0
            let b = (4 + x) * 4;
            bgra[b] = 255;
            bgra[b + 1] = 0;
            bgra[b + 2] = 0;
            bgra[b + 3] = 255;
        }
        let mut nv12 = Vec::new();
        bgra_to_nv12_into(&bgra, 4, 4, 2, &mut nv12);
        assert_eq!(nv12.len(), 4 * 2 * 3 / 2);
        // Red Y ~= 82, Blue Y ~= 41
        assert!((nv12[0] as i32 - 82).abs() <= 2, "red Y={}", nv12[0]);
        assert!((nv12[4] as i32 - 41).abs() <= 2, "blue Y={}", nv12[4]);

        // Stride-aware conversion: src_width=6 cropped to dst_width=4 must stay 4x2 NV12 (12 bytes).
        let mut padded = vec![0u8; 6 * 2 * 4];
        for y in 0..2 {
            for x in 0..4 {
                let s = (y * 4 + x) * 4;
                let d = (y * 6 + x) * 4;
                padded[d..d + 4].copy_from_slice(&bgra[s..s + 4]);
            }
        }
        let mut nv12_strided = Vec::new();
        bgra_to_nv12_into(&padded, 6, 4, 2, &mut nv12_strided);
        assert_eq!(nv12_strided, nv12);
    }

    #[test]
    fn mp4_box_scanner_detects_nested_ftyp_moov_avc1_mp4a() {
        fn wrap(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let mut v = Vec::with_capacity(8 + payload.len());
            v.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
            v.extend_from_slice(tag);
            v.extend_from_slice(payload);
            v
        }
        let avc1 = wrap(b"avc1", &[0; 8]);
        let mp4a = wrap(b"mp4a", &[0; 8]);
        let mut stsd_payload = vec![0u8; 8];
        stsd_payload.extend_from_slice(&avc1);
        stsd_payload.extend_from_slice(&mp4a);
        let moov = wrap(b"moov", &wrap(b"trak", &wrap(b"mdia", &wrap(b"minf", &wrap(b"stbl", &wrap(b"stsd", &stsd_payload))))));
        let mut file = wrap(b"ftyp", b"isom");
        file.extend_from_slice(&moov);

        let sum = inspect_mp4_boxes(&file);
        assert!(sum.has_ftyp && sum.has_moov && sum.has_avc1 && sum.has_mp4a);
    }
}
