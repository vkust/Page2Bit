//! View math for the continuous page canvas.
//!
//! Coordinates:
//! - *displayed page coordinates* are points from the top-left of the page as
//!   displayed after the effective rotation (`page.rotation + view_rotation`).
//! - *canvas coordinates* are egui points inside the scrollable canvas; one
//!   zoom unit maps one PDF point to `PIXELS_PER_POINT` canvas points.
//! - *screen coordinates* equal canvas coordinates plus the canvas origin.

use std::ops::Range;

use egui::{pos2, Pos2, Rect};

/// Canvas points per PDF point at zoom 1.0 (96 dpi vs 72 dpi).
pub const PIXELS_PER_POINT: f32 = 96.0 / 72.0;
pub const MIN_ZOOM: f32 = 0.25;
pub const MAX_ZOOM: f32 = 4.0;
/// Vertical gap between consecutive pages on the canvas.
pub const PAGE_GAP_PX: f32 = 16.0;
const TOP_MARGIN_PX: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FitMode {
    Manual,
    Width,
    Page,
}

/// Per-tab view settings.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewState {
    pub zoom: f32,
    pub fit: FitMode,
    pub scroll_y: f32,
    pub view_rotation: i32,
    pub current_page: usize,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            fit: FitMode::Width,
            scroll_y: 0.0,
            view_rotation: 0,
            current_page: 0,
        }
    }
}

/// Clamp a manual zoom to the supported range. Non-finite or non-positive
/// values fall back to 1.0 so a broken zoom never reaches the renderer.
pub fn clamp_zoom(zoom: f32) -> f32 {
    if !zoom.is_finite() || zoom <= 0.0 {
        1.0
    } else {
        zoom.clamp(MIN_ZOOM, MAX_ZOOM)
    }
}

fn fit_clamp(raw: f32) -> f32 {
    if raw.is_finite() {
        raw.clamp(MIN_ZOOM, MAX_ZOOM)
    } else {
        MIN_ZOOM
    }
}

/// Effective clockwise rotation of a page in the current view (0/90/180/270).
/// Inputs are multiples of 90; anything else is rounded to the nearest quarter
/// turn so the result always satisfies the rotation contract.
pub fn effective_rotation(page_rotation: i32, view_rotation: i32) -> i32 {
    let sum = (i64::from(page_rotation) + i64::from(view_rotation)).rem_euclid(360);
    let snapped = ((sum + 45) / 90 * 90) % 360;
    snapped as i32
}

/// Size of a page in points after applying a clockwise rotation.
pub fn displayed_size_pt(base_size_pt: [f64; 2], rotation_deg: i32) -> [f64; 2] {
    match rotation_deg.rem_euclid(360) {
        90 | 270 => [base_size_pt[1], base_size_pt[0]],
        _ => base_size_pt,
    }
}

/// Displayed page size in canvas points (`px`) at `zoom`.
pub fn displayed_page_size_px(base_size_pt: [f64; 2], zoom: f32, rotation_deg: i32) -> [f32; 2] {
    let size = displayed_size_pt(base_size_pt, rotation_deg);
    let factor = f64::from(zoom) * f64::from(PIXELS_PER_POINT);
    [(size[0] * factor) as f32, (size[1] * factor) as f32]
}

/// Zoom that fits a page into the viewport for the given fit mode.
pub fn fit_zoom(
    base_size_pt: [f64; 2],
    viewport_px: [f32; 2],
    rotation_deg: i32,
    fit: FitMode,
    manual_zoom: f32,
) -> f32 {
    let size = displayed_size_pt(base_size_pt, rotation_deg);
    let width_px = (size[0] * f64::from(PIXELS_PER_POINT)) as f32;
    let height_px = (size[1] * f64::from(PIXELS_PER_POINT)) as f32;
    let width_fit = || -> f32 {
        if width_px > 0.0 {
            (viewport_px[0] - PAGE_GAP_PX) / width_px
        } else {
            MIN_ZOOM
        }
    };
    let height_fit = || -> f32 {
        if height_px > 0.0 {
            (viewport_px[1] - PAGE_GAP_PX) / height_px
        } else {
            MIN_ZOOM
        }
    };
    match fit {
        FitMode::Manual => clamp_zoom(manual_zoom),
        FitMode::Width => fit_clamp(width_fit()),
        FitMode::Page => fit_clamp(width_fit().min(height_fit())),
    }
}

/// Map a point in displayed page coordinates (pt) to screen/canvas points.
pub fn display_to_screen(page_origin: Pos2, zoom: f32, point_display_pt: [f64; 2]) -> Pos2 {
    let scale = f64::from(zoom) * f64::from(PIXELS_PER_POINT);
    Pos2::new(
        page_origin.x + (point_display_pt[0] * scale) as f32,
        page_origin.y + (point_display_pt[1] * scale) as f32,
    )
}

/// Inverse of [`display_to_screen`].
pub fn screen_to_display(page_origin: Pos2, zoom: f32, point_screen: Pos2) -> [f64; 2] {
    let scale = f64::from(zoom) * f64::from(PIXELS_PER_POINT);
    [
        (f64::from(point_screen.x) - f64::from(page_origin.x)) / scale,
        (f64::from(point_screen.y) - f64::from(page_origin.y)) / scale,
    ]
}

/// Screen/canvas rectangle for a glyph or search bbox in displayed page
/// coordinates (pt). `bbox_display_pt` is `[x0, y0, x1, y1]`; corners in any
/// order are normalized so the result is always a well-formed rect. Non-finite
/// boxes map to [`Rect::NOTHING`].
pub fn glyph_rect_screen(page_origin: Pos2, zoom: f32, bbox_display_pt: [f64; 4]) -> Rect {
    if !bbox_display_pt.iter().all(|value| value.is_finite()) {
        return Rect::NOTHING;
    }
    let min_pt = [
        bbox_display_pt[0].min(bbox_display_pt[2]),
        bbox_display_pt[1].min(bbox_display_pt[3]),
    ];
    let max_pt = [
        bbox_display_pt[0].max(bbox_display_pt[2]),
        bbox_display_pt[1].max(bbox_display_pt[3]),
    ];
    let min = display_to_screen(page_origin, zoom, min_pt);
    let max = display_to_screen(page_origin, zoom, max_pt);
    let normalized_min = pos2(min.x.min(max.x), min.y.min(max.y));
    let normalized_max = pos2(min.x.max(max.x), min.y.max(max.y));
    if !normalized_min.x.is_finite()
        || !normalized_min.y.is_finite()
        || !normalized_max.x.is_finite()
        || !normalized_max.y.is_finite()
    {
        return Rect::NOTHING;
    }
    Rect::from_min_max(normalized_min, normalized_max)
}

/// Positions and sizes of all pages in the vertical canvas.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageLayout {
    pub origins: Vec<Pos2>,
    pub sizes_px: Vec<[f32; 2]>,
    pub total_height: f32,
}

/// Stack pages vertically with [`PAGE_GAP_PX`] gaps, starting at y = 8 and
/// horizontally centered in the viewport.
pub fn page_layout(
    base_sizes_pt: &[[f64; 2]],
    rotations_deg: &[i32],
    zoom: f32,
    viewport_width_px: f32,
) -> PageLayout {
    let count = base_sizes_pt.len();
    let mut origins = Vec::with_capacity(count);
    let mut sizes_px = Vec::with_capacity(count);
    let mut y = TOP_MARGIN_PX;
    for (index, base) in base_sizes_pt.iter().enumerate() {
        let rotation = rotations_deg.get(index).copied().unwrap_or(0);
        let size = displayed_page_size_px(*base, zoom, rotation);
        let x = if viewport_width_px.is_finite() {
            ((viewport_width_px - size[0]) / 2.0).max(0.0)
        } else {
            0.0
        };
        origins.push(pos2(x, y));
        sizes_px.push(size);
        let height = if size[1].is_finite() && size[1] > 0.0 {
            size[1]
        } else {
            0.0
        };
        y += height + PAGE_GAP_PX;
    }
    let total_height = if count == 0 { 0.0 } else { y };
    PageLayout {
        origins,
        sizes_px,
        total_height,
    }
}

/// Indices of pages intersecting the vertical viewport
/// `[scroll_y, scroll_y + viewport_height]`; touching edges count as visible.
/// The returned range is contiguous and clamped to valid indices (`start <=
/// end <= page_count`).
pub fn visible_page_range(
    layout: &PageLayout,
    scroll_y: f32,
    viewport_height: f32,
) -> Range<usize> {
    let count = layout.origins.len().min(layout.sizes_px.len());
    if count == 0 || !scroll_y.is_finite() || !viewport_height.is_finite() || viewport_height <= 0.0
    {
        return 0..0;
    }
    let view_top = scroll_y;
    let view_bottom = scroll_y + viewport_height;
    let mut first: Option<usize> = None;
    let mut last = 0usize;
    for index in 0..count {
        let top = layout.origins[index].y;
        let bottom = top + layout.sizes_px[index][1];
        if bottom >= view_top && top <= view_bottom {
            if first.is_none() {
                first = Some(index);
            }
            last = index;
        }
    }
    if let Some(start) = first {
        return start..(last + 1);
    }
    // No intersecting page: return an empty range at the insertion point.
    let mut insert = 0usize;
    for index in 0..count {
        let bottom = layout.origins[index].y + layout.sizes_px[index][1];
        if bottom >= view_top {
            break;
        }
        insert = index + 1;
    }
    insert..insert
}

/// Page containing the vertical center of the viewport, clamped to valid
/// page indices.
pub fn current_page_at(layout: &PageLayout, scroll_y: f32, viewport_height: f32) -> usize {
    let count = layout.origins.len().min(layout.sizes_px.len());
    if count == 0 {
        return 0;
    }
    let probe = scroll_y + viewport_height.max(0.0) * 0.5;
    if !probe.is_finite() {
        return 0;
    }
    for index in 0..count {
        let bottom = layout.origins[index].y + layout.sizes_px[index][1];
        if bottom >= probe {
            return index;
        }
    }
    count - 1
}
