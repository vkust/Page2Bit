//! Pure OCR model helpers: conversion source choice, mapping OCR output back
//! to session pages, OCR text search and UniDoc install progress mapping.

use std::sync::Arc;

use page2bit_core::page_set::{page_plain_text, PageId, PageSet};
use page2bit_render::model::{Document, Page};
use serde_json::Value;

const SNIPPET_MAX_CHARS: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversionSource {
    CachedOcr,
    ChildProcess,
}

/// Cached OCR can render the document directly only when every selected page
/// already has an OCR result; otherwise conversion needs the UniDoc child.
pub fn choose_conversion_source(all_selected_have_ocr: bool) -> ConversionSource {
    if all_selected_have_ocr {
        ConversionSource::CachedOcr
    } else {
        ConversionSource::ChildProcess
    }
}

/// Pair OCR pages from a child `parse` result with the session page ids passed
/// to it, preserving request order.
pub fn map_ocr_pages(
    document: Document,
    page_ids: &[PageId],
) -> Result<Vec<(PageId, Arc<Page>)>, String> {
    if document.pages.len() != page_ids.len() {
        return Err(format!(
            "OCR returned {} pages, expected {}",
            document.pages.len(),
            page_ids.len()
        ));
    }
    Ok(page_ids
        .iter()
        .copied()
        .zip(document.pages)
        .map(|(page_id, page)| (page_id, Arc::new(page)))
        .collect())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OcrHit {
    pub page_index: usize,
    pub page_id: PageId,
    pub snippet: String,
}

fn snippet_around(text: &str, match_start: usize, match_len: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let total = chars.len();
    let clean = |iter: &mut dyn Iterator<Item = char>| -> String {
        iter.map(|ch| {
            if ch == '\n' || ch == '\r' || ch == '\t' {
                ' '
            } else {
                ch
            }
        })
        .collect()
    };
    if total <= SNIPPET_MAX_CHARS {
        return clean(&mut chars.iter().copied());
    }
    let match_end = (match_start + match_len).min(total);
    let pre = usize::from(match_start > 0);
    let suf = usize::from(match_end < total);
    let window = SNIPPET_MAX_CHARS.saturating_sub(pre + suf).max(1);
    let (start, end) = if match_len >= window {
        let start = match_start.min(total.saturating_sub(1));
        (start, (start + window).min(total))
    } else {
        let extra = window - match_len;
        let before = (extra / 2).min(match_start);
        let mut start = match_start - before;
        let mut end = (start + window).min(total);
        if end - start < window {
            start = end.saturating_sub(window);
        }
        if start > match_start {
            start = match_start;
            end = (start + window).min(total);
        }
        (start, end)
    };
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(chars[start..end].iter().copied());
    if end < total {
        out.push('…');
    }
    clean(&mut out.chars())
}

/// Case-insensitive substring search over OCR plain text. Returns one hit per
/// matching session page in session order with a short snippet around the
/// first match.
pub fn search_ocr_text(set: &PageSet, query: &str) -> Vec<OcrHit> {
    let query = query.trim();
    if query.is_empty() {
        return Vec::new();
    }
    let needle = query.to_lowercase();
    let needle_chars = needle.chars().count();
    if needle_chars == 0 {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (page_index, page_ref) in set.pages().iter().enumerate() {
        let Some(page) = set.ocr_page(page_ref.id) else {
            continue;
        };
        let text = page_plain_text(page);
        let mut lowered = String::new();
        let mut origin_chars: Vec<usize> = Vec::new();
        for (index, ch) in text.chars().enumerate() {
            for lower in ch.to_lowercase() {
                lowered.push(lower);
                origin_chars.push(index);
            }
        }
        let Some(byte_pos) = lowered.find(&needle) else {
            continue;
        };
        let start_lower = lowered[..byte_pos].chars().count();
        let match_start = origin_chars.get(start_lower).copied().unwrap_or(0);
        let end_lower = (start_lower + needle_chars).min(origin_chars.len());
        let original_end = origin_chars
            .get(end_lower.saturating_sub(1))
            .map(|&index| index + 1)
            .unwrap_or(match_start + needle_chars);
        let match_len = original_end.saturating_sub(match_start).max(1);
        hits.push(OcrHit {
            page_index,
            page_id: page_ref.id,
            snippet: snippet_around(&text, match_start, match_len),
        });
    }
    hits
}

/// Map one `install_unidoc_pack` progress JSON value to a `0..=1` fraction and
/// a short human-readable stage label.
pub fn map_install_progress(value: &Value) -> (f64, String) {
    let stage = value
        .get("stage")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let fraction = match stage {
        "download" => {
            let downloaded = value
                .get("downloaded")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let total = value.get("total").and_then(Value::as_f64).unwrap_or(0.0);
            if total > 0.0 {
                0.6 * (downloaded / total).clamp(0.0, 1.0)
            } else {
                0.0
            }
        }
        "verify" => 0.65,
        "extract" => 0.75,
        "install" => 0.9,
        "done" => 1.0,
        _ => 0.0,
    };
    let label = match stage {
        "download" => {
            let downloaded = value
                .get("downloaded")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let total = value.get("total").and_then(Value::as_f64).unwrap_or(0.0);
            if total > 0.0 {
                format!(
                    "Скачивание… {}%",
                    ((downloaded / total) * 100.0).round() as i64
                )
            } else {
                "Скачивание…".to_string()
            }
        }
        "verify" => "Проверка SHA-256…".to_string(),
        "extract" => "Распаковка…".to_string(),
        "install" => "Установка…".to_string(),
        "done" => "Установлено".to_string(),
        "" => "Подготовка…".to_string(),
        other => other.to_string(),
    };
    (if fraction.is_finite() { fraction } else { 0.0 }, label)
}
