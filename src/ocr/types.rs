use crate::annotate::{PointF, RectF};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub struct OcrWord {
    pub text: String,
    pub rect: RectF,
    pub line_index: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrLine {
    pub text: String,
    pub rect: RectF,
    pub words: Vec<OcrWord>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrResult {
    pub lines: Vec<OcrLine>,
    pub language: String,
    pub duration_ms: f64,
}

impl OcrResult {
    pub fn empty(language: impl Into<String>, duration_ms: f64) -> Self {
        Self {
            lines: Vec::new(),
            language: language.into(),
            duration_ms,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.iter().all(|l| l.words.is_empty())
    }

    pub fn flat_words(&self) -> Vec<&OcrWord> {
        self.lines.iter().flat_map(|l| l.words.iter()).collect()
    }

    pub fn word_count(&self) -> usize {
        self.lines.iter().map(|l| l.words.len()).sum()
    }

    /// Shifts every word and line bounding box by `(dx, dy)` (e.g. from crop space to full image space).
    pub fn translated(&self, dx: f32, dy: f32) -> Self {
        let shift = |r: RectF| RectF::new(r.left + dx, r.top + dy, r.right + dx, r.bottom + dy);
        Self {
            lines: self
                .lines
                .iter()
                .map(|l| OcrLine {
                    text: l.text.clone(),
                    rect: shift(l.rect),
                    words: l
                        .words
                        .iter()
                        .map(|w| OcrWord {
                            text: w.text.clone(),
                            rect: shift(w.rect),
                            line_index: w.line_index,
                        })
                        .collect(),
                })
                .collect(),
            language: self.language.clone(),
            duration_ms: self.duration_ms,
        }
    }

    /// Full recognized text in reading order, one line per newline.
    pub fn full_text(&self) -> String {
        self.lines
            .iter()
            .filter(|l| !l.words.is_empty() || !l.text.trim().is_empty())
            .map(|l| {
                if !l.words.is_empty() {
                    l.words
                        .iter()
                        .map(|w| w.text.as_str())
                        .collect::<Vec<_>>()
                        .join(" ")
                } else {
                    l.text.clone()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Returns the flat word index under `pt` (slightly expanded vertically for comfortable clicking).
    pub fn hit_test_word(&self, pt: PointF) -> Option<usize> {
        let mut flat_idx = 0usize;
        for line in &self.lines {
            for word in &line.words {
                let pad_x = (word.rect.height() * 0.1).clamp(1.0, 4.0);
                let pad_y = (word.rect.height() * 0.15).clamp(1.5, 5.0);
                let expanded = RectF::new(
                    word.rect.left - pad_x,
                    word.rect.top - pad_y,
                    word.rect.right + pad_x,
                    word.rect.bottom + pad_y,
                );
                if expanded.contains(pt) {
                    return Some(flat_idx);
                }
                flat_idx += 1;
            }
        }
        None
    }

    /// Returns contiguous reading-order flat word indices between `anchor` and `current`.
    pub fn words_in_range(&self, anchor: usize, current: usize) -> Vec<usize> {
        let total = self.word_count();
        if total == 0 {
            return Vec::new();
        }
        let a = anchor.min(total - 1);
        let b = current.min(total - 1);
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        (lo..=hi).collect()
    }

    /// Returns flat word indices whose bounding box intersects `marquee`, in reading order.
    pub fn words_in_rect(&self, marquee: RectF) -> Vec<usize> {
        let m = marquee.normalized();
        if m.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut flat_idx = 0usize;
        for line in &self.lines {
            for word in &line.words {
                let r = word.rect;
                let intersects =
                    r.left <= m.right && r.right >= m.left && r.top <= m.bottom && r.bottom >= m.top;
                if intersects {
                    out.push(flat_idx);
                }
                flat_idx += 1;
            }
        }
        out
    }

    /// Extracts text for `selected_indices` sorted into reading order, preserving line breaks.
    pub fn selected_text(&self, selected_indices: &[usize]) -> String {
        if selected_indices.is_empty() {
            return String::new();
        }
        let words = self.flat_words();
        let mut sorted: Vec<usize> = selected_indices
            .iter()
            .copied()
            .filter(|&i| i < words.len())
            .collect();
        sorted.sort_unstable();
        sorted.dedup();

        let mut out = String::new();
        let mut prev_line: Option<usize> = None;
        for idx in sorted {
            let w = words[idx];
            if let Some(pl) = prev_line {
                if w.line_index != pl {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
            }
            out.push_str(&w.text);
            prev_line = Some(w.line_index);
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SensitiveKind {
    Jwt,
    ApiKey,
    CreditCard,
    Ssn,
    Email,
    Phone,
}

impl SensitiveKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Jwt => "jwt",
            Self::ApiKey => "api_key",
            Self::CreditCard => "credit_card",
            Self::Ssn => "ssn",
            Self::Email => "email",
            Self::Phone => "phone",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SensitiveSpan {
    pub kind: SensitiveKind,
    pub rect: RectF,
    pub line_index: usize,
    pub word_indices: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrError {
    NoLanguagePack,
    EmptyImage,
    ImageTooLarge { max_dim: u32 },
    WinRt(String),
}

impl fmt::Display for OcrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoLanguagePack => write!(f, "No Windows OCR language pack installed"),
            Self::EmptyImage => write!(f, "Image is empty"),
            Self::ImageTooLarge { max_dim } => {
                write!(f, "Image exceeds OCR limit ({max_dim} px)")
            }
            Self::WinRt(msg) => write!(f, "OCR error: {msg}"),
        }
    }
}

impl std::error::Error for OcrError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ocr() -> OcrResult {
        OcrResult {
            language: "en-US".into(),
            duration_ms: 12.0,
            lines: vec![
                OcrLine {
                    text: "Hello world".into(),
                    rect: RectF::from_xywh(10.0, 10.0, 120.0, 20.0),
                    words: vec![
                        OcrWord {
                            text: "Hello".into(),
                            rect: RectF::from_xywh(10.0, 10.0, 52.0, 20.0),
                            line_index: 0,
                        },
                        OcrWord {
                            text: "world".into(),
                            rect: RectF::from_xywh(70.0, 10.0, 60.0, 20.0),
                            line_index: 0,
                        },
                    ],
                },
                OcrLine {
                    text: "Second line".into(),
                    rect: RectF::from_xywh(10.0, 40.0, 120.0, 20.0),
                    words: vec![
                        OcrWord {
                            text: "Second".into(),
                            rect: RectF::from_xywh(10.0, 40.0, 66.0, 20.0),
                            line_index: 1,
                        },
                        OcrWord {
                            text: "line".into(),
                            rect: RectF::from_xywh(84.0, 40.0, 46.0, 20.0),
                            line_index: 1,
                        },
                    ],
                },
            ],
        }
    }

    #[test]
    fn word_hit_testing_and_reading_order_extraction() {
        let ocr = sample_ocr();
        assert_eq!(ocr.hit_test_word(PointF::new(25.0, 18.0)), Some(0));
        assert_eq!(ocr.hit_test_word(PointF::new(90.0, 48.0)), Some(3));
        assert_eq!(ocr.hit_test_word(PointF::new(300.0, 300.0)), None);

        // Reverse drag from word 2 back to word 1 produces reading order.
        let sel = ocr.words_in_range(2, 1);
        assert_eq!(sel, vec![1, 2]);
        assert_eq!(ocr.selected_text(&sel), "world\nSecond");

        // Marquee selecting left column yields Hello + Second across two lines.
        let marq = ocr.words_in_rect(RectF::from_xywh(5.0, 5.0, 40.0, 60.0));
        assert_eq!(marq, vec![0, 2]);
        assert_eq!(ocr.selected_text(&marq), "Hello\nSecond");

        assert_eq!(ocr.full_text(), "Hello world\nSecond line");
    }

    #[test]
    fn translated_shifts_all_boxes() {
        let shifted = sample_ocr().translated(100.0, 50.0);
        assert_eq!(shifted.lines[0].rect.left, 110.0);
        assert_eq!(shifted.lines[0].words[0].rect.top, 60.0);
    }
}
