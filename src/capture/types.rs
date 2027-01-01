use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PointI {
    pub x: i32,
    pub y: i32,
}

impl PointI {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RectI {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl RectI {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn from_xywh(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }
    }

    pub const fn width(&self) -> i32 {
        self.right - self.left
    }

    pub const fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub const fn is_empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    pub const fn contains(&self, pt: PointI) -> bool {
        pt.x >= self.left && pt.x < self.right && pt.y >= self.top && pt.y < self.bottom
    }

    pub fn offset(&self, dx: i32, dy: i32) -> Self {
        Self {
            left: self.left + dx,
            top: self.top + dy,
            right: self.right + dx,
            bottom: self.bottom + dy,
        }
    }

    pub fn intersect(&self, other: RectI) -> RectI {
        let left = self.left.max(other.left);
        let top = self.top.max(other.top);
        let right = self.right.min(other.right);
        let bottom = self.bottom.min(other.bottom);
        if right <= left || bottom <= top {
            RectI::default()
        } else {
            RectI::new(left, top, right, bottom)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CaptureMode {
    #[default]
    Rectangle,
    Window,
    Fullscreen,
    Freeform,
}

impl CaptureMode {
    pub fn next(self) -> Self {
        match self {
            Self::Rectangle => Self::Window,
            Self::Window => Self::Fullscreen,
            Self::Fullscreen => Self::Freeform,
            Self::Freeform => Self::Rectangle,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Rectangle => "Rectangle",
            Self::Window => "Window",
            Self::Fullscreen => "Fullscreen",
            Self::Freeform => "Freeform",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CaptureMediaMode {
    #[default]
    Camera,
    Video,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CaptureDelay {
    #[default]
    Zero,
    Three,
    Five,
    Ten,
}

impl CaptureDelay {
    pub fn seconds(self) -> u32 {
        match self {
            Self::Zero => 0,
            Self::Three => 3,
            Self::Five => 5,
            Self::Ten => 10,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Zero => "No delay",
            Self::Three => "3 seconds",
            Self::Five => "5 seconds",
            Self::Ten => "10 seconds",
        }
    }

    pub fn all() -> &'static [CaptureDelay] {
        &[Self::Zero, Self::Three, Self::Five, Self::Ten]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CaptureFormat {
    #[default]
    Png,
    Jpeg,
}

impl CaptureFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    pub device_name: String,
    pub bounds: RectI,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub is_primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowCandidate {
    pub hwnd: isize,
    pub bounds: RectI,
    pub title: String,
}

/// Premultiplied-or-straight 32-bit BGRA pixel buffer in top-down row order.
#[derive(Debug, Clone)]
pub struct FrameBuffer {
    pub width: u32,
    pub height: u32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub pixels: Vec<u8>,
}

impl FrameBuffer {
    pub fn new(width: u32, height: u32, origin_x: i32, origin_y: i32) -> Self {
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|v| v.checked_mul(4))
            .expect("frame buffer dimensions overflow");
        Self {
            width,
            height,
            origin_x,
            origin_y,
            pixels: vec![0u8; len],
        }
    }

    pub fn stride(&self) -> usize {
        self.width as usize * 4
    }

    pub fn bounds(&self) -> RectI {
        RectI::from_xywh(
            self.origin_x,
            self.origin_y,
            self.width as i32,
            self.height as i32,
        )
    }

    pub fn pixel_at_screen(&self, sx: i32, sy: i32) -> Option<[u8; 4]> {
        let x = sx - self.origin_x;
        let y = sy - self.origin_y;
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return None;
        }
        let idx = (y as usize * self.width as usize + x as usize) * 4;
        Some([
            self.pixels[idx],
            self.pixels[idx + 1],
            self.pixels[idx + 2],
            self.pixels[idx + 3],
        ])
    }

    pub fn hex_color_at_screen(&self, sx: i32, sy: i32) -> Option<String> {
        let [b, g, r, _a] = self.pixel_at_screen(sx, sy)?;
        Some(format!("#{r:02X}{g:02X}{b:02X}"))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CaptureTiming {
    pub backend: CaptureBackend,
    pub total_us: u64,
    pub acquire_us: u64,
    pub copy_us: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureBackend {
    DxgiFresh,
    DxgiCached,
    GdiBitBlt,
    Composite,
}

impl CaptureBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DxgiFresh => "dxgi_fresh",
            Self::DxgiCached => "dxgi_cached",
            Self::GdiBitBlt => "gdi_bitblt",
            Self::Composite => "composite",
        }
    }
}

#[derive(Debug)]
pub enum CaptureError {
    NoOutputs,
    InvalidRegion,
    Codec(String),
    Win32(String),
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoOutputs => write!(f, "no display outputs found"),
            Self::InvalidRegion => write!(f, "capture region is empty or out of bounds"),
            Self::Codec(msg) => write!(f, "image codec error: {msg}"),
            Self::Win32(msg) => write!(f, "windows capture error: {msg}"),
        }
    }
}

impl std::error::Error for CaptureError {}
