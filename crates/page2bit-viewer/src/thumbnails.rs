//! Thumbnail sidebar geometry, cache keys and drag-reorder math.
//!
//! Painting lives in the binary's app module; the pure helpers here are shared
//! with unit tests so thumbnail sizing and reorder drop targets stay exact.

use page2bit_core::page_set::PageId;

use crate::cache::CacheKey;
use crate::view::displayed_size_pt;

/// Rendered thumbnail height requested from the PDF worker.
pub const THUMBNAIL_HEIGHT_PX: u32 = 160;
/// Separate byte budget for thumbnail textures (64 MiB).
pub const THUMBNAIL_CACHE_BUDGET_BYTES: usize = 64 * 1024 * 1024;
/// Height of the image area of one thumbnail row.
pub const THUMBNAIL_IMAGE_BOX_HEIGHT: f32 = 160.0;
/// Height of the page-number label under the thumbnail image.
pub const THUMBNAIL_LABEL_HEIGHT: f32 = 24.0;
/// Total height of one virtualized thumbnail row.
pub const THUMBNAIL_CELL_HEIGHT: f32 = THUMBNAIL_IMAGE_BOX_HEIGHT + THUMBNAIL_LABEL_HEIGHT;

/// Cache key for a page thumbnail at the page's absolute rotation.
pub fn thumbnail_cache_key(page_id: PageId, rotation: i32) -> CacheKey {
    CacheKey::Thumbnail {
        page_id,
        rotation: rotation.rem_euclid(360),
    }
}

/// Size in screen points of a thumbnail for a page of `base_pt` (unrotated)
/// at `rotation`, fitted inside `max_w × max_h` while preserving aspect ratio.
/// Returns `[0.0, 0.0]` for degenerate inputs.
pub fn fit_thumbnail_size(base_pt: [f64; 2], rotation: i32, max_w: f32, max_h: f32) -> [f32; 2] {
    if !max_w.is_finite() || !max_h.is_finite() || max_w <= 0.0 || max_h <= 0.0 {
        return [0.0, 0.0];
    }
    let displayed = displayed_size_pt(base_pt, rotation);
    let width = displayed[0];
    let height = displayed[1];
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return [0.0, 0.0];
    }
    let scale = (f64::from(max_w) / width).min(f64::from(max_h) / height);
    [(width * scale) as f32, (height * scale) as f32]
}

/// Final `PageSet::move_page` destination for dropping page `from` into the
/// insertion `gap` (`0..=len`, where `gap == i` means before page `i` and
/// `gap == i + 1` means after page `i`). Returns `None` for invalid indices or
/// a drop that would not change the order.
pub fn reorder_destination(from: usize, gap: usize, len: usize) -> Option<usize> {
    if len == 0 || from >= len {
        return None;
    }
    let gap = gap.min(len);
    let to = if gap > from { gap - 1 } else { gap };
    let to = to.min(len - 1);
    if to == from {
        None
    } else {
        Some(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_key_normalizes_rotation() {
        let id = PageId(7);
        assert_eq!(
            thumbnail_cache_key(id, -90),
            CacheKey::Thumbnail {
                page_id: id,
                rotation: 270
            }
        );
        assert_eq!(
            thumbnail_cache_key(id, 450),
            CacheKey::Thumbnail {
                page_id: id,
                rotation: 90
            }
        );
    }

    #[test]
    fn fit_thumbnail_size_preserves_aspect_inside_box() {
        // A4 portrait in a tall box: height-limited.
        let [w, h] = fit_thumbnail_size([595.28, 841.89], 0, 150.0, 160.0);
        assert!((h - 160.0).abs() < 0.01, "h={h}");
        assert!(
            (w - 150.0_f32.min(160.0 * 595.28 / 841.89)).abs() < 0.1,
            "w={w}"
        );

        // Landscape rotates to portrait; rotation 90 swaps the base size.
        let [w90, h90] = fit_thumbnail_size([841.89, 595.28], 90, 150.0, 160.0);
        assert!((h90 - 160.0).abs() < 0.01, "h90={h90}");
        assert!(w90 < 150.0);

        // Wide page in a narrow box: width-limited.
        let [ww, wh] = fit_thumbnail_size([800.0, 200.0], 0, 100.0, 160.0);
        assert!((ww - 100.0).abs() < 0.01, "ww={ww}");
        assert!((wh - 25.0).abs() < 0.01, "wh={wh}");

        // Degenerate inputs never produce NaN/inf or negative sizes.
        assert_eq!(
            fit_thumbnail_size([595.28, 841.89], 0, 0.0, 160.0),
            [0.0, 0.0]
        );
        assert_eq!(
            fit_thumbnail_size([0.0, 841.89], 0, 150.0, 160.0),
            [0.0, 0.0]
        );
        assert_eq!(
            fit_thumbnail_size([f64::NAN, 841.89], 0, 150.0, 160.0),
            [0.0, 0.0]
        );
        assert_eq!(
            fit_thumbnail_size([595.28, 841.89], 0, f32::NAN, 160.0),
            [0.0, 0.0]
        );
    }

    #[test]
    fn reorder_destination_maps_gaps_to_final_indices() {
        // [A,B,C]: drop A (0) below B (gap 2) -> final index 1.
        assert_eq!(reorder_destination(0, 2, 3), Some(1));
        // Drop C (2) above A (gap 0) -> final index 0.
        assert_eq!(reorder_destination(2, 0, 3), Some(0));
        // Drop B (1) below C (gap 3) -> final index 2.
        assert_eq!(reorder_destination(1, 3, 3), Some(2));
        // Drop B (1) above A (gap 0) -> final index 0.
        assert_eq!(reorder_destination(1, 0, 3), Some(0));
        // Moving into the gap right before/after itself is a no-op.
        assert_eq!(reorder_destination(1, 1, 3), None);
        assert_eq!(reorder_destination(1, 2, 3), None);
        // Moving between pages without crossing the dragged one is still a move.
        assert_eq!(reorder_destination(0, 1, 3), None);
        assert_eq!(reorder_destination(1, 1, 4), None);
        assert_eq!(reorder_destination(1, 2, 4), None);
        assert_eq!(reorder_destination(0, 3, 4), Some(2));
        // Invalid from/len and oversized gaps are rejected/clamped safely.
        assert_eq!(reorder_destination(3, 0, 3), None);
        assert_eq!(reorder_destination(0, 0, 0), None);
        assert_eq!(reorder_destination(1, usize::MAX, 3), Some(2));
        assert_eq!(reorder_destination(2, usize::MAX, 3), None);
    }
}
