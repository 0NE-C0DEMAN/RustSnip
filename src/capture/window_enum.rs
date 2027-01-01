use super::types::{RectI, WindowCandidate};
use std::ffi::c_void;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, IsIconic, IsWindowVisible, GWL_EXSTYLE, WS_EX_TOOLWINDOW,
};

struct EnumCtx {
    exclude_hwnd: isize,
    candidates: Vec<WindowCandidate>,
}

/// Enumerates visible top-level windows in z-order (front to back) using DWM extended frame bounds.
pub fn enumerate_capturable_windows(exclude_hwnd: isize) -> Vec<WindowCandidate> {
    let mut ctx = EnumCtx {
        exclude_hwnd,
        candidates: Vec::with_capacity(64),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_window_proc),
            LPARAM(&mut ctx as *mut EnumCtx as isize),
        );
    }
    ctx.candidates
}

unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut EnumCtx);
    if hwnd.0 == ctx.exclude_hwnd {
        return BOOL(1);
    }
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return BOOL(1);
    }

    // Skip cloaked UWP/virtual-desktop-hidden windows.
    let mut cloaked: u32 = 0;
    let hr = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut c_void,
        std::mem::size_of::<u32>() as u32,
    );
    if hr.is_ok() && cloaked != 0 {
        return BOOL(1);
    }

    let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
        return BOOL(1);
    }

    // Skip invisible desktop host classes.
    let mut class_buf = [0u16; 64];
    let class_len = GetClassNameW(hwnd, &mut class_buf) as usize;
    if class_len > 0 {
        let class_name = String::from_utf16_lossy(&class_buf[..class_len]);
        if matches!(
            class_name.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow"
        ) {
            return BOOL(1);
        }
    }

    // Prefer DWM extended frame bounds so invisible resize shadows are excluded.
    let mut rect = RECT::default();
    let got_dwm = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut rect as *mut RECT as *mut c_void,
        std::mem::size_of::<RECT>() as u32,
    )
    .is_ok();
    if !got_dwm && GetWindowRect(hwnd, &mut rect).is_err() {
        return BOOL(1);
    }

    let bounds = RectI::new(rect.left, rect.top, rect.right, rect.bottom);
    if bounds.width() < 24 || bounds.height() < 24 {
        return BOOL(1);
    }

    let text_len = GetWindowTextLengthW(hwnd);
    let title = if text_len > 0 {
        let mut buf = vec![0u16; (text_len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut buf) as usize;
        String::from_utf16_lossy(&buf[..copied])
    } else {
        String::new()
    };

    ctx.candidates.push(WindowCandidate {
        hwnd: hwnd.0,
        bounds,
        title,
    });
    BOOL(1)
}
