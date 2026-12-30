//! Text layer state: per-page extracted text, glyph-range selection, hit
//! testing and multi-page search state.
//!
//! A [`TextLayer`] holds the worker-extracted [`PageText`] for one page at a
//! particular effective rotation. Bboxes are in final displayed page
//! coordinates (top-left origin, pt), matching the contract of
//! `page2bit_core::pdf_view::page_text`.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use page2bit_core::page_set::PageRef;
use page2bit_core::pdf_view::{PageText, PdfGlyph};

/// Extracted text layer for a single page at a fixed effective rotation.
#[derive(Clone, Debug, PartialEq)]
pub struct TextLayer {
    pub page_ref: PageRef,
    pub text: PageText,
}

impl TextLayer {
    pub fn new(page_ref: PageRef, text: PageText) -> Self {
        Self { page_ref, text }
    }

    /// True when the page has no positioned glyphs (for example an image page
    /// or a scan without a text layer).
    pub fn is_empty(&self) -> bool {
        self.text.glyphs.is_empty()
    }
}

/// A caret position in a [`TextLayer`]: `line` is the glyph's `line` value and
/// `glyph` is the glyph's zero-based index within that line (in `PageText`
/// glyph order).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SelectionPoint {
    pub line: usize,
    pub glyph: usize,
}

/// Anchor/focus pair of a text selection on one page. Either side may be
/// missing while the user has not dragged far enough or on an empty page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextSelection {
    pub anchor: Option<SelectionPoint>,
    pub focus: Option<SelectionPoint>,
}

impl TextSelection {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.anchor.is_some() && self.focus.is_some()
    }

    /// Ordered `(start, end)` endpoints (inclusive) or `None` when incomplete.
    pub fn normalized(&self) -> Option<(SelectionPoint, SelectionPoint)> {
        let anchor = self.anchor?;
        let focus = self.focus?;
        if anchor <= focus {
            Some((anchor, focus))
        } else {
            Some((focus, anchor))
        }
    }

    pub fn clear(&mut self) {
        self.anchor = None;
        self.focus = None;
    }
}

/// Positioned glyphs grouped by their `line` field: lines in ascending order,
/// glyphs in `PageText::glyphs` order.
fn glyphs_by_line(text: &PageText) -> BTreeMap<usize, Vec<&PdfGlyph>> {
    let mut lines: BTreeMap<usize, Vec<&PdfGlyph>> = BTreeMap::new();
    for glyph in &text.glyphs {
        lines.entry(glyph.line).or_default().push(glyph);
    }
    lines
}

/// Resolve the inclusive glyph index range `[first, last]` for a line inside
/// the normalized selection. Out-of-range indices clamp to the line's glyphs;
/// lines with no glyphs return `None`.
fn line_range(
    line_index: usize,
    line_len: usize,
    start: SelectionPoint,
    end: SelectionPoint,
) -> Option<(usize, usize)> {
    if line_len == 0 {
        return None;
    }
    let first = if line_index == start.line {
        start.glyph.min(line_len - 1)
    } else {
        0
    };
    let last = if line_index == end.line {
        end.glyph.min(line_len - 1)
    } else {
        line_len - 1
    };
    (first <= last).then_some((first, last))
}

/// Text covered by `sel` in `layer`, endpoints inclusive. Returns `""` when
/// either endpoint is missing, no line has glyphs in the range, or the
/// selection lies beyond the text. Glyphs are joined verbatim (spaces inside
/// selected glyphs are preserved); selected content from different lines is
/// joined with a single `\n`, lines without glyphs are skipped and there is no
/// trailing newline.
pub fn selection_text(layer: &TextLayer, sel: &TextSelection) -> String {
    let Some((start, end)) = sel.normalized() else {
        return String::new();
    };
    let lines = glyphs_by_line(&layer.text);
    let mut out = String::new();
    let mut emitted_lines = 0usize;
    for (&line_index, glyphs) in lines.range(start.line..=end.line) {
        let Some((first, last)) = line_range(line_index, glyphs.len(), start, end) else {
            continue;
        };
        if emitted_lines > 0 {
            out.push('\n');
        }
        for glyph in &glyphs[first..=last] {
            out.push_str(&glyph.text);
        }
        emitted_lines += 1;
    }
    out
}

/// Displayed-coordinate bboxes (`[x0, y0, x1, y1]`) of the selected glyphs,
/// merged into one bounding box per selected line in reading order. Used for
/// drawing selection highlights on the canvas.
pub fn selection_rects(layer: &TextLayer, sel: &TextSelection) -> Vec<[f64; 4]> {
    let Some((start, end)) = sel.normalized() else {
        return Vec::new();
    };
    let lines = glyphs_by_line(&layer.text);
    let mut rects = Vec::new();
    for (&line_index, glyphs) in lines.range(start.line..=end.line) {
        let Some((first, last)) = line_range(line_index, glyphs.len(), start, end) else {
            continue;
        };
        let mut bbox = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        let mut any = false;
        for glyph in &glyphs[first..=last] {
            if glyph.bbox.iter().all(|value| value.is_finite()) {
                bbox[0] = bbox[0].min(glyph.bbox[0].min(glyph.bbox[2]));
                bbox[1] = bbox[1].min(glyph.bbox[1].min(glyph.bbox[3]));
                bbox[2] = bbox[2].max(glyph.bbox[0].max(glyph.bbox[2]));
                bbox[3] = bbox[3].max(glyph.bbox[1].max(glyph.bbox[3]));
                any = true;
            }
        }
        if any {
            rects.push(bbox);
        }
    }
    rects
}

fn finite_bbox(bbox: [f64; 4]) -> bool {
    bbox.iter().all(|value| value.is_finite())
}

fn normalized_x(bbox: [f64; 4]) -> (f64, f64) {
    (bbox[0].min(bbox[2]), bbox[0].max(bbox[2]))
}

fn normalized_y(bbox: [f64; 4]) -> (f64, f64) {
    (bbox[1].min(bbox[3]), bbox[1].max(bbox[3]))
}

fn bbox_contains(bbox: [f64; 4], point: [f64; 2]) -> bool {
    if !finite_bbox(bbox) {
        return false;
    }
    let (x0, x1) = normalized_x(bbox);
    let (y0, y1) = normalized_y(bbox);
    point[0] >= x0 && point[0] <= x1 && point[1] >= y0 && point[1] <= y1
}

/// Distance from `value` to the interval `[lo, hi]` (zero when inside).
fn interval_gap(lo: f64, hi: f64, value: f64) -> f64 {
    if value < lo {
        lo - value
    } else if value > hi {
        value - hi
    } else {
        0.0
    }
}

/// Lexicographic hit-test rank: `(primary gap, secondary center distance,
/// index)`. Smaller ranks win.
type HitRank = (f64, f64, usize);

/// Candidate line during nearest-glyph hit testing.
struct LineCandidate<'a> {
    rank: HitRank,
    entries: Vec<(usize, &'a PdfGlyph)>,
}

/// True when `candidate` sorts before `current` lexicographically by
/// `(primary, secondary, index)`, using total float ordering.
fn closer(candidate: HitRank, current: HitRank) -> bool {
    match candidate.0.total_cmp(&current.0) {
        Ordering::Less => true,
        Ordering::Greater => false,
        Ordering::Equal => match candidate.1.total_cmp(&current.1) {
            Ordering::Less => true,
            Ordering::Greater => false,
            Ordering::Equal => candidate.2 < current.2,
        },
    }
}

/// Glyph whose displayed bbox contains `point_display_pt`, if any. Unlike
/// [`glyph_at`] this never falls back to the nearest glyph.
pub fn glyph_containing(layer: &TextLayer, point_display_pt: [f64; 2]) -> Option<SelectionPoint> {
    if !point_display_pt.iter().all(|value| value.is_finite()) {
        return None;
    }
    for (line_index, glyphs) in glyphs_by_line(&layer.text) {
        for (glyph_index, glyph) in glyphs.iter().enumerate() {
            if bbox_contains(glyph.bbox, point_display_pt) {
                return Some(SelectionPoint {
                    line: line_index,
                    glyph: glyph_index,
                });
            }
        }
    }
    None
}

/// Hit-test `point_display_pt` against a text layer: returns the glyph whose
/// bbox contains the point, otherwise the nearest glyph by line first and
/// horizontal position second, clamping to the edge glyph when the pointer is
/// between glyphs or on whitespace. Returns `None` when the layer has no glyph
/// with a finite bbox.
pub fn glyph_at(layer: &TextLayer, point_display_pt: [f64; 2]) -> Option<SelectionPoint> {
    if !point_display_pt.iter().all(|value| value.is_finite()) {
        return None;
    }
    if let Some(hit) = glyph_containing(layer, point_display_pt) {
        return Some(hit);
    }

    // Pick the nearest line by vertical distance (ties: closer line center,
    // then earlier line).
    let mut best_line: Option<LineCandidate<'_>> = None;
    for (line_index, glyphs) in glyphs_by_line(&layer.text) {
        let entries: Vec<(usize, &PdfGlyph)> = glyphs
            .iter()
            .enumerate()
            .filter(|(_, glyph)| finite_bbox(glyph.bbox))
            .map(|(index, glyph)| (index, *glyph))
            .collect();
        if entries.is_empty() {
            continue;
        }
        let mut y0 = f64::INFINITY;
        let mut y1 = f64::NEG_INFINITY;
        for (_, glyph) in &entries {
            let (top, bottom) = normalized_y(glyph.bbox);
            y0 = y0.min(top);
            y1 = y1.max(bottom);
        }
        let gap = interval_gap(y0, y1, point_display_pt[1]);
        let center_dy = ((y0 + y1) * 0.5 - point_display_pt[1]).abs();
        let rank: HitRank = (gap, center_dy, line_index);
        let better = best_line
            .as_ref()
            .is_none_or(|candidate| closer(rank, candidate.rank));
        if better {
            best_line = Some(LineCandidate { rank, entries });
        }
    }
    let LineCandidate { rank, entries } = best_line?;
    let line_index = rank.2;

    // Within the chosen line pick the glyph nearest horizontally (ties: closer
    // center, then earlier glyph).
    let mut best_glyph: Option<(HitRank, usize)> = None;
    for &(glyph_index, glyph) in &entries {
        let (x0, x1) = normalized_x(glyph.bbox);
        let gap = interval_gap(x0, x1, point_display_pt[0]);
        let center_dx = ((x0 + x1) * 0.5 - point_display_pt[0]).abs();
        let rank: HitRank = (gap, center_dx, glyph_index);
        let better = best_glyph
            .as_ref()
            .is_none_or(|(best_rank, _)| closer(rank, *best_rank));
        if better {
            best_glyph = Some((rank, glyph_index));
        }
    }
    let (_, glyph) = best_glyph?;
    Some(SelectionPoint {
        line: line_index,
        glyph,
    })
}

/// One search match: the session page index plus its bbox in displayed page
/// coordinates at the rotation the search ran with.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchHit {
    pub page_index: usize,
    pub bbox: [f64; 4],
}

/// Search query, hits and active-match cursor across the document.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchState {
    pub query: String,
    pub matches: Vec<SearchHit>,
    pub active: Option<usize>,
}

impl SearchState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the hits for `query`. The active match is reset to the first
    /// hit, or `None` when there are no hits.
    pub fn set_results(&mut self, query: String, matches: Vec<SearchHit>) {
        self.query = query;
        self.matches = matches;
        self.active = if self.matches.is_empty() {
            None
        } else {
            Some(0)
        };
    }

    /// Move to the next hit, wrapping around. Selects the first hit when there
    /// is no valid active match. Returns the new active index, or `None` when
    /// there are no matches.
    // Named `next` by the public interface contract, not as an `Iterator`.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<usize> {
        let len = self.matches.len();
        if len == 0 {
            self.active = None;
            return None;
        }
        let index = match self.active {
            Some(current) if current < len => (current + 1) % len,
            _ => 0,
        };
        self.active = Some(index);
        Some(index)
    }

    /// Move to the previous hit, wrapping around. When there is no active
    /// match this wraps backwards onto the last hit. Returns the new active
    /// index, or `None` when there are no matches.
    pub fn prev(&mut self) -> Option<usize> {
        let len = self.matches.len();
        if len == 0 {
            self.active = None;
            return None;
        }
        let index = match self.active {
            Some(current) if current < len => (current + len - 1) % len,
            _ => len - 1,
        };
        self.active = Some(index);
        Some(index)
    }

    /// Clear the query, hits and active match.
    pub fn clear(&mut self) {
        self.query.clear();
        self.matches.clear();
        self.active = None;
    }
}
