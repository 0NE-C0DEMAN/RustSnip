use super::clipboard::{
    copy_image_to_clipboard, copy_image_to_clipboard_hwnd, copy_text_to_clipboard_hwnd,
    inspect_clipboard_image_sizes,
};
use super::config::AppConfig;
use super::hotkey_hook::HotkeyHook;
use super::installer::{
    build_install_plan, execute_install, execute_uninstall, InstallOptions,
};
use super::startup::{
    build_startup_report, disable_startup, enable_startup, is_startup_enabled,
};
use super::tray::{
    current_process_memory_bytes, deliver_capture, deliver_capture_fast_async, run_tray_daemon,
    run_tray_editor_cycle_probe,
};
use crate::annotate::{
    decode_image_file, finalize_stroke_points, rasterize_scene, save_image_file,
    smooth_quadratic_segments, Annotation, AnnotationScene, AnnotationTool, ColorRgba,
    ExportFormat, PointF, RectF, ShapeKind, ShapeStyle, ToolSettings, ViewportTransform,
    HIGHLIGHTER_SWATCHES,
};
use crate::capture::{
    crop_frame, crop_frame_freeform, encode_jpeg_bytes, encode_png_bytes,
    encode_png_bytes_filtered, enumerate_capturable_windows, force_opaque_alpha, polygon_bounds,
    save_png_file, CaptureError, CaptureFormat, CaptureMediaMode, CaptureMode, DxgiSession,
    PointI, RectI, ThemeMode,
};
use crate::ocr::{detect_sensitive_spans, recognize_frame};
use crate::record::run_record_self_test;
use crate::ui::{
    build_sample_annotations, build_sample_editor_frame, build_sample_invoice_frame,
    query_primary_refresh_hz, render_editor_ocr_to_png_proof, render_editor_to_png_proof,
    render_overlay_to_png_proof, render_overlay_to_png_proof_ex, render_recording_to_png_proof,
    run_editor_standalone, verify_pe_icon_handles, write_icon_proofs, ActivePopover, D2dResources,
    EditorCallbacks, EditorConfigSnapshot, EditorD2dResources, EditorLayout, EditorSettingsView,
    FlipSurface, OverlayPillLayout, Palette,
};
use std::path::Path;

pub fn handle_cli(args: &[String]) -> Result<bool, CaptureError> {
    if args.len() < 2 {
        return Ok(false);
    }
    match args[1].as_str() {
        "--benchmark" => {
            run_benchmark()?;
            Ok(true)
        }
        "--capture-test" => {
            let mode = args.get(2).map(|s| s.as_str()).unwrap_or("fullscreen");
            let out = args
                .get(3)
                .map(|s| s.as_str())
                .unwrap_or("proof/capture_test.png");
            run_capture_test(mode, Path::new(out))?;
            Ok(true)
        }
        "--render-overlay-proof" => {
            let theme = args.get(2).map(|s| s.as_str()).unwrap_or("dark");
            let third = args.get(3).map(|s| s.as_str()).unwrap_or("proof/overlay_proof.png");
            if third.eq_ignore_ascii_case("dropdown") {
                let out = args.get(4).map(|s| s.as_str()).unwrap_or("proof/overlay_dropdown.png");
                run_overlay_proof_ex(theme, true, Path::new(out))?;
            } else {
                run_overlay_proof_ex(theme, false, Path::new(third))?;
            }
            Ok(true)
        }
        "--render-editor-proof" => {
            let theme = args.get(2).map(|s| s.as_str()).unwrap_or("dark");
            let mode = args.get(3).map(|s| s.as_str()).unwrap_or("annotated");
            let out = args
                .get(4)
                .map(|s| s.as_str())
                .unwrap_or("proof/editor_proof.png");
            run_editor_proof(theme, mode, Path::new(out))?;
            Ok(true)
        }
        "--enable-startup" => {
            let dry = args.iter().any(|a| a == "--dry-run");
            let exe = std::env::current_exe()
                .map_err(|e| CaptureError::Codec(format!("current_exe failed: {e}")))?;
            let report = if dry {
                build_startup_report("enable_startup", &exe, true, true, false)
            } else {
                enable_startup(&exe)?
            };
            println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
            Ok(true)
        }
        "--disable-startup" => {
            let dry = args.iter().any(|a| a == "--dry-run");
            let exe = std::env::current_exe()
                .map_err(|e| CaptureError::Codec(format!("current_exe failed: {e}")))?;
            let report = if dry {
                build_startup_report("disable_startup", &exe, false, true, false)
            } else {
                disable_startup(&exe)?
            };
            println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
            Ok(true)
        }
        "--startup-status" => {
            let exe = std::env::current_exe()
                .map_err(|e| CaptureError::Codec(format!("current_exe failed: {e}")))?;
            let report = build_startup_report("status", &exe, is_startup_enabled(), true, false);
            println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
            Ok(true)
        }
        "--perf-bench" => {
            run_perf_bench()?;
            Ok(true)
        }
        "--editor-export-test" => {
            let out_dir = args.get(2).map(|s| s.as_str()).unwrap_or("proof/export_test");
            run_editor_export_test(Path::new(out_dir))?;
            Ok(true)
        }
        "--render-editor-ocr-proof" => {
            let theme = args.get(2).map(|s| s.as_str()).unwrap_or("light");
            let out = args
                .get(3)
                .map(|s| s.as_str())
                .unwrap_or("proof/editor_ocr_light.png");
            run_editor_ocr_proof(theme, Path::new(out))?;
            Ok(true)
        }
        "--ocr-test" => {
            let out_dir = args.get(2).map(|s| s.as_str()).unwrap_or("proof/ocr_test");
            run_ocr_test(Path::new(out_dir))?;
            Ok(true)
        }
        "--render-recording-proof" => {
            let theme = args.get(2).map(|s| s.as_str()).unwrap_or("light");
            let out = args
                .get(3)
                .map(|s| s.as_str())
                .unwrap_or("proof/recording_light.png");
            run_recording_proof(theme, Path::new(out))?;
            Ok(true)
        }
        "--record-test" => {
            let out = args
                .get(2)
                .map(|s| s.as_str())
                .unwrap_or("proof/record_test/capture.mp4");
            run_record_test(Path::new(out))?;
            Ok(true)
        }
        "--editor-preview" => {
            let theme = args.get(2).map(|s| s.as_str()).unwrap_or("dark");
            let mode = args.get(3).map(|s| s.as_str()).unwrap_or("annotated");
            let wait_ms: Option<u32> = args.get(4).and_then(|s| s.parse().ok());
            run_editor_preview(theme, mode, wait_ms)?;
            Ok(true)
        }
        "--tray-probe-ms" => {
            let ms: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1500);
            let mem = run_tray_daemon(Some(ms))?.unwrap_or((0, 0));
            let exe_bytes = std::env::current_exe()
                .ok()
                .and_then(|p| std::fs::metadata(p).ok())
                .map(|m| m.len())
                .unwrap_or(0);
            println!(
                "{{\"probe_ms\":{},\"private_commit_mb\":{:.2},\"ws_mb\":{:.2},\"exe_bytes\":{}}}",
                ms,
                mem.0 as f64 / (1024.0 * 1024.0),
                mem.1 as f64 / (1024.0 * 1024.0),
                exe_bytes
            );
            Ok(true)
        }
        "--tray-editor-probe" | "--tray-editor-cycle-probe-ms" => {
            let ms: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(600);
            let (cp, cw, pp, pw, hp, hw) = run_tray_editor_cycle_probe(ms)?;
            println!(
                "{{\"wait_ms\":{},\"cold_private_mb\":{:.2},\"cold_ws_mb\":{:.2},\"peak_private_mb\":{:.2},\"peak_ws_mb\":{:.2},\"post_hide_private_mb\":{:.2},\"post_hide_ws_mb\":{:.2}}}",
                ms,
                cp as f64 / 1048576.0,
                cw as f64 / 1048576.0,
                pp as f64 / 1048576.0,
                pw as f64 / 1048576.0,
                hp as f64 / 1048576.0,
                hw as f64 / 1048576.0,
            );
            Ok(true)
        }
        "--render-icon-proof" => {
            let out_dir = args.get(2).map(|s| s.as_str()).unwrap_or("proof");
            let ico_path = args.get(3).map(Path::new);
            let (ico_len, sheet_len) = write_icon_proofs(Path::new(out_dir), ico_path)?;
            println!(
                "{{\"out_dir\":{},\"ico_bytes\":{},\"sheet_bytes\":{},\"sizes\":[16,24,32,48,64,128,256]}}",
                serde_json::to_string(out_dir).unwrap_or_else(|_| "\"\"".into()),
                ico_len,
                sheet_len
            );
            Ok(true)
        }
        "--frame-pacing-bench" => {
            run_frame_pacing_bench()?;
            Ok(true)
        }
        "--icon-verify" => {
            let exe_path = args
                .get(2)
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::env::current_exe().unwrap_or_else(|_| "RustSnip.exe".into()));
            let (h32, h16) = verify_pe_icon_handles(&exe_path)?;
            let ok = h32 != 0 && h16 != 0;
            println!(
                "{{\"exe\":{},\"hicon_32\":{},\"hicon_16\":{},\"ok\":{}}}",
                serde_json::to_string(&exe_path.to_string_lossy()).unwrap_or_else(|_| "\"\"".into()),
                h32,
                h16,
                ok
            );
            if ok {
                Ok(true)
            } else {
                Err(CaptureError::Win32(format!(
                    "LoadImageW returned zero handle on {} (h32={h32}, h16={h16})",
                    exe_path.display()
                )))
            }
        }
        "--hotkey-hook-verify" | "--hotkey-verify" => {
            use windows::core::w;
            use windows::Win32::Foundation::GetLastError;
            use windows::Win32::UI::Input::KeyboardAndMouse::{
                RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL,
                MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, VK_SPACE,
            };
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
            };
            let target = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!("RustSnipHotkeyVerify"),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    None,
                    None,
                    None,
                )
            };
            let test_reg = |id: i32, mods: u32, vk: u32| -> (bool, u32) {
                if target.0 == 0 {
                    return (false, 0);
                }
                unsafe {
                    let ok = RegisterHotKey(target, id, HOT_KEY_MODIFIERS(mods | MOD_NOREPEAT.0), vk).is_ok();
                    let err = if ok { 0 } else { GetLastError().0 };
                    if ok {
                        let _ = UnregisterHotKey(target, id);
                    }
                    (ok, err)
                }
            };
            let (cas_ok, cas_err) = test_reg(103, MOD_CONTROL.0 | MOD_ALT.0, b'S' as u32);
            let (caf_ok, caf_err) = test_reg(104, MOD_CONTROL.0 | MOD_ALT.0, b'F' as u32);
            let (ass_ok, ass_err) = test_reg(101, MOD_ALT.0 | MOD_SHIFT.0, b'S' as u32);
            let (was_ok, was_err) = test_reg(102, MOD_WIN.0 | MOD_ALT.0, VK_SPACE.0 as u32);

            let hook = if target.0 == 0 {
                Err("CreateWindowExW failed for hook verify target".to_string())
            } else {
                HotkeyHook::install(target)
            };
            let result = match hook {
                Ok(live) => {
                    drop(live); // proves bounded teardown (queue + WM_QUIT + join)
                    Ok(())
                }
                Err(e) => Err(e),
            };
            if target.0 != 0 {
                unsafe {
                    let _ = DestroyWindow(target);
                }
            }
            match result {
                Ok(()) => {
                    println!(
                        "{{\"hook_installed\":true,\"teardown_ok\":true,\"ctrl_alt_s\":{},\"ctrl_alt_s_err\":{},\"ctrl_alt_f\":{},\"ctrl_alt_f_err\":{},\"alt_shift_s\":{},\"alt_shift_s_err\":{},\"win_alt_space\":{},\"win_alt_space_err\":{}}}",
                        cas_ok, cas_err, caf_ok, caf_err, ass_ok, ass_err, was_ok, was_err
                    );
                    Ok(true)
                }
                Err(e) => {
                    println!(
                        "{{\"hook_installed\":false,\"ctrl_alt_s\":{},\"ctrl_alt_f\":{},\"alt_shift_s\":{},\"win_alt_space\":{},\"error\":{}}}",
                        cas_ok,
                        caf_ok,
                        ass_ok,
                        was_ok,
                        serde_json::to_string(&e).unwrap_or_else(|_| "\"\"".into())
                    );
                    Err(CaptureError::Win32(e))
                }
            }
        }
        "--autocopy-verify" => {
            let dir = std::env::temp_dir().join(format!(
                "rustsnip_autocopy_verify_{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            let mut cfg = AppConfig::default();
            cfg.auto_copy = true;
            cfg.auto_save = true;
            cfg.save_dir = dir.clone();
            let frame = build_sample_editor_frame(96, 64, Palette::DARK);
            let delivery = deliver_capture(None, &frame, &cfg);
            let (clip_dib, clip_png) = inspect_clipboard_image_sizes();
            let saved_exists = delivery
                .saved_path
                .as_ref()
                .map(|p| p.exists())
                .unwrap_or(false);
            let ok = delivery.copied
                && delivery.copy_error.is_none()
                && delivery.save_error.is_none()
                && saved_exists
                && clip_dib > 0
                && clip_png > 0;
            println!(
                "{{\"copied\":{},\"copy_error\":{},\"save_error\":{},\"saved_exists\":{},\"clip_dib_bytes\":{},\"clip_png_bytes\":{},\"ok\":{}}}",
                delivery.copied,
                serde_json::to_string(&delivery.copy_error).unwrap_or_else(|_| "null".into()),
                serde_json::to_string(&delivery.save_error).unwrap_or_else(|_| "null".into()),
                saved_exists,
                clip_dib,
                clip_png,
                ok
            );
            let _ = std::fs::remove_dir_all(&dir);
            if ok {
                Ok(true)
            } else {
                Err(CaptureError::Win32("auto-copy clipboard verification failed".into()))
            }
        }
        "--install-dry-run" | "--install" => {
            let dry_run = args[1] == "--install-dry-run";
            let opts = parse_install_options(&args[2..], dry_run);
            let exe = std::env::current_exe()
                .map_err(|e| CaptureError::Codec(format!("current_exe failed: {e}")))?;
            let plan = build_install_plan(&opts, &exe);
            let report = execute_install(&plan, &opts)?;
            println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
            Ok(true)
        }
        "--uninstall-dry-run" | "--uninstall" => {
            let dry_run = args[1] == "--uninstall-dry-run";
            let opts = parse_install_options(&args[2..], dry_run);
            let exe = std::env::current_exe()
                .map_err(|e| CaptureError::Codec(format!("current_exe failed: {e}")))?;
            let plan = build_install_plan(&opts, &exe);
            let report = execute_uninstall(&plan, &opts)?;
            println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
            Ok(true)
        }
        "--ram-breakdown" => {
            let (base_p, base_w) = current_process_memory_bytes();
            let mut session = DxgiSession::prewarm()?;
            let (warm_p, warm_w) = current_process_memory_bytes();
            let t0 = std::time::Instant::now();
            let vb = session.virtual_bounds();
            let mut gdi_buf = crate::capture::FrameBuffer::new(vb.width() as u32, vb.height() as u32, vb.left, vb.top);
            let mut gdi_us = Vec::with_capacity(20);
            for _ in 0..20 {
                let ts = std::time::Instant::now();
                let _ = crate::capture::dxgi::capture_region_gdi_into(&mut gdi_buf.pixels, vb, vb);
                gdi_us.push(ts.elapsed().as_micros() as u64);
            }
            drop(gdi_buf);
            let _ = t0;
            let (post_gdi_p, post_gdi_w) = current_process_memory_bytes();
            let mut dxgi_us = Vec::with_capacity(20);
            let _ = session.freeze_desktop()?;
            for _ in 0..20 {
                let (_f, timing) = session.freeze_desktop()?;
                dxgi_us.push(timing.total_us);
            }
            let (post_dxgi_p, post_dxgi_w) = current_process_memory_bytes();
            println!(
                "{{\"base_commit_mb\":{:.2},\"base_ws_mb\":{:.2},\"warm_commit_mb\":{:.2},\"warm_ws_mb\":{:.2},\"post_gdi_commit_mb\":{:.2},\"post_gdi_ws_mb\":{:.2},\"post_dxgi_commit_mb\":{:.2},\"post_dxgi_ws_mb\":{:.2},\"gdi_p50_ms\":{:.2},\"gdi_p95_ms\":{:.2},\"dxgi_p50_ms\":{:.2},\"dxgi_p95_ms\":{:.2}}}",
                base_p as f64 / 1048576.0, base_w as f64 / 1048576.0,
                warm_p as f64 / 1048576.0, warm_w as f64 / 1048576.0,
                post_gdi_p as f64 / 1048576.0, post_gdi_w as f64 / 1048576.0,
                post_dxgi_p as f64 / 1048576.0, post_dxgi_w as f64 / 1048576.0,
                percentile_ms(&gdi_us, 50.0), percentile_ms(&gdi_us, 95.0),
                percentile_ms(&dxgi_us, 50.0), percentile_ms(&dxgi_us, 95.0),
            );
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn percentile_ms(samples_us: &[u64], pct: f64) -> f64 {
    if samples_us.is_empty() {
        return 0.0;
    }
    let mut sorted = samples_us.to_vec();
    sorted.sort_unstable();
    let idx = ((pct / 100.0) * (sorted.len() as f64 - 1.0)).round() as usize;
    sorted[idx.min(sorted.len() - 1)] as f64 / 1000.0
}

fn run_benchmark() -> Result<(), CaptureError> {
    let mut session = DxgiSession::prewarm()?;
    // Measure idle pre-warmed memory BEFORE allocating transient capture buffers.
    let (idle_priv, idle_ws) = current_process_memory_bytes();

    // Warmup frame (ensures DXGI duplication has its initial presented frame + staging ready).
    let (mut reusable, _) = session.freeze_desktop()?;

    let mut warm_total_us = Vec::with_capacity(20);
    let mut acquire_us = Vec::with_capacity(20);
    let mut copy_us = Vec::with_capacity(20);
    let mut backends = Vec::with_capacity(20);

    for _ in 0..20 {
        let timing = session.freeze_desktop_into(&mut reusable)?;
        warm_total_us.push(timing.total_us);
        acquire_us.push(timing.acquire_us);
        copy_us.push(timing.copy_us);
        backends.push(timing.backend.as_str());
    }

    // Also measure production fresh-alloc path (freeze_desktop_opaque) honestly.
    let mut fresh_total_us = Vec::with_capacity(5);
    for _ in 0..5 {
        let t0 = std::time::Instant::now();
        let (_f, _timing) = session.freeze_desktop_opaque()?;
        fresh_total_us.push(t0.elapsed().as_micros() as u64);
    }

    let (post_priv, post_ws) = current_process_memory_bytes();
    let exe_bytes = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .unwrap_or(0);
    let vb = session.virtual_bounds();
    println!(
        "{{\"runs\":20,\"monitors\":{},\"virtual_bounds\":[{},{},{},{}],\"p50_ms\":{:.2},\"p95_ms\":{:.2},\"min_ms\":{:.2},\"max_ms\":{:.2},\"fresh_opaque_p50_ms\":{:.2},\"fresh_opaque_p95_ms\":{:.2},\"acquire_p95_ms\":{:.2},\"copy_p95_ms\":{:.2},\"idle_private_commit_mb\":{:.2},\"idle_ws_mb\":{:.2},\"post_private_commit_mb\":{:.2},\"post_ws_mb\":{:.2},\"exe_bytes\":{},\"backends\":{}}}",
        session.monitors().len(),
        vb.left,
        vb.top,
        vb.width(),
        vb.height(),
        percentile_ms(&warm_total_us, 50.0),
        percentile_ms(&warm_total_us, 95.0),
        percentile_ms(&warm_total_us, 0.0),
        percentile_ms(&warm_total_us, 100.0),
        percentile_ms(&fresh_total_us, 50.0),
        percentile_ms(&fresh_total_us, 95.0),
        percentile_ms(&acquire_us, 95.0),
        percentile_ms(&copy_us, 95.0),
        idle_priv as f64 / (1024.0 * 1024.0),
        idle_ws as f64 / (1024.0 * 1024.0),
        post_priv as f64 / (1024.0 * 1024.0),
        post_ws as f64 / (1024.0 * 1024.0),
        exe_bytes,
        serde_json::to_string(&backends).unwrap_or_else(|_| "[]".into())
    );
    Ok(())
}

fn run_capture_test(mode_str: &str, out_path: &Path) -> Result<(), CaptureError> {
    let mut session = DxgiSession::prewarm()?;
    let (frame, timing) = session.freeze_desktop_opaque()?;
    let vb = frame.bounds();

    let result = match mode_str {
        "rectangle" => {
            let r = RectI::from_xywh(
                vb.left + vb.width() / 4,
                vb.top + vb.height() / 4,
                (vb.width() / 2).max(64),
                (vb.height() / 2).max(64),
            );
            (crop_frame(&frame, r)?, CaptureMode::Rectangle)
        }
        "window" => {
            let wins = enumerate_capturable_windows(0);
            let target = wins
                .iter()
                .find(|w| !w.bounds.intersect(vb).is_empty())
                .map(|w| w.bounds)
                .unwrap_or(vb);
            (crop_frame(&frame, target)?, CaptureMode::Window)
        }
        "freeform" => {
            let cx = vb.left + vb.width() / 2;
            let cy = vb.top + vb.height() / 2;
            let rx = (vb.width() / 5).max(80);
            let ry = (vb.height() / 5).max(80);
            let poly = vec![
                PointI::new(cx, cy - ry),
                PointI::new(cx + rx, cy),
                PointI::new(cx + rx / 2, cy + ry),
                PointI::new(cx - rx / 2, cy + ry),
                PointI::new(cx - rx, cy),
            ];
            let bounds = polygon_bounds(&poly, vb);
            (crop_frame_freeform(&frame, bounds, &poly)?, CaptureMode::Freeform)
        }
        _ => (frame, CaptureMode::Fullscreen),
    };

    let png_bytes = save_png_file(&result.0, out_path)?;
    copy_image_to_clipboard(&result.0, &png_bytes)?;
    let (clip_dib, clip_png) = inspect_clipboard_image_sizes();
    let (nb, nt) = crate::capture::sample_non_black(&result.0);
    println!(
        "{{\"mode\":\"{}\",\"backend\":\"{}\",\"latency_ms\":{:.2},\"width\":{},\"height\":{},\"non_black\":\"{}/{}\",\"png_bytes\":{},\"clip_dib_bytes\":{},\"clip_png_bytes\":{},\"path\":\"{}\"}}",
        result.1.label(),
        timing.backend.as_str(),
        timing.total_us as f64 / 1000.0,
        result.0.width,
        result.0.height,
        nb,
        nt,
        png_bytes.len(),
        clip_dib,
        clip_png,
        out_path.to_string_lossy().replace('\\', "/")
    );
    Ok(())
}

fn run_overlay_proof_ex(theme_str: &str, open_dropdown: bool, out_path: &Path) -> Result<(), CaptureError> {
    let (palette, media_mode) = if theme_str.eq_ignore_ascii_case("light") {
        (Palette::LIGHT, CaptureMediaMode::Video)
    } else {
        (Palette::DARK, CaptureMediaMode::Camera)
    };
    let sel = RectI::from_xywh(300, 190, 840, 520);
    if open_dropdown {
        render_overlay_to_png_proof_ex(out_path, 1440, 900, palette, media_mode, sel, 96, true)?;
    } else {
        render_overlay_to_png_proof(out_path, 1440, 900, palette, media_mode, sel, 96)?;
    }
    println!(
        "{{\"theme\":\"{}\",\"dropdown\":{},\"width\":1440,\"height\":900,\"path\":\"{}\"}}",
        if palette.is_dark { "dark" } else { "light" },
        open_dropdown,
        out_path.to_string_lossy().replace('\\', "/")
    );
    Ok(())
}

fn run_editor_proof(theme_str: &str, mode_str: &str, out_path: &Path) -> Result<(), CaptureError> {
    let palette = if theme_str.eq_ignore_ascii_case("light") {
        Palette::LIGHT
    } else {
        Palette::DARK
    };
    let lower = mode_str.to_ascii_lowercase();
    let annotated = !matches!(lower.as_str(), "empty" | "video_empty");
    let show_settings = lower == "settings";
    let show_flyouts = lower == "flyouts";
    let video_mode = matches!(lower.as_str(), "video_empty" | "video_notice");
    let center_notice = if lower == "video_notice" {
        Some("Video mode ready. Click + New to record.")
    } else {
        None
    };
    if show_flyouts || video_mode {
        crate::ui::editor_draw::render_editor_to_png_proof_full(
            out_path,
            1280,
            800,
            palette,
            annotated,
            show_settings,
            show_flyouts,
            if video_mode {
                CaptureMediaMode::Video
            } else {
                CaptureMediaMode::Camera
            },
            center_notice,
            96,
        )?;
    } else {
        render_editor_to_png_proof(
            out_path,
            1280,
            800,
            palette,
            annotated || show_settings,
            show_settings,
            96,
        )?;
    }
    println!(
        "{{\"theme\":\"{}\",\"mode\":\"{}\",\"width\":1280,\"height\":800,\"path\":\"{}\"}}",
        if palette.is_dark { "dark" } else { "light" },
        mode_str,
        out_path.to_string_lossy().replace('\\', "/")
    );
    Ok(())
}

fn run_perf_bench() -> Result<(), CaptureError> {
    use windows::Win32::Graphics::Imaging::{WICPngFilterNone, WICPngFilterSub, WICPngFilterUnspecified};
    let mut session = DxgiSession::prewarm()?;
    let (mut frame, _) = session.freeze_desktop()?;

    let t_alpha = std::time::Instant::now();
    for _ in 0..10 {
        force_opaque_alpha(&mut frame.pixels);
    }
    let alpha_ms = t_alpha.elapsed().as_secs_f64() * 100.0;

    let t_none = std::time::Instant::now();
    let png_none = encode_png_bytes_filtered(&frame, WICPngFilterNone)?;
    let png_none_ms = t_none.elapsed().as_secs_f64() * 1000.0;

    let t_sub = std::time::Instant::now();
    let png_sub = encode_png_bytes_filtered(&frame, WICPngFilterSub)?;
    let png_sub_ms = t_sub.elapsed().as_secs_f64() * 1000.0;

    let t_def = std::time::Instant::now();
    let png_def = encode_png_bytes_filtered(&frame, WICPngFilterUnspecified)?;
    let png_def_ms = t_def.elapsed().as_secs_f64() * 1000.0;

    let t_jpg = std::time::Instant::now();
    let jpg_92 = encode_jpeg_bytes(&frame, 0.92)?;
    let jpg_92_ms = t_jpg.elapsed().as_secs_f64() * 1000.0;

    let t_dib = std::time::Instant::now();
    let _dib = crate::capture::build_dib_bytes(&frame);
    let build_dib_ms = t_dib.elapsed().as_secs_f64() * 1000.0;

    let tmp_dir = std::env::temp_dir().join(format!("rustsnip_perf_bench_{}", std::process::id()));
    let mut cfg = AppConfig::default();
    cfg.auto_copy = true;
    cfg.auto_save = false;
    cfg.save_dir = tmp_dir.clone();
    let t_del = std::time::Instant::now();
    let delivery = deliver_capture_fast_async(None, &frame, &cfg);
    let fast_deliver_ms = t_del.elapsed().as_secs_f64() * 1000.0;
    std::thread::sleep(std::time::Duration::from_millis(350));
    let _ = std::fs::remove_dir_all(&tmp_dir);

    println!(
        "{{\"width\":{},\"height\":{},\"alpha_u64_ms\":{:.2},\"build_dib_ms\":{:.2},\"png_none_ms\":{:.2},\"png_none_kb\":{},\"png_sub_ms\":{:.2},\"png_sub_kb\":{},\"png_default_ms\":{:.2},\"png_default_kb\":{},\"jpg92_ms\":{:.2},\"jpg92_kb\":{},\"fast_dib_delivery_ms\":{:.2},\"fast_copied\":{}}}",
        frame.width,
        frame.height,
        alpha_ms,
        build_dib_ms,
        png_none_ms,
        png_none.len() / 1024,
        png_sub_ms,
        png_sub.len() / 1024,
        png_def_ms,
        png_def.len() / 1024,
        jpg_92_ms,
        jpg_92.len() / 1024,
        fast_deliver_ms,
        delivery.copied,
    );
    Ok(())
}

fn run_editor_export_test(out_dir: &Path) -> Result<(), CaptureError> {
    let base = build_sample_editor_frame(640, 360, Palette::DARK);
    let mut scene = AnnotationScene::new(640, 360);
    scene.push_annotation(Annotation::PenStroke {
        id: 0,
        points: vec![PointF::new(80.0, 90.0), PointF::new(320.0, 90.0)],
        color: ColorRgba::rgb(0xE8, 0x11, 0x23),
        width: 5.0,
    });
    scene.push_annotation(Annotation::HighlighterStroke {
        id: 0,
        points: vec![PointF::new(80.0, 180.0), PointF::new(320.0, 180.0)],
        color: HIGHLIGHTER_SWATCHES[0],
        width: 24.0,
    });
    scene.push_annotation(Annotation::Shape {
        id: 0,
        kind: ShapeKind::Arrow,
        start: PointF::new(100.0, 260.0),
        end: PointF::new(260.0, 260.0),
        color: ColorRgba::rgb(0x00, 0x78, 0xD4),
        stroke_width: 4.0,
        style: ShapeStyle::Outline,
    });
    scene.set_crop(Some(RectI::new(40, 40, 440, 320)));

    let raster = rasterize_scene(&base, &scene)?;
    let _ = std::fs::create_dir_all(out_dir);
    let png_path = out_dir.join("annotated.png");
    let jpg_path = out_dir.join("annotated.jpg");
    let bmp_path = out_dir.join("annotated.bmp");

    let png_bytes = save_image_file(&raster, &png_path, ExportFormat::Png)?;
    let jpg_bytes = save_image_file(&raster, &jpg_path, ExportFormat::Jpeg)?;
    let bmp_bytes = save_image_file(&raster, &bmp_path, ExportFormat::Bmp)?;

    // Decode back each format and verify crop bounds + red pen stroke survived
    let dec_png = decode_image_file(&png_path)?;
    let dec_jpg = decode_image_file(&jpg_path)?;
    let dec_bmp = decode_image_file(&bmp_path)?;

    // Copy to clipboard and verify CF_DIB + PNG sizes
    copy_image_to_clipboard(&raster, &png_bytes)?;
    let (clip_dib, clip_png) = inspect_clipboard_image_sizes();

    // Red pen line was at y=90, shifted by crop origin (40,40) -> (160, 50)
    let p_png = dec_png.pixel_at_screen(160, 50).unwrap_or([0, 0, 0, 0]);
    let p_jpg = dec_jpg.pixel_at_screen(160, 50).unwrap_or([0, 0, 0, 0]);
    let p_bmp = dec_bmp.pixel_at_screen(160, 50).unwrap_or([0, 0, 0, 0]);
    // Yellow highlighter was at y=180, shifted -> (160, 140)
    let hi_png = dec_png.pixel_at_screen(160, 140).unwrap_or([0, 0, 0, 0]);

    println!(
        "{{\"crop_w\":{},\"crop_h\":{},\"png_dims\":[{},{}],\"jpg_dims\":[{},{}],\"bmp_dims\":[{},{}],\"png_bytes\":{},\"jpg_bytes\":{},\"bmp_bytes\":{},\"clip_dib_bytes\":{},\"clip_png_bytes\":{},\"pen_rgb_png\":[{},{},{}],\"pen_rgb_jpg\":[{},{},{}],\"pen_rgb_bmp\":[{},{},{}],\"highlighter_rgb_png\":[{},{},{}]}}",
        raster.width,
        raster.height,
        dec_png.width,
        dec_png.height,
        dec_jpg.width,
        dec_jpg.height,
        dec_bmp.width,
        dec_bmp.height,
        png_bytes.len(),
        jpg_bytes.len(),
        bmp_bytes.len(),
        clip_dib,
        clip_png,
        p_png[2], p_png[1], p_png[0],
        p_jpg[2], p_jpg[1], p_jpg[0],
        p_bmp[2], p_bmp[1], p_bmp[0],
        hi_png[2], hi_png[1], hi_png[0],
    );
    Ok(())
}

fn run_editor_preview(
    theme_str: &str,
    mode_str: &str,
    wait_ms: Option<u32>,
) -> Result<(), CaptureError> {
    let theme = if theme_str.eq_ignore_ascii_case("light") {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    };
    let pal = Palette::resolve(theme);
    let annotated = !mode_str.eq_ignore_ascii_case("empty");
    let frame = if annotated {
        Some(build_sample_editor_frame(960, 520, pal))
    } else {
        None
    };
    let scene = if annotated {
        Some(build_sample_annotations())
    } else {
        None
    };
    let cfg = EditorConfigSnapshot {
        theme,
        ..Default::default()
    };
    let callbacks = EditorCallbacks {
        on_copy_image: Some(Box::new(|hwnd, fb| {
            let png = encode_png_bytes(fb)?;
            copy_image_to_clipboard_hwnd(Some(hwnd), fb, &png)
        })),
        on_copy_text: Some(Box::new(|hwnd, text| {
            copy_text_to_clipboard_hwnd(Some(hwnd), text)
        })),
        ..Default::default()
    };
    run_editor_standalone(cfg, frame, scene, callbacks, wait_ms)
}

fn run_editor_ocr_proof(theme_str: &str, out_path: &Path) -> Result<(), CaptureError> {
    let palette = if theme_str.eq_ignore_ascii_case("dark") {
        Palette::DARK
    } else {
        Palette::LIGHT
    };
    let (word_count, sensitive_count, latency_ms) =
        render_editor_ocr_to_png_proof(out_path, 1280, 884, palette, 96)?;
    println!(
        "{{\"theme\":\"{}\",\"width\":1280,\"height\":884,\"words\":{},\"sensitive_count\":{},\"ocr_latency_ms\":{:.2},\"path\":\"{}\"}}",
        if palette.is_dark { "dark" } else { "light" },
        word_count,
        sensitive_count,
        latency_ms,
        out_path.to_string_lossy().replace('\\', "/")
    );
    Ok(())
}

fn run_ocr_test(out_dir: &Path) -> Result<(), CaptureError> {
    let _ = std::fs::create_dir_all(out_dir);
    let invoice = build_sample_invoice_frame(Palette::LIGHT)?;
    let src_path = out_dir.join("invoice_source.png");
    save_png_file(&invoice, &src_path)?;

    let ocr = recognize_frame(&invoice)
        .map_err(|e| CaptureError::Win32(format!("Live OcrEngine failed: {e}")))?;
    let sensitive = detect_sensitive_spans(&ocr);
    let text = ocr.full_text();
    let lower = text.to_ascii_lowercase();

    let mut scene = AnnotationScene::new(invoice.width, invoice.height);
    let batch: Vec<Annotation> = sensitive
        .iter()
        .map(|sp| Annotation::Redaction { id: 0, rect: sp.rect })
        .collect();
    scene.push_annotations_batch(batch);
    let redacted = rasterize_scene(&invoice, &scene)?;
    let red_path = out_dir.join("invoice_redacted.png");
    save_image_file(&redacted, &red_path, ExportFormat::Png)?;
    let decoded = decode_image_file(&red_path)?;

    // Verify every interior pixel of every redacted rectangle is solid opaque #000000.
    let mut black_ok = true;
    let mut checked_pixels = 0usize;
    for sp in &sensitive {
        let r = sp.rect.normalized();
        let x0 = (r.left.floor() as i32).max(0);
        let y0 = (r.top.floor() as i32).max(0);
        let x1 = (r.right.ceil() as i32).min(decoded.width as i32);
        let y1 = (r.bottom.ceil() as i32).min(decoded.height as i32);
        for y in y0..y1 {
            for x in x0..x1 {
                checked_pixels += 1;
                if decoded.pixel_at_screen(x, y) != Some([0, 0, 0, 255]) {
                    black_ok = false;
                }
            }
        }
    }

    // Re-run OCR on the redacted PNG to verify sensitive text is unrecoverable.
    let post_ocr = recognize_frame(&decoded)
        .map_err(|e| CaptureError::Win32(format!("Post-redact OcrEngine failed: {e}")))?;
    let post_sensitive = detect_sensitive_spans(&post_ocr);

    let kinds: Vec<&str> = sensitive.iter().map(|s| s.kind.label()).collect();
    println!(
        "{{\"language\":{},\"latency_ms\":{:.2},\"line_count\":{},\"word_count\":{},\"sensitive_count\":{},\"sensitive_kinds\":{},\"checked_black_pixels\":{},\"redacted_black_verified\":{},\"post_redact_sensitive_count\":{},\"has_email_text\":{},\"has_price_text\":{},\"has_invoice_id\":{},\"has_webhook_text\":{},\"full_text\":{},\"post_redact_text\":{}}}",
        serde_json::to_string(&ocr.language).unwrap_or_else(|_| "\"\"".into()),
        ocr.duration_ms,
        ocr.lines.len(),
        ocr.word_count(),
        sensitive.len(),
        serde_json::to_string(&kinds).unwrap_or_else(|_| "[]".into()),
        checked_pixels,
        black_ok,
        post_sensitive.len(),
        lower.contains("billing@northwind.dev"),
        text.contains("428.50"),
        text.contains("INV-2026-8841"),
        lower.contains("api.northwind.dev"),
        serde_json::to_string(&text).unwrap_or_else(|_| "\"\"".into()),
        serde_json::to_string(&post_ocr.full_text()).unwrap_or_else(|_| "\"\"".into()),
    );
    if sensitive.len() != 2 || checked_pixels == 0 {
        return Err(CaptureError::Codec(format!(
            "unexpected OCR redaction count: sensitive={} checked_pixels={}",
            sensitive.len(),
            checked_pixels
        )));
    }
    if !black_ok {
        return Err(CaptureError::Codec("redacted interior contains non-black pixels".into()));
    }
    if post_sensitive.len() > 0 {
        return Err(CaptureError::Codec(format!(
            "post-redaction OCR still detected {} sensitive items",
            post_sensitive.len()
        )));
    }
    Ok(())
}

fn run_recording_proof(theme_str: &str, out_path: &Path) -> Result<(), CaptureError> {
    let palette = if theme_str.eq_ignore_ascii_case("dark") {
        Palette::DARK
    } else {
        Palette::LIGHT
    };
    render_recording_to_png_proof(out_path, 1440, 900, palette, 14_000, false, false, false, 96)?;
    println!(
        "{{\"theme\":\"{}\",\"width\":1440,\"height\":900,\"path\":\"{}\"}}",
        if palette.is_dark { "dark" } else { "light" },
        out_path.to_string_lossy().replace('\\', "/")
    );
    Ok(())
}

fn run_record_test(out_path: &Path) -> Result<(), CaptureError> {
    let r = run_record_self_test(out_path)?;
    // Always pass an absolute path into CF_HDROP so Explorer paste resolves cleanly.
    let abs_out = std::fs::canonicalize(out_path).unwrap_or_else(|_| out_path.to_path_buf());
    super::clipboard::copy_file_drop_to_clipboard_hwnd(None, &abs_out)?;
    let (hdrop_bytes, text_bytes) = super::clipboard::inspect_clipboard_file_drop();
    println!(
        "{{\"path\":{},\"file_bytes\":{},\"width\":{},\"height\":{},\"encoded_video_frames\":{},\"encoded_audio_frames_48k\":{},\"duration_ms\":{},\"wall_duration_ms\":{},\"paused_ms\":{},\"hardware_transforms_requested\":{},\"has_audio_stream\":{},\"system_audio_available\":{},\"mic_available\":{},\"has_ftyp\":{},\"has_moov\":{},\"has_avc1\":{},\"has_mp4a\":{},\"decoded_video_frames\":{},\"decoded_non_black_frames\":{},\"first_pts_ms\":{:.2},\"last_pts_ms\":{:.2},\"max_pts_step_ms\":{:.2},\"monotonic_timestamps\":{},\"sample_non_black_pixels\":{},\"clip_hdrop_bytes\":{},\"clip_text_bytes\":{},\"decode_error\":{}}}",
        serde_json::to_string(&r.output_path).unwrap_or_else(|_| "\"\"".into()),
        r.file_bytes,
        r.width,
        r.height,
        r.encoded_video_frames,
        r.encoded_audio_frames_48k,
        r.duration_ms,
        r.wall_duration_ms,
        r.paused_ms,
        r.hardware_transforms_requested,
        r.has_audio_stream,
        r.system_audio_available,
        r.mic_available,
        r.has_ftyp,
        r.has_moov,
        r.has_avc1,
        r.has_mp4a,
        r.decoded_video_frames,
        r.decoded_non_black_frames,
        r.first_pts_ms,
        r.last_pts_ms,
        r.max_pts_step_ms,
        r.monotonic_timestamps,
        serde_json::to_string(&r.sample_non_black_pixels).unwrap_or_else(|_| "\"\"".into()),
        hdrop_bytes,
        text_bytes,
        serde_json::to_string(&r.decode_error).unwrap_or_else(|_| "null".into()),
    );
    if !r.has_ftyp || !r.has_moov || !r.has_avc1 {
        return Err(CaptureError::Codec("missing required MP4 boxes (ftyp/moov/avc1)".into()));
    }
    if let Some(err) = r.decode_error {
        return Err(CaptureError::Codec(format!("IMFSourceReader decode error: {err}")));
    }
    if r.decoded_video_frames < 20 || r.decoded_non_black_frames < 20 {
        return Err(CaptureError::Codec(format!(
            "insufficient decoded frames: total={} non_black={}",
            r.decoded_video_frames, r.decoded_non_black_frames
        )));
    }
    if !r.monotonic_timestamps {
        return Err(CaptureError::Codec("decoded video timestamps were not monotonic".into()));
    }
    if r.paused_ms < 700 {
        return Err(CaptureError::Codec(format!("pause cycle did not accumulate paused time: {}ms", r.paused_ms)));
    }
    if r.max_pts_step_ms > 500.0 {
        return Err(CaptureError::Codec(format!(
            "pause gap leaked into PTS stream: max_pts_step_ms={:.2}",
            r.max_pts_step_ms
        )));
    }
    if hdrop_bytes == 0 || text_bytes == 0 {
        return Err(CaptureError::Codec(format!(
            "clipboard CF_HDROP check failed: hdrop={} text={}",
            hdrop_bytes, text_bytes
        )));
    }
    Ok(())
}

fn parse_install_options(rest: &[String], dry_run: bool) -> InstallOptions {
    let mut desktop_shortcut = false;
    let mut root_override = None;
    let mut install_dir_override = None;
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--desktop-shortcut" => desktop_shortcut = true,
            "--root" => {
                if let Some(val) = rest.get(i + 1) {
                    root_override = Some(std::path::PathBuf::from(val));
                    i += 1;
                }
            }
            "--install-dir" => {
                if let Some(val) = rest.get(i + 1) {
                    install_dir_override = Some(std::path::PathBuf::from(val));
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    InstallOptions {
        root_override,
        install_dir_override,
        desktop_shortcut,
        dry_run,
    }
}

fn run_frame_pacing_bench() -> Result<(), CaptureError> {
    use windows::core::w;
    use windows::Win32::Foundation::HINSTANCE;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WNDCLASSW, WS_POPUP,
    };

    let hinst: HINSTANCE = unsafe {
        GetModuleHandleW(None)
            .map_err(|e| CaptureError::Win32(format!("GetModuleHandleW failed: {e}")))?
            .into()
    };
    let cls = w!("RustSnipBenchWindow");
    unsafe extern "system" fn bench_wndproc(
        hwnd: windows::Win32::Foundation::HWND,
        msg: u32,
        wparam: windows::Win32::Foundation::WPARAM,
        lparam: windows::Win32::Foundation::LPARAM,
    ) -> windows::Win32::Foundation::LRESULT {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(bench_wndproc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    }
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            cls,
            w!("RustSnip Bench"),
            WS_POPUP,
            0,
            0,
            1280,
            800,
            None,
            None,
            hinst,
            None,
        )
    };
    if hwnd.0 == 0 {
        return Err(CaptureError::Win32("CreateWindowExW bench failed".into()));
    }

    let result = (|| -> Result<(), CaptureError> {
        let refresh_hz = query_primary_refresh_hz();

        // 1. Editor 1280x800 rapid freehand Bezier ink simulation (120 frames).
        let ed_res = EditorD2dResources::new()?;
        let mut surface = FlipSurface::create(hwnd, 1280, 800, &ed_res.factory)?;
        let backend = surface.backend_name();
        let pal = Palette::DARK;
        let sample = build_sample_editor_frame(960, 520, pal);
        let ed_bmp = surface.create_bitmap_bgra(
            sample.width,
            sample.height,
            &sample.pixels,
            sample.stride() as u32,
        );
        let scene = build_sample_annotations();
        let layout = EditorLayout::compute(1280, 800, 96, false);
        let sv = EditorSettingsView {
            auto_copy: true,
            auto_save: true,
            save_dir_display: "Pictures\\Screenshots".into(),
            default_format: CaptureFormat::Png,
            theme: ThemeMode::Dark,
            open_editor_after_capture: true,
            start_with_windows: false,
            hotkey_label: "Alt+Shift+S".into(),
        };

        let mut stroke_pts: Vec<PointF> = Vec::with_capacity(128);
        let mut ed_draw_us = Vec::with_capacity(120);
        let mut ed_pres_us = Vec::with_capacity(120);
        for i in 0..125u32 {
            let t = i as f32 * 0.08;
            stroke_pts.push(PointF::new(140.0 + i as f32 * 5.2, 260.0 + (t.sin() * 75.0)));
            let draft = Annotation::PenStroke {
                id: 0,
                points: stroke_pts.clone(),
                color: ColorRgba::rgb(0xE8, 0x11, 0x23),
                width: 4.0,
            };
            let state = crate::ui::editor_draw::EditorRenderState {
                layout,
                palette: pal,
                has_image: true,
                scene: Some(&scene),
                draft_annotation: Some(&draft),
                draft_crop: None,
                viewport: ViewportTransform::default(),
                media_mode: CaptureMediaMode::Camera,
                capture_mode: CaptureMode::Rectangle,
                delay: crate::capture::CaptureDelay::Zero,
                active_tool: AnnotationTool::Pen,
                tool_settings: ToolSettings::default(),
                hovered_button: None,
                hover_rect: None,
                hover_alpha: 0.0,
                pressed_button: None,
                press_alpha: 0.0,
                media_pill_rect: None,
                tool_pill_rect: None,
                dropdown: None,
                active_popover: ActivePopover::None,
                popover_progress: 1.0,
                hovered_popover: None,
                popover_swatch_scales: [1.0; 6],
                popover_sel_swatch_rect: None,
                popover_sel_size_rect: None,
                popover_sel_shape_rect: None,
                popover_sel_fill_rect: None,
                center_notice: None,
                center_notice_alpha: 0.0,
                show_settings: false,
                settings_view: &sv,
                toast: None,
                show_header: false,
                dpi: 96,
                ocr_active: false,
                ocr_result: None,
                ocr_sensitive_count: 0,
                ocr_selected_words: &[],
                ocr_marquee: None,
            };
            let (d_us, p_us) = surface.render_and_present(0, |rt| {
                let _ = crate::ui::editor_draw::render_editor(rt, &ed_res, ed_bmp.as_ref(), &state);
            })?;
            if i >= 5 {
                ed_draw_us.push(d_us);
                ed_pres_us.push(p_us);
            }
        }
        let raw_points = stroke_pts.len();
        let simplified = finalize_stroke_points(&stroke_pts);
        let segs = smooth_quadratic_segments(&simplified);

        // 2. Overlay 1280x800 rapid marquee drag simulation (60 frames).
        let ov_res = D2dResources::new()?;
        let mut ov_surface = FlipSurface::create(hwnd, 1280, 800, &ov_res.factory)?;
        let ov_bmp = ov_surface.create_bitmap_bgra(
            sample.width,
            sample.height,
            &sample.pixels,
            sample.stride() as u32,
        );
        let vp = RectI::from_xywh(0, 0, 1280, 800);
        let pill_layout = OverlayPillLayout::compute(vp, 96);
        let mut ov_draw_us = Vec::with_capacity(60);
        let mut ov_pres_us = Vec::with_capacity(60);
        for i in 0..64i32 {
            let sel = RectI::from_xywh(160, 120, 240 + i * 10, 160 + i * 6);
            let state = crate::ui::overlay_draw::OverlayRenderState {
                viewport: vp,
                pill_layout,
                palette: pal,
                media_mode: CaptureMediaMode::Camera,
                capture_mode: CaptureMode::Rectangle,
                quick_markup: false,
                eyedropper_active: false,
                ocr_active: false,
                hovered_button: None,
                hover_rect: None,
                hover_alpha: 0.0,
                pressed_button: None,
                press_alpha: 0.0,
                media_pill_rect: None,
                mode_dropdown: None,
                selection: Some(sel),
                selection_f: Some(RectF::new(
                    sel.left as f32,
                    sel.top as f32,
                    sel.right as f32,
                    sel.bottom as f32,
                )),
                freeform_points: &[],
                cursor: None,
                sampled_hex: None,
                status_toast: None,
                reveal_progress: 1.0,
                dpi: 96,
            };
            let (d_us, p_us) = ov_surface.render_and_present(0, |rt| {
                let _ = crate::ui::overlay_draw::render_overlay(rt, &ov_res, ov_bmp.as_ref(), &state);
            })?;
            if i >= 4 {
                ov_draw_us.push(d_us);
                ov_pres_us.push(p_us);
            }
        }
        drop(ov_bmp);
        drop(ov_surface);

        // 3. Resize stress check (zero error).
        surface.resize(1440, 900)?;
        surface.resize(1280, 800)?;

        println!(
            "{{\"swapchain_backend\":\"{}\",\"monitor_refresh_hz\":{},\"editor_frames\":{},\"editor_draw_p50_ms\":{:.2},\"editor_draw_p95_ms\":{:.2},\"editor_draw_max_ms\":{:.2},\"editor_present_p95_ms\":{:.2},\"overlay_frames\":{},\"overlay_draw_p50_ms\":{:.2},\"overlay_draw_p95_ms\":{:.2},\"overlay_draw_max_ms\":{:.2},\"overlay_present_p95_ms\":{:.2},\"raw_points\":{},\"simplified_points\":{},\"smoothed_segments\":{}}}",
            backend,
            refresh_hz,
            ed_draw_us.len(),
            percentile_ms(&ed_draw_us, 50.0),
            percentile_ms(&ed_draw_us, 95.0),
            percentile_ms(&ed_draw_us, 100.0),
            percentile_ms(&ed_pres_us, 95.0),
            ov_draw_us.len(),
            percentile_ms(&ov_draw_us, 50.0),
            percentile_ms(&ov_draw_us, 95.0),
            percentile_ms(&ov_draw_us, 100.0),
            percentile_ms(&ov_pres_us, 95.0),
            raw_points,
            simplified.len(),
            segs.len(),
        );
        Ok(())
    })();

    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    crate::ui::shutdown_shared_gpu();
    result
}
