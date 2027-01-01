use super::types::{OcrError, OcrLine, OcrResult, OcrWord};
use crate::annotate::RectF;
use crate::capture::FrameBuffer;
use std::time::Instant;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init_sta() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        // Balance CoUninitialize strictly for S_OK / S_FALSE (never RPC_E_CHANGED_MODE).
        Self {
            should_uninit: hr.is_ok(),
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Runs 100% offline native WinRT OCR (`Windows.Media.Ocr.OcrEngine`) directly on an in-memory
/// `FrameBuffer`. Zero external binaries, zero DLLs, zero network calls, zero temp files.
pub fn recognize_frame(frame: &FrameBuffer) -> Result<OcrResult, OcrError> {
    if frame.width == 0 || frame.height == 0 || frame.pixels.is_empty() {
        return Err(OcrError::EmptyImage);
    }

    let _com = ComGuard::init_sta();

    let max_dim = OcrEngine::MaxImageDimension()
        .map_err(|e| OcrError::WinRt(format!("MaxImageDimension failed: {e}")))?;
    if frame.width > max_dim || frame.height > max_dim {
        return Err(OcrError::ImageTooLarge { max_dim });
    }

    let t0 = Instant::now();

    let engine = create_ocr_engine()?;
    let language = engine
        .RecognizerLanguage()
        .and_then(|l| l.LanguageTag())
        .map(|s| s.to_string())
        .unwrap_or_else(|_| "unknown".into());

    // Build an in-memory SoftwareBitmap (Bgra8). Premultiply only if the buffer has alpha < 255;
    // otherwise use BitmapAlphaMode::Ignore to avoid unnecessary per-pixel math.
    let has_transparency = frame.pixels.chunks_exact(4).any(|px| px[3] < 255);
    let writer =
        DataWriter::new().map_err(|e| OcrError::WinRt(format!("DataWriter::new failed: {e}")))?;
    if has_transparency {
        let mut premul = frame.pixels.clone();
        for px in premul.chunks_exact_mut(4) {
            let a = px[3] as u16;
            if a < 255 {
                // Composite onto white so dark text on freeform/transparent edges stays readable.
                let inv = 255 - a;
                px[0] = ((px[0] as u16 * a + 255 * inv) / 255) as u8;
                px[1] = ((px[1] as u16 * a + 255 * inv) / 255) as u8;
                px[2] = ((px[2] as u16 * a + 255 * inv) / 255) as u8;
                px[3] = 255;
            }
        }
        writer
            .WriteBytes(&premul)
            .map_err(|e| OcrError::WinRt(format!("WriteBytes failed: {e}")))?;
    } else {
        writer
            .WriteBytes(&frame.pixels)
            .map_err(|e| OcrError::WinRt(format!("WriteBytes failed: {e}")))?;
    }

    let buffer = writer
        .DetachBuffer()
        .map_err(|e| OcrError::WinRt(format!("DetachBuffer failed: {e}")))?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        frame.width as i32,
        frame.height as i32,
        BitmapAlphaMode::Ignore,
    )
    .map_err(|e| OcrError::WinRt(format!("CreateCopyWithAlphaFromBuffer failed: {e}")))?;

    let winrt_result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| OcrError::WinRt(format!("RecognizeAsync failed: {e}")))?
        .get()
        .map_err(|e| OcrError::WinRt(format!("RecognizeAsync::get failed: {e}")))?;

    let winrt_lines = winrt_result
        .Lines()
        .map_err(|e| OcrError::WinRt(format!("Lines() failed: {e}")))?;
    let line_count = winrt_lines.Size().unwrap_or(0);

    let mut lines = Vec::with_capacity(line_count as usize);
    for li in 0..line_count {
        let Ok(wl) = winrt_lines.GetAt(li) else {
            continue;
        };
        let line_text = wl.Text().map(|s| s.to_string()).unwrap_or_default();
        let Ok(winrt_words) = wl.Words() else {
            continue;
        };
        let word_count = winrt_words.Size().unwrap_or(0);
        let mut words = Vec::with_capacity(word_count as usize);
        let mut line_rect: Option<RectF> = None;

        for wi in 0..word_count {
            let Ok(ww) = winrt_words.GetAt(wi) else {
                continue;
            };
            let text = ww.Text().map(|s| s.to_string()).unwrap_or_default();
            if text.is_empty() {
                continue;
            }
            let Ok(br) = ww.BoundingRect() else {
                continue;
            };
            let rect = RectF::from_xywh(br.X, br.Y, br.Width, br.Height);
            line_rect = Some(match line_rect {
                None => rect,
                Some(acc) => RectF::new(
                    acc.left.min(rect.left),
                    acc.top.min(rect.top),
                    acc.right.max(rect.right),
                    acc.bottom.max(rect.bottom),
                ),
            });
            words.push(OcrWord {
                text,
                rect,
                line_index: lines.len(),
            });
        }

        if let Some(rect) = line_rect {
            lines.push(OcrLine {
                text: line_text,
                rect,
                words,
            });
        }
    }

    let duration_ms = t0.elapsed().as_secs_f64() * 1000.0;
    Ok(OcrResult {
        lines,
        language,
        duration_ms,
    })
}

fn create_ocr_engine() -> Result<OcrEngine, OcrError> {
    if let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() {
        return Ok(engine);
    }

    let langs = OcrEngine::AvailableRecognizerLanguages()
        .map_err(|_| OcrError::NoLanguagePack)?;
    let count = langs.Size().unwrap_or(0);
    for i in 0..count {
        if let Ok(lang) = langs.GetAt(i) {
            if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang) {
                return Ok(engine);
            }
        }
    }

    // Final explicit en-US attempt in case profile languages are unconfigured.
    if let Ok(en) = Language::CreateLanguage(&"en-US".into()) {
        if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&en) {
            return Ok(engine);
        }
    }

    Err(OcrError::NoLanguagePack)
}

/// Returns list of installed Windows OCR language tags without running recognition.
pub fn available_ocr_languages() -> Vec<String> {
    let _com = ComGuard::init_sta();
    let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() else {
        return Vec::new();
    };
    let count = langs.Size().unwrap_or(0);
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        if let Ok(lang) = langs.GetAt(i) {
            if let Ok(tag) = lang.LanguageTag() {
                out.push(tag.to_string());
            }
        }
    }
    out
}
