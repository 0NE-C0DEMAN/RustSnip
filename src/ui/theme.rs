use crate::capture::ThemeMode;
use windows::core::w;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub is_dark: bool,
    pub titlebar: D2D1_COLOR_F,
    pub canvas: D2D1_COLOR_F,
    pub overlay_pill: D2D1_COLOR_F,
    pub control: D2D1_COLOR_F,
    pub control_hover: D2D1_COLOR_F,
    pub control_active: D2D1_COLOR_F,
    pub border_hairline: D2D1_COLOR_F,
    pub border_divider: D2D1_COLOR_F,
    pub text_primary: D2D1_COLOR_F,
    pub text_secondary: D2D1_COLOR_F,
    pub text_disabled: D2D1_COLOR_F,
    pub accent_primary: D2D1_COLOR_F,
    pub accent_text: D2D1_COLOR_F,
    pub accent_record: D2D1_COLOR_F,
    pub ocr_highlight_fill: D2D1_COLOR_F,
    pub ocr_highlight_border: D2D1_COLOR_F,
    pub ocr_selected_fill: D2D1_COLOR_F,
    pub ocr_selected_border: D2D1_COLOR_F,
    pub scrim: D2D1_COLOR_F,
    pub marquee_stroke: D2D1_COLOR_F,
    pub handle_fill: D2D1_COLOR_F,
    pub handle_border: D2D1_COLOR_F,
    pub shadow_rgb: (f32, f32, f32),
    pub titlebar_colorref: u32,
    pub titlebar_text_colorref: u32,
}

pub const fn rgba(hex: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a,
    }
}

impl Palette {
    pub const DARK: Self = Self {
        is_dark: true,
        titlebar: rgba(0x202020, 1.0),
        canvas: rgba(0x272727, 1.0),
        overlay_pill: rgba(0x2B2B2B, 0.94),
        control: rgba(0x2D2D2D, 1.0),
        control_hover: rgba(0x383838, 1.0),
        control_active: rgba(0x3A3A3A, 1.0),
        border_hairline: rgba(0x3F3F3F, 1.0),
        border_divider: rgba(0x454545, 1.0),
        text_primary: rgba(0xFFFFFF, 1.0),
        text_secondary: rgba(0xC8C8C8, 1.0),
        text_disabled: rgba(0xC8C8C8, 0.42),
        accent_primary: rgba(0x60CDFF, 1.0),
        accent_text: rgba(0x101010, 1.0),
        accent_record: rgba(0xFF5C5C, 1.0),
        ocr_highlight_fill: rgba(0x60CDFF, 0.16),
        ocr_highlight_border: rgba(0x60CDFF, 0.50),
        ocr_selected_fill: rgba(0x60CDFF, 0.34),
        ocr_selected_border: rgba(0x60CDFF, 0.92),
        scrim: rgba(0x000000, 0.45),
        marquee_stroke: rgba(0xFFFFFF, 1.0),
        handle_fill: rgba(0xFFFFFF, 1.0),
        handle_border: rgba(0x202020, 1.0),
        shadow_rgb: (0.0, 0.0, 0.0),
        titlebar_colorref: 0x0020_2020,
        titlebar_text_colorref: 0x00FF_FFFF,
    };

    pub const LIGHT: Self = Self {
        is_dark: false,
        titlebar: rgba(0xF3F3F3, 1.0),
        canvas: rgba(0xF9F9F9, 1.0),
        overlay_pill: rgba(0xFCFCFC, 0.94),
        control: rgba(0xFFFFFF, 1.0),
        control_hover: rgba(0xF5F5F5, 1.0),
        control_active: rgba(0xEAEAEA, 1.0),
        border_hairline: rgba(0xE0E0E0, 1.0),
        border_divider: rgba(0xDCDCDC, 1.0),
        text_primary: rgba(0x1A1A1A, 1.0),
        text_secondary: rgba(0x5E5E5E, 1.0),
        text_disabled: rgba(0x5E5E5E, 0.45),
        accent_primary: rgba(0x0067C0, 1.0),
        accent_text: rgba(0xFFFFFF, 1.0),
        accent_record: rgba(0xC42B1C, 1.0),
        ocr_highlight_fill: rgba(0x0067C0, 0.14),
        ocr_highlight_border: rgba(0x0067C0, 0.45),
        ocr_selected_fill: rgba(0x0067C0, 0.30),
        ocr_selected_border: rgba(0x0067C0, 0.88),
        scrim: rgba(0x000000, 0.35),
        marquee_stroke: rgba(0x1A1A1A, 1.0),
        handle_fill: rgba(0xFFFFFF, 1.0),
        handle_border: rgba(0x1A1A1A, 1.0),
        shadow_rgb: (0.0, 0.0, 0.0),
        titlebar_colorref: 0x00F3_F3F3,
        titlebar_text_colorref: 0x001A_1A1A,
    };

    pub fn resolve(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self::DARK,
            ThemeMode::Light => Self::LIGHT,
            ThemeMode::System => {
                if system_prefers_light_theme() {
                    Self::LIGHT
                } else {
                    Self::DARK
                }
            }
        }
    }
}

/// Strictly READ-ONLY check of Windows personalization preference. Never writes to the registry.
pub fn system_prefers_light_theme() -> bool {
    let mut data: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    status.is_ok() && data != 0
}
