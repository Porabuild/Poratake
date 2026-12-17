use poratake_daemon_common::contract::OcrBox;

use crate::editor::annotations::Annotation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SensitiveKind {
    Email,
    Phone,
    IpAddress,
    Jwt,
    ApiKey,
    BearerToken,
    CreditCard,
    Ssn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SensitiveSpan {
    pub start: usize,
    pub end: usize,
    pub kind: SensitiveKind,
}

const DEFAULT_PADDING_PX: f64 = 2.0;

const API_KEY_PREFIXES: &[&str] = &[
    "github_pat_",
    "sk_live_",
    "sk_test_",
    "pk_live_",
    "pk_test_",
    "rk_live_",
    "rk_test_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "AKIA",
    "ASIA",
    "AIza",
    "npm_",
    "sk-",
];

const SECRET_ASSIGNMENT_KEYS: &[&str] = &[
    "api_key=",
    "apikey=",
    "secret=",
    "token=",
    "password=",
    "passwd=",
    "auth=",
];

pub fn find_sensitive_spans(text: &str) -> Vec<SensitiveSpan> {
    let mut spans = Vec::new();
    detect_bearer_tokens(text, &mut spans);
    detect_jwts(text, &mut spans);
    detect_api_keys(text, &mut spans);
    detect_emails(text, &mut spans);
    detect_credit_cards(text, &mut spans);
    detect_ssns(text, &mut spans);
    detect_ipv4s(text, &mut spans);
    detect_phones(text, &mut spans);
    merge_overlapping_spans(spans)
}

#[cfg(test)]
pub fn contains_sensitive_data(text: &str) -> bool {
    !find_sensitive_spans(text).is_empty()
}

pub fn ocr_box_to_pixel_rect(
    ocr_box: &OcrBox,
    image_width: f64,
    image_height: f64,
    padding_px: f64,
) -> Option<(f64, f64, f64, f64)> {
    if !image_width.is_finite()
        || !image_height.is_finite()
        || image_width <= 0.0
        || image_height <= 0.0
    {
        return None;
    }
    if ![ocr_box.x, ocr_box.y, ocr_box.width, ocr_box.height]
        .into_iter()
        .all(f64::is_finite)
    {
        return None;
    }
    if ocr_box.width <= 0.0 || ocr_box.height <= 0.0 {
        return None;
    }
    let norm_left = ocr_box.x.clamp(0.0, 1.0);
    let norm_top = ocr_box.y.clamp(0.0, 1.0);
    let norm_right = (ocr_box.x + ocr_box.width).clamp(0.0, 1.0);
    let norm_bottom = (ocr_box.y + ocr_box.height).clamp(0.0, 1.0);
    if norm_right <= norm_left || norm_bottom <= norm_top {
        return None;
    }
    let pad = padding_px.max(0.0);
    let left = (norm_left * image_width - pad).clamp(0.0, image_width);
    let top = (norm_top * image_height - pad).clamp(0.0, image_height);
    let right = (norm_right * image_width + pad).clamp(0.0, image_width);
    let bottom = (norm_bottom * image_height + pad).clamp(0.0, image_height);
    let width = right - left;
    let height = bottom - top;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some((left, top, width, height))
}

struct PositionedBox<'a> {
    text: &'a str,
    unpadded: (f64, f64, f64, f64),
    padded: (f64, f64, f64, f64),
}

struct LineItem<'a> {
    text: &'a str,
    byte_start: usize,
    byte_end: usize,
    padded: (f64, f64, f64, f64),
}

struct LineGroup<'a> {
    top: f64,
    bottom: f64,
    left: f64,
    last_right: f64,
    boxes: Vec<PositionedBox<'a>>,
}

struct LogicalLine<'a> {
    text: String,
    items: Vec<LineItem<'a>>,
}

fn group_boxes_into_lines(
    boxes: &[OcrBox],
    image_width: f64,
    image_height: f64,
) -> Vec<LogicalLine<'_>> {
    let mut positioned: Vec<PositionedBox<'_>> = boxes
        .iter()
        .filter_map(|ocr_box| {
            if ocr_box.text.trim().is_empty() {
                return None;
            }
            let unpadded = ocr_box_to_pixel_rect(ocr_box, image_width, image_height, 0.0)?;
            let padded =
                ocr_box_to_pixel_rect(ocr_box, image_width, image_height, DEFAULT_PADDING_PX)?;
            Some(PositionedBox {
                text: &ocr_box.text,
                unpadded,
                padded,
            })
        })
        .collect();

    positioned.sort_by(|a, b| {
        a.unpadded.0.total_cmp(&b.unpadded.0).then_with(|| {
            let a_cy = a.unpadded.1 + a.unpadded.3 * 0.5;
            let b_cy = b.unpadded.1 + b.unpadded.3 * 0.5;
            a_cy.total_cmp(&b_cy)
        })
    });

    let mut groups: Vec<LineGroup<'_>> = Vec::new();
    for entry in positioned {
        let (ux, uy, uw, uh) = entry.unpadded;
        let cy = uy + uh * 0.5;
        let bottom = uy + uh;
        let best_group = groups
            .iter()
            .enumerate()
            .filter_map(|(idx, group)| {
                let group_h = group.bottom - group.top;
                let group_cy = (group.top + group.bottom) * 0.5;
                let max_h = group_h.max(uh);
                let cy_diff = (group_cy - cy).abs();
                let vertical_overlap = group.bottom.min(bottom) - group.top.max(uy);
                let gap = ux - group.last_right;
                (cy_diff <= 0.5 * max_h && vertical_overlap > 0.0 && gap <= 2.5 * max_h)
                    .then_some((idx, cy_diff))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(idx, _)| idx);

        match best_group {
            Some(idx) => {
                let group = &mut groups[idx];
                group.top = group.top.min(uy);
                group.bottom = group.bottom.max(bottom);
                group.left = group.left.min(ux);
                group.last_right = group.last_right.max(ux + uw);
                group.boxes.push(entry);
            }
            None => groups.push(LineGroup {
                top: uy,
                bottom,
                left: ux,
                last_right: ux + uw,
                boxes: vec![entry],
            }),
        }
    }

    groups.sort_by(|a, b| {
        a.top
            .total_cmp(&b.top)
            .then_with(|| a.left.total_cmp(&b.left))
    });

    groups
        .into_iter()
        .map(|group| {
            let mut text = String::new();
            let mut items = Vec::with_capacity(group.boxes.len());
            for entry in group.boxes {
                if !text.is_empty() {
                    text.push(' ');
                }
                let byte_start = text.len();
                text.push_str(entry.text);
                let byte_end = text.len();
                items.push(LineItem {
                    text: entry.text,
                    byte_start,
                    byte_end,
                    padded: entry.padded,
                });
            }
            LogicalLine { text, items }
        })
        .collect()
}

fn sub_rect_for_span(
    (bx, by, bw, bh): (f64, f64, f64, f64),
    text: &str,
    start: usize,
    end: usize,
) -> Option<(f64, f64, f64, f64)> {
    let total_chars = text.chars().count();
    if total_chars == 0 || start >= end || end > text.len() {
        return None;
    }
    let start_char = text[..start].chars().count() as f64;
    let span_chars = text[start..end].chars().count() as f64;
    let total = total_chars as f64;
    let sub_x = (bx + bw * (start_char / total) - 1.0).clamp(bx, bx + bw);
    let sub_right = (bx + bw * ((start_char + span_chars) / total) + 1.0).clamp(sub_x, bx + bw);
    (sub_right > sub_x).then_some((sub_x, by, sub_right - sub_x, bh))
}

fn union_rect(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    let left = a.0.min(b.0);
    let top = a.1.min(b.1);
    let right = (a.0 + a.2).max(b.0 + b.2);
    let bottom = (a.1 + a.3).max(b.1 + b.3);
    (left, top, right - left, bottom - top)
}

pub fn detect_redactions(
    boxes: &[OcrBox],
    image_width: f64,
    image_height: f64,
    style: &str,
    intensity: f64,
    next_id: &mut impl FnMut() -> String,
) -> Vec<Annotation> {
    let mut rects: Vec<(f64, f64, f64, f64)> = Vec::new();
    for line in group_boxes_into_lines(boxes, image_width, image_height) {
        let spans = find_sensitive_spans(&line.text);
        if spans.is_empty() {
            continue;
        }
        let box_fully_covered: Vec<bool> = line
            .items
            .iter()
            .map(|item| {
                let non_ws_chars = item
                    .text
                    .chars()
                    .filter(|ch| !ch.is_whitespace())
                    .count()
                    .max(1);
                let covered_chars: usize = spans
                    .iter()
                    .filter_map(|span| {
                        let start = span.start.max(item.byte_start);
                        let end = span.end.min(item.byte_end);
                        (start < end).then(|| line.text[start..end].chars().count())
                    })
                    .sum();
                covered_chars * 10 >= non_ws_chars * 7
            })
            .collect();

        for span in spans {
            let mut span_rect: Option<(f64, f64, f64, f64)> = None;
            for (item, &fully_covered) in line.items.iter().zip(&box_fully_covered) {
                let overlap_start = span.start.max(item.byte_start);
                let overlap_end = span.end.min(item.byte_end);
                if overlap_start >= overlap_end {
                    continue;
                }
                let piece = if fully_covered {
                    Some(item.padded)
                } else {
                    sub_rect_for_span(
                        item.padded,
                        item.text,
                        overlap_start - item.byte_start,
                        overlap_end - item.byte_start,
                    )
                };
                let Some(piece_rect) = piece else {
                    continue;
                };
                span_rect = Some(match span_rect {
                    Some(acc) => union_rect(acc, piece_rect),
                    None => piece_rect,
                });
            }
            if let Some(rect) = span_rect {
                push_merged_rect(&mut rects, rect);
            }
        }
    }

    rects
        .into_iter()
        .map(|(x, y, width, height)| Annotation::Redact {
            id: next_id(),
            x,
            y,
            width,
            height,
            style: style.to_string(),
            intensity,
        })
        .collect()
}

fn push_merged_rect(rects: &mut Vec<(f64, f64, f64, f64)>, rect: (f64, f64, f64, f64)) {
    for existing in rects.iter_mut() {
        let same_row = (existing.1 - rect.1).abs() <= existing.3.min(rect.3) * 0.35
            && (existing.1 + existing.3 - (rect.1 + rect.3)).abs() <= existing.3.min(rect.3) * 0.35;
        let overlaps_x =
            rect.0 <= existing.0 + existing.2 + 2.0 && rect.0 + rect.2 >= existing.0 - 2.0;
        let overlaps_y = rect.1 <= existing.1 + existing.3 && rect.1 + rect.3 >= existing.1;
        if (same_row && overlaps_x)
            || (overlaps_x
                && overlaps_y
                && rect.0 >= existing.0 - 2.0
                && rect.0 + rect.2 <= existing.0 + existing.2 + 2.0)
        {
            *existing = union_rect(*existing, rect);
            return;
        }
    }
    rects.push(rect);
}

fn merge_overlapping_spans(mut spans: Vec<SensitiveSpan>) -> Vec<SensitiveSpan> {
    spans.sort_by_key(|span| (span.start, std::cmp::Reverse(span.end)));
    let mut merged: Vec<SensitiveSpan> = Vec::with_capacity(spans.len());
    for span in spans {
        if let Some(last) = merged.last_mut() {
            if span.start < last.end {
                if span.end > last.end {
                    last.end = span.end;
                }
                continue;
            }
        }
        merged.push(span);
    }
    merged
}

fn is_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'+' | b'/' | b'=' | b'~')
}

fn is_boundary_before(bytes: &[u8], idx: usize) -> bool {
    idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric()
}

fn is_boundary_after(bytes: &[u8], idx: usize) -> bool {
    idx >= bytes.len() || !bytes[idx].is_ascii_alphanumeric()
}

fn is_base64url(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
}

fn detect_bearer_tokens(text: &str, out: &mut Vec<SensitiveSpan>) {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut pos = 0;
    while let Some(found) = lower[pos..].find("bearer") {
        let start = pos + found;
        let after_kw = start + "bearer".len();
        if !is_boundary_before(bytes, start) {
            pos = after_kw;
            continue;
        }
        let mut ws_end = after_kw;
        while ws_end < bytes.len() && bytes[ws_end].is_ascii_whitespace() {
            ws_end += 1;
        }
        if ws_end == after_kw {
            pos = after_kw;
            continue;
        }
        let mut tok_end = ws_end;
        while tok_end < bytes.len() && is_token_char(bytes[tok_end]) {
            tok_end += 1;
        }
        if tok_end - ws_end >= 8 {
            out.push(SensitiveSpan {
                start,
                end: tok_end,
                kind: SensitiveKind::BearerToken,
            });
            pos = tok_end;
        } else {
            pos = after_kw;
        }
    }
}

fn detect_jwts(text: &str, out: &mut Vec<SensitiveSpan>) {
    let bytes = text.as_bytes();
    let mut pos = 0;
    while let Some(found) = text[pos..].find("eyJ") {
        let start = pos + found;
        if !is_boundary_before(bytes, start) {
            pos = start + 3;
            continue;
        }
        let mut end = start;
        while end < bytes.len() && (is_base64url(bytes[end]) || bytes[end] == b'.') {
            end += 1;
        }
        let candidate = &text[start..end];
        let parts: Vec<&str> = candidate.split('.').collect();
        if parts.len() == 3
            && parts[0].len() >= 8
            && parts[1].len() >= 8
            && parts[2].len() >= 6
            && parts.iter().all(|part| !part.is_empty())
        {
            out.push(SensitiveSpan {
                start,
                end,
                kind: SensitiveKind::Jwt,
            });
            pos = end;
        } else {
            pos = start + 3;
        }
    }
}

fn detect_api_keys(text: &str, out: &mut Vec<SensitiveSpan>) {
    let bytes = text.as_bytes();
    for prefix in API_KEY_PREFIXES {
        let mut pos = 0;
        while let Some(found) = text[pos..].find(prefix) {
            let start = pos + found;
            if !is_boundary_before(bytes, start) {
                pos = start + prefix.len();
                continue;
            }
            let mut end = start + prefix.len();
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'-'))
            {
                end += 1;
            }
            let suffix_len = end - (start + prefix.len());
            let min_suffix = if prefix.len() >= 4 { 12 } else { 16 };
            if suffix_len >= min_suffix {
                out.push(SensitiveSpan {
                    start,
                    end,
                    kind: SensitiveKind::ApiKey,
                });
            }
            pos = end.max(start + prefix.len());
        }
    }
    let lower = text.to_ascii_lowercase();
    for key in SECRET_ASSIGNMENT_KEYS {
        let mut pos = 0;
        while let Some(found) = lower[pos..].find(key) {
            let start = pos + found;
            if !is_boundary_before(bytes, start) {
                pos = start + key.len();
                continue;
            }
            let mut val_start = start + key.len();
            while val_start < bytes.len() && matches!(bytes[val_start], b'"' | b'\'') {
                val_start += 1;
            }
            let mut val_end = val_start;
            while val_end < bytes.len() && is_token_char(bytes[val_end]) {
                val_end += 1;
            }
            if val_end - val_start >= 8 {
                out.push(SensitiveSpan {
                    start: val_start,
                    end: val_end,
                    kind: SensitiveKind::ApiKey,
                });
            }
            pos = val_end.max(start + key.len());
        }
    }
}

fn is_email_local_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'+')
}

fn is_domain_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-')
}

fn detect_emails(text: &str, out: &mut Vec<SensitiveSpan>) {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'@' {
            index += 1;
            continue;
        }
        let mut local_start = index;
        while local_start > 0 && is_email_local_byte(bytes[local_start - 1]) {
            local_start -= 1;
        }
        while local_start < index && bytes[local_start] == b'.' {
            local_start += 1;
        }
        let mut domain_end = index + 1;
        while domain_end < bytes.len() && is_domain_byte(bytes[domain_end]) {
            domain_end += 1;
        }
        while domain_end > index + 1 && bytes[domain_end - 1] == b'.' {
            domain_end -= 1;
        }
        let local = &text[local_start..index];
        let domain = &text[index + 1..domain_end];
        if !local.is_empty() && valid_email_domain(domain) {
            out.push(SensitiveSpan {
                start: local_start,
                end: domain_end,
                kind: SensitiveKind::Email,
            });
            index = domain_end;
        } else {
            index += 1;
        }
    }
}

fn valid_email_domain(domain: &str) -> bool {
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let Some(tld) = labels.last() else {
        return false;
    };
    if tld.len() < 2 || tld.len() > 24 || !tld.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    labels
        .iter()
        .all(|label| !label.is_empty() && !label.starts_with('-') && !label.ends_with('-'))
}

pub fn is_valid_luhn(digits: &[u8]) -> bool {
    if digits.len() < 13 || digits.len() > 19 {
        return false;
    }
    let first = digits[0];
    if digits.iter().all(|&d| d == first) {
        return false;
    }
    let mut sum = 0u32;
    for (offset, &digit) in digits.iter().rev().enumerate() {
        let mut value = u32::from(digit);
        if offset % 2 == 1 {
            value *= 2;
            if value > 9 {
                value -= 9;
            }
        }
        sum += value;
    }
    sum.is_multiple_of(10)
}

fn detect_credit_cards(text: &str, out: &mut Vec<SensitiveSpan>) {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        if i > 0 && (bytes[i - 1].is_ascii_digit() || bytes[i - 1] == b'.') {
            i += 1;
            continue;
        }
        let mut digits = Vec::new();
        let mut end = i;
        let mut last_was_sep = false;
        while end < bytes.len() {
            let b = bytes[end];
            if b.is_ascii_digit() {
                digits.push(b - b'0');
                last_was_sep = false;
                end += 1;
            } else if matches!(b, b' ' | b'-')
                && !last_was_sep
                && end + 1 < bytes.len()
                && bytes[end + 1].is_ascii_digit()
            {
                last_was_sep = true;
                end += 1;
            } else {
                break;
            }
        }
        let valid_boundary = end >= bytes.len() || !matches!(bytes[end], b'.');
        if valid_boundary && is_valid_luhn(&digits) {
            out.push(SensitiveSpan {
                start: i,
                end,
                kind: SensitiveKind::CreditCard,
            });
            i = end;
        } else {
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
    }
}

fn detect_ssns(text: &str, out: &mut Vec<SensitiveSpan>) {
    let bytes = text.as_bytes();
    if bytes.len() < 11 {
        return;
    }
    let mut i = 0;
    while i + 11 <= bytes.len() {
        let sep = bytes[i + 3];
        if (sep == b'-' || sep == b' ')
            && bytes[i + 6] == sep
            && is_boundary_before(bytes, i)
            && is_boundary_after(bytes, i + 11)
            && bytes[i..i + 3].iter().all(u8::is_ascii_digit)
            && bytes[i + 4..i + 6].iter().all(u8::is_ascii_digit)
            && bytes[i + 7..i + 11].iter().all(u8::is_ascii_digit)
        {
            let area: u16 = text[i..i + 3].parse().unwrap_or(0);
            let group: u16 = text[i + 4..i + 6].parse().unwrap_or(0);
            let serial: u16 = text[i + 7..i + 11].parse().unwrap_or(0);
            if area != 0 && area != 666 && area < 900 && group != 0 && serial != 0 {
                out.push(SensitiveSpan {
                    start: i,
                    end: i + 11,
                    kind: SensitiveKind::Ssn,
                });
                i += 11;
                continue;
            }
        }
        i += 1;
    }
}

fn detect_ipv4s(text: &str, out: &mut Vec<SensitiveSpan>) {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        if i > 0
            && (bytes[i - 1].is_ascii_digit()
                || bytes[i - 1] == b'.'
                || matches!(bytes[i - 1], b'v' | b'V'))
        {
            i += 1;
            continue;
        }
        let mut cursor = i;
        let mut octets = 0usize;
        let mut ok = true;
        while octets < 4 {
            let oct_start = cursor;
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                cursor += 1;
            }
            let len = cursor - oct_start;
            if len == 0 || len > 3 {
                ok = false;
                break;
            }
            if len > 1 && bytes[oct_start] == b'0' {
                ok = false;
                break;
            }
            if text[oct_start..cursor].parse::<u16>().unwrap_or(999) > 255 {
                ok = false;
                break;
            }
            octets += 1;
            if octets < 4 {
                if cursor >= bytes.len() || bytes[cursor] != b'.' {
                    ok = false;
                    break;
                }
                cursor += 1;
            }
        }
        if ok
            && (cursor >= bytes.len() || (bytes[cursor] != b'.' && !bytes[cursor].is_ascii_digit()))
        {
            out.push(SensitiveSpan {
                start: i,
                end: cursor,
                kind: SensitiveKind::IpAddress,
            });
            i = cursor;
        } else {
            i += 1;
        }
    }
}

fn is_preceded_by_digit_sep(bytes: &[u8], idx: usize) -> Option<u8> {
    if idx >= 2 && matches!(bytes[idx - 1], b' ' | b'-' | b'.') && bytes[idx - 2].is_ascii_digit() {
        Some(bytes[idx - 1])
    } else {
        None
    }
}

fn detect_phones(text: &str, out: &mut Vec<SensitiveSpan>) {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let starts_phone = bytes[i] == b'+'
            || bytes[i] == b'('
            || (bytes[i].is_ascii_digit() && is_boundary_before(bytes, i));
        if !starts_phone {
            i += 1;
            continue;
        }
        let preceding_sep = if bytes[i].is_ascii_digit() {
            is_preceded_by_digit_sep(bytes, i)
        } else {
            None
        };
        if bytes[i] == b'+' && (i + 1 >= bytes.len() || !bytes[i + 1].is_ascii_digit()) {
            i += 1;
            continue;
        }
        if bytes[i] == b'(' && (i + 1 >= bytes.len() || !bytes[i + 1].is_ascii_digit()) {
            i += 1;
            continue;
        }
        let mut end = i;
        let mut digits = 0usize;
        let mut has_plus = bytes[i] == b'+';
        let mut has_paren = false;
        let mut dash_count = 0usize;
        let mut space_count = 0usize;
        let mut dot_count = 0usize;
        let mut sep_groups = Vec::new();
        let mut current_group = 0usize;
        while end < bytes.len() {
            let b = bytes[end];
            if b.is_ascii_digit() {
                digits += 1;
                current_group += 1;
                end += 1;
            } else if b == b'+' && end == i {
                has_plus = true;
                end += 1;
            } else if matches!(b, b'(' | b')' | b'-' | b' ' | b'.')
                && end + 1 < bytes.len()
                && (bytes[end + 1].is_ascii_digit()
                    || bytes[end + 1] == b'('
                    || bytes[end + 1] == b' ')
            {
                if current_group > 0 {
                    sep_groups.push(current_group);
                    current_group = 0;
                }
                match b {
                    b'(' | b')' => has_paren = true,
                    b'-' => dash_count += 1,
                    b' ' => space_count += 1,
                    b'.' => dot_count += 1,
                    _ => {}
                }
                end += 1;
            } else {
                break;
            }
        }
        if current_group > 0 {
            sep_groups.push(current_group);
        }
        while end > i && !bytes[end - 1].is_ascii_digit() {
            end -= 1;
        }
        let continued_same_sep = match preceding_sep {
            Some(b' ') => space_count > 0 && dash_count == 0 && dot_count == 0,
            Some(b'-') => dash_count > 0 && space_count == 0 && dot_count == 0,
            Some(b'.') => dot_count > 0 && space_count == 0 && dash_count == 0,
            _ => false,
        };
        let uniform_four_digit_spaces = !has_plus
            && !has_paren
            && dash_count == 0
            && dot_count == 0
            && sep_groups.len() >= 3
            && sep_groups.iter().all(|&group| group == 4);
        let looks_like_date =
            dash_count == 2 && !has_plus && !has_paren && sep_groups.as_slice() == [4, 2, 2];
        let looks_like_ip = dot_count == 3 && !has_plus && !has_paren;
        let has_phone_formatting =
            has_plus || has_paren || dash_count >= 2 || (space_count >= 2 && digits >= 9);
        let valid_len = if has_plus {
            (7..=15).contains(&digits)
        } else {
            (10..=15).contains(&digits)
        };
        let valid_boundary = end >= bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if valid_len
            && has_phone_formatting
            && !continued_same_sep
            && !uniform_four_digit_spaces
            && !looks_like_date
            && !looks_like_ip
            && valid_boundary
        {
            out.push(SensitiveSpan {
                start: i,
                end,
                kind: SensitiveKind::Phone,
            });
            i = end;
        } else {
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_at(x: f64, y: f64, width: f64, height: f64, text: &str) -> OcrBox {
        OcrBox {
            x,
            y,
            width,
            height,
            text: text.to_string(),
            confidence: Some(0.95),
        }
    }

    #[test]
    fn detects_emails_phones_ips_jwts_api_keys_bearer_cards_and_ssns() {
        let email = find_sensitive_spans("Contact alice.smith+work@example.com for access");
        assert_eq!(email.len(), 1);
        assert_eq!(email[0].kind, SensitiveKind::Email);

        let phone = find_sensitive_spans("Call +1 (415) 555-0199 now");
        assert_eq!(phone.len(), 1);
        assert_eq!(phone[0].kind, SensitiveKind::Phone);

        let ip = find_sensitive_spans("Server 192.168.10.42 offline");
        assert_eq!(ip.len(), 1);
        assert_eq!(ip[0].kind, SensitiveKind::IpAddress);

        let jwt = find_sensitive_spans(
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3OCJ9.dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
        );
        assert_eq!(jwt.len(), 1);
        assert_eq!(jwt[0].kind, SensitiveKind::Jwt);

        let key = find_sensitive_spans("OPENAI_KEY=sk-proj-1234567890abcdefABCDEF");
        assert_eq!(key.len(), 1);
        assert_eq!(key[0].kind, SensitiveKind::ApiKey);

        let gh = find_sensitive_spans("ghp_1234567890abcdef1234567890abcdef");
        assert_eq!(gh.len(), 1);
        assert_eq!(gh[0].kind, SensitiveKind::ApiKey);

        let bearer = find_sensitive_spans("Authorization: Bearer secret_token_abc12345");
        assert_eq!(bearer.len(), 1);
        assert_eq!(bearer[0].kind, SensitiveKind::BearerToken);

        let card = find_sensitive_spans("Card: 4532 0151 1283 0366");
        assert_eq!(card.len(), 1);
        assert_eq!(card[0].kind, SensitiveKind::CreditCard);

        let ssn = find_sensitive_spans("SSN 123-45-6789");
        assert_eq!(ssn.len(), 1);
        assert_eq!(ssn[0].kind, SensitiveKind::Ssn);
    }

    #[test]
    fn rejects_invalid_luhn_dates_versions_and_invalid_ssns() {
        assert!(!contains_sensitive_data("Order ID 4532 0151 1283 0367"));
        assert!(!contains_sensitive_data("Order ID 4532-0151-1283-0367"));
        assert!(!contains_sensitive_data("0000 0000 0000 0000"));
        assert!(!contains_sensitive_data("Release v1.2.3.4 on 2026-12-17"));
        assert!(!contains_sensitive_data("Invalid IP 999.168.1.1"));
        assert!(!contains_sensitive_data("Invalid SSN 000-45-6789"));
        assert!(!contains_sensitive_data("Invalid SSN 666-45-6789"));
        assert!(!contains_sensitive_data("Invalid SSN 912-45-6789"));
        assert!(!contains_sensitive_data("Resolution 1920x1080 at 12:34:56"));
    }

    #[test]
    fn maps_normalized_ocr_boxes_to_pixel_redact_annotations() {
        let mut next = 1u32;
        let mut next_id = || {
            let id = format!("auto-{next}");
            next += 1;
            id
        };
        let boxes = vec![
            box_at(0.1, 0.2, 0.3, 0.05, "alice@example.com"),
            box_at(0.1, 0.4, 0.4, 0.05, "Nothing sensitive here"),
            box_at(
                0.1,
                0.6,
                0.8,
                0.05,
                "Primary user email: bob@corp.io verified",
            ),
        ];
        let redactions = detect_redactions(&boxes, 1000.0, 500.0, "blur", 7.0, &mut next_id);
        assert_eq!(redactions.len(), 2);

        let Annotation::Redact {
            id,
            x,
            y,
            width,
            height,
            style,
            intensity,
        } = &redactions[0]
        else {
            panic!("expected redact");
        };
        assert_eq!(id, "auto-1");
        assert_eq!(style, "blur");
        assert_eq!(*intensity, 7.0);
        assert!((*x - 98.0).abs() < 0.01);
        assert!((*y - 98.0).abs() < 0.01);
        assert!((*width - 304.0).abs() < 0.01);
        assert!((*height - 29.0).abs() < 0.01);

        let Annotation::Redact {
            x: sub_x,
            width: sub_w,
            ..
        } = &redactions[1]
        else {
            panic!("expected sub-line redact");
        };
        assert!(*sub_x > 100.0);
        assert!(*sub_w < 800.0);
    }

    #[test]
    fn redacts_word_level_bearer_tokens_on_same_baseline() {
        let mut next = 1u32;
        let mut next_id = || {
            let id = format!("auto-{next}");
            next += 1;
            id
        };
        let boxes = vec![
            box_at(0.27, 0.195, 0.23, 0.045, "eyJhbGci.test.payload"),
            box_at(0.05, 0.20, 0.14, 0.04, "Authorization:"),
            box_at(0.20, 0.20, 0.06, 0.04, "Bearer"),
        ];
        let redactions = detect_redactions(&boxes, 1000.0, 500.0, "blur", 7.0, &mut next_id);
        assert_eq!(redactions.len(), 1);
        let Annotation::Redact {
            x,
            y,
            width,
            height,
            ..
        } = &redactions[0]
        else {
            panic!("expected word-level bearer redact");
        };
        assert!((*x - 198.0).abs() < 0.01);
        assert!((*y - 95.5).abs() < 0.01);
        assert!((*width - 304.0).abs() < 0.01);
        assert!((*height - 26.5).abs() < 0.01);
    }

    #[test]
    fn redacts_word_level_spaced_credit_cards_and_skips_invalid_luhn() {
        let mut next = 1u32;
        let mut next_id = || {
            let id = format!("auto-{next}");
            next += 1;
            id
        };
        let boxes = vec![
            box_at(0.05, 0.10, 0.06, 0.04, "Card:"),
            box_at(0.12, 0.10, 0.05, 0.04, "4532"),
            box_at(0.18, 0.10, 0.05, 0.04, "0151"),
            box_at(0.24, 0.10, 0.05, 0.04, "1283"),
            box_at(0.30, 0.10, 0.05, 0.04, "0366"),
            box_at(0.05, 0.30, 0.06, 0.04, "Order:"),
            box_at(0.12, 0.30, 0.05, 0.04, "4532"),
            box_at(0.18, 0.30, 0.05, 0.04, "1234"),
            box_at(0.24, 0.30, 0.05, 0.04, "5678"),
            box_at(0.30, 0.30, 0.05, 0.04, "9010"),
        ];
        let redactions = detect_redactions(&boxes, 1000.0, 500.0, "blur", 5.0, &mut next_id);
        assert_eq!(redactions.len(), 1);
        let Annotation::Redact { x, width, .. } = &redactions[0] else {
            panic!("expected card redact");
        };
        assert!((*x - 118.0).abs() < 0.01);
        assert!((*width - 234.0).abs() < 0.01);

        let partial_boxes = vec![
            box_at(0.05, 0.50, 0.10, 0.04, "Card:4532"),
            box_at(0.16, 0.50, 0.05, 0.04, "0151"),
            box_at(0.22, 0.50, 0.05, 0.04, "1283"),
            box_at(0.28, 0.50, 0.05, 0.04, "0366"),
        ];
        let partial_redactions =
            detect_redactions(&partial_boxes, 1000.0, 500.0, "blur", 5.0, &mut next_id);
        assert_eq!(partial_redactions.len(), 1);
        let Annotation::Redact {
            x: px, width: pw, ..
        } = &partial_redactions[0]
        else {
            panic!("expected partial card redact");
        };
        assert!(*px > 100.0);
        assert!((*px + *pw - 332.0).abs() < 0.01);
    }

    #[test]
    fn redacts_word_level_spaced_phones_and_ssns_and_respects_column_gaps() {
        let mut next = 1u32;
        let mut next_id = || {
            let id = format!("auto-{next}");
            next += 1;
            id
        };
        let boxes = vec![
            box_at(0.05, 0.10, 0.04, 0.04, "Call"),
            box_at(0.10, 0.10, 0.03, 0.04, "+1"),
            box_at(0.14, 0.10, 0.04, 0.04, "415"),
            box_at(0.19, 0.10, 0.04, 0.04, "555"),
            box_at(0.24, 0.10, 0.05, 0.04, "0192"),
            box_at(0.30, 0.10, 0.04, 0.04, "now"),
            box_at(0.05, 0.30, 0.04, 0.04, "SSN"),
            box_at(0.10, 0.30, 0.04, 0.04, "123"),
            box_at(0.15, 0.30, 0.03, 0.04, "45"),
            box_at(0.19, 0.30, 0.05, 0.04, "6789"),
            box_at(0.05, 0.50, 0.06, 0.04, "Bearer"),
            box_at(0.50, 0.50, 0.20, 0.04, "secret_token_1234"),
        ];
        let redactions = detect_redactions(&boxes, 1000.0, 500.0, "blur", 6.0, &mut next_id);
        assert_eq!(redactions.len(), 2);

        let Annotation::Redact {
            x: phone_x,
            width: phone_w,
            ..
        } = &redactions[0]
        else {
            panic!("expected phone redact");
        };
        assert!((*phone_x - 98.0).abs() < 0.01);
        assert!((*phone_w - 194.0).abs() < 0.01);

        let Annotation::Redact {
            x: ssn_x,
            width: ssn_w,
            ..
        } = &redactions[1]
        else {
            panic!("expected ssn redact");
        };
        assert!((*ssn_x - 98.0).abs() < 0.01);
        assert!((*ssn_w - 144.0).abs() < 0.01);
    }
}
