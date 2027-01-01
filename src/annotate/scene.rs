use super::smoothing::hit_test_smoothed_stroke;
use super::types::{Annotation, PointF, RectF, ShapeKind, ShapeStyle};
use crate::capture::RectI;

pub const MIN_CROP_SIZE_PX: i32 = 16;
pub const MIN_ZOOM: f32 = 0.5;
pub const MAX_ZOOM: f32 = 4.0;
pub const ZOOM_STEPS: [f32; 8] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0];

#[derive(Debug, Clone, PartialEq)]
enum EditorCommand {
    Add { item: Annotation },
    BatchAdd { items: Vec<Annotation> },
    Remove { index: usize, item: Annotation },
    SetCrop { prev: Option<RectI>, next: Option<RectI> },
}

/// Non-destructive vector scene graph with bounded undo/redo history and crop rect.
#[derive(Debug, Clone)]
pub struct AnnotationScene {
    image_width: u32,
    image_height: u32,
    items: Vec<Annotation>,
    crop: Option<RectI>,
    undo_stack: Vec<EditorCommand>,
    redo_stack: Vec<EditorCommand>,
    next_id: u64,
    dirty: bool,
}

impl AnnotationScene {
    pub fn new(image_width: u32, image_height: u32) -> Self {
        Self {
            image_width,
            image_height,
            items: Vec::new(),
            crop: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_id: 1,
            dirty: false,
        }
    }

    pub fn image_width(&self) -> u32 {
        self.image_width
    }

    pub fn image_height(&self) -> u32 {
        self.image_height
    }

    pub fn full_bounds(&self) -> RectI {
        RectI::from_xywh(0, 0, self.image_width as i32, self.image_height as i32)
    }

    pub fn crop(&self) -> Option<RectI> {
        self.crop
    }

    /// Returns the committed crop rectangle clamped to image bounds, or the full image bounds.
    pub fn effective_bounds(&self) -> RectI {
        match self.crop {
            Some(c) => clamp_crop_rect(c, self.image_width, self.image_height),
            None => self.full_bounds(),
        }
    }

    pub fn annotations(&self) -> &[Annotation] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && self.crop.is_none()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn mark_clean(&mut self) {
        self.dirty = false;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn push_annotation(&mut self, annotation: Annotation) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let item = annotation.with_id(id);
        self.items.push(item.clone());
        self.undo_stack.push(EditorCommand::Add { item });
        self.redo_stack.clear();
        self.dirty = true;
        id
    }

    /// Appends multiple annotations (e.g. Quick Redact) as a single atomic undoable step.
    pub fn push_annotations_batch(&mut self, annotations: Vec<Annotation>) -> Vec<u64> {
        if annotations.is_empty() {
            return Vec::new();
        }
        let mut ids = Vec::with_capacity(annotations.len());
        let mut items = Vec::with_capacity(annotations.len());
        for ann in annotations {
            let id = self.next_id;
            self.next_id += 1;
            let item = ann.with_id(id);
            self.items.push(item.clone());
            items.push(item);
            ids.push(id);
        }
        self.undo_stack.push(EditorCommand::BatchAdd { items });
        self.redo_stack.clear();
        self.dirty = true;
        ids
    }

    /// Removes the topmost annotation hit within `radius` (in image px). Returns its ID if erased.
    pub fn erase_at(&mut self, pt: PointF, radius: f32) -> Option<u64> {
        let idx = self.hit_test_topmost(pt, radius)?;
        let item = self.items.remove(idx);
        let id = item.id();
        self.undo_stack.push(EditorCommand::Remove { index: idx, item });
        self.redo_stack.clear();
        self.dirty = true;
        Some(id)
    }

    pub fn hit_test_topmost(&self, pt: PointF, radius: f32) -> Option<usize> {
        self.items
            .iter()
            .enumerate()
            .rev()
            .find(|(_, item)| hit_test_annotation(item, pt, radius))
            .map(|(idx, _)| idx)
    }

    pub fn set_crop(&mut self, rect: Option<RectI>) -> bool {
        let clamped = rect.map(|r| clamp_crop_rect(r, self.image_width, self.image_height));
        let next = match clamped {
            Some(c) if c == self.full_bounds() || c.is_empty() => None,
            other => other,
        };
        if next == self.crop {
            return false;
        }
        let prev = self.crop;
        self.crop = next;
        self.undo_stack.push(EditorCommand::SetCrop { prev, next });
        self.redo_stack.clear();
        self.dirty = true;
        true
    }

    pub fn undo(&mut self) -> bool {
        let Some(cmd) = self.undo_stack.pop() else {
            return false;
        };
        match &cmd {
            EditorCommand::Add { item } => {
                if let Some(pos) = self.items.iter().rposition(|a| a.id() == item.id()) {
                    self.items.remove(pos);
                }
            }
            EditorCommand::BatchAdd { items } => {
                for item in items.iter().rev() {
                    if let Some(pos) = self.items.iter().rposition(|a| a.id() == item.id()) {
                        self.items.remove(pos);
                    }
                }
            }
            EditorCommand::Remove { index, item } => {
                let at = (*index).min(self.items.len());
                self.items.insert(at, item.clone());
            }
            EditorCommand::SetCrop { prev, .. } => {
                self.crop = *prev;
            }
        }
        self.redo_stack.push(cmd);
        self.dirty = true;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(cmd) = self.redo_stack.pop() else {
            return false;
        };
        match &cmd {
            EditorCommand::Add { item } => {
                self.items.push(item.clone());
            }
            EditorCommand::BatchAdd { items } => {
                for item in items {
                    self.items.push(item.clone());
                }
            }
            EditorCommand::Remove { item, .. } => {
                if let Some(pos) = self.items.iter().rposition(|a| a.id() == item.id()) {
                    self.items.remove(pos);
                }
            }
            EditorCommand::SetCrop { next, .. } => {
                self.crop = *next;
            }
        }
        self.undo_stack.push(cmd);
        self.dirty = true;
        true
    }
}

/// Clamps `rect` inside `[0..img_w, 0..img_h]` and enforces minimum crop size.
pub fn clamp_crop_rect(rect: RectI, img_w: u32, img_h: u32) -> RectI {
    let w = img_w as i32;
    let h = img_h as i32;
    if w <= 0 || h <= 0 {
        return RectI::default();
    }
    let min_w = MIN_CROP_SIZE_PX.min(w);
    let min_h = MIN_CROP_SIZE_PX.min(h);
    let mut left = rect.left.min(rect.right).clamp(0, w - min_w);
    let mut top = rect.top.min(rect.bottom).clamp(0, h - min_h);
    let mut right = rect.left.max(rect.right).clamp(min_w, w);
    let mut bottom = rect.top.max(rect.bottom).clamp(min_h, h);

    if right - left < min_w {
        if left + min_w <= w {
            right = left + min_w;
        } else {
            left = right - min_w;
        }
    }
    if bottom - top < min_h {
        if top + min_h <= h {
            bottom = top + min_h;
        } else {
            top = bottom - min_h;
        }
    }
    RectI::new(left, top, right, bottom)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CropHandle {
    Nw,
    N,
    Ne,
    E,
    Se,
    S,
    Sw,
    W,
    Move,
}

/// Hit-tests the 8 crop resize handles (tolerance in screen px converted to image px via `tol`).
pub fn hit_test_crop_handle(rect: RectI, pt: PointF, tol: f32) -> Option<CropHandle> {
    let l = rect.left as f32;
    let t = rect.top as f32;
    let r = rect.right as f32;
    let b = rect.bottom as f32;
    let cx = (l + r) * 0.5;
    let cy = (t + b) * 0.5;

    let near = |ax: f32, ay: f32| (pt.x - ax).abs() <= tol && (pt.y - ay).abs() <= tol;
    if near(l, t) {
        Some(CropHandle::Nw)
    } else if near(r, t) {
        Some(CropHandle::Ne)
    } else if near(l, b) {
        Some(CropHandle::Sw)
    } else if near(r, b) {
        Some(CropHandle::Se)
    } else if near(cx, t) {
        Some(CropHandle::N)
    } else if near(cx, b) {
        Some(CropHandle::S)
    } else if near(l, cy) {
        Some(CropHandle::W)
    } else if near(r, cy) {
        Some(CropHandle::E)
    } else if pt.x >= l && pt.x <= r && pt.y >= t && pt.y <= b {
        Some(CropHandle::Move)
    } else {
        None
    }
}

pub fn apply_crop_handle_drag(
    initial: RectI,
    handle: CropHandle,
    dx: i32,
    dy: i32,
    img_w: u32,
    img_h: u32,
) -> RectI {
    let w = img_w as i32;
    let h = img_h as i32;
    let min_w = MIN_CROP_SIZE_PX.min(w);
    let min_h = MIN_CROP_SIZE_PX.min(h);
    let mut r = initial;
    match handle {
        CropHandle::Move => {
            let cw = initial.width();
            let ch = initial.height();
            let left = (initial.left + dx).clamp(0, (w - cw).max(0));
            let top = (initial.top + dy).clamp(0, (h - ch).max(0));
            r = RectI::from_xywh(left, top, cw, ch);
        }
        CropHandle::Nw => {
            r.left = (initial.left + dx).clamp(0, initial.right - min_w);
            r.top = (initial.top + dy).clamp(0, initial.bottom - min_h);
        }
        CropHandle::N => {
            r.top = (initial.top + dy).clamp(0, initial.bottom - min_h);
        }
        CropHandle::Ne => {
            r.right = (initial.right + dx).clamp(initial.left + min_w, w);
            r.top = (initial.top + dy).clamp(0, initial.bottom - min_h);
        }
        CropHandle::E => {
            r.right = (initial.right + dx).clamp(initial.left + min_w, w);
        }
        CropHandle::Se => {
            r.right = (initial.right + dx).clamp(initial.left + min_w, w);
            r.bottom = (initial.bottom + dy).clamp(initial.top + min_h, h);
        }
        CropHandle::S => {
            r.bottom = (initial.bottom + dy).clamp(initial.top + min_h, h);
        }
        CropHandle::Sw => {
            r.left = (initial.left + dx).clamp(0, initial.right - min_w);
            r.bottom = (initial.bottom + dy).clamp(initial.top + min_h, h);
        }
        CropHandle::W => {
            r.left = (initial.left + dx).clamp(0, initial.right - min_w);
        }
    }
    clamp_crop_rect(r, img_w, img_h)
}

/// Pure distance from point `p` to line segment `a -> b`.
pub fn dist_point_to_segment(p: PointF, a: PointF, b: PointF) -> f32 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len_sq = abx * abx + aby * aby;
    if len_sq <= 1e-6 {
        return p.dist(a);
    }
    let t = (((p.x - a.x) * abx + (p.y - a.y) * aby) / len_sq).clamp(0.0, 1.0);
    let proj = PointF::new(a.x + t * abx, a.y + t * aby);
    p.dist(proj)
}

/// Computes the two wing endpoints of an arrowhead terminating at `end` from `start`.
pub fn arrow_head_points(start: PointF, end: PointF, stroke_width: f32) -> (PointF, PointF) {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = (dx * dx + dy * dy).sqrt();
    if len <= 1e-4 {
        return (end, end);
    }
    let ux = dx / len;
    let uy = dy / len;
    let head_len = (stroke_width * 4.2 + 8.0).min(len * 0.45).max(8.0);
    let half_w = head_len * 0.56;
    let base_x = end.x - ux * head_len;
    let base_y = end.y - uy * head_len;
    let px = -uy;
    let py = ux;
    (
        PointF::new(base_x + px * half_w, base_y + py * half_w),
        PointF::new(base_x - px * half_w, base_y - py * half_w),
    )
}

pub fn hit_test_annotation(annotation: &Annotation, pt: PointF, radius: f32) -> bool {
    match annotation {
        Annotation::PenStroke { points, width, .. }
        | Annotation::HighlighterStroke { points, width, .. } => {
            let tol = radius + *width * 0.5;
            hit_test_smoothed_stroke(points, pt, tol)
        }
        Annotation::Shape {
            kind,
            start,
            end,
            stroke_width,
            style,
            ..
        } => {
            let tol = radius + *stroke_width * 0.5;
            match kind {
                ShapeKind::Line => dist_point_to_segment(pt, *start, *end) <= tol,
                ShapeKind::Arrow => {
                    let (w1, w2) = arrow_head_points(*start, *end, *stroke_width);
                    dist_point_to_segment(pt, *start, *end) <= tol
                        || dist_point_to_segment(pt, *end, w1) <= tol
                        || dist_point_to_segment(pt, *end, w2) <= tol
                }
                ShapeKind::Rectangle => {
                    let r = RectF::new(start.x, start.y, end.x, end.y).normalized();
                    if *style == ShapeStyle::Filled {
                        let expanded = RectF::new(r.left - tol, r.top - tol, r.right + tol, r.bottom + tol);
                        expanded.contains(pt)
                    } else {
                        let tl = PointF::new(r.left, r.top);
                        let tr = PointF::new(r.right, r.top);
                        let br = PointF::new(r.right, r.bottom);
                        let bl = PointF::new(r.left, r.bottom);
                        dist_point_to_segment(pt, tl, tr) <= tol
                            || dist_point_to_segment(pt, tr, br) <= tol
                            || dist_point_to_segment(pt, br, bl) <= tol
                            || dist_point_to_segment(pt, bl, tl) <= tol
                    }
                }
                ShapeKind::Oval => {
                    let r = RectF::new(start.x, start.y, end.x, end.y).normalized();
                    let rx = (r.width() * 0.5).max(0.5);
                    let ry = (r.height() * 0.5).max(0.5);
                    let cx = (r.left + r.right) * 0.5;
                    let cy = (r.top + r.bottom) * 0.5;
                    let nx = (pt.x - cx) / rx;
                    let ny = (pt.y - cy) / ry;
                    let norm_dist = (nx * nx + ny * ny).sqrt();
                    if *style == ShapeStyle::Filled {
                        let margin = tol / rx.min(ry);
                        norm_dist <= 1.0 + margin
                    } else {
                        // Approximate radial distance to ellipse boundary
                        let avg_r = (rx + ry) * 0.5;
                        ((norm_dist - 1.0).abs() * avg_r) <= tol + 2.0
                    }
                }
            }
        }
        Annotation::Redaction { rect, .. } => {
            let r = rect.normalized();
            let expanded = RectF::new(
                r.left - radius,
                r.top - radius,
                r.right + radius,
                r.bottom + radius,
            );
            expanded.contains(pt)
        }
    }
}

/// Manages zoom (50%–400%), Fit-to-canvas mode, and panning between canvas screen coordinates
/// and uncropped image pixel coordinates.
#[derive(Debug, Clone, Copy)]
pub struct ViewportTransform {
    pub zoom: f32,
    pub fit_mode: bool,
    pub pan_x: f32,
    pub pan_y: f32,
}

impl Default for ViewportTransform {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            fit_mode: true,
            pan_x: 0.0,
            pan_y: 0.0,
        }
    }
}

impl ViewportTransform {
    pub fn clamp_zoom(z: f32) -> f32 {
        z.clamp(MIN_ZOOM, MAX_ZOOM)
    }

    /// Computes effective zoom factor inside `canvas` with `pad` margin on each side.
    pub fn effective_zoom(self, canvas: RectF, crop_bounds: RectI, pad: f32) -> f32 {
        if self.fit_mode {
            fit_zoom_for(canvas, crop_bounds.width() as f32, crop_bounds.height() as f32, pad)
        } else {
            Self::clamp_zoom(self.zoom)
        }
    }

    pub fn set_manual_zoom(&mut self, z: f32) {
        self.fit_mode = false;
        self.zoom = Self::clamp_zoom(z);
    }

    pub fn step_zoom_in(&mut self, current_effective: f32) {
        let next = ZOOM_STEPS
            .iter()
            .copied()
            .find(|&s| s > current_effective + 0.01)
            .unwrap_or(MAX_ZOOM);
        self.set_manual_zoom(next);
    }

    pub fn step_zoom_out(&mut self, current_effective: f32) {
        let prev = ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|&s| s < current_effective - 0.01)
            .unwrap_or(MIN_ZOOM);
        self.set_manual_zoom(prev);
    }

    /// Smoothly zooms around `cursor_screen` so the image pixel under the pointer stays pinned.
    pub fn zoom_at_cursor(
        &mut self,
        factor: f32,
        cursor_screen: PointF,
        canvas: RectF,
        crop_bounds: RectI,
        pad: f32,
    ) {
        let cur_z = self.effective_zoom(canvas, crop_bounds, pad);
        let anchor_img = self.screen_to_image(cursor_screen, canvas, crop_bounds, pad);
        let next_z = Self::clamp_zoom(cur_z * factor);
        self.fit_mode = false;
        self.zoom = next_z;

        let cx = (canvas.left + canvas.right) * 0.5;
        let cy = (canvas.top + canvas.bottom) * 0.5;
        let crop_cx = crop_bounds.left as f32 + crop_bounds.width() as f32 * 0.5;
        let crop_cy = crop_bounds.top as f32 + crop_bounds.height() as f32 * 0.5;
        self.pan_x = cursor_screen.x - cx - (anchor_img.x - crop_cx) * next_z;
        self.pan_y = cursor_screen.y - cy - (anchor_img.y - crop_cy) * next_z;
        self.clamp_pan(canvas, crop_bounds, pad);
    }

    pub fn set_fit(&mut self) {
        self.fit_mode = true;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
    }

    /// Returns the destination rectangle (in canvas window pixel coords) where `crop_bounds` is drawn.
    pub fn display_rect(self, canvas: RectF, crop_bounds: RectI, pad: f32) -> RectF {
        let z = self.effective_zoom(canvas, crop_bounds, pad);
        let dw = crop_bounds.width() as f32 * z;
        let dh = crop_bounds.height() as f32 * z;
        let cx = (canvas.left + canvas.right) * 0.5 + self.pan_x;
        let cy = (canvas.top + canvas.bottom) * 0.5 + self.pan_y;
        RectF::from_xywh(cx - dw * 0.5, cy - dh * 0.5, dw, dh)
    }

    pub fn screen_to_image(
        self,
        screen_pt: PointF,
        canvas: RectF,
        crop_bounds: RectI,
        pad: f32,
    ) -> PointF {
        let z = self.effective_zoom(canvas, crop_bounds, pad);
        let dr = self.display_rect(canvas, crop_bounds, pad);
        PointF::new(
            crop_bounds.left as f32 + (screen_pt.x - dr.left) / z,
            crop_bounds.top as f32 + (screen_pt.y - dr.top) / z,
        )
    }

    pub fn image_to_screen(
        self,
        img_pt: PointF,
        canvas: RectF,
        crop_bounds: RectI,
        pad: f32,
    ) -> PointF {
        let z = self.effective_zoom(canvas, crop_bounds, pad);
        let dr = self.display_rect(canvas, crop_bounds, pad);
        PointF::new(
            dr.left + (img_pt.x - crop_bounds.left as f32) * z,
            dr.top + (img_pt.y - crop_bounds.top as f32) * z,
        )
    }

    pub fn clamp_pan(&mut self, canvas: RectF, crop_bounds: RectI, pad: f32) {
        let z = self.effective_zoom(canvas, crop_bounds, pad);
        let dw = crop_bounds.width() as f32 * z;
        let dh = crop_bounds.height() as f32 * z;
        let max_px = ((dw - canvas.width() + pad * 2.0) * 0.5).max(0.0);
        let max_py = ((dh - canvas.height() + pad * 2.0) * 0.5).max(0.0);
        self.pan_x = self.pan_x.clamp(-max_px, max_px);
        self.pan_y = self.pan_y.clamp(-max_py, max_py);
    }

    /// Clamps interactive panning (`Ctrl + Left-Drag` / middle-drag) so both zoomed and
    /// unzoomed images pan smoothly without ever disappearing offscreen.
    pub fn clamp_pan_interactive(&mut self, canvas: RectF, crop_bounds: RectI, pad: f32) {
        let z = self.effective_zoom(canvas, crop_bounds, pad);
        let dw = crop_bounds.width() as f32 * z;
        let dh = crop_bounds.height() as f32 * z;
        let zoom_px = (dw - canvas.width() + pad * 2.0) * 0.5;
        let zoom_py = (dh - canvas.height() + pad * 2.0) * 0.5;
        let max_px = if zoom_px > 0.0 {
            zoom_px
        } else {
            ((canvas.width() - dw) * 0.5).max(pad.max(48.0)).min(canvas.width() * 0.45)
        };
        let max_py = if zoom_py > 0.0 {
            zoom_py
        } else {
            ((canvas.height() - dh) * 0.5).max(pad.max(48.0)).min(canvas.height() * 0.45)
        };
        self.pan_x = self.pan_x.clamp(-max_px, max_px);
        self.pan_y = self.pan_y.clamp(-max_py, max_py);
    }
}

pub fn fit_zoom_for(canvas: RectF, img_w: f32, img_h: f32, pad: f32) -> f32 {
    if img_w <= 0.0 || img_h <= 0.0 {
        return 1.0;
    }
    let avail_w = (canvas.width() - pad * 2.0).max(32.0);
    let avail_h = (canvas.height() - pad * 2.0).max(32.0);
    let fit = (avail_w / img_w).min(avail_h / img_h);
    // Never upscale past 100% in Fit mode (matches Windows Snipping Tool).
    fit.min(1.0).clamp(0.1, MAX_ZOOM)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotate::types::ColorRgba;

    #[test]
    fn undo_redo_and_redo_invalidation_on_new_edit() {
        let mut scene = AnnotationScene::new(800, 600);
        let red = ColorRgba::rgb(232, 17, 35);
        let id1 = scene.push_annotation(Annotation::Shape {
            id: 0,
            kind: ShapeKind::Arrow,
            start: PointF::new(10.0, 10.0),
            end: PointF::new(100.0, 100.0),
            color: red,
            stroke_width: 3.0,
            style: ShapeStyle::Outline,
        });
        let id2 = scene.push_annotation(Annotation::PenStroke {
            id: 0,
            points: vec![PointF::new(20.0, 20.0), PointF::new(60.0, 40.0)],
            color: red,
            width: 3.0,
        });
        assert_eq!(scene.annotations().len(), 2);
        assert!(scene.can_undo());
        assert!(!scene.can_redo());

        assert!(scene.undo());
        assert_eq!(scene.annotations().len(), 1);
        assert_eq!(scene.annotations()[0].id(), id1);
        assert!(scene.can_redo());

        // Redo restores id2
        assert!(scene.redo());
        assert_eq!(scene.annotations().len(), 2);
        assert_eq!(scene.annotations()[1].id(), id2);

        // Undo then new edit clears redo branch
        assert!(scene.undo());
        assert!(scene.can_redo());
        scene.push_annotation(Annotation::Shape {
            id: 0,
            kind: ShapeKind::Rectangle,
            start: PointF::new(50.0, 50.0),
            end: PointF::new(120.0, 120.0),
            color: red,
            stroke_width: 2.0,
            style: ShapeStyle::Outline,
        });
        assert!(!scene.can_redo());
        assert_eq!(scene.annotations().len(), 2);
    }

    #[test]
    fn hit_test_eraser_removes_topmost_stroke_and_undoes_in_place() {
        let mut scene = AnnotationScene::new(500, 500);
        let c = ColorRgba::rgb(255, 0, 0);
        let s1 = scene.push_annotation(Annotation::PenStroke {
            id: 0,
            points: vec![PointF::new(10.0, 50.0), PointF::new(200.0, 50.0)],
            color: c,
            width: 4.0,
        });
        let s2 = scene.push_annotation(Annotation::Shape {
            id: 0,
            kind: ShapeKind::Arrow,
            start: PointF::new(100.0, 10.0),
            end: PointF::new(100.0, 120.0),
            color: c,
            stroke_width: 3.0,
            style: ShapeStyle::Outline,
        });
        // Far away misses
        assert!(scene.erase_at(PointF::new(400.0, 400.0), 8.0).is_none());
        // Intersection hits topmost (s2)
        assert_eq!(scene.erase_at(PointF::new(100.0, 50.0), 6.0), Some(s2));
        assert_eq!(scene.annotations().len(), 1);
        assert_eq!(scene.annotations()[0].id(), s1);

        // Undo restores s2
        assert!(scene.undo());
        assert_eq!(scene.annotations().len(), 2);
        assert_eq!(scene.annotations()[1].id(), s2);
    }

    #[test]
    fn hit_test_shapes_outline_vs_filled() {
        let c = ColorRgba::rgb(0, 120, 212);
        let outline_rect = Annotation::Shape {
            id: 1,
            kind: ShapeKind::Rectangle,
            start: PointF::new(100.0, 100.0),
            end: PointF::new(200.0, 200.0),
            color: c,
            stroke_width: 2.0,
            style: ShapeStyle::Outline,
        };
        assert!(!hit_test_annotation(&outline_rect, PointF::new(150.0, 150.0), 6.0));
        assert!(hit_test_annotation(&outline_rect, PointF::new(100.0, 150.0), 6.0));

        let filled_rect = Annotation::Shape {
            id: 2,
            kind: ShapeKind::Rectangle,
            start: PointF::new(100.0, 100.0),
            end: PointF::new(200.0, 200.0),
            color: c,
            stroke_width: 2.0,
            style: ShapeStyle::Filled,
        };
        assert!(hit_test_annotation(&filled_rect, PointF::new(150.0, 150.0), 6.0));

        let outline_oval = Annotation::Shape {
            id: 3,
            kind: ShapeKind::Oval,
            start: PointF::new(100.0, 100.0),
            end: PointF::new(200.0, 200.0),
            color: c,
            stroke_width: 2.0,
            style: ShapeStyle::Outline,
        };
        assert!(!hit_test_annotation(&outline_oval, PointF::new(150.0, 150.0), 4.0));
        assert!(hit_test_annotation(&outline_oval, PointF::new(200.0, 150.0), 6.0));
    }

    #[test]
    fn crop_clamping_and_handle_drag_stay_in_bounds() {
        let mut scene = AnnotationScene::new(1000, 800);
        // Oversized crop collapses back to None (full image)
        assert!(!scene.set_crop(Some(RectI::new(-50, -50, 1500, 1200))));
        assert_eq!(scene.effective_bounds(), RectI::new(0, 0, 1000, 800));

        // Valid crop commits and supports undo/redo
        assert!(scene.set_crop(Some(RectI::new(100, 80, 700, 580))));
        assert_eq!(scene.effective_bounds(), RectI::new(100, 80, 700, 580));

        let moved = apply_crop_handle_drag(
            RectI::new(100, 80, 700, 580),
            CropHandle::Move,
            500,
            500,
            1000,
            800,
        );
        assert_eq!(moved, RectI::new(400, 300, 1000, 800));

        let tiny = clamp_crop_rect(RectI::new(50, 50, 52, 52), 1000, 800);
        assert!(tiny.width() >= MIN_CROP_SIZE_PX && tiny.height() >= MIN_CROP_SIZE_PX);

        assert!(scene.undo());
        assert_eq!(scene.effective_bounds(), RectI::new(0, 0, 1000, 800));
        assert!(scene.redo());
        assert_eq!(scene.effective_bounds(), RectI::new(100, 80, 700, 580));
    }

    #[test]
    fn viewport_zoom_and_coordinate_round_trip() {
        let canvas = RectF::from_xywh(0.0, 80.0, 1200.0, 700.0);
        let crop = RectI::from_xywh(100, 50, 800, 600);
        let mut vp = ViewportTransform::default();
        vp.set_manual_zoom(1.5);

        let img_pt = PointF::new(340.0, 210.0);
        let scr = vp.image_to_screen(img_pt, canvas, crop, 24.0);
        let back = vp.screen_to_image(scr, canvas, crop, 24.0);
        assert!((back.x - img_pt.x).abs() < 0.01);
        assert!((back.y - img_pt.y).abs() < 0.01);

        vp.set_manual_zoom(99.0);
        assert_eq!(vp.zoom, MAX_ZOOM);
        vp.set_manual_zoom(0.01);
        assert_eq!(vp.zoom, MIN_ZOOM);
    }

    #[test]
    fn zoom_at_cursor_pins_hovered_image_pixel() {
        let canvas = RectF::from_xywh(0.0, 48.0, 1280.0, 724.0);
        let crop = RectI::from_xywh(0, 0, 1000, 700);
        let mut vp = ViewportTransform::default();
        vp.set_manual_zoom(1.0);
        let cursor = PointF::new(420.0, 290.0);
        let before_img = vp.screen_to_image(cursor, canvas, crop, 24.0);

        vp.zoom_at_cursor(1.5, cursor, canvas, crop, 24.0);
        let after_img = vp.screen_to_image(cursor, canvas, crop, 24.0);
        // When pan isn't saturated, the pixel under cursor stays tightly pinned.
        assert!((after_img.x - before_img.x).abs() < 1.0, "x drift: {} vs {}", after_img.x, before_img.x);
        assert!((after_img.y - before_img.y).abs() < 1.0, "y drift: {} vs {}", after_img.y, before_img.y);
    }

    #[test]
    fn batch_redaction_undoes_redoes_in_one_step_and_is_erasable() {
        let mut scene = AnnotationScene::new(800, 600);
        let r1 = Annotation::Redaction {
            id: 0,
            rect: RectF::from_xywh(40.0, 60.0, 180.0, 24.0),
        };
        let r2 = Annotation::Redaction {
            id: 0,
            rect: RectF::from_xywh(40.0, 140.0, 240.0, 24.0),
        };
        let ids = scene.push_annotations_batch(vec![r1, r2]);
        assert_eq!(ids.len(), 2);
        assert_eq!(scene.annotations().len(), 2);

        // Single undo removes both redactions atomically.
        assert!(scene.undo());
        assert!(scene.annotations().is_empty());
        assert!(scene.can_redo());

        // Single redo restores both redactions atomically.
        assert!(scene.redo());
        assert_eq!(scene.annotations().len(), 2);

        // Eraser hits inside redaction rect and restores cleanly on undo.
        let erased = scene.erase_at(PointF::new(100.0, 152.0), 4.0);
        assert_eq!(erased, Some(ids[1]));
        assert_eq!(scene.annotations().len(), 1);
        assert!(scene.undo());
        assert_eq!(scene.annotations().len(), 2);

        // Empty batch is a no-op and does not push onto undo stack.
        let before_undo = scene.undo_stack.len();
        assert!(scene.push_annotations_batch(Vec::new()).is_empty());
        assert_eq!(scene.undo_stack.len(), before_undo);
    }
}
