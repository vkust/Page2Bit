use egui::pos2;
use page2bit_viewer::view::{
    clamp_zoom, display_to_screen, displayed_page_size_px, displayed_size_pt, effective_rotation,
    fit_zoom, page_layout, screen_to_display, visible_page_range, FitMode, FitMode::Manual,
    FitMode::Page, FitMode::Width, MAX_ZOOM, MIN_ZOOM, PAGE_GAP_PX, PIXELS_PER_POINT,
};

const EPS: f32 = 1e-3;

#[test]
fn displayed_size_pt_swaps_for_quarter_turns() {
    assert_eq!(displayed_size_pt([600.0, 800.0], 0), [600.0, 800.0]);
    assert_eq!(displayed_size_pt([600.0, 800.0], 90), [800.0, 600.0]);
    assert_eq!(displayed_size_pt([600.0, 800.0], 180), [600.0, 800.0]);
    assert_eq!(displayed_size_pt([600.0, 800.0], 270), [800.0, 600.0]);
    assert_eq!(displayed_size_pt([600.0, 800.0], 450), [800.0, 600.0]);
    assert_eq!(displayed_size_pt([600.0, 800.0], -90), [800.0, 600.0]);
}

#[test]
fn displayed_page_size_px_scales_by_zoom_and_ppi() {
    assert!((PIXELS_PER_POINT - 96.0 / 72.0).abs() < 1e-6);
    let size = displayed_page_size_px([600.0, 800.0], 1.0, 0);
    assert!((size[0] - 800.0).abs() < EPS, "width {}", size[0]);
    assert!((size[1] - 1066.6667).abs() < EPS, "height {}", size[1]);

    let rotated = displayed_page_size_px([600.0, 800.0], 1.0, 90);
    assert!((rotated[0] - 1066.6667).abs() < EPS, "width {}", rotated[0]);
    assert!((rotated[1] - 800.0).abs() < EPS, "height {}", rotated[1]);

    let doubled = displayed_page_size_px([600.0, 800.0], 2.0, 0);
    assert!((doubled[0] - 1600.0).abs() < 2.0 * EPS);
    assert!((doubled[1] - 2133.3333).abs() < 2.0 * EPS);
}

#[test]
fn clamp_zoom_bounds_and_invalid_values() {
    assert_eq!(MIN_ZOOM, 0.25);
    assert_eq!(MAX_ZOOM, 4.0);
    assert_eq!(clamp_zoom(0.1), 0.25);
    assert_eq!(clamp_zoom(9.0), 4.0);
    assert_eq!(clamp_zoom(1.5), 1.5);
    assert_eq!(clamp_zoom(0.0), 1.0);
    assert_eq!(clamp_zoom(-2.0), 1.0);
    assert_eq!(clamp_zoom(f32::NAN), 1.0);
    assert_eq!(clamp_zoom(f32::INFINITY), 1.0);
}

#[test]
fn fit_zoom_width_fits_portrait_page() {
    let zoom = fit_zoom([600.0, 800.0], [800.0, 1000.0], 0, Width, 1.0);
    let expected: f32 = (800.0 - PAGE_GAP_PX) / (600.0 * PIXELS_PER_POINT);
    assert!((expected - 0.98).abs() < 1e-4, "expected math {}", expected);
    assert!((zoom - expected).abs() < 1e-4, "zoom {zoom} vs {expected}");
}

#[test]
fn fit_zoom_clamps_tiny_viewport_to_min_zoom() {
    let zoom = fit_zoom([600.0, 800.0], [10.0, 10.0], 0, Width, 1.0);
    assert_eq!(zoom, MIN_ZOOM);
    let page = fit_zoom([600.0, 800.0], [10.0, 10.0], 0, Page, 1.0);
    assert_eq!(page, MIN_ZOOM);
}

#[test]
fn fit_zoom_page_fits_landscape_page_inside_viewport() {
    // Landscape 800x600 page in an 800x1000 viewport: width is the limiting
    // dimension.
    let width_fit: f32 = (800.0 - PAGE_GAP_PX) / (800.0 * PIXELS_PER_POINT);
    let height_fit: f32 = (1000.0 - PAGE_GAP_PX) / (600.0 * PIXELS_PER_POINT);
    assert!(height_fit > width_fit);
    let zoom = fit_zoom([800.0, 600.0], [800.0, 1000.0], 0, Page, 1.0);
    assert!(
        (zoom - width_fit).abs() < 1e-4,
        "zoom {zoom} vs {width_fit}"
    );

    // Portrait page in a short viewport: height is limiting.
    let height_limited: f32 = (700.0 - PAGE_GAP_PX) / (800.0 * PIXELS_PER_POINT);
    let zoom = fit_zoom([600.0, 800.0], [800.0, 700.0], 0, Page, 1.0);
    assert!(
        (zoom - height_limited).abs() < 1e-4,
        "zoom {zoom} vs {height_limited}"
    );

    // Rotating the page swaps which dimension limits the fit: the 600x800
    // page becomes 800x600, so in a 1000x700 viewport the height limits.
    let rotated_width_fit: f32 = (1000.0 - PAGE_GAP_PX) / (800.0 * PIXELS_PER_POINT);
    let rotated_height_fit: f32 = (700.0 - PAGE_GAP_PX) / (600.0 * PIXELS_PER_POINT);
    assert!(rotated_height_fit < rotated_width_fit);
    let zoom = fit_zoom([600.0, 800.0], [1000.0, 700.0], 90, Page, 1.0);
    assert!(
        (zoom - rotated_height_fit).abs() < 1e-4,
        "zoom {zoom} vs {rotated_height_fit}"
    );
}

#[test]
fn fit_zoom_manual_uses_clamped_manual_value() {
    assert_eq!(
        fit_zoom([600.0, 800.0], [800.0, 1000.0], 0, Manual, 0.5),
        0.5
    );
    assert_eq!(
        fit_zoom([600.0, 800.0], [800.0, 1000.0], 0, Manual, 9.0),
        MAX_ZOOM
    );
    assert_eq!(
        fit_zoom([600.0, 800.0], [800.0, 1000.0], 0, Manual, 0.05),
        MIN_ZOOM
    );
    assert_eq!(
        fit_zoom([600.0, 800.0], [800.0, 1000.0], 0, Manual, f32::NAN),
        1.0
    );
}

#[test]
fn display_and_screen_round_trip_within_tolerance() {
    let origin = pos2(25.5, 40.25);
    for zoom in [0.25_f32, 1.0, 3.0] {
        for point in [[0.0, 0.0], [123.5, 456.25], [600.0, 800.0]] {
            let screen = display_to_screen(origin, zoom, point);
            let back = screen_to_display(origin, zoom, screen);
            assert!(
                (back[0] - point[0]).abs() < 1e-4,
                "x round-trip zoom={zoom} point={point:?} back={back:?}"
            );
            assert!(
                (back[1] - point[1]).abs() < 1e-4,
                "y round-trip zoom={zoom} point={point:?} back={back:?}"
            );
        }
    }
    let screen = display_to_screen(origin, 1.0, [72.0, 72.0]);
    assert!((screen.x - (origin.x + 96.0)).abs() < EPS);
    assert!((screen.y - (origin.y + 96.0)).abs() < EPS);
}

#[test]
fn page_layout_handles_thousand_pages_centered() {
    let count = 1000;
    let sizes = vec![[600.0, 800.0]; count];
    let rotations = vec![0; count];
    let layout = page_layout(&sizes, &rotations, 1.0, 1000.0);
    assert_eq!(layout.origins.len(), count);
    assert_eq!(layout.sizes_px.len(), count);
    assert!(layout.total_height > 0.0);
    assert_eq!(layout.origins[0].y, 8.0);
    let height_px = layout.sizes_px[0][1];
    assert!(height_px > 1000.0);
    assert!((layout.origins[1].y - (8.0 + height_px + PAGE_GAP_PX)).abs() < EPS);

    for index in [0usize, 1, 500, 999] {
        let width_px = layout.sizes_px[index][0];
        assert!(width_px > 0.0);
        let expected_x = (1000.0 - width_px) / 2.0;
        assert!(
            (layout.origins[index].x - expected_x).abs() < 0.01,
            "page {index} x={} expected {expected_x}",
            layout.origins[index].x
        );
    }
    assert!(layout.total_height > layout.origins[999].y + height_px);
}

#[test]
fn page_layout_respects_view_rotation_and_narrow_viewport() {
    let sizes = vec![[600.0, 800.0], [600.0, 800.0]];
    let rotations = vec![0, 90];
    let layout = page_layout(&sizes, &rotations, 1.0, 1000.0);
    assert!((layout.sizes_px[0][0] - 800.0).abs() < EPS);
    assert!((layout.sizes_px[1][0] - 1066.6667).abs() < EPS);
    // Wider than the viewport: clamped to x = 0 rather than shifted negative.
    assert_eq!(layout.origins[1].x, 0.0);

    let empty = page_layout(&[], &[], 1.0, 1000.0);
    assert!(empty.origins.is_empty());
    assert!(empty.sizes_px.is_empty());
    assert_eq!(empty.total_height, 0.0);
}

#[test]
fn visible_page_range_returns_only_intersecting_pages() {
    let count = 1000;
    let sizes = vec![[600.0, 800.0]; count];
    let rotations = vec![0; count];
    let layout = page_layout(&sizes, &rotations, 1.0, 1000.0);

    let range = visible_page_range(&layout, layout.origins[500].y, 800.0);
    assert_eq!(range, 500..501, "range at page 500: {range:?}");
    assert!(range.len() < 10);

    let start = visible_page_range(&layout, 0.0, 800.0);
    assert_eq!(start, 0..1);

    let negative = visible_page_range(&layout, -100.0, 800.0);
    assert_eq!(negative, 0..1);
}

#[test]
fn visible_page_range_is_valid_at_end_and_for_empty_layout() {
    let count = 20;
    let sizes = vec![[600.0, 800.0]; count];
    let rotations = vec![0; count];
    let layout = page_layout(&sizes, &rotations, 1.0, 1000.0);

    let last_scroll = (layout.total_height - 800.0).max(0.0);
    let at_end = visible_page_range(&layout, last_scroll, 800.0);
    assert!(at_end.end <= count);
    assert!(at_end.start <= at_end.end);
    assert_eq!(at_end.end, count, "last page visible: {at_end:?}");

    let beyond = visible_page_range(&layout, layout.total_height, 800.0);
    assert!(beyond.start <= count && beyond.end <= count);
    assert_eq!(beyond.start, beyond.end);
    assert!(beyond.is_empty());

    let zero_viewport = visible_page_range(&layout, 0.0, 0.0);
    assert!(zero_viewport.is_empty());

    let empty = page_layout(&[], &[], 1.0, 800.0);
    assert_eq!(visible_page_range(&empty, 0.0, 800.0), 0..0);
}

#[test]
fn effective_rotation_wraps_modulo_360() {
    assert_eq!(effective_rotation(0, 0), 0);
    assert_eq!(effective_rotation(90, 0), 90);
    assert_eq!(effective_rotation(0, 270), 270);
    assert_eq!(effective_rotation(270, 90), 0);
    assert_eq!(effective_rotation(180, 180), 0);
    assert_eq!(effective_rotation(270, 180), 90);
    assert_eq!(effective_rotation(90, 270), 0);
    assert_eq!(effective_rotation(-90, 0), 270);
    assert_eq!(effective_rotation(450, 180), 270);
    assert_eq!(FitMode::Manual, FitMode::Manual);
}
