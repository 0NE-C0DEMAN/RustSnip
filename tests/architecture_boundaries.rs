use std::fs;
use std::path::Path;

fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                collect_rs_files(&p, out);
            } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(p);
            }
        }
    }
}

#[test]
fn enforces_one_way_layer_imports() {
    let mut capture_files = Vec::new();
    collect_rs_files(Path::new("src/capture"), &mut capture_files);
    assert!(!capture_files.is_empty(), "capture module must exist");
    for f in capture_files {
        let src = fs::read_to_string(&f).unwrap();
        assert!(
            !src.contains("crate::ocr")
                && !src.contains("crate::annotate")
                && !src.contains("crate::ui")
                && !src.contains("crate::app"),
            "layer violation in {}: capture/ must not import ocr/, annotate/, ui/, or app/",
            f.display()
        );
    }

    let mut ocr_files = Vec::new();
    collect_rs_files(Path::new("src/ocr"), &mut ocr_files);
    assert!(!ocr_files.is_empty(), "ocr module must exist");
    for f in ocr_files {
        let src = fs::read_to_string(&f).unwrap();
        assert!(
            !src.contains("crate::ui") && !src.contains("crate::app"),
            "layer violation in {}: ocr/ must not import ui/ or app/",
            f.display()
        );
    }

    let mut annotate_files = Vec::new();
    collect_rs_files(Path::new("src/annotate"), &mut annotate_files);
    assert!(!annotate_files.is_empty(), "annotate module must exist");
    for f in annotate_files {
        let src = fs::read_to_string(&f).unwrap();
        assert!(
            !src.contains("crate::ui") && !src.contains("crate::app"),
            "layer violation in {}: annotate/ must not import ui/ or app/",
            f.display()
        );
    }

    let mut record_files = Vec::new();
    collect_rs_files(Path::new("src/record"), &mut record_files);
    assert!(!record_files.is_empty(), "record module must exist");
    for f in record_files {
        let src = fs::read_to_string(&f).unwrap();
        assert!(
            !src.contains("crate::ui") && !src.contains("crate::app"),
            "layer violation in {}: record/ must not import ui/ or app/",
            f.display()
        );
    }

    let mut ui_files = Vec::new();
    collect_rs_files(Path::new("src/ui"), &mut ui_files);
    assert!(!ui_files.is_empty(), "ui module must exist");
    for f in ui_files {
        let src = fs::read_to_string(&f).unwrap();
        assert!(
            !src.contains("crate::app"),
            "layer violation in {}: ui/ must not import app/",
            f.display()
        );
    }
}

#[test]
fn enforces_zero_registry_writes() {
    let mut files = Vec::new();
    collect_rs_files(Path::new("src"), &mut files);
    let forbidden_apis = [
        "RegSetValue",
        "RegCreateKey",
        "RegDeleteKey",
        "RegDeleteValue",
        "RegSetKeyValue",
    ];
    let forbidden_hotkey_or_hklm = [
        "DisabledHotkeys",
        "PrintScreen",
        "HKEY_LOCAL_MACHINE",
        "HKLM",
        "RunOnce",
    ];
    for f in files {
        let src = fs::read_to_string(&f).unwrap();
        let is_startup = f.ends_with(Path::new("app/startup.rs"));
        for tok in forbidden_hotkey_or_hklm {
            assert!(
                !src.contains(tok),
                "forbidden system/hotkey registry token {tok} found in {}",
                f.display()
            );
        }
        if is_startup {
            // Opt-in startup module may touch ONLY HKCU\Software\Microsoft\Windows\CurrentVersion\Run\RustSnip
            // using strictly RegSetValueExW / RegDeleteValueW (zero other write APIs or registry paths).
            assert!(src.contains(r"Software\Microsoft\Windows\CurrentVersion\Run"));
            assert!(src.contains("HKEY_CURRENT_USER"));
            for line in src.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("//") {
                    continue;
                }
                if trimmed.contains("Software\\") {
                    assert!(
                        trimmed.contains(r"Software\Microsoft\Windows\CurrentVersion\Run")
                            || trimmed.contains(r"Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
                        "unexpected registry subkey in startup.rs: {trimmed}"
                    );
                }
            }
            for api in ["RegCreateKey", "RegDeleteKey", "RegSetKeyValue", "RegSetValueW", "RegSetValueA"] {
                assert!(
                    !src.contains(api),
                    "forbidden registry write API {api} found in startup.rs"
                );
            }
            continue;
        }
        for api in forbidden_apis {
            assert!(
                !src.contains(api),
                "forbidden registry write API {api} found in {}",
                f.display()
            );
        }
    }
}

#[test]
fn enforces_pure_native_rust_dependencies() {
    let cargo = fs::read_to_string("Cargo.toml").unwrap().to_lowercase();
    for forbidden in ["electron", "webview", "tauri", "wry", "cef", "flutter", "qt", "gtk", "ffmpeg"] {
        assert!(
            !cargo.contains(forbidden),
            "forbidden bloat dependency token '{forbidden}' in Cargo.toml"
        );
    }
}

#[test]
fn enforces_zero_attribution_markers_in_source() {
    let mut files = Vec::new();
    collect_rs_files(Path::new("src"), &mut files);
    let markers = [
        ["co-authored-", "by"].concat(),
        ["generated by ", "ai"].concat(),
        ["created by ", "ai"].concat(),
        ["antigr", "avity"].concat(),
        ["clau", "de"].concat(),
        ["open", "ai"].concat(),
    ];
    for f in files {
        let lower = fs::read_to_string(&f).unwrap().to_lowercase();
        for m in &markers {
            assert!(
                !lower.contains(m),
                "attribution marker '{m}' found in {}",
                f.display()
            );
        }
    }
}
