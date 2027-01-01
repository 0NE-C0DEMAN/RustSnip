use super::types::PointF;

/// A single quadratic Bezier curve segment with start, control, and end points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuadraticSegment {
    pub start: PointF,
    pub ctrl: PointF,
    pub end: PointF,
}

impl QuadraticSegment {
    #[inline]
    pub fn eval(self, t: f32) -> PointF {
        let u = 1.0 - t;
        let uu = u * u;
        let two_ut = 2.0 * u * t;
        let tt = t * t;
        PointF::new(
            uu * self.start.x + two_ut * self.ctrl.x + tt * self.end.x,
            uu * self.start.y + two_ut * self.ctrl.y + tt * self.end.y,
        )
    }

    /// Approximate geometric deviation of the control point from the chord `start -> end`.
    #[inline]
    pub fn flatness(self) -> f32 {
        let mx = (self.start.x + self.end.x) * 0.5;
        let my = (self.start.y + self.end.y) * 0.5;
        let dx = self.ctrl.x - mx;
        let dy = self.ctrl.y - my;
        (dx * dx + dy * dy).sqrt()
    }
}

/// Drops consecutive micro-jitter samples closer than `min_dist` while preserving first & last.
pub fn decimate_distance(points: &[PointF], min_dist: f32) -> Vec<PointF> {
    if points.len() <= 2 || min_dist <= 0.0 {
        return points.to_vec();
    }
    let min_sq = min_dist * min_dist;
    let mut out = Vec::with_capacity(points.len());
    out.push(points[0]);
    for &p in &points[1..points.len() - 1] {
        if out.last().map(|last| last.dist_sq(p) >= min_sq).unwrap_or(true) {
            out.push(p);
        }
    }
    let last = points[points.len() - 1];
    if out.last().map(|prev| prev.dist_sq(last) > 1e-4).unwrap_or(true) {
        out.push(last);
    }
    out
}

/// Perpendicular distance from point `p` to infinite line through `a -> b` (clamped to segment).
fn perp_dist_to_segment(p: PointF, a: PointF, b: PointF) -> f32 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len_sq = abx * abx + aby * aby;
    if len_sq <= 1e-8 {
        return p.dist(a);
    }
    let t = (((p.x - a.x) * abx + (p.y - a.y) * aby) / len_sq).clamp(0.0, 1.0);
    let proj = PointF::new(a.x + t * abx, a.y + t * aby);
    p.dist(proj)
}

/// Iterative Ramer-Douglas-Peucker polyline simplification (stack-safe on very long strokes).
pub fn simplify_rdp(points: &[PointF], epsilon: f32) -> Vec<PointF> {
    let n = points.len();
    if n <= 2 || epsilon <= 0.0 {
        return points.to_vec();
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;

    let mut stack = Vec::with_capacity(64);
    stack.push((0usize, n - 1));
    while let Some((start, end)) = stack.pop() {
        if end <= start + 1 {
            continue;
        }
        let a = points[start];
        let b = points[end];
        let mut max_d = -1.0f32;
        let mut max_i = start;
        for (i, &p) in points.iter().enumerate().take(end).skip(start + 1) {
            let d = perp_dist_to_segment(p, a, b);
            if d > max_d {
                max_d = d;
                max_i = i;
            }
        }
        if max_d > epsilon {
            keep[max_i] = true;
            stack.push((start, max_i));
            stack.push((max_i, end));
        }
    }

    let mut out = Vec::new();
    for (i, &p) in points.iter().enumerate() {
        if keep[i] {
            out.push(p);
        }
    }
    out
}

/// Converts a raw stroke polyline into a C1-continuous midpoint quadratic Bezier spline.
/// Zero corner overshoot, strictly incremental on append (only the trailing segment shifts).
pub fn smooth_quadratic_segments(points: &[PointF]) -> Vec<QuadraticSegment> {
    match points.len() {
        0 | 1 => Vec::new(),
        2 => {
            let a = points[0];
            let b = points[1];
            let mid = PointF::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
            vec![QuadraticSegment {
                start: a,
                ctrl: mid,
                end: b,
            }]
        }
        n => {
            let mut segs = Vec::with_capacity(n - 1);
            let mut cur_start = points[0];
            for i in 1..n - 1 {
                let ctrl = points[i];
                let next = points[i + 1];
                let mid = PointF::new((ctrl.x + next.x) * 0.5, (ctrl.y + next.y) * 0.5);
                segs.push(QuadraticSegment {
                    start: cur_start,
                    ctrl,
                    end: mid,
                });
                cur_start = mid;
            }
            // Close smoothly onto the exact final pointer coordinate.
            let last = points[n - 1];
            let tail_ctrl = PointF::new((cur_start.x + last.x) * 0.5, (cur_start.y + last.y) * 0.5);
            segs.push(QuadraticSegment {
                start: cur_start,
                ctrl: tail_ctrl,
                end: last,
            });
            segs
        }
    }
}

/// Minimum Euclidean distance from point `p` to a quadratic Bezier segment using adaptive
/// midpoint subdivision so eraser hit-testing matches the rendered curve accurately.
pub fn dist_point_to_quadratic(p: PointF, seg: QuadraticSegment, max_error: f32) -> f32 {
    let mut min_d = f32::INFINITY;
    let mut dyn_stack: Vec<(QuadraticSegment, u8)> = Vec::with_capacity(16);
    dyn_stack.push((seg, 0));
    while let Some((cur, depth)) = dyn_stack.pop() {
        if depth >= 6 || cur.flatness() <= max_error {
            let d = perp_dist_to_segment(p, cur.start, cur.end);
            if d < min_d {
                min_d = d;
            }
        } else {
            // De Casteljau split at t = 0.5
            let p01 = PointF::new((cur.start.x + cur.ctrl.x) * 0.5, (cur.start.y + cur.ctrl.y) * 0.5);
            let p12 = PointF::new((cur.ctrl.x + cur.end.x) * 0.5, (cur.ctrl.y + cur.end.y) * 0.5);
            let p012 = PointF::new((p01.x + p12.x) * 0.5, (p01.y + p12.y) * 0.5);
            dyn_stack.push((
                QuadraticSegment {
                    start: p012,
                    ctrl: p12,
                    end: cur.end,
                },
                depth + 1,
            ));
            dyn_stack.push((
                QuadraticSegment {
                    start: cur.start,
                    ctrl: p01,
                    end: p012,
                },
                depth + 1,
            ));
        }
    }
    min_d
}

/// Returns true if `pt` falls within `tol` of the smoothed quadratic Bezier stroke.
pub fn hit_test_smoothed_stroke(points: &[PointF], pt: PointF, tol: f32) -> bool {
    if points.is_empty() {
        return false;
    }
    if points.len() == 1 {
        return pt.dist(points[0]) <= tol;
    }
    let segs = smooth_quadratic_segments(points);
    for seg in segs {
        // Fast AABB rejection using convex hull of control points.
        let min_x = seg.start.x.min(seg.ctrl.x).min(seg.end.x) - tol;
        let max_x = seg.start.x.max(seg.ctrl.x).max(seg.end.x) + tol;
        let min_y = seg.start.y.min(seg.ctrl.y).min(seg.end.y) - tol;
        let max_y = seg.start.y.max(seg.ctrl.y).max(seg.end.y) + tol;
        if pt.x < min_x || pt.x > max_x || pt.y < min_y || pt.y > max_y {
            continue;
        }
        if dist_point_to_quadratic(pt, seg, 0.35) <= tol {
            return true;
        }
    }
    false
}

/// Computes a smooth final stroke for committing on pointer release.
/// Drops sub-pixel jitter while preserving sharp intentional corners and exact endpoints.
pub fn finalize_stroke_points(raw: &[PointF]) -> Vec<PointF> {
    if raw.len() <= 2 {
        return raw.to_vec();
    }
    let dec = decimate_distance(raw, 0.8);
    simplify_rdp(&dec, 0.55)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midpoint_quadratic_spline_is_c1_continuous_and_matches_endpoints() {
        let pts = vec![
            PointF::new(0.0, 0.0),
            PointF::new(40.0, 80.0),
            PointF::new(100.0, 20.0),
            PointF::new(160.0, 90.0),
        ];
        let segs = smooth_quadratic_segments(&pts);
        assert_eq!(segs.len(), pts.len() - 1);
        assert_eq!(segs.first().unwrap().start, pts[0]);
        assert_eq!(segs.last().unwrap().end, *pts.last().unwrap());

        // Adjacent segments share exact endpoint positions.
        for w in segs.windows(2) {
            assert!((w[0].end.x - w[1].start.x).abs() < 1e-4);
            assert!((w[0].end.y - w[1].start.y).abs() < 1e-4);
        }
    }

    #[test]
    fn eraser_hit_test_follows_smoothed_curve_not_raw_corner() {
        // Sharp V-shape: raw polyline corner is at (50, 100), while midpoint quadratic spline
        // pulls smoothly upward toward (50, 62.5).
        let pts = vec![
            PointF::new(0.0, 0.0),
            PointF::new(50.0, 100.0),
            PointF::new(100.0, 0.0),
        ];
        let segs = smooth_quadratic_segments(&pts);
        // Point directly on the spline midpoint (t=0.5 of first segment) MUST hit.
        let on_curve = segs[0].eval(0.5);
        assert!(hit_test_smoothed_stroke(&pts, on_curve, 2.0));

        // Point directly at the unsmoothed sharp tip (50, 100) is far from the smooth curve.
        assert!(
            !hit_test_smoothed_stroke(&pts, PointF::new(50.0, 100.0), 3.0),
            "eraser must match smoothed curve, not raw corner vertex"
        );
    }

    #[test]
    fn rdp_and_distance_decimation_preserve_endpoints_and_reduce_jitter() {
        let mut pts = Vec::new();
        for i in 0..100 {
            let x = i as f32 * 2.0;
            // Straight line with tiny 0.1px wobble
            let y = 50.0 + ((i % 2) as f32) * 0.1;
            pts.push(PointF::new(x, y));
        }
        let final_pts = finalize_stroke_points(&pts);
        assert_eq!(final_pts.first(), pts.first());
        assert_eq!(final_pts.last(), pts.last());
        assert!(
            final_pts.len() <= 4,
            "expected aggressive reduction on straight jittery line, got {}",
            final_pts.len()
        );
    }

    #[test]
    fn incremental_append_only_alters_trailing_segment() {
        let mut pts = vec![
            PointF::new(0.0, 0.0),
            PointF::new(25.0, 40.0),
            PointF::new(60.0, 35.0),
        ];
        let before = smooth_quadratic_segments(&pts);
        pts.push(PointF::new(95.0, 70.0));
        let after = smooth_quadratic_segments(&pts);
        assert_eq!(after.len(), before.len() + 1);
        assert_eq!(after[0], before[0], "leading segments must stay identical on append");
    }
}
