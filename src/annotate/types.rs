use serde::{Deserialize, Serialize};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorRgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl ColorRgba {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    pub fn to_d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r as f32 / 255.0,
            g: self.g as f32 / 255.0,
            b: self.b as f32 / 255.0,
            a: self.a as f32 / 255.0,
        }
    }

    pub fn to_hex_rgb(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }
}

/// Fluent annotation pen/shape color swatches matching Windows 11 Snipping Tool.
pub const PEN_SWATCHES: [ColorRgba; 6] = [
    ColorRgba::rgb(0xE8, 0x11, 0x23), // Fluent Red
    ColorRgba::rgb(0xFF, 0x8C, 0x00), // Orange
    ColorRgba::rgb(0xFF, 0xB9, 0x00), // Yellow
    ColorRgba::rgb(0x10, 0x7C, 0x10), // Green
    ColorRgba::rgb(0x00, 0x78, 0xD4), // Fluent Blue
    ColorRgba::rgb(0x1A, 0x1A, 0x1A), // Ink Black
];

/// Translucent highlighter swatches (~38% alpha).
pub const HIGHLIGHTER_SWATCHES: [ColorRgba; 6] = [
    ColorRgba::rgba(0xFF, 0xF1, 0x00, 0x6E), // Yellow
    ColorRgba::rgba(0x00, 0xE6, 0x76, 0x60), // Mint Green
    ColorRgba::rgba(0x40, 0xC4, 0xFF, 0x60), // Cyan
    ColorRgba::rgba(0xFF, 0x40, 0x81, 0x5C), // Pink
    ColorRgba::rgba(0xFF, 0x91, 0x00, 0x64), // Orange
    ColorRgba::rgba(0xEA, 0x80, 0xFC, 0x60), // Lavender
];

pub const PEN_SIZES: [f32; 4] = [2.0, 4.0, 6.0, 10.0];
pub const HIGHLIGHTER_SIZES: [f32; 3] = [14.0, 22.0, 32.0];

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PointF {
    pub x: f32,
    pub y: f32,
}

impl PointF {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn dist_sq(self, other: Self) -> f32 {
        let dx = self.x - other.x;
        let dy = self.y - other.y;
        dx * dx + dy * dy
    }

    pub fn dist(self, other: Self) -> f32 {
        self.dist_sq(other).sqrt()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RectF {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl RectF {
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn from_xywh(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }
    }

    pub fn normalized(self) -> Self {
        Self {
            left: self.left.min(self.right),
            top: self.top.min(self.bottom),
            right: self.left.max(self.right),
            bottom: self.top.max(self.bottom),
        }
    }

    pub fn width(self) -> f32 {
        (self.right - self.left).max(0.0)
    }

    pub fn height(self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    pub fn contains(self, pt: PointF) -> bool {
        pt.x >= self.left && pt.x <= self.right && pt.y >= self.top && pt.y <= self.bottom
    }

    pub fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeKind {
    Arrow,
    Line,
    Rectangle,
    Oval,
}

impl ShapeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Arrow => "Arrow",
            Self::Line => "Line",
            Self::Rectangle => "Rectangle",
            Self::Oval => "Oval",
        }
    }

    pub fn all() -> [Self; 4] {
        [Self::Arrow, Self::Line, Self::Rectangle, Self::Oval]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShapeStyle {
    #[default]
    Outline,
    Filled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnnotationTool {
    #[default]
    Pen,
    Highlighter,
    Eraser,
    Shape,
    Crop,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Annotation {
    PenStroke {
        id: u64,
        points: Vec<PointF>,
        color: ColorRgba,
        width: f32,
    },
    HighlighterStroke {
        id: u64,
        points: Vec<PointF>,
        color: ColorRgba,
        width: f32,
    },
    Shape {
        id: u64,
        kind: ShapeKind,
        start: PointF,
        end: PointF,
        color: ColorRgba,
        stroke_width: f32,
        style: ShapeStyle,
    },
    /// Non-destructive opaque solid-black (`#000000`) redaction rectangle.
    Redaction {
        id: u64,
        rect: RectF,
    },
}

impl Annotation {
    pub fn id(&self) -> u64 {
        match self {
            Self::PenStroke { id, .. }
            | Self::HighlighterStroke { id, .. }
            | Self::Shape { id, .. }
            | Self::Redaction { id, .. } => *id,
        }
    }

    pub fn with_id(mut self, new_id: u64) -> Self {
        match &mut self {
            Self::PenStroke { id, .. }
            | Self::HighlighterStroke { id, .. }
            | Self::Shape { id, .. }
            | Self::Redaction { id, .. } => *id = new_id,
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolSettings {
    pub pen_color: ColorRgba,
    pub pen_width: f32,
    pub highlighter_color: ColorRgba,
    pub highlighter_width: f32,
    pub shape_kind: ShapeKind,
    pub shape_color: ColorRgba,
    pub shape_width: f32,
    pub shape_style: ShapeStyle,
    pub eraser_radius: f32,
}

impl Default for ToolSettings {
    fn default() -> Self {
        Self {
            pen_color: PEN_SWATCHES[0],
            pen_width: PEN_SIZES[1],
            highlighter_color: HIGHLIGHTER_SWATCHES[0],
            highlighter_width: HIGHLIGHTER_SIZES[1],
            shape_kind: ShapeKind::Arrow,
            shape_color: PEN_SWATCHES[0],
            shape_width: PEN_SIZES[1],
            shape_style: ShapeStyle::Outline,
            eraser_radius: 10.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Png,
    Jpeg,
    Bmp,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Bmp => "bmp",
        }
    }

    pub fn from_extension(ext: &str) -> Self {
        match ext.to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" => Self::Jpeg,
            "bmp" => Self::Bmp,
            _ => Self::Png,
        }
    }
}
