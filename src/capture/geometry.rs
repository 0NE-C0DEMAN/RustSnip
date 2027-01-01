use super::types::{MonitorInfo, PointI, RectI, WindowCandidate};

pub const DEFAULT_DPI: u32 = 96;

pub fn scale_factor_from_dpi(dpi: u32) -> f32 {
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / DEFAULT_DPI as f32
    }
}

pub fn logical_to_physical(value: f32, dpi: u32) -> i32 {
    (value * scale_factor_from_dpi(dpi)).round() as i32
}

pub fn physical_to_logical(value: i32, dpi: u32) -> f32 {
    value as f32 / scale_factor_from_dpi(dpi)
}

pub fn normalize_rect(a: PointI, b: PointI) -> RectI {
    RectI::new(a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y))
}

pub fn clamp_rect_to_bounds(rect: RectI, bounds: RectI) -> RectI {
    rect.intersect(bounds)
}

pub fn virtual_desktop_bounds(monitors: &[MonitorInfo]) -> RectI {
    let mut iter = monitors.iter();
    let Some(first) = iter.next() else {
        return RectI::default();
    };
    let mut left = first.bounds.left;
    let mut top = first.bounds.top;
    let mut right = first.bounds.right;
    let mut bottom = first.bounds.bottom;
    for m in iter {
        left = left.min(m.bounds.left);
        top = top.min(m.bounds.top);
        right = right.max(m.bounds.right);
        bottom = bottom.max(m.bounds.bottom);
    }
    RectI::new(left, top, right, bottom)
}

pub fn primary_monitor_bounds(monitors: &[MonitorInfo]) -> RectI {
    monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
        .map(|m| m.bounds)
        .unwrap_or_default()
}

pub fn monitor_at_point(monitors: &[MonitorInfo], pt: PointI) -> Option<&MonitorInfo> {
    monitors
        .iter()
        .find(|m| m.bounds.contains(pt))
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .or_else(|| monitors.first())
}

/// Picks the topmost visible window containing `pt`. Candidates must be in z-order (front to back).
pub fn hit_test_window(candidates: &[WindowCandidate], pt: PointI) -> Option<&WindowCandidate> {
    candidates
        .iter()
        .find(|w| !w.bounds.is_empty() && w.bounds.contains(pt))
}

/// Computes the clamped bounding box of a freeform polygon.
pub fn polygon_bounds(points: &[PointI], clamp_to: RectI) -> RectI {
    let Some(first) = points.first() else {
        return RectI::default();
    };
    let mut min_x = first.x;
    let mut min_y = first.y;
    let mut max_x = first.x;
    let mut max_y = first.y;
    for p in &points[1..] {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    // Include the max pixel edge (+1 exclusive right/bottom).
    clamp_rect_to_bounds(RectI::new(min_x, min_y, max_x + 1, max_y + 1), clamp_to)
}

/// Even-odd ray casting test for whether pixel center `(px + 0.5, py + 0.5)` is inside `polygon`.
pub fn point_in_polygon(px: i32, py: i32, polygon: &[PointI]) -> bool {
    if polygon.len() < 3 {
        return false;
    }
    let test_x = px as f64 + 0.5;
    let test_y = py as f64 + 0.5;
    let mut inside = false;
    let mut j = polygon.len() - 1;
    for i in 0..polygon.len() {
        let xi = polygon[i].x as f64;
        let yi = polygon[i].y as f64;
        let xj = polygon[j].x as f64;
        let yj = polygon[j].y as f64;

        let intersects = ((yi > test_y) != (yj > test_y))
            && (test_x < (xj - xi) * (test_y - yi) / (yj - yi) + xi);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Builds a compact 1-byte-per-pixel mask (255 inside, 0 outside) covering `region`.
pub fn build_freeform_mask(region: RectI, polygon: &[PointI]) -> Vec<u8> {
    if region.is_empty() || polygon.len() < 3 {
        return Vec::new();
    }
    let w = region.width() as usize;
    let h = region.height() as usize;
    let mut mask = vec![0u8; w * h];
    for row in 0..h {
        let sy = region.top + row as i32;
        for col in 0..w {
            let sx = region.left + col as i32;
            if point_in_polygon(sx, sy, polygon) {
                mask[row * w + col] = 255;
            }
        }
    }
    mask
}

/// Validates that a DXGI staging texture matches the expected desktop bounds and row pitch.
/// Prevents out-of-bounds slicing on 90/270-degree rotated monitors or mid-session resolution changes.
pub fn validate_dxgi_surface_bounds(
    tex_width: u32,
    tex_height: u32,
    bounds: RectI,
    row_pitch: usize,
) -> bool {
    tex_width > 0
        && tex_height > 0
        && tex_width as i32 == bounds.width()
        && tex_height as i32 == bounds.height()
        && row_pitch >= (tex_width as usize) * 4
}

/// Blits `src` (in virtual desktop space) into `dst` (also in virtual desktop space) on their overlap.
/// Uses a single contiguous `memcpy` fast path when bounds and stride match exactly.
pub fn blit_bgra_region(
    dst: &mut [u8],
    dst_bounds: RectI,
    src: &[u8],
    src_bounds: RectI,
    src_stride: usize,
) {
    let overlap = dst_bounds.intersect(src_bounds);
    if overlap.is_empty() {
        return;
    }
    let dst_stride = dst_bounds.width() as usize * 4;
    if overlap == dst_bounds && overlap == src_bounds && src_stride == dst_stride {
        let len = dst_stride * dst_bounds.height() as usize;
        dst[..len].copy_from_slice(&src[..len]);
        return;
    }
    let copy_bytes = overlap.width() as usize * 4;
    for sy in overlap.top..overlap.bottom {
        let src_row = (sy - src_bounds.top) as usize * src_stride
            + (overlap.left - src_bounds.left) as usize * 4;
        let dst_row = (sy - dst_bounds.top) as usize * dst_stride
            + (overlap.left - dst_bounds.left) as usize * 4;
        dst[dst_row..dst_row + copy_bytes].copy_from_slice(&src[src_row..src_row + copy_bytes]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpi_scaling_round_trips() {
        assert!((scale_factor_from_dpi(96) - 1.0).abs() < 1e-6);
        assert!((scale_factor_from_dpi(144) - 1.5).abs() < 1e-6);
        assert!((scale_factor_from_dpi(192) - 2.0).abs() < 1e-6);
        assert_eq!(scale_factor_from_dpi(0), 1.0);
        assert_eq!(logical_to_physical(336.0, 144), 504);
        assert!((physical_to_logical(504, 144) - 336.0).abs() < 1e-4);
    }

    #[test]
    fn virtual_desktop_handles_negative_secondary_monitor() {
        let monitors = vec![
            MonitorInfo {
                device_name: "PRIMARY".into(),
                bounds: RectI::from_xywh(0, 0, 2560, 1440),
                dpi_x: 120,
                dpi_y: 120,
                is_primary: true,
            },
            MonitorInfo {
                device_name: "LEFT".into(),
                bounds: RectI::from_xywh(-1920, 200, 1920, 1080),
                dpi_x: 96,
                dpi_y: 96,
                is_primary: false,
            },
        ];
        assert_eq!(
            virtual_desktop_bounds(&monitors),
            RectI::new(-1920, 0, 2560, 1440)
        );
        assert_eq!(
            primary_monitor_bounds(&monitors),
            RectI::new(0, 0, 2560, 1440)
        );
        assert_eq!(
            monitor_at_point(&monitors, PointI::new(-500, 500))
                .unwrap()
                .device_name,
            "LEFT"
        );
        assert_eq!(
            monitor_at_point(&monitors, PointI::new(500, 500))
                .unwrap()
                .device_name,
            "PRIMARY"
        );
    }

    #[test]
    fn normalize_and_clamp_rect_work_in_all_drag_directions() {
        let r = normalize_rect(PointI::new(400, 300), PointI::new(100, 50));
        assert_eq!(r, RectI::new(100, 50, 400, 300));
        let clamped = clamp_rect_to_bounds(
            RectI::new(-50, 20, 500, 2000),
            RectI::new(0, 0, 1920, 1080),
        );
        assert_eq!(clamped, RectI::new(0, 20, 500, 1080));
        assert!(clamp_rect_to_bounds(
            RectI::new(2000, 0, 2200, 100),
            RectI::new(0, 0, 1920, 1080)
        )
        .is_empty());
    }

    #[test]
    fn hit_test_window_returns_topmost_matching_candidate() {
        let candidates = vec![
            WindowCandidate {
                hwnd: 1,
                bounds: RectI::new(100, 100, 500, 400),
                title: "Top".into(),
            },
            WindowCandidate {
                hwnd: 2,
                bounds: RectI::new(0, 0, 1000, 800),
                title: "Back".into(),
            },
        ];
        assert_eq!(hit_test_window(&candidates, PointI::new(200, 200)).unwrap().hwnd, 1);
        assert_eq!(hit_test_window(&candidates, PointI::new(800, 700)).unwrap().hwnd, 2);
        assert!(hit_test_window(&candidates, PointI::new(1500, 1500)).is_none());
    }

    #[test]
    fn freeform_polygon_clamping_and_mask() {
        let poly = vec![
            PointI::new(-5, 10),
            PointI::new(10, 10),
            PointI::new(10, 20),
            PointI::new(0, 20),
        ];
        let clamped = polygon_bounds(&poly, RectI::new(0, 0, 30, 30));
        assert_eq!(clamped, RectI::new(0, 10, 11, 21));

        let mask = build_freeform_mask(clamped, &poly);
        assert_eq!(mask.len(), (clamped.width() * clamped.height()) as usize);
        // Inside pixel (5, 15) -> row 5, col 5
        assert_eq!(mask[5 * clamped.width() as usize + 5], 255);
        // Degenerate polygon produces empty mask
        assert!(build_freeform_mask(clamped, &[PointI::new(1, 1), PointI::new(2, 2)]).is_empty());
    }

    #[test]
    fn validate_dxgi_surface_bounds_rejects_rotated_and_short_pitch() {
        assert!(validate_dxgi_surface_bounds(1920, 1080, RectI::from_xywh(0, 0, 1920, 1080), 1920 * 4));
        // 90-degree rotated portrait desktop vs landscape DXGI texture
        assert!(!validate_dxgi_surface_bounds(1920, 1080, RectI::from_xywh(0, 0, 1080, 1920), 1920 * 4));
        // Truncated row pitch
        assert!(!validate_dxgi_surface_bounds(1920, 1080, RectI::from_xywh(0, 0, 1920, 1080), 1920 * 2));
        // Zero dimensions
        assert!(!validate_dxgi_surface_bounds(0, 1080, RectI::from_xywh(0, 0, 0, 1080), 0));
    }

    #[test]
    fn blit_multi_monitor_stitches_negative_origin_cleanly() {
        let dst_bounds = RectI::new(-2, 0, 2, 2);
        let mut dst = vec![0u8; 4 * 2 * 4];
        let left_bounds = RectI::new(-2, 0, 0, 2);
        let left = vec![10u8; 2 * 2 * 4];
        let right_bounds = RectI::new(0, 0, 2, 2);
        let right = vec![200u8; 2 * 2 * 4];

        blit_bgra_region(&mut dst, dst_bounds, &left, left_bounds, 8);
        blit_bgra_region(&mut dst, dst_bounds, &right, right_bounds, 8);

        assert_eq!(&dst[0..8], &[10u8; 8]);
        assert_eq!(&dst[8..16], &[200u8; 8]);
        assert_eq!(&dst[16..24], &[10u8; 8]);
        assert_eq!(&dst[24..32], &[200u8; 8]);
    }
}
