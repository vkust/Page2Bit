//! Rectangular region tool state and screen ↔ displayed-page coordinate
//! mapping.
//!
//! A region selection is stored in *displayed page coordinates* (pt, from the
//! top-left of the page after the effective rotation). The app clears the
//! selection whenever the effective rotation, zoom/fit, page set or active tab
//! changes, so the stored rectangle always describes the crop the user saw.

use egui::{Pos2, Rect};
use page2bit_core::page_set::PageId;

use crate::view::{glyph_rect_screen, screen_to_display};

/// Default DPI for copying/recognizing a region image.
pub const DEFAULT_REGION_DPI: f32 = 144.0;
/// Inclusive DPI bounds accepted by region save/export dialogs.
pub const MIN_EXPORT_DPI: f32 = 72.0;
pub const MAX_EXPORT_DPI: f32 = 600.0;
/// Minimum drag extent in screen points before a drag becomes a region.
pub const MIN_REGION_DRAG_PX: f32 = 2.0;

/// In-progress marquee drag on one page.
#[derive(Clone, Debug, PartialEq)]
pub struct RegionDrag {
    pub page_index: usize,
    pub page_id: PageId,
    pub start_screen: Pos2,
}

/// Completed rectangular selection in displayed page coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct RegionSelection {
    pub page_index: usize,
    pub page_id: PageId,
    /// `[x0, y0, x1, y1]` in displayed page points for the effective rotation.
    pub rect_display_pt: [f64; 4],
    /// DPI used for the last default render (144 unless changed by save).
    pub dpi: f32,
}

/// Toolbar state for the «Рамка» tool.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RegionTool {
    pub active: bool,
    pub drag: Option<RegionDrag>,
    pub selection: Option<RegionSelection>,
}

impl RegionTool {
    /// Turn the tool on with a clean selection state.
    pub fn activate(&mut self) {
        self.active = true;
        self.drag = None;
        self.selection = None;
    }

    /// Turn the tool off and cancel any selection/drag.
    pub fn deactivate(&mut self) {
        self.active = false;
        self.drag = None;
        self.selection = None;
    }

    /// Drop the current drag and selection but keep the tool active.
    pub fn clear_selection(&mut self) {
        self.drag = None;
        self.selection = None;
    }
}

/// Convert a screen-space drag on a displayed page into a normalized,
/// page-clamped rectangle in displayed page points.
///
/// Returns `None` when the drag is smaller than 2 screen points on either
/// axis, when the zoom is invalid, or when clamping leaves an empty rectangle.
pub fn region_to_display_rect(
    page_origin: Pos2,
    zoom: f32,
    displayed_size_pt: [f64; 2],
    drag_start: Pos2,
    drag_end: Pos2,
) -> Option<[f64; 4]> {
    if !zoom.is_finite() || zoom <= 0.0 {
        return None;
    }
    if !displayed_size_pt
        .iter()
        .all(|value| value.is_finite() && *value > 0.0)
    {
        return None;
    }
    if !drag_start.x.is_finite()
        || !drag_start.y.is_finite()
        || !drag_end.x.is_finite()
        || !drag_end.y.is_finite()
    {
        return None;
    }
    if (drag_end.x - drag_start.x).abs() < MIN_REGION_DRAG_PX
        || (drag_end.y - drag_start.y).abs() < MIN_REGION_DRAG_PX
    {
        return None;
    }
    let a = screen_to_display(page_origin, zoom, drag_start);
    let b = screen_to_display(page_origin, zoom, drag_end);
    let width = displayed_size_pt[0];
    let height = displayed_size_pt[1];
    let x0 = a[0].min(b[0]).clamp(0.0, width);
    let x1 = a[0].max(b[0]).clamp(0.0, width);
    let y0 = a[1].min(b[1]).clamp(0.0, height);
    let y1 = a[1].max(b[1]).clamp(0.0, height);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some([x0, y0, x1, y1])
}

/// Screen/canvas rectangle for a region in displayed page points, used for
/// the selection overlay and drag preview. Non-finite rects map to
/// [`Rect::NOTHING`].
pub fn region_screen_rect(page_origin: Pos2, zoom: f32, rect_display_pt: [f64; 4]) -> Rect {
    glyph_rect_screen(page_origin, zoom, rect_display_pt)
}
