use crate::capture::{encode_png_bytes, CaptureError, FrameBuffer};
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
    WICBitmapInterpolationModeFant, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::Foundation::FreeLibrary;
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleW, LoadLibraryExW, LOAD_LIBRARY_AS_DATAFILE,
};
use windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, LoadImageW, HICON, ICONINFO, IMAGE_ICON, LR_DEFAULTCOLOR,
    LR_SHARED, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON,
};

pub const APP_ICON_RES_ID: u16 = 1;
pub const ICON_SIZES: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];

/// Embedded electric-scissor icon PNG used as the runtime fallback (retires legacy blue viewfinder).
const EMBEDDED_ICON_PNG: &[u8] = include_bytes!("../../assets/rustsnip_icon_256.png");

/// Decodes the embedded electric-scissor PNG via WIC and scales cleanly to `size x size` BGRA.
pub fn render_app_icon_frame(size: u32) -> FrameBuffer {
    let target = size.max(16);
    if let Ok(fb) = decode_embedded_icon_bgra(target) {
        return fb;
    }
    FrameBuffer::new(target, target, 0, 0)
}

fn decode_embedded_icon_bgra(size: u32) -> Result<FrameBuffer, CaptureError> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| CaptureError::Codec(format!("WIC init failed: {e}")))?;
        let stream = wic
            .CreateStream()
            .map_err(|e| CaptureError::Codec(format!("WIC CreateStream failed: {e}")))?;
        stream
            .InitializeFromMemory(EMBEDDED_ICON_PNG)
            .map_err(|e| CaptureError::Codec(format!("WIC InitializeFromMemory failed: {e}")))?;
        let decoder = wic
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .map_err(|e| CaptureError::Codec(format!("WIC CreateDecoderFromStream failed: {e}")))?;
        let frame0 = decoder
            .GetFrame(0)
            .map_err(|e| CaptureError::Codec(format!("WIC GetFrame failed: {e}")))?;
        let scaler = wic
            .CreateBitmapScaler()
            .map_err(|e| CaptureError::Codec(format!("WIC CreateBitmapScaler failed: {e}")))?;
        scaler
            .Initialize(&frame0, size, size, WICBitmapInterpolationModeFant)
            .map_err(|e| CaptureError::Codec(format!("WIC scaler init failed: {e}")))?;
        let conv = wic
            .CreateFormatConverter()
            .map_err(|e| CaptureError::Codec(format!("WIC CreateFormatConverter failed: {e}")))?;
        conv.Initialize(
            &scaler,
            &GUID_WICPixelFormat32bppBGRA,
            windows::Win32::Graphics::Imaging::WICBitmapDitherTypeNone,
            None,
            0.0,
            windows::Win32::Graphics::Imaging::WICBitmapPaletteTypeCustom,
        )
        .map_err(|e| CaptureError::Codec(format!("WIC converter init failed: {e}")))?;

        let mut fb = FrameBuffer::new(size, size, 0, 0);
        conv.CopyPixels(std::ptr::null(), size * 4, &mut fb.pixels)
            .map_err(|e| CaptureError::Codec(format!("WIC CopyPixels failed: {e}")))?;
        Ok(fb)
    }
}

/// Builds a complete multi-resolution Windows `.ico` file using the electric-scissor PNG frames
/// with normalized `wPlanes = 1, wBitCount = 32` directory headers.
pub fn build_app_ico_bytes() -> Result<Vec<u8>, CaptureError> {
    let mut entries: Vec<(u32, Vec<u8>)> = Vec::with_capacity(ICON_SIZES.len());
    for &size in &ICON_SIZES {
        let fb = render_app_icon_frame(size);
        let payload = encode_png_bytes(&fb)?;
        entries.push((size, payload));
    }

    let count = entries.len() as u16;
    let header_len = 6usize + 16usize * entries.len();
    let total_len = header_len + entries.iter().map(|(_, b)| b.len()).sum::<usize>();
    let mut out = Vec::with_capacity(total_len);

    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = ICO
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = header_len as u32;
    for (size, data) in &entries {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        out.push(dim); // bWidth
        out.push(dim); // bHeight
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes = 1 (required by Win32 LoadImageW)
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount = 32
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in &entries {
        out.extend_from_slice(data);
    }
    Ok(out)
}

/// Renders a crisp inspection contact sheet showing all icon sizes on both Dark and Light bands.
pub fn write_icon_proofs(out_dir: &Path, ico_path: Option<&Path>) -> Result<(usize, usize), CaptureError> {
    std::fs::create_dir_all(out_dir)
        .map_err(|e| CaptureError::Codec(format!("create_dir_all failed: {e}")))?;

    let ico = build_app_ico_bytes()?;
    if let Some(p) = ico_path {
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(p, &ico)
            .map_err(|e| CaptureError::Codec(format!("write ico failed: {e}")))?;
    }

    let fb256 = render_app_icon_frame(256);
    let png256 = encode_png_bytes(&fb256)?;
    std::fs::write(out_dir.join("icon_256.png"), &png256)
        .map_err(|e| CaptureError::Codec(format!("write icon_256.png failed: {e}")))?;

    let fb32 = render_app_icon_frame(32);
    let png32 = encode_png_bytes(&fb32)?;
    std::fs::write(out_dir.join("icon_32.png"), &png32)
        .map_err(|e| CaptureError::Codec(format!("write icon_32.png failed: {e}")))?;

    let sw = 760u32;
    let sh = 620u32;
    let mut sheet = FrameBuffer::new(sw, sh, 0, 0);
    for y in 0..sh {
        let (b, g, r) = if y < sh / 2 { (0x20, 0x20, 0x20) } else { (0xF3, 0xF3, 0xF3) };
        for x in 0..sw {
            let idx = ((y * sw + x) * 4) as usize;
            sheet.pixels[idx] = b;
            sheet.pixels[idx + 1] = g;
            sheet.pixels[idx + 2] = r;
            sheet.pixels[idx + 3] = 255;
        }
    }
    let mut cursor_x = 24u32;
    for &sz in &ICON_SIZES {
        let fb = render_app_icon_frame(sz);
        for band in 0..2u32 {
            let band_y = band * (sh / 2) + (sh / 2 - sz) / 2;
            for y in 0..sz {
                for x in 0..sz {
                    let sidx = ((y * sz + x) * 4) as usize;
                    let a = fb.pixels[sidx + 3] as f32 / 255.0;
                    if a <= 0.001 {
                        continue;
                    }
                    let didx = (((band_y + y) * sw + cursor_x + x) * 4) as usize;
                    for c in 0..3 {
                        let dst = sheet.pixels[didx + c] as f32;
                        let src = fb.pixels[sidx + c] as f32;
                        sheet.pixels[didx + c] =
                            (src * a + dst * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
        cursor_x += sz + 26;
    }
    let sheet_png = encode_png_bytes(&sheet)?;
    std::fs::write(out_dir.join("icon_sheet.png"), &sheet_png)
        .map_err(|e| CaptureError::Codec(format!("write icon_sheet.png failed: {e}")))?;

    Ok((ico.len(), sheet_png.len()))
}

/// Probes an executable's embedded PE `RT_GROUP_ICON` (ID 1) at both 32x32 and 16x16 using
/// `LoadLibraryExW(..., LOAD_LIBRARY_AS_DATAFILE)` + `LoadImageW`. Returns `(h32, h16)`.
pub fn verify_pe_icon_handles(exe_path: &Path) -> Result<(isize, isize), CaptureError> {
    let wide: Vec<u16> = exe_path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let hmod = LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_LIBRARY_AS_DATAFILE)
            .map_err(|e| CaptureError::Win32(format!("LoadLibraryExW failed: {e}")))?;
        let h32 = LoadImageW(
            hmod,
            PCWSTR(APP_ICON_RES_ID as usize as *const u16),
            IMAGE_ICON,
            32,
            32,
            LR_DEFAULTCOLOR,
        )
        .unwrap_or_default();
        let h16 = LoadImageW(
            hmod,
            PCWSTR(APP_ICON_RES_ID as usize as *const u16),
            IMAGE_ICON,
            16,
            16,
            LR_DEFAULTCOLOR,
        )
        .unwrap_or_default();
        if h32.0 != 0 {
            let _ = DestroyIcon(HICON(h32.0));
        }
        if h16.0 != 0 {
            let _ = DestroyIcon(HICON(h16.0));
        }
        let _ = FreeLibrary(hmod);
        Ok((h32.0, h16.0))
    }
}

/// Loads the embedded PE `RT_GROUP_ICON` (ID 1) at requested pixel dimensions, falling back to
/// the embedded electric-scissor PNG if running an un-embedded unit test binary.
pub fn load_app_icon(size_px: i32) -> HICON {
    let s = size_px.max(16);
    unsafe {
        if let Ok(hinst) = GetModuleHandleW(None) {
            let h = LoadImageW(
                hinst,
                PCWSTR(APP_ICON_RES_ID as usize as *const u16),
                IMAGE_ICON,
                s,
                s,
                LR_DEFAULTCOLOR | LR_SHARED,
            );
            if let Ok(handle) = h {
                if handle.0 != 0 {
                    return HICON(handle.0);
                }
            }
        }
    }
    create_runtime_hicon(s as u32)
}

/// Loads the DPI-appropriate small icon (titlebar / tray) and large icon (Alt+Tab / Taskbar).
pub fn load_window_icons(dpi: u32) -> (HICON, HICON) {
    let d = if dpi == 0 { 96 } else { dpi };
    let big_w = unsafe { GetSystemMetricsForDpi(SM_CXICON, d).max(GetSystemMetricsForDpi(SM_CYICON, d)) };
    let small_w = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, d).max(GetSystemMetricsForDpi(SM_CYSMICON, d)) };
    (load_app_icon(big_w.max(32)), load_app_icon(small_w.max(16)))
}

/// Loads a dedicated DPI-scaled HICON for the Windows system tray.
pub fn load_tray_icon_for_dpi(dpi: u32) -> HICON {
    let d = if dpi == 0 { 96 } else { dpi };
    let small_w = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, d).max(16) };
    unsafe {
        if let Ok(hinst) = GetModuleHandleW(None) {
            if let Ok(handle) = LoadImageW(
                hinst,
                PCWSTR(APP_ICON_RES_ID as usize as *const u16),
                IMAGE_ICON,
                small_w,
                small_w,
                LR_DEFAULTCOLOR,
            ) {
                if handle.0 != 0 {
                    return HICON(handle.0);
                }
            }
        }
    }
    create_runtime_hicon(small_w as u32)
}

fn create_runtime_hicon(size: u32) -> HICON {
    let fb = render_app_icon_frame(size);
    let mask_bytes = (((size + 31) / 32) * 4 * size) as usize;
    let mask = vec![0u8; mask_bytes];
    unsafe {
        let color_bmp = CreateBitmap(
            size as i32,
            size as i32,
            1,
            32,
            Some(fb.pixels.as_ptr() as *const _),
        );
        let mask_bmp = CreateBitmap(
            size as i32,
            size as i32,
            1,
            1,
            Some(mask.as_ptr() as *const _),
        );
        let info = ICONINFO {
            fIcon: windows::Win32::Foundation::BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let hicon = CreateIconIndirect(&info).unwrap_or_default();
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
        hicon
    }
}

/// Applies `ICON_BIG` and `ICON_SMALL` via `WM_SETICON` on any RustSnip top-level window.
pub fn apply_window_icons(hwnd: windows::Win32::Foundation::HWND, dpi: u32) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, ICON_BIG, ICON_SMALL, WM_SETICON};
    let (big, small) = load_window_icons(dpi);
    unsafe {
        if big.0 != 0 {
            SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(big.0));
        }
        if small.0 != 0 {
            SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(small.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_multi_res_ico_with_planes_1_and_png_entries() {
        let ico = build_app_ico_bytes().expect("build ico");
        assert!(ico.len() > 20_000 && ico.len() < 400_000, "unexpected ico size: {}", ico.len());
        let reserved = u16::from_le_bytes([ico[0], ico[1]]);
        let kind = u16::from_le_bytes([ico[2], ico[3]]);
        let count = u16::from_le_bytes([ico[4], ico[5]]);
        assert_eq!(reserved, 0);
        assert_eq!(kind, 1);
        assert_eq!(count, 7);

        for i in 0..count as usize {
            let e = 6 + i * 16;
            let planes = u16::from_le_bytes([ico[e + 4], ico[e + 5]]);
            let bit_count = u16::from_le_bytes([ico[e + 6], ico[e + 7]]);
            assert_eq!(planes, 1, "entry {i} must have planes == 1");
            assert_eq!(bit_count, 32, "entry {i} must have bit_count == 32");
        }
    }

    #[test]
    fn shipped_assets_ico_has_planes_1_bit_count_32_for_all_7_entries() {
        let bytes = std::fs::read("assets/rustsnip.ico").expect("assets/rustsnip.ico must exist");
        assert!(bytes.len() > 20_000, "assets/rustsnip.ico unexpectedly small: {}", bytes.len());
        let reserved = u16::from_le_bytes([bytes[0], bytes[1]]);
        let kind = u16::from_le_bytes([bytes[2], bytes[3]]);
        let count = u16::from_le_bytes([bytes[4], bytes[5]]);
        assert_eq!(reserved, 0);
        assert_eq!(kind, 1);
        assert_eq!(count, 7, "expected 7 resolutions in assets/rustsnip.ico");

        for i in 0..count as usize {
            let e = 6 + i * 16;
            let planes = u16::from_le_bytes([bytes[e + 4], bytes[e + 5]]);
            let bit_count = u16::from_le_bytes([bytes[e + 6], bytes[e + 7]]);
            let off = u32::from_le_bytes([bytes[e + 12], bytes[e + 13], bytes[e + 14], bytes[e + 15]]) as usize;
            assert_eq!(planes, 1, "assets/rustsnip.ico entry {i} must have planes == 1");
            assert_eq!(bit_count, 32, "assets/rustsnip.ico entry {i} must have bit_count == 32");
            assert_eq!(
                &bytes[off..off + 8],
                &[137, 80, 78, 71, 13, 10, 26, 10],
                "assets/rustsnip.ico entry {i} must be valid PNG"
            );
        }
    }

    #[test]
    fn embedded_runtime_fallback_decodes_electric_scissor_png() {
        let fb = render_app_icon_frame(32);
        assert_eq!(fb.width, 32);
        assert_eq!(fb.height, 32);
        assert!(fb.pixels.chunks_exact(4).any(|p| p[3] > 200), "icon must have opaque pixels");
        assert!(fb.pixels.chunks_exact(4).any(|p| p[3] == 0), "icon must have transparent corners");
    }
}
