use egui::pos2;
use page2bit_core::page_set::{PageId, PageRef, SourceId};
use page2bit_core::pdf_view::{PageText, PdfGlyph};
use page2bit_viewer::cache::{TextCacheKey, TextLayerCache};
use page2bit_viewer::text_layer::{
    glyph_at, glyph_containing, selection_rects, selection_text, SearchHit, SearchState,
    SelectionPoint, TextLayer, TextSelection,
};
use page2bit_viewer::view::glyph_rect_screen;

fn glyph(text: &str, x0: f64, y0: f64, x1: f64, y1: f64, line: usize) -> PdfGlyph {
    PdfGlyph {
        text: text.to_string(),
        bbox: [x0, y0, x1, y1],
        line,
    }
}

/// Lay out `text` as 10pt-wide glyphs on one line starting at `(x, y)`.
fn line_glyphs(line: usize, text: &str, x: f64, y: f64) -> Vec<PdfGlyph> {
    text.chars()
        .enumerate()
        .map(|(index, ch)| {
            let gx = x + index as f64 * 10.0;
            glyph(&ch.to_string(), gx, y, gx + 10.0, y + 10.0, line)
        })
        .collect()
}

fn sample_text() -> PageText {
    let mut glyphs = Vec::new();
    glyphs.extend(line_glyphs(0, "Hello", 10.0, 10.0));
    glyphs.extend(line_glyphs(1, "world", 10.0, 30.0));
    glyphs.extend(line_glyphs(2, "!x", 10.0, 50.0));
    PageText {
        text: "Hello\nworld\n!x".to_string(),
        glyphs,
    }
}

fn layer_with(text: PageText) -> TextLayer {
    TextLayer {
        page_ref: PageRef {
            id: PageId(7),
            source: SourceId(1),
            index: 0,
            rotation: 0,
        },
        text,
    }
}

fn sample_layer() -> TextLayer {
    layer_with(sample_text())
}

fn point(line: usize, glyph: usize) -> SelectionPoint {
    SelectionPoint { line, glyph }
}

fn sel(anchor: Option<SelectionPoint>, focus: Option<SelectionPoint>) -> TextSelection {
    TextSelection { anchor, focus }
}

#[test]
fn drag_from_middle_of_line_1_to_line_2_selects_substring_with_newline() {
    let layer = sample_layer();
    // 'r' (line 1, glyph 2) through 'x' (line 2, glyph 1) inclusive.
    let selection = sel(Some(point(1, 2)), Some(point(2, 1)));
    assert_eq!(selection_text(&layer, &selection), "rld\n!x");
}

#[test]
fn selection_across_all_three_lines_includes_endpoints() {
    let layer = sample_layer();
    let selection = sel(Some(point(0, 0)), Some(point(2, 1)));
    assert_eq!(selection_text(&layer, &selection), "Hello\nworld\n!x");
    let selection = sel(Some(point(0, 1)), Some(point(1, 3)));
    assert_eq!(selection_text(&layer, &selection), "ello\nworl");
}

#[test]
fn reverse_drag_produces_the_same_text() {
    let layer = sample_layer();
    let forward = sel(Some(point(1, 2)), Some(point(2, 1)));
    let backward = sel(Some(point(2, 1)), Some(point(1, 2)));
    assert_eq!(selection_text(&layer, &backward), "rld\n!x");
    assert_eq!(
        selection_text(&layer, &backward),
        selection_text(&layer, &forward)
    );

    let across_backward = sel(Some(point(2, 1)), Some(point(0, 0)));
    assert_eq!(selection_text(&layer, &across_backward), "Hello\nworld\n!x");

    // Reverse within one line: 'o' (line 1, glyph 4) back to 'r' (glyph 2).
    let same_line = sel(Some(point(1, 4)), Some(point(1, 2)));
    assert_eq!(selection_text(&layer, &same_line), "rld");
}

#[test]
fn start_equal_to_end_selects_exactly_one_glyph() {
    let layer = sample_layer();
    assert_eq!(
        selection_text(&layer, &sel(Some(point(0, 1)), Some(point(0, 1)))),
        "e"
    );
    assert_eq!(
        selection_text(&layer, &sel(Some(point(2, 0)), Some(point(2, 0)))),
        "!"
    );
}

#[test]
fn empty_or_incomplete_selection_returns_empty_string() {
    let layer = sample_layer();
    assert_eq!(selection_text(&layer, &TextSelection::default()), "");
    assert_eq!(selection_text(&layer, &sel(Some(point(0, 0)), None)), "");
    assert_eq!(selection_text(&layer, &sel(None, Some(point(0, 0)))), "");
    assert_eq!(
        selection_text(
            &layer_with(PageText::default()),
            &sel(Some(point(0, 0)), Some(point(0, 0)))
        ),
        ""
    );
}

#[test]
fn full_lines_and_partial_first_and_last_lines() {
    let layer = sample_layer();
    // Partial first line, full last line.
    assert_eq!(
        selection_text(&layer, &sel(Some(point(0, 2)), Some(point(1, 4)))),
        "llo\nworld"
    );
    // Full first line, partial last line.
    assert_eq!(
        selection_text(&layer, &sel(Some(point(0, 0)), Some(point(1, 1)))),
        "Hello\nwo"
    );
    // Whole line in the middle.
    assert_eq!(
        selection_text(&layer, &sel(Some(point(1, 0)), Some(point(1, 4)))),
        "world"
    );
}

#[test]
fn out_of_range_indices_and_lines_are_clamped_or_ignored() {
    let layer = sample_layer();
    // Glyph index past the end of the line clamps to the last glyph.
    assert_eq!(
        selection_text(&layer, &sel(Some(point(0, 3)), Some(point(0, 99)))),
        "lo"
    );
    assert_eq!(
        selection_text(&layer, &sel(Some(point(0, 99)), Some(point(0, 99)))),
        "o"
    );
    // Lines beyond the text produce an empty string.
    assert_eq!(
        selection_text(&layer, &sel(Some(point(9, 0)), Some(point(10, 0)))),
        ""
    );
    // An end line beyond the text makes every remaining line a full line.
    assert_eq!(
        selection_text(&layer, &sel(Some(point(1, 0)), Some(point(99, 0)))),
        "world\n!x"
    );
    // Out-of-range anchor glyph clamps, so a reversed selection still works.
    assert_eq!(
        selection_text(&layer, &sel(Some(point(0, 99)), Some(point(0, 1)))),
        "ello"
    );
}

#[test]
fn lines_without_glyphs_are_skipped_without_extra_newlines() {
    let mut glyphs = line_glyphs(0, "Hello", 10.0, 10.0);
    glyphs.extend(line_glyphs(2, "!x", 10.0, 50.0));
    let layer = layer_with(PageText {
        text: "Hello\n!x".to_string(),
        glyphs,
    });
    assert_eq!(
        selection_text(&layer, &sel(Some(point(0, 0)), Some(point(2, 1)))),
        "Hello\n!x"
    );
    // Starting on a non-existent line still selects later lines.
    assert_eq!(
        selection_text(&layer, &sel(Some(point(1, 0)), Some(point(2, 1)))),
        "!x"
    );
}

#[test]
fn spaces_inside_and_at_edges_of_selected_glyphs_are_preserved() {
    let mut glyphs = line_glyphs(0, "a b", 10.0, 10.0);
    glyphs.extend(line_glyphs(1, " c", 10.0, 30.0));
    let layer = layer_with(PageText {
        text: "a b\n c".to_string(),
        glyphs,
    });
    assert_eq!(
        selection_text(&layer, &sel(Some(point(0, 0)), Some(point(0, 2)))),
        "a b"
    );
    // Only the space glyph.
    assert_eq!(
        selection_text(&layer, &sel(Some(point(0, 1)), Some(point(0, 1)))),
        " "
    );
    // Leading space of the second line and trailing space of the first.
    assert_eq!(
        selection_text(&layer, &sel(Some(point(0, 2)), Some(point(1, 1)))),
        "b\n c"
    );
    // Selection that begins on a space keeps it.
    assert_eq!(
        selection_text(&layer, &sel(Some(point(1, 0)), Some(point(1, 0)))),
        " "
    );
}

#[test]
fn glyph_hit_testing_prefers_containing_glyph_then_nearest_line_and_x() {
    let layer = sample_layer();
    // Inside 'r' on line 1: x 30..40, y 30..40.
    assert_eq!(glyph_containing(&layer, [35.0, 35.0]), Some(point(1, 2)));
    assert_eq!(glyph_at(&layer, [35.0, 35.0]), Some(point(1, 2)));

    // Gap between glyphs / outside the glyph boxes falls back to the nearest
    // glyph: left of the first glyph of line 0.
    assert_eq!(glyph_containing(&layer, [0.0, 15.0]), None);
    assert_eq!(glyph_at(&layer, [0.0, 15.0]), Some(point(0, 0)));

    // Right of the last glyph of line 1.
    assert_eq!(glyph_at(&layer, [200.0, 35.0]), Some(point(1, 4)));

    // Between line 1 (y up to 40) and line 2 (y from 50): closer to line 2.
    assert_eq!(glyph_at(&layer, [5.0, 46.0]), Some(point(2, 0)));

    // Below everything: last line, nearest x (right of both glyphs).
    assert_eq!(glyph_at(&layer, [100.0, 200.0]), Some(point(2, 1)));
    // Above everything: first line, nearest x (left of all glyphs).
    assert_eq!(glyph_at(&layer, [0.0, -50.0]), Some(point(0, 0)));

    // Empty layer has no hit.
    assert_eq!(glyph_at(&layer_with(PageText::default()), [0.0, 0.0]), None);
    assert_eq!(
        glyph_containing(&layer_with(PageText::default()), [0.0, 0.0]),
        None
    );
}

#[test]
fn selection_rects_merges_selected_glyphs_per_line() {
    let layer = sample_layer();
    let rects = selection_rects(&layer, &sel(Some(point(1, 2)), Some(point(2, 1))));
    assert_eq!(
        rects,
        vec![[30.0, 30.0, 60.0, 40.0], [10.0, 50.0, 30.0, 60.0]]
    );

    let none = selection_rects(&layer, &TextSelection::default());
    assert!(none.is_empty());
}

#[test]
fn search_state_wraps_next_and_prev_and_resets_on_new_results() {
    let hits = vec![
        SearchHit {
            page_index: 0,
            bbox: [1.0, 2.0, 3.0, 4.0],
        },
        SearchHit {
            page_index: 1,
            bbox: [5.0, 6.0, 7.0, 8.0],
        },
        SearchHit {
            page_index: 2,
            bbox: [9.0, 10.0, 11.0, 12.0],
        },
    ];
    let mut state = SearchState::new();
    assert_eq!(state.query, "");
    assert!(state.matches.is_empty());
    assert_eq!(state.active, None);
    assert_eq!(state.next(), None);
    assert_eq!(state.prev(), None);

    state.set_results("abc".to_string(), hits.clone());
    assert_eq!(state.query, "abc");
    assert_eq!(state.matches, hits);
    assert_eq!(state.active, Some(0));

    assert_eq!(state.next(), Some(1));
    assert_eq!(state.active, Some(1));
    assert_eq!(state.next(), Some(2));
    assert_eq!(state.next(), Some(0));
    assert_eq!(state.active, Some(0));

    assert_eq!(state.prev(), Some(2));
    assert_eq!(state.active, Some(2));
    assert_eq!(state.prev(), Some(1));
    assert_eq!(state.prev(), Some(0));
    assert_eq!(state.prev(), Some(2));

    // A new result set resets the active match to the first hit.
    state.set_results("new".to_string(), hits[..2].to_vec());
    assert_eq!(state.query, "new");
    assert_eq!(state.active, Some(0));
    state.next();
    assert_eq!(state.active, Some(1));
    state.set_results("new".to_string(), hits[..2].to_vec());
    assert_eq!(state.active, Some(0));

    // Empty results clear the active match.
    state.set_results("none".to_string(), Vec::new());
    assert_eq!(state.query, "none");
    assert!(state.matches.is_empty());
    assert_eq!(state.active, None);
    assert_eq!(state.next(), None);
    assert_eq!(state.prev(), None);

    state.set_results("again".to_string(), hits.clone());
    assert_eq!(state.active, Some(0));
    state.clear();
    assert_eq!(state.query, "");
    assert!(state.matches.is_empty());
    assert_eq!(state.active, None);
    assert_eq!(state.next(), None);
    assert_eq!(state.prev(), None);
}

#[test]
fn text_layer_cache_keys_by_page_and_rotation_and_evicts_per_page() {
    let mut cache = TextLayerCache::new();
    assert!(cache.is_empty());
    let layer = sample_layer();
    let key0 = TextCacheKey {
        page_id: PageId(7),
        rotation: 0,
    };
    let key90 = TextCacheKey {
        page_id: PageId(7),
        rotation: 90,
    };
    let other = TextCacheKey {
        page_id: PageId(8),
        rotation: 0,
    };
    cache.insert(key0, layer.clone());
    cache.insert(key90, layer.clone());
    let mut other_layer = layer.clone();
    other_layer.page_ref.id = PageId(8);
    cache.insert(other, other_layer);
    assert_eq!(cache.len(), 3);
    assert!(cache.contains(&key0));
    assert_eq!(cache.get(&key90), Some(&layer));

    // Removing one page drops all of its rotations but keeps other pages.
    assert_eq!(cache.remove_page(PageId(7)), 2);
    assert!(!cache.contains(&key0));
    assert!(!cache.contains(&key90));
    assert!(cache.contains(&other));
    assert_eq!(cache.remove_page(PageId(99)), 0);

    cache.clear();
    assert!(cache.is_empty());
    assert!(cache.get(&other).is_none());
}

#[test]
fn glyph_rect_screen_maps_display_points_to_screen_at_zoom() {
    let rect = glyph_rect_screen(pos2(10.0, 20.0), 2.0, [0.0, 0.0, 10.0, 5.0]);
    // scale = 2.0 * 96/72 = 8/3; 10pt -> 26.6667, 5pt -> 13.3333.
    assert!((rect.min.x - 10.0).abs() <= 0.01, "min.x {}", rect.min.x);
    assert!((rect.min.y - 20.0).abs() <= 0.01, "min.y {}", rect.min.y);
    assert!((rect.max.x - 36.67).abs() <= 0.01, "max.x {}", rect.max.x);
    assert!((rect.max.y - 33.33).abs() <= 0.01, "max.y {}", rect.max.y);

    // Reversed corners normalize to the same rect.
    let reversed = glyph_rect_screen(pos2(10.0, 20.0), 2.0, [10.0, 5.0, 0.0, 0.0]);
    assert!((reversed.min.x - rect.min.x).abs() <= 0.01);
    assert!((reversed.min.y - rect.min.y).abs() <= 0.01);
    assert!((reversed.max.x - rect.max.x).abs() <= 0.01);
    assert!((reversed.max.y - rect.max.y).abs() <= 0.01);

    // A non-zero bbox offset at zoom 1.0 (72pt -> 96px).
    let unit = glyph_rect_screen(pos2(0.0, 0.0), 1.0, [72.0, 72.0, 90.0, 90.0]);
    assert!((unit.min.x - 96.0).abs() <= 0.01, "min.x {}", unit.min.x);
    assert!((unit.min.y - 96.0).abs() <= 0.01, "min.y {}", unit.min.y);
    assert!((unit.max.x - 120.0).abs() <= 0.01, "max.x {}", unit.max.x);
    assert!((unit.max.y - 120.0).abs() <= 0.01, "max.y {}", unit.max.y);
}
