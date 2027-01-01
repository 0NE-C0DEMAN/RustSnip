# RustSnip

A fast, zero-bloat native Windows 11 screenshot and screen recording utility written in pure Rust (`windows` crate + DXGI Desktop Duplication + Direct2D + WinRT OCR + Media Foundation).

Zero Electron, WebView2, Chromium, .NET, or external FFmpeg binaries. Single portable `1.23 MB` `.exe` with zero DLL sidecars. Free and open-source under [GNU GPLv3](LICENSE).

<p align="center">
  <img src="docs/screenshots/editor_dark.png" alt="RustSnip Editor Dark Mode" width="49%" />
  <img src="docs/screenshots/editor_light.png" alt="RustSnip Editor Light Mode" width="49%" />
</p>

## Why RustSnip

When running heavy local dev workloads (multiple terminals, builds, and background processes at once), stock screenshot apps can lag on launch and sit heavy in RAM. RustSnip delivers Windows 11 Snipping Tool simplicity with instant capture latency and near-zero idle memory.

### Live Benchmarks vs Windows 11 Snipping Tool

Measured side by side on Windows 11 (`2560x1440 / 144 Hz`):

| Metric | Windows 11 Snipping Tool | RustSnip `v1.4.2` | Difference |
|---|---|---|---|
| **Disk footprint** | `584.51 MB` | **`1.23 MB`** | **473x smaller** |
| **Cold launch to window** | `843 ms` | **`197 ms`** | **4.3x faster** |
| **Active Editor RAM (WS)** | `122.36 MB` | **`46.74 MB`** | **2.6x lower** |
| **Idle tray RAM (WS)** | Cold-boots on launch | **`4.25 MB`** (`0.32 MB` post-hide) | Always warm |
| **CPU threads / OS handles** | `19` / `815` | **`14` / `378`** | Leaner runtime |
| **1440p DXGI capture freeze** | — | **`2.72 ms`** warm p50 / **`5.05 ms`** p95 | Instant freeze |
| **144 Hz frame pacing (p95)** | — | **`0.88 ms`** overlay / **`1.13 ms`** editor | 144 Hz smooth |

Reproduce capture and frame-pacing numbers on your own machine with `RustSnip.exe --perf-bench` and `RustSnip.exe --frame-pacing-bench`.

## Highlights

- **Ultra-fast capture:** Pre-warmed DXGI Desktop Duplication (`< 20 ms` freeze), 0 ms hardware crosshair, lazy window enumeration, and word-wide `u64` alpha normalization.
- **Instant clipboard & lossless defaults:** `CF_DIB`-first clipboard delivery (`< 2 ms`) opens the Editor immediately while background threads finish fast WIC PNG (or optional JPEG 92%) encoding and auto-save. Automatic post-edit refreshes update `Ctrl+V` without cluttering Windows `Win+V` Clipboard History.
- **Windows 11 Fluent UI:** Single-row 48 px command bar, Dark and Light theme parity, custom Direct2D Fluent rounded dropdown flyouts, 120 Hz/144 Hz gliding tool transitions, top-anchored Crop controls, and native Windows cursor feel with `Ctrl + Left-Drag` canvas panning.
- **Built-in offline OCR & redaction:** Native `Windows.Media.Ocr` word selection, **Copy all text**, and one-click **Quick redact** for emails and API keys.
- **Screen recording:** Media Foundation H.264 + WASAPI AAC `.mp4` recording with pause/resume PTS continuity, `3-2-1` countdown, and `WDA_EXCLUDEFROMCAPTURE` floating pill.
- **Tiny idle footprint:** Releases swapchains and backbuffers on hide so cold and post-hide tray memory stays under `20 MB`.

## Download & Install

Grab the latest portable `RustSnip-vX.Y.Z-x64.exe` from [GitHub Releases](https://github.com/0NE-C0DEMAN/RustSnip/releases). Every release binary is compiled directly from this source in public GitHub Actions CI and published with a `SHA256SUMS.txt` checksum.

> **SmartScreen note:** GitHub Release binaries are currently unsigned. If Windows SmartScreen shows a warning on first run, click **More info -> Run anyway**, or verify and build locally from source with `cargo build --release`.

### Per-User Install & Opt-In Startup

Zero elevation required. Installs to `%LOCALAPPDATA%\Programs\RustSnip\RustSnip.exe` and creates a Start Menu shortcut:

```powershell
powershell -ExecutionPolicy Bypass -File .\installer\Install-RustSnip.ps1
# Optional flags: -DesktopShortcut, -AutoStart, -DryRun, -Uninstall
```

Toggle background-tray startup anytime from **Settings** or CLI:

```powershell
.\RustSnip.exe --enable-startup
.\RustSnip.exe --disable-startup
.\RustSnip.exe --startup-status
```

## Shortcuts

| Shortcut | Action |
|---|---|
| `Ctrl+Alt+S` / `Win+Alt` | Open capture overlay |
| `Ctrl+Alt+F` / `Win+Alt+Space` | Instant fullscreen capture (auto-copy + open Editor) |
| `Alt+Shift+S` | Configured fallback hotkey |
| `Ctrl+Wheel` / `Ctrl+Drag` | Cursor-anchored zoom / pan canvas (any tool active) |
| `Ctrl+C` / `Ctrl+S` | Copy / Save in Editor |
| `Ctrl+Z` / `Ctrl+Y` | Undo / Redo in Editor |
| `Ctrl+0` / `Ctrl+1` | Fit / 100% zoom in Editor |

`Win+Shift+S` and `Print Screen` are never modified or overridden.

## Architecture

Strict one-way module layers enforced by `tests/architecture_boundaries.rs`:

```text
capture/ -> ocr/ -> record/ -> annotate/ -> ui/ -> app/
```

- `src/capture/`: DXGI Desktop Duplication, GDI fallback, monitor/DPI geometry, WIC PNG/JPEG codecs.
- `src/ocr/`: Offline `Windows.Media.Ocr` engine and sensitive-span detection.
- `src/record/`: Media Foundation H.264 + WASAPI audio recording pipeline.
- `src/annotate/`: Non-destructive vector scene, quadratic Bezier smoothing, Direct2D rasterizer, export codecs.
- `src/ui/`: Direct2D flip-swapchain surfaces, Fluent layouts, custom dropdown flyouts, motion curves, embedded multi-size PE icon.
- `src/app/`: Resident tray daemon, low-level keyboard hook, clipboard helpers, config, per-user installer, opt-in startup support.

## Build From Source

Toolchain is pinned in `rust-toolchain.toml` (`stable-x86_64-pc-windows-gnu`):

```powershell
cargo test
cargo build --release
```

Output binary: `target\release\RustSnip.exe`.

## Diagnostics

```powershell
.\RustSnip.exe --benchmark
.\RustSnip.exe --perf-bench
.\RustSnip.exe --frame-pacing-bench
.\RustSnip.exe --tray-editor-probe 600
.\RustSnip.exe --editor-export-test proof\export_test
.\RustSnip.exe --ocr-test proof\ocr_test
.\RustSnip.exe --record-test proof\record_test\capture.mp4
.\RustSnip.exe --hotkey-hook-verify
```

## Support RustSnip

RustSnip is 100% free and open-source with all features unlocked and zero paywalls. If it saves you time every day, starring the repo or sharing it helps a lot.

## License & Commercial Licensing

RustSnip is dual-licensed:

- **Open-Source License (Free):** Licensed under the [GNU General Public License v3.0 (GPL-3.0-only)](LICENSE). You may use, study, modify, and redistribute RustSnip freely under the terms of GPLv3 (any distributed derivative or bundled product must also be released as open source under GPLv3).
- **Commercial License:** Companies or vendors wishing to redistribute, rebrand, or embed RustSnip inside a closed-source or proprietary commercial product without GPLv3 obligations must obtain a commercial license or revenue-share agreement from the author (open an issue or reach out via GitHub `@0NE-C0DEMAN`).

RustSnip is an independent open-source project and is not affiliated with or endorsed by the Rust Foundation or Microsoft.
