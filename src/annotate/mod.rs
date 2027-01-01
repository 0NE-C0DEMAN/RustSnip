pub mod raster;
pub mod scene;
pub mod smoothing;
pub mod types;

pub use raster::{decode_image_file, draw_annotations_d2d, encode_image_bytes, rasterize_scene, save_image_file};
pub use scene::{
    apply_crop_handle_drag, arrow_head_points, clamp_crop_rect, dist_point_to_segment,
    fit_zoom_for, hit_test_annotation, hit_test_crop_handle, AnnotationScene, CropHandle,
    ViewportTransform, MAX_ZOOM, MIN_CROP_SIZE_PX, MIN_ZOOM, ZOOM_STEPS,
};
pub use smoothing::{
    decimate_distance, dist_point_to_quadratic, finalize_stroke_points, hit_test_smoothed_stroke,
    simplify_rdp, smooth_quadratic_segments, QuadraticSegment,
};
pub use types::{
    Annotation, AnnotationTool, ColorRgba, ExportFormat, PointF, RectF, ShapeKind, ShapeStyle,
    ToolSettings, HIGHLIGHTER_SIZES, HIGHLIGHTER_SWATCHES, PEN_SIZES, PEN_SWATCHES,
};
