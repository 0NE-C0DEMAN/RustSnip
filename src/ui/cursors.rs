use crate::annotate::ColorRgba;
use windows::Win32::Foundation::BOOL;
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyCursor, HCURSOR, ICONINFO};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorKey {
    Pen { argb: u32, dpi: u32 },
    Highlighter { argb: u32, dpi: u32 },
    Eraser { radius_px: u32, dpi: u32 },
}

#[derive(Debug, Clone)]
pub struct CursorBitmap {
    pub width: u32,
    pub height: u32,
    pub hotspot_x: u32,
    pub hotspot_y: u32,
    /// Top-down 32-bit straight-alpha BGRA pixels.
    pub bgra: Vec<u8>,
}

/// Pure-Rust DPI-aware Win32 `HCURSOR` cache for Editor drawing tools.
/// Rebuilds strictly when `(tool, color, size, dpi)` changes and destroys previous handles
/// immediately on replacement or `Drop` (zero GDI handle leaks).
pub struct ToolCursorCache {
    key: Option<CursorKey>,
    hcursor: HCURSOR,
}

impl Default for ToolCursorCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolCursorCache {
    pub const fn new() -> Self {
        Self {
            key: None,
            hcursor: HCURSOR(0),
        }
    }

    pub fn pen(&mut self, color: ColorRgba, dpi: u32) -> HCURSOR {
        let argb = ((color.a as u32) << 24)
            | ((color.r as u32) << 16)
            | ((color.g as u32) << 8)
            | (color.b as u32);
        self.get_or_create(CursorKey::Pen {
            argb,
            dpi: dpi.max(96),
        })
    }

    pub fn highlighter(&mut self, color: ColorRgba, dpi: u32) -> HCURSOR {
        let argb = ((color.a as u32) << 24)
            | ((color.r as u32) << 16)
            | ((color.g as u32) << 8)
            | (color.b as u32);
        self.get_or_create(CursorKey::Highlighter {
            argb,
            dpi: dpi.max(96),
        })
    }

    pub fn eraser(&mut self, radius_px: f32, dpi: u32) -> HCURSOR {
        let quantized = radius_px.round().clamp(4.0, 24.0) as u32;
        self.get_or_create(CursorKey::Eraser {
            radius_px: quantized,
            dpi: dpi.max(96),
        })
    }

    pub fn clear(&mut self) {
        if self.hcursor.0 != 0 {
            unsafe {
                let _ = DestroyCursor(self.hcursor);
            }
            self.hcursor = HCURSOR(0);
        }
        self.key = None;
    }

    fn get_or_create(&mut self, key: CursorKey) -> HCURSOR {
        if self.key == Some(key) && self.hcursor.0 != 0 {
            return self.hcursor;
        }
        let bmp = render_cursor_bitmap(key);
        let next = create_hcursor_from_bitmap(&bmp);
        self.clear();
        if next.0 != 0 {
            self.key = Some(key);
            self.hcursor = next;
        }
        self.hcursor
    }
}

impl Drop for ToolCursorCache {
    fn drop(&mut self) {
        self.clear();
    }
}

fn argb_to_rgb_f32(argb: u32) -> (f32, f32, f32) {
    (
        ((argb >> 16) & 0xFF) as f32 / 255.0,
        ((argb >> 8) & 0xFF) as f32 / 255.0,
        (argb & 0xFF) as f32 / 255.0,
    )
}

#[inline]
fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = clamp01((x - e0) / (e1 - e0));
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn blend_over(dst: &mut [f32; 4], r: f32, g: f32, b: f32, a: f32) {
    let sa = clamp01(a);
    let inv = 1.0 - sa;
    let out_a = sa + dst[3] * inv;
    if out_a <= 1e-5 {
        *dst = [0.0; 4];
        return;
    }
    dst[0] = (r * sa + dst[0] * dst[3] * inv) / out_a;
    dst[1] = (g * sa + dst[1] * dst[3] * inv) / out_a;
    dst[2] = (b * sa + dst[2] * dst[3] * inv) / out_a;
    dst[3] = out_a;
}

#[inline]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let h = clamp01((pax * bax + pay * bay) / (bax * bax + bay * bay).max(1e-6));
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt()
}

pub fn render_cursor_bitmap(key: CursorKey) -> CursorBitmap {
    match key {
        CursorKey::Pen { argb, dpi } => render_pen_cursor(argb, dpi),
        CursorKey::Highlighter { argb, dpi } => render_highlighter_cursor(argb, dpi),
        CursorKey::Eraser { radius_px, .. } => render_eraser_cursor(radius_px),
    }
}

/// Sleek ~20 DIP angled pen nib with dark outline, white contrast halo, and active ink band.
/// Hotspot sits exactly at the nib tip `(tip, tip)`.
fn render_pen_cursor(argb: u32, dpi: u32) -> CursorBitmap {
    let scale = (dpi as f32 / 96.0).clamp(1.0, 2.5);
    let size = (20.0 * scale).round().clamp(18.0, 52.0) as u32;
    let (cr, cg, cb) = argb_to_rgb_f32(argb);
    let mut bgra = vec![0u8; (size * size * 4) as usize];

    let tip = (1.0 * scale).round().max(1.0);
    let tip_pt = (tip + 0.5, tip + 0.5);
    let tail_pt = (size as f32 - 3.6 * scale, size as f32 - 3.6 * scale);
    let neck_pt = (tip_pt.0 + 4.4 * scale, tip_pt.1 + 4.4 * scale);
    let collar_pt = (tail_pt.0 - 2.6 * scale, tail_pt.1 - 2.6 * scale);
    let aa = 0.8f32;

    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let mut c = [0.0f32; 4];

            // Outer dark outline (visible on light & dark snips)
            let d_body = sd_segment(px, py, neck_pt.0, neck_pt.1, tail_pt.0, tail_pt.1) - 2.1 * scale;
            let tip_t = (((px - tip_pt.0).max(0.0) + (py - tip_pt.1).max(0.0)) / (8.8 * scale)).clamp(0.0, 1.0);
            let d_nib = sd_segment(px, py, tip_pt.0, tip_pt.1, neck_pt.0, neck_pt.1)
                - (0.65 + 1.45 * tip_t) * scale;
            let d_outline = d_body.min(d_nib);

            // Subtle white outer halo for dark backgrounds
            let halo = (1.0 - smoothstep(0.25 * scale, 1.15 * scale, d_outline)) * 0.88;
            if halo > 0.005 {
                blend_over(&mut c, 1.0, 1.0, 1.0, halo);
            }

            // Crisp dark body casing
            let casing = 1.0 - smoothstep(-aa, aa, d_outline);
            if casing > 0.005 {
                blend_over(&mut c, 0.12, 0.13, 0.15, casing);
            }

            // Active color band along barrel
            let d_band = sd_segment(px, py, neck_pt.0, neck_pt.1, collar_pt.0, collar_pt.1) - 1.25 * scale;
            let band = 1.0 - smoothstep(-aa, aa, d_band);
            if band > 0.005 {
                blend_over(&mut c, cr, cg, cb, band);
            }

            // Bright ink dot right at hotspot
            let d_tip_dot = ((px - tip_pt.0).powi(2) + (py - tip_pt.1).powi(2)).sqrt() - 1.05 * scale;
            let dot = 1.0 - smoothstep(-aa * 0.65, aa * 0.65, d_tip_dot);
            if dot > 0.005 {
                blend_over(&mut c, cr, cg, cb, dot);
            }

            write_px(&mut bgra, size, x, y, c);
        }
    }

    CursorBitmap {
        width: size,
        height: size,
        hotspot_x: tip as u32,
        hotspot_y: tip as u32,
        bgra,
    }
}

/// Sleek ~22 DIP angled chisel-tip highlighter/marker tinted with active color.
/// Hotspot sits cleanly at the chisel tip.
fn render_highlighter_cursor(argb: u32, dpi: u32) -> CursorBitmap {
    let scale = (dpi as f32 / 96.0).clamp(1.0, 2.5);
    let size = (22.0 * scale).round().clamp(20.0, 56.0) as u32;
    let (cr, cg, cb) = argb_to_rgb_f32(argb);
    let mut bgra = vec![0u8; (size * size * 4) as usize];

    let hx = (2.0 * scale).round().max(1.0);
    let hy = (2.0 * scale).round().max(1.0);
    let chisel_a = (hx + 0.5, hy + 0.5);
    let chisel_b = (hx + 4.4 * scale, hy + 1.1 * scale);
    let shaft_a = (hx + 4.3 * scale, hy + 4.3 * scale);
    let shaft_b = (size as f32 - 3.8 * scale, size as f32 - 3.8 * scale);
    let aa = 0.8f32;

    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let mut c = [0.0f32; 4];

            let d_chisel = sd_segment(px, py, chisel_a.0, chisel_a.1, chisel_b.0, chisel_b.1) - 1.45 * scale;
            let d_shaft = sd_segment(px, py, shaft_a.0, shaft_a.1, shaft_b.0, shaft_b.1) - 2.8 * scale;
            let d_all = d_chisel.min(d_shaft);

            // White contrast halo
            let halo = (1.0 - smoothstep(0.25 * scale, 1.1 * scale, d_all)) * 0.88;
            if halo > 0.005 {
                blend_over(&mut c, 1.0, 1.0, 1.0, halo);
            }

            // Dark crisp outline
            let body = 1.0 - smoothstep(-aa, aa, d_all);
            if body > 0.005 {
                blend_over(&mut c, 0.14, 0.15, 0.17, body);
            }

            // Inner tinted shaft
            let inner_shaft = 1.0 - smoothstep(-aa, aa, d_shaft + 0.9 * scale);
            if inner_shaft > 0.005 {
                blend_over(&mut c, cr * 0.92 + 0.08, cg * 0.92 + 0.08, cb * 0.92 + 0.08, inner_shaft);
            }

            // Chisel felt tip filled with vibrant highlighter color
            let felt = 1.0 - smoothstep(-aa, aa, d_chisel + 0.55 * scale);
            if felt > 0.005 {
                blend_over(&mut c, cr, cg, cb, felt);
            }

            write_px(&mut bgra, size, x, y, c);
        }
    }

    CursorBitmap {
        width: size,
        height: size,
        hotspot_x: hx as u32,
        hotspot_y: hy as u32,
        bgra,
    }
}

/// High-contrast dual-ring circular eraser cursor (dark outer ring + white inner ring)
/// scaled to active eraser radius with centered hotspot.
fn render_eraser_cursor(radius_px: u32) -> CursorBitmap {
    let r = (radius_px as f32).clamp(4.0, 24.0);
    let size = ((r * 2.0 + 6.0).ceil() as u32).clamp(16, 64);
    let center = size as f32 * 0.5;
    let mut bgra = vec![0u8; (size * size * 4) as usize];

    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let dist = ((px - center).powi(2) + (py - center).powi(2)).sqrt();
            let mut c = [0.0f32; 4];

            // Outer dark ring (crisp on bright snips)
            let outer = 1.0 - smoothstep(0.6, 1.5, (dist - (r + 0.8)).abs());
            if outer > 0.005 {
                blend_over(&mut c, 0.08, 0.08, 0.10, outer * 0.95);
            }
            // Inner white ring (crisp on dark snips)
            let inner = 1.0 - smoothstep(0.55, 1.4, (dist - (r - 0.5)).abs());
            if inner > 0.005 {
                blend_over(&mut c, 1.0, 1.0, 1.0, inner * 0.95);
            }
            // Faint translucent white interior hint
            if dist < r - 1.2 {
                blend_over(&mut c, 1.0, 1.0, 1.0, 0.10);
            }
            write_px(&mut bgra, size, x, y, c);
        }
    }

    let hs = size / 2;
    CursorBitmap {
        width: size,
        height: size,
        hotspot_x: hs,
        hotspot_y: hs,
        bgra,
    }
}

#[inline]
fn write_px(bgra: &mut [u8], size: u32, x: u32, y: u32, c: [f32; 4]) {
    let idx = ((y * size + x) * 4) as usize;
    bgra[idx] = (clamp01(c[2]) * 255.0).round() as u8;
    bgra[idx + 1] = (clamp01(c[1]) * 255.0).round() as u8;
    bgra[idx + 2] = (clamp01(c[0]) * 255.0).round() as u8;
    bgra[idx + 3] = (clamp01(c[3]) * 255.0).round() as u8;
}

fn create_hcursor_from_bitmap(bmp: &CursorBitmap) -> HCURSOR {
    let stride = ((bmp.width + 31) / 32) * 4;
    let mut mask = vec![0u8; (stride * bmp.height) as usize];
    for y in 0..bmp.height {
        for x in 0..bmp.width {
            let a = bmp.bgra[((y * bmp.width + x) * 4 + 3) as usize];
            if a == 0 {
                mask[(y * stride + x / 8) as usize] |= 0x80 >> (x % 8);
            }
        }
    }
    unsafe {
        let color_bmp = CreateBitmap(
            bmp.width as i32,
            bmp.height as i32,
            1,
            32,
            Some(bmp.bgra.as_ptr() as *const _),
        );
        let mask_bmp = CreateBitmap(
            bmp.width as i32,
            bmp.height as i32,
            1,
            1,
            Some(mask.as_ptr() as *const _),
        );
        let info = ICONINFO {
            fIcon: BOOL(0), // FALSE creates a cursor with hotspot
            xHotspot: bmp.hotspot_x,
            yHotspot: bmp.hotspot_y,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let hicon = CreateIconIndirect(&info).unwrap_or_default();
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
        HCURSOR(hicon.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotate::ColorRgba;

    #[test]
    fn renders_distinct_tool_cursor_bitmaps_with_valid_hotspots_and_alpha() {
        let pen = render_cursor_bitmap(CursorKey::Pen { argb: 0xFFE8_1123, dpi: 96 });
        let hi = render_cursor_bitmap(CursorKey::Highlighter { argb: 0x6EFF_F100, dpi: 96 });
        let er = render_cursor_bitmap(CursorKey::Eraser { radius_px: 12, dpi: 96 });

        for b in [&pen, &hi, &er] {
            assert!(b.hotspot_x < b.width && b.hotspot_y < b.height);
            assert!(b.bgra.chunks_exact(4).any(|p| p[3] > 200), "cursor must have visible pixels");
            assert!(b.bgra.chunks_exact(4).any(|p| p[3] == 0), "cursor must have transparent background");
        }
        // Eraser hotspot must be centered.
        assert_eq!(er.hotspot_x, er.width / 2);
        assert_eq!(er.hotspot_y, er.height / 2);
        // Pen (~20 DIP) and Highlighter (~22 DIP) stay sleek with tight tip hotspots.
        assert_eq!(pen.width, 20);
        assert_eq!(pen.height, 20);
        assert!(pen.hotspot_x <= 2 && pen.hotspot_y <= 2);
        assert_eq!(hi.width, 22);
        assert_eq!(hi.height, 22);
        assert!(hi.hotspot_x <= 3 && hi.hotspot_y <= 3);
    }

    #[test]
    fn cursor_cache_reuses_and_destroys_without_gdi_handle_leaks() {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::Threading::GetCurrentProcess;

        const GR_GDIOBJECTS: u32 = 0;
        extern "system" {
            fn GetGuiResources(hprocess: HANDLE, uiflags: u32) -> u32;
        }

        let mut cache = ToolCursorCache::new();
        // Warm up once so process-level GDI caches stabilize.
        let h0 = cache.pen(ColorRgba::rgb(0xE8, 0x11, 0x23), 96);
        assert_ne!(h0.0, 0);
        // Cache hit returns identical handle.
        let h0_again = cache.pen(ColorRgba::rgb(0xE8, 0x11, 0x23), 96);
        assert_eq!(h0.0, h0_again.0);

        let before = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
        for i in 0..40u8 {
            let h = match i % 3 {
                0 => cache.pen(ColorRgba::rgb(i.wrapping_mul(19), 40, 220), 96),
                1 => cache.highlighter(ColorRgba::rgba(255, i.wrapping_mul(13), 20, 110), 120),
                _ => cache.eraser(6.0 + (i % 12) as f32, 96),
            };
            assert_ne!(h.0, 0);
        }
        cache.clear();
        drop(cache);
        let after = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
        assert!(
            after <= before,
            "GDI object leak detected: before={before} after={after}"
        );
    }
}
