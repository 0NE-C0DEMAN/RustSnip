use super::scene::{arrow_head_points, AnnotationScene};
use super::smoothing::smooth_quadratic_segments;
use super::types::{Annotation, ExportFormat, ShapeKind, ShapeStyle};
use crate::capture::{crop_frame, encode_png_bytes, force_opaque_alpha, CaptureError, FrameBuffer};
use std::path::Path;
use windows::core::Interface;
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN,
    D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1RenderTarget, ID2D1StrokeStyle, D2D1_BITMAP_PROPERTIES,
    D2D1_CAP_STYLE_ROUND, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_LINE_JOIN_ROUND,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_STROKE_STYLE_PROPERTIES,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatBmp, GUID_ContainerFormatJpeg,
    GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppBGRA, GUID_WICPixelFormat32bppPBGRA,
    IWICBitmapFrameEncode, IWICImagingFactory, WICBitmapCacheOnLoad, WICBitmapDitherTypeNone,
    WICBitmapEncoderNoCache, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::StructuredStorage::{
    CreateStreamOnHGlobal, GetHGlobalFromStream, IPropertyBag2,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
    STATFLAG_NONAME, STATSTG,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

fn ensure_com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

/// Shared Direct2D vector renderer used by BOTH the live Main Editor canvas and offscreen export
/// rasterization so exported PNG/JPG/BMP matches the viewport pixel-for-pixel.
pub unsafe fn draw_annotations_d2d(
    rt: &ID2D1RenderTarget,
    factory: &ID2D1Factory,
    round_stroke: &ID2D1StrokeStyle,
    items: &[Annotation],
    origin_x: f32,
    origin_y: f32,
    scale: f32,
) {
    let to_pt = |x: f32, y: f32| D2D_POINT_2F {
        x: origin_x + x * scale,
        y: origin_y + y * scale,
    };

    for item in items {
        match item {
            Annotation::PenStroke {
                points,
                color,
                width,
                ..
            }
            | Annotation::HighlighterStroke {
                points,
                color,
                width,
                ..
            } => {
                if points.is_empty() {
                    continue;
                }
                let Ok(brush) = rt.CreateSolidColorBrush(&color.to_d2d(), None) else {
                    continue;
                };
                let sw = (*width * scale).max(1.0);
                if points.len() == 1 {
                    let c = to_pt(points[0].x, points[0].y);
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: c,
                            radiusX: sw * 0.5,
                            radiusY: sw * 0.5,
                        },
                        &brush,
                    );
                } else if let Ok(path) = factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        let segs = smooth_quadratic_segments(points);
                        if let Some(first) = segs.first() {
                            sink.BeginFigure(
                                to_pt(first.start.x, first.start.y),
                                D2D1_FIGURE_BEGIN_HOLLOW,
                            );
                            for seg in &segs {
                                sink.AddQuadraticBezier(
                                    &windows::Win32::Graphics::Direct2D::D2D1_QUADRATIC_BEZIER_SEGMENT {
                                        point1: to_pt(seg.ctrl.x, seg.ctrl.y),
                                        point2: to_pt(seg.end.x, seg.end.y),
                                    },
                                );
                            }
                            sink.EndFigure(D2D1_FIGURE_END_OPEN);
                            let _ = sink.Close();
                            rt.DrawGeometry(&path, &brush, sw, Some(round_stroke));
                        }
                    }
                }
            }
            Annotation::Shape {
                kind,
                start,
                end,
                color,
                stroke_width,
                style,
                ..
            } => {
                let Ok(brush) = rt.CreateSolidColorBrush(&color.to_d2d(), None) else {
                    continue;
                };
                let sw = (*stroke_width * scale).max(1.0);
                let p0 = to_pt(start.x, start.y);
                let p1 = to_pt(end.x, end.y);
                match kind {
                    ShapeKind::Line => {
                        rt.DrawLine(p0, p1, &brush, sw, Some(round_stroke));
                    }
                    ShapeKind::Arrow => {
                        rt.DrawLine(p0, p1, &brush, sw, Some(round_stroke));
                        let (w1, w2) = arrow_head_points(*start, *end, *stroke_width);
                        let wp1 = to_pt(w1.x, w1.y);
                        let wp2 = to_pt(w2.x, w2.y);
                        rt.DrawLine(p1, wp1, &brush, sw, Some(round_stroke));
                        rt.DrawLine(p1, wp2, &brush, sw, Some(round_stroke));
                    }
                    ShapeKind::Rectangle => {
                        let rect = D2D_RECT_F {
                            left: p0.x.min(p1.x),
                            top: p0.y.min(p1.y),
                            right: p0.x.max(p1.x),
                            bottom: p0.y.max(p1.y),
                        };
                        if *style == ShapeStyle::Filled {
                            rt.FillRectangle(&rect, &brush);
                        } else {
                            rt.DrawRectangle(&rect, &brush, sw, Some(round_stroke));
                        }
                    }
                    ShapeKind::Oval => {
                        let left = p0.x.min(p1.x);
                        let top = p0.y.min(p1.y);
                        let right = p0.x.max(p1.x);
                        let bottom = p0.y.max(p1.y);
                        let ellipse = D2D1_ELLIPSE {
                            point: D2D_POINT_2F {
                                x: (left + right) * 0.5,
                                y: (top + bottom) * 0.5,
                            },
                            radiusX: (right - left) * 0.5,
                            radiusY: (bottom - top) * 0.5,
                        };
                        if *style == ShapeStyle::Filled {
                            rt.FillEllipse(&ellipse, &brush);
                        } else {
                            rt.DrawEllipse(&ellipse, &brush, sw, Some(round_stroke));
                        }
                    }
                }
            }
            Annotation::Redaction { rect, .. } => {
                let n = rect.normalized();
                let mut left = origin_x + n.left * scale;
                let mut top = origin_y + n.top * scale;
                let mut right = origin_x + n.right * scale;
                let mut bottom = origin_y + n.bottom * scale;
                // Snap outward at 1:1 export scale so zero anti-aliased edge pixels leak text.
                if (scale - 1.0).abs() < 1e-3 {
                    left = left.floor();
                    top = top.floor();
                    right = right.ceil();
                    bottom = bottom.ceil();
                }
                let d2d_rect = D2D_RECT_F {
                    left,
                    top,
                    right,
                    bottom,
                };
                if let Ok(black) = rt.CreateSolidColorBrush(
                    &windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 1.0,
                    },
                    None,
                ) {
                    let prev_aa = rt.GetAntialiasMode();
                    rt.SetAntialiasMode(
                        windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED,
                    );
                    rt.FillRectangle(&d2d_rect, &black);
                    rt.SetAntialiasMode(prev_aa);
                }
            }
        }
    }
}

/// Flattens `base` + all non-destructive vector annotations at 1:1 resolution using Direct2D,
/// then applies the committed crop rectangle cleanly.
pub fn rasterize_scene(
    base: &FrameBuffer,
    scene: &AnnotationScene,
) -> Result<FrameBuffer, CaptureError> {
    let crop = scene.effective_bounds();
    if scene.annotations().is_empty() {
        let mut zero_base = base.clone();
        zero_base.origin_x = 0;
        zero_base.origin_y = 0;
        if crop == scene.full_bounds() {
            return Ok(zero_base);
        }
        let mut out = crop_frame(&zero_base, crop)?;
        out.origin_x = 0;
        out.origin_y = 0;
        return Ok(out);
    }

    ensure_com_init();
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| CaptureError::Codec(format!("WIC init failed: {e}")))?;
        let wic_bmp = wic
            .CreateBitmap(
                base.width,
                base.height,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapCacheOnLoad,
            )
            .map_err(|e| CaptureError::Codec(format!("CreateBitmap failed: {e}")))?;

        let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
            .map_err(|e| CaptureError::Win32(format!("D2D1CreateFactory failed: {e}")))?;
        let round_props = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            dashCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            miterLimit: 2.0,
            ..Default::default()
        };
        let round_stroke = factory
            .CreateStrokeStyle(&round_props, None)
            .map_err(|e| CaptureError::Win32(format!("CreateStrokeStyle failed: {e}")))?;

        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let rt: ID2D1RenderTarget = factory
            .CreateWicBitmapRenderTarget(&wic_bmp, &rt_props)
            .map_err(|e| CaptureError::Win32(format!("CreateWicBitmapRenderTarget failed: {e}")))?;

        // Premultiply copy into D2D bitmap if source has partial alpha (e.g. freeform snip).
        let mut premul = base.pixels.clone();
        for px in premul.chunks_exact_mut(4) {
            let a = px[3] as u16;
            if a < 255 {
                px[0] = ((px[0] as u16 * a) / 255) as u8;
                px[1] = ((px[1] as u16 * a) / 255) as u8;
                px[2] = ((px[2] as u16 * a) / 255) as u8;
            }
        }
        let bmp_props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let bg_bmp = rt
            .CreateBitmap(
                D2D_SIZE_U {
                    width: base.width,
                    height: base.height,
                },
                Some(premul.as_ptr() as *const _),
                base.stride() as u32,
                &bmp_props,
            )
            .map_err(|e| CaptureError::Win32(format!("CreateBitmap D2D failed: {e}")))?;

        rt.BeginDraw();
        rt.Clear(Some(&windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));
        let full_dst = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: base.width as f32,
            bottom: base.height as f32,
        };
        rt.DrawBitmap(
            &bg_bmp,
            Some(&full_dst),
            1.0,
            windows::Win32::Graphics::Direct2D::D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            None,
        );
        draw_annotations_d2d(&rt, &factory, &round_stroke, scene.annotations(), 0.0, 0.0, 1.0);
        rt.EndDraw(None, None)
            .map_err(|e| CaptureError::Win32(format!("EndDraw rasterize failed: {e}")))?;

        let mut out = FrameBuffer::new(base.width, base.height, 0, 0);
        let _ = wic_bmp.cast::<windows::Win32::Graphics::Imaging::IWICBitmapSource>();
        wic_bmp
            .CopyPixels(std::ptr::null(), base.width * 4, &mut out.pixels)
            .map_err(|e| CaptureError::Codec(format!("CopyPixels failed: {e}")))?;

        // Check if original image was fully opaque; if so, preserve solid alpha 255.
        // Otherwise convert D2D's premultiplied PBGRA back to straight BGRA so PNG/JPEG/BMP
        // encoders never double-premultiply or darken semi-transparent strokes/edges.
        let src_has_transparency = base.pixels.chunks_exact(4).any(|px| px[3] < 255);
        if !src_has_transparency {
            force_opaque_alpha(&mut out.pixels);
        } else {
            unpremultiply_bgra_in_place(&mut out.pixels);
        }

        if crop == scene.full_bounds() {
            Ok(out)
        } else {
            let mut cropped = crop_frame(&out, crop)?;
            cropped.origin_x = 0;
            cropped.origin_y = 0;
            Ok(cropped)
        }
    }
}

fn unpremultiply_bgra_in_place(pixels: &mut [u8]) {
    for px in pixels.chunks_exact_mut(4) {
        let a = px[3] as u16;
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            px[0] = ((px[0] as u16 * 255 + a / 2) / a).min(255) as u8;
            px[1] = ((px[1] as u16 * 255 + a / 2) / a).min(255) as u8;
            px[2] = ((px[2] as u16 * 255 + a / 2) / a).min(255) as u8;
        }
    }
}

/// Encodes a `FrameBuffer` into PNG, JPEG, or BMP bytes via WIC (zero external image crate bloat).
pub fn encode_image_bytes(
    frame: &FrameBuffer,
    format: ExportFormat,
) -> Result<Vec<u8>, CaptureError> {
    if format == ExportFormat::Png {
        return encode_png_bytes(frame);
    }
    if frame.width == 0 || frame.height == 0 {
        return Err(CaptureError::InvalidRegion);
    }
    ensure_com_init();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| CaptureError::Codec(format!("WIC init failed: {e}")))?;
        let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)
            .map_err(|e| CaptureError::Codec(format!("CreateStreamOnHGlobal failed: {e}")))?;

        let container = match format {
            ExportFormat::Jpeg => &GUID_ContainerFormatJpeg,
            ExportFormat::Bmp => &GUID_ContainerFormatBmp,
            ExportFormat::Png => unreachable!(),
        };
        let encoder = factory
            .CreateEncoder(container, std::ptr::null())
            .map_err(|e| CaptureError::Codec(format!("CreateEncoder failed: {e}")))?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|e| CaptureError::Codec(format!("encoder.Initialize failed: {e}")))?;

        let mut frame_enc: Option<IWICBitmapFrameEncode> = None;
        let mut props: Option<IPropertyBag2> = None;
        encoder
            .CreateNewFrame(&mut frame_enc, &mut props)
            .map_err(|e| CaptureError::Codec(format!("CreateNewFrame failed: {e}")))?;
        let frame_enc = frame_enc
            .ok_or_else(|| CaptureError::Codec("CreateNewFrame returned null".into()))?;
        frame_enc
            .Initialize(props.as_ref())
            .map_err(|e| CaptureError::Codec(format!("frame_enc.Initialize failed: {e}")))?;
        frame_enc
            .SetSize(frame.width, frame.height)
            .map_err(|e| CaptureError::Codec(format!("SetSize failed: {e}")))?;

        // Convert BGRA to 24bpp BGR for JPEG/BMP compatibility (composite transparent onto white).
        let mut fmt = GUID_WICPixelFormat24bppBGR;
        frame_enc
            .SetPixelFormat(&mut fmt)
            .map_err(|e| CaptureError::Codec(format!("SetPixelFormat failed: {e}")))?;

        let row_bytes = (frame.width as usize * 3 + 3) & !3;
        let mut bgr = vec![0u8; row_bytes * frame.height as usize];
        for y in 0..frame.height as usize {
            for x in 0..frame.width as usize {
                let s = (y * frame.width as usize + x) * 4;
                let d = y * row_bytes + x * 3;
                let a = frame.pixels[s + 3] as u16;
                if a == 255 {
                    bgr[d] = frame.pixels[s];
                    bgr[d + 1] = frame.pixels[s + 1];
                    bgr[d + 2] = frame.pixels[s + 2];
                } else {
                    let inv = 255 - a;
                    bgr[d] = ((frame.pixels[s] as u16 * a + 255 * inv) / 255) as u8;
                    bgr[d + 1] = ((frame.pixels[s + 1] as u16 * a + 255 * inv) / 255) as u8;
                    bgr[d + 2] = ((frame.pixels[s + 2] as u16 * a + 255 * inv) / 255) as u8;
                }
            }
        }
        frame_enc
            .WritePixels(frame.height, row_bytes as u32, &bgr)
            .map_err(|e| CaptureError::Codec(format!("WritePixels failed: {e}")))?;
        frame_enc
            .Commit()
            .map_err(|e| CaptureError::Codec(format!("frame_enc.Commit failed: {e}")))?;
        encoder
            .Commit()
            .map_err(|e| CaptureError::Codec(format!("encoder.Commit failed: {e}")))?;

        let mut stat = STATSTG::default();
        stream
            .Stat(&mut stat, STATFLAG_NONAME)
            .map_err(|e| CaptureError::Codec(format!("stream.Stat failed: {e}")))?;
        let hglobal = GetHGlobalFromStream(&stream)
            .map_err(|e| CaptureError::Codec(format!("GetHGlobalFromStream failed: {e}")))?;
        let cap = GlobalSize(hglobal);
        let written = (stat.cbSize as usize).min(cap);
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            return Err(CaptureError::Codec("GlobalLock returned null".into()));
        }
        let bytes = std::slice::from_raw_parts(ptr as *const u8, written).to_vec();
        let _ = GlobalUnlock(hglobal);
        Ok(bytes)
    }
}

pub fn save_image_file(
    frame: &FrameBuffer,
    path: &Path,
    format: ExportFormat,
) -> Result<Vec<u8>, CaptureError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| CaptureError::Codec(format!("create_dir_all failed: {e}")))?;
        }
    }
    let bytes = encode_image_bytes(frame, format)?;
    std::fs::write(path, &bytes).map_err(|e| CaptureError::Codec(format!("write failed: {e}")))?;
    Ok(bytes)
}

/// Decodes PNG/JPG/BMP/etc. bytes via WIC into a 32-bit BGRA `FrameBuffer`.
pub fn decode_image_file(path: &Path) -> Result<FrameBuffer, CaptureError> {
    let raw = std::fs::read(path)
        .map_err(|e| CaptureError::Codec(format!("read image file failed: {e}")))?;
    if raw.is_empty() {
        return Err(CaptureError::Codec("empty image file".into()));
    }
    ensure_com_init();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| CaptureError::Codec(format!("WIC init failed: {e}")))?;
        let stream = factory
            .CreateStream()
            .map_err(|e| CaptureError::Codec(format!("CreateStream failed: {e}")))?;
        stream
            .InitializeFromMemory(&raw)
            .map_err(|e| CaptureError::Codec(format!("InitializeFromMemory failed: {e}")))?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .map_err(|e| CaptureError::Codec(format!("CreateDecoderFromStream failed: {e}")))?;
        let wic_frame = decoder
            .GetFrame(0)
            .map_err(|e| CaptureError::Codec(format!("GetFrame(0) failed: {e}")))?;
        let mut w = 0u32;
        let mut h = 0u32;
        wic_frame
            .GetSize(&mut w, &mut h)
            .map_err(|e| CaptureError::Codec(format!("GetSize failed: {e}")))?;
        let converter = factory
            .CreateFormatConverter()
            .map_err(|e| CaptureError::Codec(format!("CreateFormatConverter failed: {e}")))?;
        converter
            .Initialize(
                &wic_frame,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| CaptureError::Codec(format!("converter.Initialize failed: {e}")))?;
        let mut frame = FrameBuffer::new(w, h, 0, 0);
        converter
            .CopyPixels(std::ptr::null(), w * 4, &mut frame.pixels)
            .map_err(|e| CaptureError::Codec(format!("CopyPixels failed: {e}")))?;
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotate::types::{ColorRgba, PointF, RectF};
    use crate::capture::RectI;

    fn solid_frame(w: u32, h: u32, b: u8, g: u8, r: u8) -> FrameBuffer {
        let mut fb = FrameBuffer::new(w, h, 0, 0);
        for px in fb.pixels.chunks_exact_mut(4) {
            px[0] = b;
            px[1] = g;
            px[2] = r;
            px[3] = 255;
        }
        fb
    }

    #[test]
    fn rasterize_applies_strokes_highlighter_and_crop() {
        let base = solid_frame(200, 120, 40, 40, 40);
        let mut scene = AnnotationScene::new(200, 120);
        // Red line horizontally at y=40 from x=20 to x=160
        scene.push_annotation(Annotation::Shape {
            id: 0,
            kind: ShapeKind::Line,
            start: PointF::new(20.0, 40.0),
            end: PointF::new(160.0, 40.0),
            color: ColorRgba::rgb(255, 0, 0),
            stroke_width: 4.0,
            style: ShapeStyle::Outline,
        });
        // Yellow translucent highlighter bar at y=80
        scene.push_annotation(Annotation::HighlighterStroke {
            id: 0,
            points: vec![PointF::new(20.0, 80.0), PointF::new(160.0, 80.0)],
            color: ColorRgba::rgba(255, 240, 0, 120),
            width: 18.0,
        });
        scene.set_crop(Some(RectI::new(10, 20, 180, 100)));

        let out = rasterize_scene(&base, &scene).expect("rasterize");
        assert_eq!(out.width, 170);
        assert_eq!(out.height, 80);

        // Red line shifted by crop origin (10, 20) -> (80, 20)
        let line_px = out.pixel_at_screen(80, 20).unwrap();
        assert!(line_px[2] > 200 && line_px[0] < 30, "expected red stroke, got {line_px:?}");

        // Highlighter shifted -> (80, 60): blended yellow, brighter R & G than background 40
        let hi_px = out.pixel_at_screen(80, 60).unwrap();
        assert!(hi_px[2] > 100 && hi_px[1] > 100 && hi_px[0] < 50, "expected translucent yellow, got {hi_px:?}");

        // Untouched corner stays background gray (40,40,40)
        let bg_px = out.pixel_at_screen(5, 5).unwrap();
        assert_eq!(bg_px, [40, 40, 40, 255]);
    }

    #[test]
    fn crop_without_annotations_works_when_source_has_nonzero_desktop_origin() {
        let mut base = solid_frame(200, 120, 10, 20, 30);
        base.origin_x = 1280;
        base.origin_y = 400;
        let mut scene = AnnotationScene::new(200, 120);
        scene.set_crop(Some(RectI::new(20, 10, 120, 90)));

        let out = rasterize_scene(&base, &scene).expect("crop non-zero origin base");
        assert_eq!(out.width, 100);
        assert_eq!(out.height, 80);
        assert_eq!(out.origin_x, 0);
        assert_eq!(out.origin_y, 0);
        assert_eq!(out.pixel_at_screen(5, 5), Some([10, 20, 30, 255]));
    }

    #[test]
    fn rasterize_transparent_source_returns_straight_bgra() {
        // Transparent background with a single opaque red stroke: semi-transparent highlighter
        // over transparent canvas must come back straight (not darkened/premultiplied).
        let base = FrameBuffer::new(100, 60, 0, 0); // all alpha=0
        let mut scene = AnnotationScene::new(100, 60);
        scene.push_annotation(Annotation::HighlighterStroke {
            id: 0,
            points: vec![PointF::new(10.0, 30.0), PointF::new(90.0, 30.0)],
            color: ColorRgba::rgba(255, 240, 0, 128),
            width: 16.0,
        });

        let out = rasterize_scene(&base, &scene).expect("rasterize transparent");
        let mid = out.pixel_at_screen(50, 30).unwrap();
        assert!(mid[3] >= 120 && mid[3] <= 136, "expected ~128 alpha, got {mid:?}");
        // Straight BGRA keeps R near 255 (premultiplied would have left R near 128).
        assert!(mid[2] >= 240 && mid[1] >= 225 && mid[0] <= 10, "expected straight yellow, got {mid:?}");
        // Untouched transparent pixel stays zeroed.
        assert_eq!(out.pixel_at_screen(5, 5).unwrap(), [0, 0, 0, 0]);
    }

    #[test]
    fn encodes_png_jpg_and_bmp_headers_cleanly() {
        let fb = solid_frame(32, 24, 20, 120, 220);
        let png = encode_image_bytes(&fb, ExportFormat::Png).expect("png");
        assert!(png.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]));
        assert_eq!(&png[png.len() - 12..png.len() - 4], &[0, 0, 0, 0, b'I', b'E', b'N', b'D']);

        let jpg = encode_image_bytes(&fb, ExportFormat::Jpeg).expect("jpg");
        assert!(jpg.starts_with(&[0xFF, 0xD8, 0xFF]), "JPEG SOI marker");
        assert!(jpg.ends_with(&[0xFF, 0xD9]), "JPEG EOI marker");

        let bmp = encode_image_bytes(&fb, ExportFormat::Bmp).expect("bmp");
        assert!(bmp.starts_with(b"BM"), "BMP signature");
        assert!(bmp.len() > 54);
    }

    #[test]
    fn redaction_rasterizes_solid_opaque_black_and_aligns_with_crop() {
        let base = solid_frame(240, 120, 255, 255, 255); // bright white canvas
        let mut scene = AnnotationScene::new(240, 120);
        scene.push_annotation(Annotation::Redaction {
            id: 0,
            rect: RectF::new(50.5, 30.2, 170.3, 60.8),
        });
        scene.set_crop(Some(RectI::new(20, 10, 200, 100)));

        let out = rasterize_scene(&base, &scene).expect("rasterize redaction");
        assert_eq!(out.width, 180);
        assert_eq!(out.height, 90);

        // Redaction floor/ceil -> [50..171, 30..61], shifted by crop (20,10) -> [30..151, 20..51]
        for y in 20..51 {
            for x in 30..151 {
                assert_eq!(
                    out.pixel_at_screen(x, y),
                    Some([0, 0, 0, 255]),
                    "expected solid #000000 at ({x},{y})"
                );
            }
        }
        // Surrounding pixel stays untouched pure white.
        assert_eq!(out.pixel_at_screen(10, 10), Some([255, 255, 255, 255]));
        assert_eq!(out.pixel_at_screen(160, 35), Some([255, 255, 255, 255]));

        // Verify PNG round-trip preserves exact #000000 pixels.
        let png = encode_image_bytes(&out, ExportFormat::Png).expect("png");
        let dec = crate::capture::decode_png_bytes(&png).expect("decode");
        assert_eq!(dec.pixel_at_screen(90, 35), Some([0, 0, 0, 255]));
    }
}
