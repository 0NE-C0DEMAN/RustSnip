pub mod audio;
pub mod encoder;
pub mod engine;
pub mod types;

pub use audio::{
    pcm_bytes_to_stereo_f32, resample_and_mix_stereo_i16, AudioSampleFormat, AudioSource,
    StereoResampler, WasapiCaptureStream, TARGET_CHANNELS, TARGET_SAMPLE_RATE,
};
pub use encoder::{
    bgra_to_nv12_into, inspect_mp4_boxes, verify_mp4_file, H264SinkWriter, MfGuard, Mp4BoxSummary,
};
pub use engine::{run_record_self_test, RecordingHandle, RecordingSession};
pub use types::{
    clamp_even_dimensions, clamp_even_rect_in_bounds, compute_video_bitrate,
    default_recordings_dir, format_mmss, generate_recording_filename, PtsClock, RecordConfig,
    RecordState, RecordStats, RecordVerifyReport, DEFAULT_FPS,
};
