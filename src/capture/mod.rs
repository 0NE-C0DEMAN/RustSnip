pub mod codec;
pub mod dxgi;
pub mod geometry;
pub mod types;
pub mod window_enum;

pub use codec::{
    build_dib_bytes, crop_frame, crop_frame_freeform, decode_png_bytes, dib_byte_len,
    encode_capture_bytes, encode_jpeg_bytes, encode_png_bytes, encode_png_bytes_filtered,
    save_capture_file, save_png_file, write_dib_into,
};
pub use dxgi::{enumerate_monitors, force_opaque_alpha, sample_non_black, DxgiSession};
pub use geometry::{
    build_freeform_mask, clamp_rect_to_bounds, hit_test_window, logical_to_physical,
    monitor_at_point, normalize_rect, physical_to_logical, point_in_polygon, polygon_bounds,
    primary_monitor_bounds, scale_factor_from_dpi, validate_dxgi_surface_bounds,
    virtual_desktop_bounds, DEFAULT_DPI,
};
pub use types::{
    CaptureBackend, CaptureDelay, CaptureError, CaptureFormat, CaptureMediaMode, CaptureMode,
    CaptureTiming, FrameBuffer, MonitorInfo, PointI, RectI, ThemeMode, WindowCandidate,
};
pub use window_enum::enumerate_capturable_windows;
