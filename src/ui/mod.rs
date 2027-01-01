pub mod app_icon;
pub mod cursors;
pub mod dropdown;
pub mod dxgi_surface;
pub mod editor_draw;
pub mod editor_layout;
pub mod editor_window;
pub mod motion;
pub mod overlay_draw;
pub mod overlay_layout;
pub mod overlay_window;
pub mod recording_draw;
pub mod recording_layout;
pub mod recording_window;
pub mod theme;

pub use app_icon::{
    apply_window_icons, build_app_ico_bytes, load_app_icon, load_tray_icon_for_dpi,
    load_window_icons, render_app_icon_frame, verify_pe_icon_handles, write_icon_proofs,
    APP_ICON_RES_ID, ICON_SIZES,
};
pub use cursors::{render_cursor_bitmap, CursorBitmap, CursorKey, ToolCursorCache};
pub use dropdown::{draw_fluent_dropdown, DropdownIcon, DropdownItem, DropdownKind, FluentDropdown};
pub use dxgi_surface::{shutdown_shared_gpu, FlipSurface};
pub use motion::{
    ease_out_cubic, frame_interval_us, lerp, lerp_rect_f, query_primary_refresh_hz, AnimValue,
    RectTransition, ACTIVE_SLIDE_MS, FLYOUT_REVEAL_MS, HOVER_FADE_MS, HOVER_SLIDE_MS,
    OVERLAY_REVEAL_MS, POPOVER_REVEAL_MS, PRESS_FADE_MS, WINDOW_HIGHLIGHT_MS,
};

pub use editor_draw::{
    build_sample_annotations, build_sample_editor_frame, build_sample_invoice_frame,
    render_editor_ocr_to_png_proof, render_editor_to_png_proof, render_editor_to_png_proof_ex,
    EditorD2dResources, EditorSettingsView,
};
pub use editor_layout::{
    ActivePopover, CropBarLayout, EditorButton, EditorLayout, OcrPillLayout, PopoverHit,
    SettingsHit, SettingsSheetLayout, ToolPopoverLayout,
};
pub use editor_window::{
    create_editor_window, run_editor_standalone, EditorCallbacks, EditorConfigSnapshot,
    EditorHandle,
};
pub use overlay_draw::{render_overlay_to_png_proof, render_overlay_to_png_proof_ex, D2dResources};
pub use overlay_layout::{dimensions_badge_rect, OverlayPillLayout, PillButton};
pub use overlay_window::{run_capture_overlay, OverlayOutcome, OverlaySessionParams};
pub use recording_draw::{
    draw_countdown_badge, draw_recording_pill, draw_saved_toast, render_recording_to_png_proof,
    RecordPillRenderState,
};
pub use recording_layout::{
    RecordPillButton, RecordPillLayout, SavedToastButton, SavedToastLayout,
};
pub use recording_window::{
    run_recording_countdown, run_recording_pill_loop, show_saved_recording_toast,
    SavedToastAction,
};
pub use theme::{system_prefers_light_theme, Palette};
