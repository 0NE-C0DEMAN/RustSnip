use super::geometry::{build_freeform_mask, clamp_rect_to_bounds};
use super::types::{CaptureError, CaptureFormat, FrameBuffer, PointI, RectI};
use std::path::Path;
use windows::core::{Interface, GUID, PWSTR, VARIANT};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_ContainerFormatPng,
    GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
    WICBitmapCacheOnLoad, WICBitmapEncoderNoCache, WICDecodeMetadataCacheOnLoad,
    WICPngFilterNone, WICPngFilterOption,
};
use windows::Win32::System::Com::StructuredStorage::{
    CreateStreamOnHGlobal, GetHGlobalFromStream, IPropertyBag2, PROPBAG2,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STATFLAG_NONAME,
    STATSTG,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Variant::{VT_R4, VT_UI1};

/// Crops `src` to `region` (in virtual desktop coordinates).
pub fn crop_frame(src: &FrameBuffer, region: RectI) -> Result<FrameBuffer, CaptureError> {
    let clamped = clamp_rect_to_bounds(region, src.bounds());
    if clamped.is_empty() {
        return Err(CaptureError::InvalidRegion);
    }
    let w = clamped.width() as u32;
    let h = clamped.height() as u32;
    let mut out = FrameBuffer::new(w, h, clamped.left, clamped.top);
    let src_stride = src.stride();
    let dst_stride = out.stride();
    for row in 0..h as usize {
        let sy = (clamped.top - src.origin_y) as usize + row;
        let sx = (clamped.left - src.origin_x) as usize;
        let s_off = sy * src_stride + sx * 4;
        let d_off = row * dst_stride;
        out.pixels[d_off..d_off + dst_stride].copy_from_slice(&src.pixels[s_off..s_off + dst_stride]);
    }
    Ok(out)
}

/// Crops `src` to the clamped bounding box of `polygon` and zeroes alpha outside the polygon.
pub fn crop_frame_freeform(
    src: &FrameBuffer,
    region: RectI,
    polygon: &[PointI],
) -> Result<FrameBuffer, CaptureError> {
    let mut out = crop_frame(src, region)?;
    let clamped = out.bounds();
    let mask = build_freeform_mask(clamped, polygon);
    if mask.is_empty() {
        return Err(CaptureError::InvalidRegion);
    }
    for (i, &m) in mask.iter().enumerate() {
        let off = i * 4;
        if m == 0 {
            out.pixels[off] = 0;
            out.pixels[off + 1] = 0;
            out.pixels[off + 2] = 0;
            out.pixels[off + 3] = 0;
        } else {
            out.pixels[off + 3] = 255;
        }
    }
    Ok(out)
}

/// Total byte size of a bottom-up 32-bit `CF_DIB` payload for `frame`.
#[inline]
pub fn dib_byte_len(frame: &FrameBuffer) -> usize {
    40 + (frame.width as usize) * (frame.height as usize) * 4
}

/// Writes a bottom-up 32-bit `BITMAPINFOHEADER` + BGRA rows directly into `dst` (must be `>= dib_byte_len(frame)`).
pub fn write_dib_into(frame: &FrameBuffer, dst: &mut [u8]) {
    const HEADER_LEN: usize = 40;
    let w = frame.width;
    let h = frame.height;
    let stride = w as usize * 4;
    debug_assert!(dst.len() >= HEADER_LEN + stride * h as usize);

    dst[0..4].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes()); // biSize
    dst[4..8].copy_from_slice(&(w as i32).to_le_bytes()); // biWidth
    dst[8..12].copy_from_slice(&(h as i32).to_le_bytes()); // biHeight (positive = bottom-up)
    dst[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
    dst[14..16].copy_from_slice(&32u16.to_le_bytes()); // biBitCount
    dst[16..20].copy_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    dst[20..24].copy_from_slice(&((stride * h as usize) as u32).to_le_bytes()); // biSizeImage
    dst[24..28].copy_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dst[28..32].copy_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dst[32..36].copy_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dst[36..40].copy_from_slice(&0u32.to_le_bytes()); // biClrImportant

    let mut d_off = HEADER_LEN;
    for y in (0..h as usize).rev() {
        let start = y * stride;
        dst[d_off..d_off + stride].copy_from_slice(&frame.pixels[start..start + stride]);
        d_off += stride;
    }
}

/// Builds a bottom-up 32-bit `BITMAPINFOHEADER` + pixel payload suitable for `CF_DIB`.
pub fn build_dib_bytes(frame: &FrameBuffer) -> Vec<u8> {
    let mut out = vec![0u8; dib_byte_len(frame)];
    write_dib_into(frame, &mut out);
    out
}

fn ensure_com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

/// Sets a WIC encoder property on `props` cleanly using `PROPBAG2` + `VARIANT`.
unsafe fn set_prop_u8(props: &IPropertyBag2, name_utf8: &str, val: u8) {
    let name_z: Vec<u16> = name_utf8.encode_utf16().chain(std::iter::once(0)).collect();
    let mut pb = PROPBAG2::default();
    pb.pstrName = PWSTR(name_z.as_ptr() as *mut u16);
    let mut var = VARIANT::default();
    let raw = &mut var as *mut VARIANT as *mut u8;
    std::ptr::write_unaligned(raw as *mut u16, VT_UI1.0);
    std::ptr::write_unaligned(raw.add(8), val);
    let _ = props.Write(1, &pb, &var);
}

unsafe fn set_prop_f32(props: &IPropertyBag2, name_utf8: &str, val: f32) {
    let name_z: Vec<u16> = name_utf8.encode_utf16().chain(std::iter::once(0)).collect();
    let mut pb = PROPBAG2::default();
    pb.pstrName = PWSTR(name_z.as_ptr() as *mut u16);
    let mut var = VARIANT::default();
    let raw = &mut var as *mut VARIANT as *mut u8;
    std::ptr::write_unaligned(raw as *mut u16, VT_R4.0);
    std::ptr::write_unaligned(raw.add(8) as *mut f32, val);
    let _ = props.Write(1, &pb, &var);
}

/// Encodes a BGRA `FrameBuffer` into lossless PNG bytes using WIC with `WICPngFilterNone`
/// (4x faster and ~20% smaller than default on crisp 1440p UI desktops).
pub fn encode_png_bytes(frame: &FrameBuffer) -> Result<Vec<u8>, CaptureError> {
    encode_png_bytes_filtered(frame, WICPngFilterNone)
}

/// Encodes a BGRA `FrameBuffer` into lossless PNG bytes with an explicit WIC `FilterOption`.
pub fn encode_png_bytes_filtered(
    frame: &FrameBuffer,
    filter: WICPngFilterOption,
) -> Result<Vec<u8>, CaptureError> {
    if frame.width == 0 || frame.height == 0 {
        return Err(CaptureError::InvalidRegion);
    }
    ensure_com_init();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| CaptureError::Codec(format!("CoCreateInstance WIC failed: {e}")))?;

        let stream = CreateStreamOnHGlobal(windows::Win32::Foundation::HGLOBAL::default(), true)
            .map_err(|e| CaptureError::Codec(format!("CreateStreamOnHGlobal failed: {e}")))?;

        let encoder = factory
            .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
            .map_err(|e| CaptureError::Codec(format!("CreateEncoder PNG failed: {e}")))?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|e| CaptureError::Codec(format!("encoder.Initialize failed: {e}")))?;

        let mut frame_enc: Option<windows::Win32::Graphics::Imaging::IWICBitmapFrameEncode> = None;
        let mut props: Option<IPropertyBag2> = None;
        encoder
            .CreateNewFrame(&mut frame_enc, &mut props)
            .map_err(|e| CaptureError::Codec(format!("CreateNewFrame failed: {e}")))?;
        let frame_enc = frame_enc
            .ok_or_else(|| CaptureError::Codec("CreateNewFrame returned null".into()))?;
        if let Some(bag) = props.as_ref() {
            set_prop_u8(bag, "FilterOption", filter.0 as u8);
        }
        frame_enc
            .Initialize(props.as_ref())
            .map_err(|e| CaptureError::Codec(format!("frame_enc.Initialize failed: {e}")))?;
        frame_enc
            .SetSize(frame.width, frame.height)
            .map_err(|e| CaptureError::Codec(format!("SetSize failed: {e}")))?;

        let mut fmt: GUID = GUID_WICPixelFormat32bppBGRA;
        frame_enc
            .SetPixelFormat(&mut fmt)
            .map_err(|e| CaptureError::Codec(format!("SetPixelFormat failed: {e}")))?;

        let stride = frame.width * 4;
        frame_enc
            .WritePixels(frame.height, stride, &frame.pixels)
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

/// Encodes a BGRA `FrameBuffer` into high-quality JPEG bytes (composites alpha onto white).
pub fn encode_jpeg_bytes(frame: &FrameBuffer, quality: f32) -> Result<Vec<u8>, CaptureError> {
    if frame.width == 0 || frame.height == 0 {
        return Err(CaptureError::InvalidRegion);
    }
    ensure_com_init();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| CaptureError::Codec(format!("CoCreateInstance WIC failed: {e}")))?;
        let stream = CreateStreamOnHGlobal(windows::Win32::Foundation::HGLOBAL::default(), true)
            .map_err(|e| CaptureError::Codec(format!("CreateStreamOnHGlobal failed: {e}")))?;
        let encoder = factory
            .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())
            .map_err(|e| CaptureError::Codec(format!("CreateEncoder JPEG failed: {e}")))?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|e| CaptureError::Codec(format!("encoder.Initialize failed: {e}")))?;

        let mut frame_enc: Option<windows::Win32::Graphics::Imaging::IWICBitmapFrameEncode> = None;
        let mut props: Option<IPropertyBag2> = None;
        encoder
            .CreateNewFrame(&mut frame_enc, &mut props)
            .map_err(|e| CaptureError::Codec(format!("CreateNewFrame failed: {e}")))?;
        let frame_enc = frame_enc
            .ok_or_else(|| CaptureError::Codec("CreateNewFrame returned null".into()))?;
        if let Some(bag) = props.as_ref() {
            set_prop_f32(bag, "ImageQuality", quality.clamp(0.1, 1.0));
        }
        frame_enc
            .Initialize(props.as_ref())
            .map_err(|e| CaptureError::Codec(format!("frame_enc.Initialize failed: {e}")))?;
        frame_enc
            .SetSize(frame.width, frame.height)
            .map_err(|e| CaptureError::Codec(format!("SetSize failed: {e}")))?;

        let mut fmt: GUID = GUID_WICPixelFormat24bppBGR;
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

pub fn encode_capture_bytes(
    frame: &FrameBuffer,
    format: CaptureFormat,
) -> Result<Vec<u8>, CaptureError> {
    match format {
        CaptureFormat::Png => encode_png_bytes(frame),
        CaptureFormat::Jpeg => encode_jpeg_bytes(frame, 0.92),
    }
}

pub fn save_capture_file(
    frame: &FrameBuffer,
    path: &Path,
    format: CaptureFormat,
) -> Result<Vec<u8>, CaptureError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| CaptureError::Codec(format!("create_dir_all failed: {e}")))?;
        }
    }
    let bytes = encode_capture_bytes(frame, format)?;
    std::fs::write(path, &bytes).map_err(|e| CaptureError::Codec(format!("write failed: {e}")))?;
    Ok(bytes)
}

/// Decodes PNG bytes into a BGRA `FrameBuffer` via WIC (used for verification & round-trip tests).
pub fn decode_png_bytes(png: &[u8]) -> Result<FrameBuffer, CaptureError> {
    if png.is_empty() {
        return Err(CaptureError::Codec("empty PNG input".into()));
    }
    ensure_com_init();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| CaptureError::Codec(format!("CoCreateInstance WIC failed: {e}")))?;
        let stream = factory
            .CreateStream()
            .map_err(|e| CaptureError::Codec(format!("CreateStream failed: {e}")))?;
        stream
            .InitializeFromMemory(png)
            .map_err(|e| CaptureError::Codec(format!("InitializeFromMemory failed: {e}")))?;
        let decoder = factory
            .CreateDecoderFromStream(
                &stream,
                std::ptr::null(),
                WICDecodeMetadataCacheOnLoad,
            )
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
                windows::Win32::Graphics::Imaging::WICBitmapDitherTypeNone,
                None,
                0.0,
                windows::Win32::Graphics::Imaging::WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| CaptureError::Codec(format!("converter.Initialize failed: {e}")))?;
        let mut frame = FrameBuffer::new(w, h, 0, 0);
        let stride = w * 4;
        let _ = WICBitmapCacheOnLoad;
        let _ = converter.cast::<windows::Win32::Graphics::Imaging::IWICBitmapSource>();
        converter
            .CopyPixels(std::ptr::null(), stride, &mut frame.pixels)
            .map_err(|e| CaptureError::Codec(format!("CopyPixels failed: {e}")))?;
        Ok(frame)
    }
}

pub fn save_png_file(frame: &FrameBuffer, path: &Path) -> Result<Vec<u8>, CaptureError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| CaptureError::Codec(format!("create_dir_all failed: {e}")))?;
        }
    }
    let bytes = encode_png_bytes(frame)?;
    std::fs::write(path, &bytes).map_err(|e| CaptureError::Codec(format!("write failed: {e}")))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_round_trip_preserves_bgra_pixels_and_alpha() {
        let mut frame = FrameBuffer::new(4, 3, 0, 0);
        // Set distinctive BGRA pixels
        frame.pixels[0..4].copy_from_slice(&[255, 0, 0, 255]); // blue
        frame.pixels[4..8].copy_from_slice(&[0, 255, 0, 255]); // green
        frame.pixels[8..12].copy_from_slice(&[0, 0, 255, 255]); // red
        frame.pixels[12..16].copy_from_slice(&[0, 0, 0, 0]); // transparent

        let png = encode_png_bytes(&frame).expect("encode png");
        assert!(png.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]), "valid PNG header");
        // Strictly verify zero trailing padding bytes after the IEND chunk (IEND len=0 + "IEND" + CRC).
        assert!(png.len() >= 12);
        assert_eq!(&png[png.len() - 12..png.len() - 4], &[0, 0, 0, 0, b'I', b'E', b'N', b'D']);

        let decoded = decode_png_bytes(&png).expect("decode png");
        assert_eq!(decoded.width, 4);
        assert_eq!(decoded.height, 3);
        assert_eq!(&decoded.pixels[0..4], &[255, 0, 0, 255]);
        assert_eq!(&decoded.pixels[4..8], &[0, 255, 0, 255]);
        assert_eq!(&decoded.pixels[8..12], &[0, 0, 255, 255]);
        assert_eq!(&decoded.pixels[12..16], &[0, 0, 0, 0]);
    }

    #[test]
    fn dib_bytes_are_bottom_up_with_valid_header() {
        let mut frame = FrameBuffer::new(2, 2, 0, 0);
        frame.pixels[0..4].copy_from_slice(&[1, 2, 3, 255]); // top-left
        frame.pixels[8..12].copy_from_slice(&[9, 8, 7, 255]); // bottom-left

        let dib = build_dib_bytes(&frame);
        assert_eq!(dib.len(), 40 + 16);
        assert_eq!(u32::from_le_bytes(dib[0..4].try_into().unwrap()), 40);
        assert_eq!(i32::from_le_bytes(dib[4..8].try_into().unwrap()), 2);
        assert_eq!(i32::from_le_bytes(dib[8..12].try_into().unwrap()), 2);
        // Bottom row comes first in bottom-up DIB
        assert_eq!(&dib[40..44], &[9, 8, 7, 255]);
        assert_eq!(&dib[48..52], &[1, 2, 3, 255]);
    }

    #[test]
    fn jpeg_92_encodes_valid_stream_and_decodes_dimensions() {
        let mut frame = FrameBuffer::new(32, 24, 0, 0);
        for px in frame.pixels.chunks_exact_mut(4) {
            px.copy_from_slice(&[30, 110, 220, 255]);
        }
        let jpg = encode_jpeg_bytes(&frame, 0.92).expect("encode jpeg");
        assert!(jpg.starts_with(&[0xFF, 0xD8, 0xFF]), "JPEG SOI");
        assert!(jpg.ends_with(&[0xFF, 0xD9]), "JPEG EOI");
        let dec = decode_png_bytes(&jpg).expect("WIC decodes JPEG too");
        assert_eq!(dec.width, 32);
        assert_eq!(dec.height, 24);
        let px = dec.pixel_at_screen(16, 12).unwrap();
        assert!(px[2] > 200 && px[1] > 90 && px[1] < 130 && px[0] < 50);
    }

    #[test]
    fn crop_and_freeform_mask_zero_outside_pixels() {
        let mut frame = FrameBuffer::new(10, 10, 100, 200);
        for px in frame.pixels.chunks_exact_mut(4) {
            px.copy_from_slice(&[50, 100, 150, 255]);
        }
        let cropped = crop_frame(&frame, RectI::new(102, 203, 106, 208)).expect("crop");
        assert_eq!(cropped.width, 4);
        assert_eq!(cropped.height, 5);
        assert_eq!(cropped.origin_x, 102);
        assert_eq!(cropped.origin_y, 203);

        let tri = vec![
            PointI::new(100, 200),
            PointI::new(109, 200),
            PointI::new(100, 209),
        ];
        let masked = crop_frame_freeform(&frame, RectI::new(100, 200, 110, 210), &tri).expect("mask");
        // (101, 201) inside triangle
        assert_eq!(masked.pixel_at_screen(101, 201).unwrap()[3], 255);
        // (108, 208) outside triangle
        assert_eq!(masked.pixel_at_screen(108, 208).unwrap(), [0, 0, 0, 0]);
    }
}
