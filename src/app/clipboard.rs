use crate::capture::{dib_byte_len, write_dib_into, CaptureError, FrameBuffer};
use std::path::Path;
use windows::core::w;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, POINT};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::UI::Shell::DROPFILES;

const CF_DIB_FMT: u32 = 8;
const CF_UNICODETEXT_FMT: u32 = 13;
const CF_HDROP_FMT: u32 = 15;

fn open_clipboard_with_retry(owner: Option<HWND>) -> Result<(), CaptureError> {
    let hwnd = owner.unwrap_or_default();
    for attempt in 0..8 {
        if unsafe { OpenClipboard(hwnd) }.is_ok() {
            return Ok(());
        }
        if attempt < 7 {
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
    }
    Err(CaptureError::Win32("OpenClipboard failed after retries".into()))
}

unsafe fn alloc_dib_direct(frame: &FrameBuffer) -> Result<HGLOBAL, CaptureError> {
    let len = dib_byte_len(frame);
    let hglobal = GlobalAlloc(GMEM_MOVEABLE, len)
        .map_err(|e| CaptureError::Win32(format!("GlobalAlloc failed: {e}")))?;
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        let _ = GlobalFree(hglobal);
        return Err(CaptureError::Win32("GlobalLock failed".into()));
    }
    let slice = std::slice::from_raw_parts_mut(ptr as *mut u8, len);
    write_dib_into(frame, slice);
    let _ = GlobalUnlock(hglobal);
    Ok(hglobal)
}

/// Writes a captured frame to the Windows clipboard in both `CF_DIB` and `"PNG"` formats,
/// associating the clipboard session directly with `owner` HWND when available.
pub fn copy_image_to_clipboard_hwnd(
    owner: Option<HWND>,
    frame: &FrameBuffer,
    png_bytes: &[u8],
) -> Result<(), CaptureError> {
    let h_dib = unsafe { alloc_dib_direct(frame)? };
    if let Err(e) = open_clipboard_with_retry(owner) {
        unsafe { let _ = GlobalFree(h_dib); }
        return Err(e);
    }
    unsafe {
        let result = (|| {
            if let Err(e) = EmptyClipboard() {
                let _ = GlobalFree(h_dib);
                return Err(CaptureError::Win32(format!("EmptyClipboard failed: {e}")));
            }

            if SetClipboardData(CF_DIB_FMT, HANDLE(h_dib.0 as isize)).is_err() {
                let _ = GlobalFree(h_dib);
                return Err(CaptureError::Win32("SetClipboardData(CF_DIB) failed".into()));
            }

            let png_fmt = RegisterClipboardFormatW(w!("PNG"));
            if png_fmt != 0 && !png_bytes.is_empty() {
                let h_png = alloc_and_copy(png_bytes)?;
                if SetClipboardData(png_fmt, HANDLE(h_png.0 as isize)).is_err() {
                    let _ = GlobalFree(h_png);
                }
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

pub fn copy_image_to_clipboard(frame: &FrameBuffer, png_bytes: &[u8]) -> Result<(), CaptureError> {
    copy_image_to_clipboard_hwnd(None, frame, png_bytes)
}

/// Marks the active clipboard item as excluded from Windows 11 Clipboard History (`Win+V`)
/// and Cloud Clipboard sync so intermediate live-annotation updates overwrite the active
/// clipboard cleanly for `Ctrl+V` without cluttering `Win+V` history with duplicate strokes.
unsafe fn mark_exclude_from_clipboard_history() {
    let zero_dword = 0u32.to_le_bytes();
    for fmt_name in [
        w!("CanIncludeInClipboardHistory"),
        w!("CanUploadToCloudClipboard"),
    ] {
        let fmt = RegisterClipboardFormatW(fmt_name);
        if fmt != 0 {
            if let Ok(h) = alloc_and_copy(&zero_dword) {
                if SetClipboardData(fmt, HANDLE(h.0 as isize)).is_err() {
                    let _ = GlobalFree(h);
                }
            }
        }
    }
}

/// Ultra-fast `< 2 ms` clipboard write using zero-extra-copy `CF_DIB` only (zero PNG encode wait).
/// When `include_in_history` is `false`, writes `CanIncludeInClipboardHistory = 0` so `Ctrl+V`
/// immediately pastes the updated image while `Win+V` history is never cluttered by edit strokes.
/// Captures `GetClipboardSequenceNumber()` inside the clipboard lock immediately after
/// `SetClipboardData` so a background thread can safely attach `"PNG"` without a TOCTOU race.
pub fn copy_dib_only_to_clipboard_hwnd_ex(
    owner: Option<HWND>,
    frame: &FrameBuffer,
    include_in_history: bool,
) -> Result<u32, CaptureError> {
    // Prepare DIB directly in GlobalAlloc outside the clipboard lock for minimal lock hold time.
    let h_dib = unsafe { alloc_dib_direct(frame)? };
    if let Err(e) = open_clipboard_with_retry(owner) {
        unsafe { let _ = GlobalFree(h_dib); }
        return Err(e);
    }
    unsafe {
        let result = (|| {
            if let Err(e) = EmptyClipboard() {
                let _ = GlobalFree(h_dib);
                return Err(CaptureError::Win32(format!("EmptyClipboard failed: {e}")));
            }
            if SetClipboardData(CF_DIB_FMT, HANDLE(h_dib.0 as isize)).is_err() {
                let _ = GlobalFree(h_dib);
                return Err(CaptureError::Win32("SetClipboardData(CF_DIB) failed".into()));
            }
            if !include_in_history {
                mark_exclude_from_clipboard_history();
            }
            // Read sequence number while still holding OpenClipboard lock (eliminates TOCTOU).
            Ok(GetClipboardSequenceNumber())
        })();
        let _ = CloseClipboard();
        result
    }
}

pub fn copy_dib_only_to_clipboard_hwnd(
    owner: Option<HWND>,
    frame: &FrameBuffer,
) -> Result<u32, CaptureError> {
    copy_dib_only_to_clipboard_hwnd_ex(owner, frame, true)
}

/// Appends the `"PNG"` clipboard format ONLY if the clipboard sequence number still matches
/// `expected_seq` (never clobbers a newer user copy). Returns `true` if upgraded.
pub fn try_upgrade_clipboard_png(
    owner: Option<HWND>,
    png_bytes: &[u8],
    expected_seq: u32,
) -> bool {
    if png_bytes.is_empty() {
        return false;
    }
    if unsafe { GetClipboardSequenceNumber() } != expected_seq {
        return false;
    }
    if open_clipboard_with_retry(owner).is_err() {
        return false;
    }
    let ok = unsafe {
        let upgraded = if GetClipboardSequenceNumber() == expected_seq {
            let png_fmt = RegisterClipboardFormatW(w!("PNG"));
            if png_fmt != 0 {
                if let Ok(h_png) = alloc_and_copy(png_bytes) {
                    if SetClipboardData(png_fmt, HANDLE(h_png.0 as isize)).is_err() {
                        let _ = GlobalFree(h_png);
                        false
                    } else {
                        true
                    }
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            false
        };
        let _ = CloseClipboard();
        upgraded
    };
    ok
}

/// Copies a UTF-16 string (e.g. eyedropper `#RRGGBB`) to the Windows clipboard.
pub fn copy_text_to_clipboard_hwnd(owner: Option<HWND>, text: &str) -> Result<(), CaptureError> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = unsafe {
        std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2)
    };
    open_clipboard_with_retry(owner)?;
    unsafe {
        let result = (|| {
            EmptyClipboard()
                .map_err(|e| CaptureError::Win32(format!("EmptyClipboard failed: {e}")))?;
            let h_mem = alloc_and_copy(bytes)?;
            if let Err(e) = SetClipboardData(CF_UNICODETEXT_FMT, HANDLE(h_mem.0 as isize)) {
                let _ = GlobalFree(h_mem);
                return Err(CaptureError::Win32(format!("SetClipboardData(TEXT) failed: {e}")));
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

pub fn copy_text_to_clipboard(text: &str) -> Result<(), CaptureError> {
    copy_text_to_clipboard_hwnd(None, text)
}

/// Normalizes any path into an absolute Windows backslash path (stripping `\\?\` verbatim prefix)
/// so Explorer `CF_HDROP` paste always resolves cleanly.
fn normalize_windows_abs_path(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(canon) = std::fs::canonicalize(path) {
        canon
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    let raw = abs.to_string_lossy().replace('/', "\\");
    raw.strip_prefix("\\\\?\\").unwrap_or(&raw).to_string()
}

/// Copies a recorded file path to the Windows clipboard as both `CF_HDROP` (Explorer file paste)
/// and `CF_UNICODETEXT` (plain path paste).
pub fn copy_file_drop_to_clipboard_hwnd(
    owner: Option<HWND>,
    path: &Path,
) -> Result<(), CaptureError> {
    let path_str = normalize_windows_abs_path(path);
    let header_size = std::mem::size_of::<DROPFILES>();
    // Double-null-terminated UTF-16 path list required by CF_HDROP.
    let mut wide_drop: Vec<u16> = path_str.encode_utf16().collect();
    wide_drop.push(0);
    wide_drop.push(0);
    let drop_bytes_len = header_size + wide_drop.len() * 2;
    let mut drop_buf = vec![0u8; drop_bytes_len];
    let header = DROPFILES {
        pFiles: header_size as u32,
        pt: POINT { x: 0, y: 0 },
        fNC: windows::Win32::Foundation::BOOL(0),
        fWide: windows::Win32::Foundation::BOOL(1),
    };
    unsafe {
        std::ptr::copy_nonoverlapping(
            &header as *const DROPFILES as *const u8,
            drop_buf.as_mut_ptr(),
            header_size,
        );
        std::ptr::copy_nonoverlapping(
            wide_drop.as_ptr() as *const u8,
            drop_buf.as_mut_ptr().add(header_size),
            wide_drop.len() * 2,
        );
    }

    let wide_txt: Vec<u16> = path_str.encode_utf16().chain(std::iter::once(0)).collect();
    let txt_bytes = unsafe {
        std::slice::from_raw_parts(wide_txt.as_ptr() as *const u8, wide_txt.len() * 2)
    };

    open_clipboard_with_retry(owner)?;
    unsafe {
        let result = (|| {
            EmptyClipboard()
                .map_err(|e| CaptureError::Win32(format!("EmptyClipboard failed: {e}")))?;
            let h_drop = alloc_and_copy(&drop_buf)?;
            if let Err(e) = SetClipboardData(CF_HDROP_FMT, HANDLE(h_drop.0 as isize)) {
                let _ = GlobalFree(h_drop);
                return Err(CaptureError::Win32(format!("SetClipboardData(CF_HDROP) failed: {e}")));
            }
            let h_txt = alloc_and_copy(txt_bytes)?;
            if SetClipboardData(CF_UNICODETEXT_FMT, HANDLE(h_txt.0 as isize)).is_err() {
                let _ = GlobalFree(h_txt);
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

/// Returns `(hdrop_bytes, text_bytes)` currently present on the clipboard.
pub fn inspect_clipboard_file_drop() -> (usize, usize) {
    if open_clipboard_with_retry(None).is_err() {
        return (0, 0);
    }
    unsafe {
        let drop_sz = if IsClipboardFormatAvailable(CF_HDROP_FMT).is_ok() {
            GetClipboardData(CF_HDROP_FMT)
                .ok()
                .map(|h| GlobalSize(HGLOBAL(h.0 as *mut _)))
                .unwrap_or(0)
        } else {
            0
        };
        let txt_sz = if IsClipboardFormatAvailable(CF_UNICODETEXT_FMT).is_ok() {
            GetClipboardData(CF_UNICODETEXT_FMT)
                .ok()
                .map(|h| GlobalSize(HGLOBAL(h.0 as *mut _)))
                .unwrap_or(0)
        } else {
            0
        };
        let _ = CloseClipboard();
        (drop_sz, txt_sz)
    }
}

/// Returns `(dib_bytes, png_bytes)` currently present on the clipboard.
pub fn inspect_clipboard_image_sizes() -> (usize, usize) {
    if open_clipboard_with_retry(None).is_err() {
        return (0, 0);
    }
    unsafe {
        let dib_sz = if IsClipboardFormatAvailable(CF_DIB_FMT).is_ok() {
            GetClipboardData(CF_DIB_FMT)
                .ok()
                .map(|h| GlobalSize(HGLOBAL(h.0 as *mut _)))
                .unwrap_or(0)
        } else {
            0
        };
        let png_fmt = RegisterClipboardFormatW(w!("PNG"));
        let png_sz = if png_fmt != 0 && IsClipboardFormatAvailable(png_fmt).is_ok() {
            GetClipboardData(png_fmt)
                .ok()
                .map(|h| GlobalSize(HGLOBAL(h.0 as *mut _)))
                .unwrap_or(0)
        } else {
            0
        };
        let _ = CloseClipboard();
        (dib_sz, png_sz)
    }
}

unsafe fn alloc_and_copy(data: &[u8]) -> Result<HGLOBAL, CaptureError> {
    let hglobal = GlobalAlloc(GMEM_MOVEABLE, data.len())
        .map_err(|e| CaptureError::Win32(format!("GlobalAlloc failed: {e}")))?;
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        let _ = GlobalFree(hglobal);
        return Err(CaptureError::Win32("GlobalLock failed".into()));
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
    let _ = GlobalUnlock(hglobal);
    Ok(hglobal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_relative_and_forward_slash_paths_for_cf_hdrop() {
        let rel = Path::new("proof/record_test/capture.mp4");
        let norm = normalize_windows_abs_path(rel);
        assert!(Path::new(&norm).is_absolute(), "expected absolute path, got {norm}");
        assert!(!norm.contains('/'), "expected backslashes only, got {norm}");
        assert!(!norm.starts_with("\\\\?\\"), "must strip verbatim prefix, got {norm}");
    }
}
