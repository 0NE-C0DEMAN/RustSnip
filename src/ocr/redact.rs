use super::types::{OcrResult, SensitiveKind, SensitiveSpan};
use crate::annotate::RectF;

/// Detects emails, phone numbers, API keys/tokens, JWTs, high-entropy signing secrets,
/// Luhn-valid credit cards, and SSNs with strong false-positive guards.
/// Never redacts ordinary words, invoice IDs, dates, plain URLs, or prices like `$428.50`.
pub fn detect_sensitive_spans(ocr: &OcrResult) -> Vec<SensitiveSpan> {
    let mut out = Vec::new();
    let mut line_flat_start = 0usize;

    for (line_idx, line) in ocr.lines.iter().enumerate() {
        let words = &line.words;
        let mut candidates: Vec<Candidate> = Vec::new();

        // 1. Per-word checks (emails, JWTs, API keys/secrets, SSNs, compact phones/cards)
        for (wi, word) in words.iter().enumerate() {
            let trimmed = strip_edge_punctuation(&word.text);
            if trimmed.is_empty() {
                continue;
            }
            let flat_idx = line_flat_start + wi;

            if is_jwt(trimmed) {
                candidates.push(Candidate::single(SensitiveKind::Jwt, wi, flat_idx, word.rect));
            } else if is_api_key_or_secret(trimmed) {
                candidates.push(Candidate::single(SensitiveKind::ApiKey, wi, flat_idx, word.rect));
            } else if is_email(trimmed) {
                candidates.push(Candidate::single(SensitiveKind::Email, wi, flat_idx, word.rect));
            } else if is_ssn(trimmed, false) {
                candidates.push(Candidate::single(SensitiveKind::Ssn, wi, flat_idx, word.rect));
            } else if is_credit_card_text(trimmed) {
                candidates.push(Candidate::single(
                    SensitiveKind::CreditCard,
                    wi,
                    flat_idx,
                    word.rect,
                ));
            } else if is_phone_text(trimmed) {
                candidates.push(Candidate::single(SensitiveKind::Phone, wi, flat_idx, word.rect));
            }
        }

        // 2. Multi-word window checks within the same line (split phones, cards, SSNs, split API keys)
        let n = words.len();
        for start in 0..n {
            // Skip windows that start on pure whitespace/empty
            let max_end = (start + 5).min(n);
            let mut joined = String::new();
            let mut raw_tokens: Vec<&str> = Vec::with_capacity(5);
            for end in start..max_end {
                if end > start {
                    joined.push(' ');
                }
                joined.push_str(&words[end].text);
                raw_tokens.push(&words[end].text);
                if end == start {
                    continue;
                }
                let trimmed = strip_edge_punctuation(&joined);
                let prev_word = start
                    .checked_sub(1)
                    .map(|p| words[p].text.to_ascii_lowercase());
                let has_ssn_label = matches!(
                    prev_word.as_deref(),
                    Some(p) if p.contains("ssn") || p.contains("social")
                );

                let kind = if end - start <= 4 && is_credit_card_text(trimmed) {
                    Some(SensitiveKind::CreditCard)
                } else if end - start <= 3 && is_ssn(trimmed, has_ssn_label) {
                    Some(SensitiveKind::Ssn)
                } else if end - start <= 4 && is_phone_text(trimmed) {
                    Some(SensitiveKind::Phone)
                } else if end - start == 1 && is_split_api_key(raw_tokens[0], raw_tokens[1]) {
                    Some(SensitiveKind::ApiKey)
                } else {
                    None
                };

                if let Some(k) = kind {
                    let rect = union_word_rects(&words[start..=end]);
                    let indices: Vec<usize> = (start..=end).map(|i| line_flat_start + i).collect();
                    candidates.push(Candidate {
                        kind: k,
                        start_wi: start,
                        end_wi: end,
                        word_indices: indices,
                        rect,
                    });
                }
            }
        }

        // 3. Also handle label-prefixed tokens like "Email:billing@northwind.dev" or "Key=sk-live-..."
        for (wi, word) in words.iter().enumerate() {
            if let Some(pos) = word.text.find(':').or_else(|| word.text.find('=')) {
                let tail = strip_edge_punctuation(&word.text[pos + 1..]);
                let head = &word.text[..pos];
                if head.eq_ignore_ascii_case("http") || head.eq_ignore_ascii_case("https") {
                    continue;
                }
                if tail.is_empty() {
                    continue;
                }
                let flat_idx = line_flat_start + wi;
                let k = if is_jwt(tail) {
                    Some(SensitiveKind::Jwt)
                } else if is_api_key_or_secret(tail) {
                    Some(SensitiveKind::ApiKey)
                } else if is_email(tail) {
                    Some(SensitiveKind::Email)
                } else if is_ssn(tail, head.to_ascii_lowercase().contains("ssn")) {
                    Some(SensitiveKind::Ssn)
                } else if is_credit_card_text(tail) {
                    Some(SensitiveKind::CreditCard)
                } else if is_phone_text(tail) {
                    Some(SensitiveKind::Phone)
                } else {
                    None
                };
                if let Some(kind) = k {
                    // Only redact the value sub-slice conservatively by proportional char width
                    let prefix_chars = word.text[..pos].chars().count() + 1;
                    let total_chars = word.text.chars().count().max(1);
                    let frac = prefix_chars as f32 / total_chars as f32;
                    let r = RectF::new(
                        word.rect.left + word.rect.width() * frac * 0.85,
                        word.rect.top,
                        word.rect.right,
                        word.rect.bottom,
                    );
                    candidates.push(Candidate::single(kind, wi, flat_idx, r));
                }
            }
        }

        // 4. Deduplicate overlapping spans: prefer highest priority (smallest enum ordinal), then widest span.
        candidates.sort_by(|a, b| {
            a.kind
                .cmp(&b.kind)
                .then_with(|| (b.end_wi - b.start_wi).cmp(&(a.end_wi - a.start_wi)))
                .then_with(|| a.start_wi.cmp(&b.start_wi))
        });

        let mut accepted: Vec<Candidate> = Vec::new();
        for cand in candidates {
            let overlaps = accepted
                .iter()
                .any(|a| cand.start_wi <= a.end_wi && cand.end_wi >= a.start_wi);
            if !overlaps {
                accepted.push(cand);
            }
        }

        accepted.sort_by_key(|c| c.start_wi);
        for c in accepted {
            out.push(SensitiveSpan {
                kind: c.kind,
                rect: pad_redaction_rect(c.rect),
                line_index: line_idx,
                word_indices: c.word_indices,
            });
        }

        line_flat_start += words.len();
    }

    out
}

#[derive(Debug, Clone)]
struct Candidate {
    kind: SensitiveKind,
    start_wi: usize,
    end_wi: usize,
    word_indices: Vec<usize>,
    rect: RectF,
}

impl Candidate {
    fn single(kind: SensitiveKind, wi: usize, flat_idx: usize, rect: RectF) -> Self {
        Self {
            kind,
            start_wi: wi,
            end_wi: wi,
            word_indices: vec![flat_idx],
            rect,
        }
    }
}

fn pad_redaction_rect(r: RectF) -> RectF {
    let h = r.height().max(8.0);
    let px = (h * 0.14).clamp(2.0, 5.0);
    let py = (h * 0.12).clamp(1.5, 4.0);
    RectF::new(
        (r.left - px).max(0.0),
        (r.top - py).max(0.0),
        r.right + px,
        r.bottom + py,
    )
}

fn union_word_rects(words: &[super::types::OcrWord]) -> RectF {
    let first = words[0].rect;
    words[1..].iter().fold(first, |acc, w| {
        RectF::new(
            acc.left.min(w.rect.left),
            acc.top.min(w.rect.top),
            acc.right.max(w.rect.right),
            acc.bottom.max(w.rect.bottom),
        )
    })
}

fn has_enclosing_paren_pair(s: &str) -> bool {
    if !(s.starts_with('(') && s.ends_with(')')) || s.len() < 2 {
        return false;
    }
    let mut depth = 0i32;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 && i < s.len() - 1 {
                    return false;
                }
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}

fn strip_edge_punctuation(s: &str) -> &str {
    let mut cur = s
        .trim_matches(|c: char| {
            matches!(
                c,
                '<' | '>' | '"' | '\'' | ',' | ';' | ':' | '[' | ']' | '{' | '}' | '!' | '?' | '`' | '.'
            )
        })
        .trim();
    // Only peel outer parentheses when they form a balanced pair wrapping the entire token/span,
    // preserving area codes like "(415) 555-0199".
    while has_enclosing_paren_pair(cur) {
        cur = cur[1..cur.len() - 1].trim();
    }
    cur
}

fn is_url_like(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("ftp://")
}

fn is_email(s: &str) -> bool {
    if is_url_like(s) || s.contains(' ') || s.len() < 6 || s.len() > 254 {
        return false;
    }
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.contains('@') || !domain.contains('.') {
        return false;
    }
    let local_ok = local.chars().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-')
    }) && !local.starts_with('.') && !local.ends_with('.') && !local.contains("..");
    if !local_ok {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let tld = labels.last().copied().unwrap_or("");
    if tld.len() < 2 || tld.len() > 24 || !tld.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    labels.iter().all(|lbl| {
        !lbl.is_empty()
            && !lbl.starts_with('-')
            && !lbl.ends_with('-')
            && lbl.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

fn is_jwt(s: &str) -> bool {
    if !s.starts_with("eyJ") || s.len() < 36 {
        return false;
    }
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 3 {
        return false;
    }
    parts[0].len() >= 8
        && parts[1].len() >= 8
        && parts[2].len() >= 6
        && parts
            .iter()
            .all(|p| p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
}

fn is_split_api_key(a: &str, b: &str) -> bool {
    let ta = a.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';'));
    let tb = strip_edge_punctuation(b);
    if ta.ends_with('-') || ta.ends_with('_') {
        let combined = format!("{ta}{tb}");
        return is_api_key_or_secret(&combined);
    }
    false
}

fn is_uuid(s: &str) -> bool {
    if s.len() != 36 {
        return false;
    }
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 5 {
        return false;
    }
    let expected = [8usize, 4, 4, 4, 12];
    parts
        .iter()
        .zip(expected.iter())
        .all(|(p, &len)| p.len() == len && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn is_api_key_or_secret(s: &str) -> bool {
    if is_url_like(s) || s.contains(' ') || is_uuid(s) {
        return false;
    }
    // Strip common leading/trailing parens only
    let tok = s.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';'));

    // Known provider API key / secret prefixes
    const PREFIXES: &[(&str, usize)] = &[
        ("sk-proj-", 14),
        ("sk-live-", 12),
        ("sk-test-", 12),
        ("sk_live_", 12),
        ("sk_test_", 12),
        ("rk_live_", 12),
        ("rk_test_", 12),
        ("pk_live_", 14),
        ("whsec_", 14),
        ("github_pat_", 16),
        ("glpat-", 14),
        ("ghp_", 16),
        ("gho_", 16),
        ("ghu_", 16),
        ("ghs_", 16),
        ("ghr_", 16),
        ("xoxb-", 14),
        ("xoxp-", 14),
        ("xoxa-", 14),
        ("xoxs-", 14),
        ("sk-", 16),
    ];
    for &(prefix, min_tail) in PREFIXES {
        if let Some(rest) = tok.strip_prefix(prefix) {
            if rest.len() >= min_tail
                && rest
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                && rest.chars().any(|c| c.is_ascii_digit() || c.is_ascii_alphabetic())
            {
                return true;
            }
        }
    }

    // AWS Access Key ID: AKIA / ASIA + 16 uppercase alphanumeric chars
    if (tok.starts_with("AKIA") || tok.starts_with("ASIA"))
        && tok.len() == 20
        && tok.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return true;
    }

    // Google API Key: AIza + 35..=41 base64url chars
    if tok.starts_with("AIza")
        && (35..=45).contains(&tok.len())
        && tok
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return true;
    }

    // Generic long high-entropy signing/bearer secrets (>= 28 chars, never plain paths/words)
    if tok.len() >= 28
        && !tok.contains('/')
        && !tok.contains('\\')
        && !tok.contains('.')
        && tok
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '='))
    {
        let has_upper = tok.chars().any(|c| c.is_ascii_uppercase());
        let has_lower = tok.chars().any(|c| c.is_ascii_lowercase());
        let has_digit = tok.chars().any(|c| c.is_ascii_digit());
        let has_sym = tok.chars().any(|c| matches!(c, '_' | '-' | '+' | '='));
        let classes = has_upper as u8 + has_lower as u8 + has_digit as u8 + has_sym as u8;
        if has_digit && classes >= 3 && shannon_entropy(tok) >= 3.5 {
            return true;
        }
        // Pure lowercase/uppercase hex secret (e.g. 32+ char SHA-1/SHA-256/HMAC secret)
        if tok.len() >= 32
            && has_digit
            && (has_lower || has_upper)
            && tok.chars().all(|c| c.is_ascii_hexdigit())
            && shannon_entropy(tok) >= 3.2
        {
            return true;
        }
    }

    false
}

fn shannon_entropy(s: &str) -> f32 {
    if s.is_empty() {
        return 0.0;
    }
    let mut counts = [0u32; 128];
    let mut total = 0u32;
    for b in s.bytes() {
        if (b as usize) < 128 {
            counts[b as usize] += 1;
            total += 1;
        }
    }
    let n = total as f32;
    let mut ent = 0.0f32;
    for &c in &counts {
        if c > 0 {
            let p = c as f32 / n;
            ent -= p * p.log2();
        }
    }
    ent
}

/// Validates Luhn checksum on a 13–19 digit sequence (spaces or single dashes allowed).
pub fn is_luhn_valid(digits: &str) -> bool {
    if !(13..=19).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let first = digits.as_bytes()[0];
    if digits.bytes().all(|b| b == first) {
        return false;
    }
    let mut sum = 0u32;
    let mut double = false;
    for b in digits.bytes().rev() {
        let mut d = (b - b'0') as u32;
        if double {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        double = !double;
    }
    sum % 10 == 0
}

fn is_credit_card_text(s: &str) -> bool {
    if s.contains('$') || s.contains('€') || s.contains('£') || s.contains('.') || s.contains('/') {
        return false;
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_digit() || c == ' ' || c == '-')
    {
        return false;
    }
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    is_luhn_valid(&digits)
}

fn is_ssn(s: &str, allow_space_sep: bool) -> bool {
    if s.len() != 11 {
        return false;
    }
    let b = s.as_bytes();
    let sep = b[3];
    let sep_ok = sep == b'-' || (allow_space_sep && sep == b' ');
    if !sep_ok || b[6] != sep {
        return false;
    }
    let area = &s[0..3];
    let group = &s[4..6];
    let serial = &s[7..11];
    if !area.bytes().all(|c| c.is_ascii_digit())
        || !group.bytes().all(|c| c.is_ascii_digit())
        || !serial.bytes().all(|c| c.is_ascii_digit())
    {
        return false;
    }
    let a: u32 = area.parse().unwrap_or(0);
    let g: u32 = group.parse().unwrap_or(0);
    let ser: u32 = serial.parse().unwrap_or(0);
    a >= 1 && a != 666 && a < 900 && g >= 1 && ser >= 1
}

fn is_phone_text(s: &str) -> bool {
    // Strip optional leading tel: prefix only if caller didn't
    if s.is_empty()
        || s.contains('$')
        || s.contains('€')
        || s.contains('£')
        || s.contains('@')
        || s.contains('/')
        || s.contains(':')
    {
        return false;
    }
    // Reject any alphabetic chars so invoice IDs like INV-2026-8841 are never flagged
    if s.chars().any(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    // Must only use valid phone formatting characters
    if !s
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | ' ' | '(' | ')'))
    {
        return false;
    }
    // Reject single-decimal numbers like "12345.67890"
    let dot_count = s.chars().filter(|&c| c == '.').count();
    if dot_count == 1 {
        return false;
    }
    // Reject bare ISO dates (YYYY-MM-DD) already handled by digit count, and ungrouped plain IDs
    let has_intl_plus = s.starts_with('+');
    let has_parens = s.contains('(') && s.contains(')');
    let dash_count = s.chars().filter(|&c| c == '-').count();
    let space_count = s.chars().filter(|&c| c == ' ').count();
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    let dlen = digits.len();
    if dlen == 0 {
        return false;
    }
    // Reject runs that are all the same digit (e.g. "+00000000000", "555-555-5555")
    let first = digits.as_bytes()[0];
    if digits.bytes().all(|b| b == first) {
        return false;
    }

    if has_intl_plus {
        return (10..=15).contains(&dlen) && (space_count >= 1 || dash_count >= 1 || dlen >= 11);
    }
    if !(10..=11).contains(&dlen) {
        return false;
    }
    // Require recognizable phone grouping so plain 10-digit order numbers aren't false-flagged
    if !(has_parens || dash_count >= 2 || dot_count >= 2) {
        return false;
    }
    // Avoid matching a 4-digit year prefix like 2026-0115-99
    if dash_count == 2 {
        let parts: Vec<&str> = s.split('-').collect();
        if parts.len() == 3 && parts[0].len() == 4 {
            return false;
        }
    }
    // Avoid colliding with Luhn-valid credit cards (though priority also handles this)
    if is_luhn_valid(&digits) && dlen >= 13 {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::types::{OcrLine, OcrWord};

    fn ocr_from_lines(lines: &[&str]) -> OcrResult {
        let mut out_lines = Vec::new();
        for (li, &text) in lines.iter().enumerate() {
            let mut x = 10.0f32;
            let y = 10.0 + li as f32 * 28.0;
            let mut words = Vec::new();
            for tok in text.split_whitespace() {
                let w = tok.len() as f32 * 8.0;
                words.push(OcrWord {
                    text: tok.to_string(),
                    rect: RectF::from_xywh(x, y, w, 18.0),
                    line_index: li,
                });
                x += w + 6.0;
            }
            let rect = RectF::from_xywh(10.0, y, x - 10.0, 18.0);
            out_lines.push(OcrLine {
                text: text.to_string(),
                rect,
                words,
            });
        }
        OcrResult {
            lines: out_lines,
            language: "en-US".into(),
            duration_ms: 1.0,
        }
    }

    #[test]
    fn detects_emails_phones_keys_jwts_cards_and_ssns() {
        let ocr = ocr_from_lines(&[
            "Email: billing@northwind.dev",
            "Phone: +1 (415) 555-0199 or 415-555-0142",
            "Secret sk-live-9fK2mP8qR4vW7xZ1aB3cD5eF",
            "GitHub ghp_1234567890abcdef1234567890abcdef",
            "AWS AKIAIOSFODNN7EXAMPLE",
            "JWT eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
            "Card 4532 0151 1283 0366",
            "SSN 123-45-6789",
            "HMAC 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
        ]);
        let spans = detect_sensitive_spans(&ocr);
        let kinds: Vec<SensitiveKind> = spans.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            vec![
                SensitiveKind::Email,
                SensitiveKind::Phone,
                SensitiveKind::Phone,
                SensitiveKind::ApiKey,
                SensitiveKind::ApiKey,
                SensitiveKind::ApiKey,
                SensitiveKind::Jwt,
                SensitiveKind::CreditCard,
                SensitiveKind::Ssn,
                SensitiveKind::ApiKey,
            ],
            "detected spans: {spans:?}"
        );
    }

    #[test]
    fn rejects_false_positives_on_prose_prices_dates_and_urls() {
        let ocr = ocr_from_lines(&[
            "Northwind Cloud Billing and API Credentials",
            "Invoice INV-2026-8841 due Jan 15, 2027",
            "Statement Total $428.50 EUR 129.00",
            "Date 2027-01-15 and 01/15/2027",
            "Endpoint https://api.northwind.dev/v2/hooks",
            "Invalid card 4532 0151 1283 0367",
            "Invalid SSN 666-12-3456 and 000-12-3456",
            "Order ID 1234567890 and ref 2026-0115-99",
            "Handle @northwind and plain foo@bar",
            "Price 12345.67890",
        ]);
        let spans = detect_sensitive_spans(&ocr);
        assert!(
            spans.is_empty(),
            "expected zero false positives, got: {spans:?}"
        );
    }

    #[test]
    fn luhn_validation_is_exact() {
        assert!(is_luhn_valid("4532015112830366"));
        assert!(!is_luhn_valid("4532015112830367"));
        assert!(!is_luhn_valid("0000000000000000"));
        assert!(!is_luhn_valid("42850"));
    }

    #[test]
    fn handles_label_prefixed_email_and_split_prefix_key() {
        let ocr = ocr_from_lines(&[
            "Email:alice@example.org",
            "Token sk- live-9fK2mP8qR4vW7xZ1aB3c",
        ]);
        let spans = detect_sensitive_spans(&ocr);
        assert_eq!(spans.len(), 2, "got {spans:?}");
        assert_eq!(spans[0].kind, SensitiveKind::Email);
        assert_eq!(spans[1].kind, SensitiveKind::ApiKey);
    }

    #[test]
    fn detects_parenthesized_us_phones_without_country_code_and_rejects_uuids() {
        let ocr = ocr_from_lines(&[
            "Call (415) 555-0199 or (415)555-0142",
            "Wrapped ((415) 555-0188) and Card:4532015112830366",
            "UTF8 Tél:415-555-0177",
            "Trace 550e8400-e29b-41d4-a716-446655440000",
            "Bogus +00000000000",
        ]);
        let spans = detect_sensitive_spans(&ocr);
        let kinds: Vec<SensitiveKind> = spans.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            vec![
                SensitiveKind::Phone,
                SensitiveKind::Phone,
                SensitiveKind::Phone,
                SensitiveKind::CreditCard,
                SensitiveKind::Phone,
            ],
            "got {spans:?}"
        );
    }
}
