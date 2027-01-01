# RustSnip — Windows 11 Fluent Design System (`DESIGN.md`)

Windows 11 WinUI 3 Fluent Light/Dark design tokens and control inventory for RustSnip.

## 1. Visual Philosophy (Zero Clutter)
- **Windows 11 Snipping Tool simplicity:** Single-row chrome, quiet neutral Mica/Acrylic surfaces, thin hairline borders, and crisp 1.5px Fluent monochrome line icons.
- **Zero toolbar clutter:** Never stack secondary sidebars, floating inspector drawers, promotional banners, or 30-button ribbons. Every control earns its place.
- **One accent signal:** Use the Windows Fluent blue accent strictly for active segmented-pill bottom indicators (`16x3px` rounded pill), the `+` glyph in `+ New`, primary focus rings, and active OCR/selection highlights.

## 2. Color Tokens (Dark & Light Parity)

| Token | Dark Mode (Default) | Light Mode | Usage |
|---|---|---|---|
| `surface.titlebar` | `#202020` (Mica Alt) | `#F3F3F3` (Mica Alt) | Window title bar & command bar backdrop |
| `surface.canvas` | `#272727` | `#F9F9F9` | Quiet neutral editor canvas backdrop |
| `surface.overlay_pill` | `#2B2B2B` (92% Acrylic) | `#FCFCFC` (92% Acrylic) | Floating capture overlay bar & recording pill |
| `surface.control` | `#2D2D2D` | `#FFFFFF` | Secondary buttons (`+ New`, segmented pill container) |
| `surface.control_hover` | `#383838` | `#F5F5F5` | Hover state for toolbar icon buttons |
| `surface.control_active` | `#3A3A3A` | `#EAEAEA` | Active segmented button fill |
| `border.hairline` | `#3F3F3F` | `#E0E0E0` | 1px window/pill/button strokes & dividers |
| `border.divider` | `#454545` | `#DCDCDC` | Subtle 1px vertical toolbar dividers |
| `text.primary` | `#FFFFFF` | `#1A1A1A` | Primary labels, active icons, dimensions |
| `text.secondary` | `#C8C8C8` | `#5E5E5E` | Muted captions, shortcut hints, zoom percentage |
| `accent.primary` | `#60CDFF` | `#0067C0` | Active tab indicator bar (`16x3px`), `+ New` icon, active tool indicator |
| `accent.record` | `#FF5C5C` | `#C42B1C` | Active recording dot & Stop square icon |
| `overlay.scrim` | `rgba(0, 0, 0, 0.45)` | `rgba(0, 0, 0, 0.35)` | Dimmed desktop region outside active snip marquee |

## 3. Typography & Iconography
- **Font family:** `Segoe UI Variable`, `Segoe UI`, system-ui, sans-serif.
- **Scale:** Title bar `12px` Regular; Command bar labels `13px` Regular; Empty-state hint `14px` Regular; Dimensions badge & timer `12px` Medium with `font-variant-numeric: tabular-nums`.
- **Icons:** 16px–18px Segoe Fluent Icons style (clean uniform stroke, rounded joins, zero filled-emoji clutter).

## 4. Geometry & Motion
- **Window corners:** `8px` radius (Windows 11 DWM rounded corners).
- **Floating Capture Overlay Pill:** `336x54px` footprint, `8px` corner radius, `1px` hairline border, soft ambient drop shadow (`0 8px 24px rgba(0,0,0,0.32)`).
- **Toolbar controls:** `34px` height, `4px` corner radius, `6px` internal gap. Segmented `[Camera | Video]` control has `1px` outer border and `16x3px` rounded bottom accent bar under the active icon.
- **Motion:** Snappy Fluent ease-out (`120ms` overlay fade-in, `150ms` toolbar hover/popover reveal, zero bounce, zero layout shift).

## 5. Exact Control Inventory
1. **Capture Overlay Bar (6 items only):** `[Camera | Video]` segmented toggle, Capture Mode dropdown (`Rectangle`, `Window`, `Fullscreen`, `Freeform`), Quick Markup toggle, `|` divider, Eyedropper color picker, Text Actions (OCR), `|` divider, Close `×`.
2. **Main Editor Command Bar (Single 48px Row):**
   - Left: `+ New`, `[Camera | Video]` segmented toggle, Capture Mode dropdown, Delay timer (`0s / 3s / 5s / 10s`).
   - Center (when screenshot loaded): Ballpoint Pen, Highlighter, Eraser, Shapes (Arrow/Rect/Oval/Line), Crop, Text Actions (OCR), Undo, Redo.
   - Right: Copy (`Ctrl+C`), Save (`Ctrl+S`), Overflow menu `...` (Settings, Open, Print).
3. **Recording Floating Pill (5 items only):** Red live indicator + `00:14` tabular timer, Pause/Resume, Stop (red square), Mic mute toggle, System audio toggle.
