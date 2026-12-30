//! Region mapping between screen/canvas coordinates and displayed page
//! points (clamped to the displayed page bounds, including 90/270 rotation).

use std::path::PathBuf;

use egui::{pos2, Pos2};
use page2bit_viewer::region::{region_screen_rect, region_to_display_rect, RegionTool};
use page2bit_viewer::view::{displayed_size_pt, screen_to_display};

const PIXELS_PER_POINT: f32 = 96.0 / 72.0;

fn approx(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-4,
        "expected {expected}, got {actual}"
    );
}

fn approx_rect(actual: [f64; 4], expected: [f64; 4]) {
    for (index, (a, b)) in actual.iter().zip(expected).enumerate() {
        assert!(
            (a - b).abs() < 1e-4,
            "rect[{index}]: expected {expected:?}, got {actual:?}"
        );
    }
}

fn approx_pos(actual: Pos2, expected: Pos2) {
    assert!(
        (actual.x - expected.x).abs() < 0.01 && (actual.y - expected.y).abs() < 0.01,
        "expected {expected:?}, got {actual:?}"
    );
}

#[test]
fn drag_maps_screen_to_display_points_for_zoom_and_origins() {
    let origins_and_zooms = [
        (pos2(0.0, 0.0), 1.0_f32),
        (pos2(50.0, 30.0), 1.0_f32),
        (pos2(12.5, 40.25), 2.0_f32),
        (pos2(-20.0, 5.0), 0.5_f32),
    ];
    for (origin, zoom) in origins_and_zooms {
        let scale = zoom * PIXELS_PER_POINT;
        let expected = [
            f64::from(100.0 - origin.x) / f64::from(scale),
            f64::from(100.0 - origin.y) / f64::from(scale),
            f64::from(200.0 - origin.x) / f64::from(scale),
            f64::from(160.0 - origin.y) / f64::from(scale),
        ];
        let rect = region_to_display_rect(
            origin,
            zoom,
            [595.0, 842.0],
            pos2(100.0, 100.0),
            pos2(200.0, 160.0),
        )
        .expect("inside-page drag maps to a rect");
        approx_rect(rect, expected);

        // The mapping agrees with `screen_to_display` for both corners.
        let start = screen_to_display(origin, zoom, pos2(100.0, 100.0));
        let end = screen_to_display(origin, zoom, pos2(200.0, 160.0));
        approx(rect[0], start[0]);
        approx(rect[1], start[1]);
        approx(rect[2], end[0]);
        approx(rect[3], end[1]);
    }
}

#[test]
fn reverse_drag_normalizes_corners() {
    let origin = pos2(50.0, 30.0);
    let forward = region_to_display_rect(
        origin,
        1.25,
        [595.0, 842.0],
        pos2(100.0, 100.0),
        pos2(220.0, 180.0),
    )
    .unwrap();
    let reverse = region_to_display_rect(
        origin,
        1.25,
        [595.0, 842.0],
        pos2(220.0, 180.0),
        pos2(100.0, 100.0),
    )
    .unwrap();
    approx_rect(forward, reverse);

    // Diagonally mixed direction: start right+bottom, end left+top.
    let mixed = region_to_display_rect(
        origin,
        1.25,
        [595.0, 842.0],
        pos2(100.0, 180.0),
        pos2(220.0, 100.0),
    )
    .unwrap();
    approx_rect(forward, mixed);
    assert!(forward[0] < forward[2] && forward[1] < forward[3]);
}

#[test]
fn drag_starting_outside_page_clamps_to_page_bounds() {
    let origin = pos2(0.0, 0.0);
    let zoom = 1.0_f32;
    let scale = f64::from(zoom * PIXELS_PER_POINT);
    let size = [100.0, 100.0];

    let full = region_to_display_rect(origin, zoom, size, pos2(-40.0, -40.0), pos2(5000.0, 5000.0))
        .expect("overlapping drag clamps to the full page");
    approx_rect(full, [0.0, 0.0, 100.0, 100.0]);

    let partial = region_to_display_rect(origin, zoom, size, pos2(-20.0, 20.0), pos2(60.0, 60.0))
        .expect("drag starting outside clamps the left edge");
    approx_rect(partial, [0.0, 20.0 / scale, 60.0 / scale, 60.0 / scale]);

    let right = region_to_display_rect(origin, zoom, size, pos2(80.0, 40.0), pos2(400.0, 60.0))
        .expect("drag ending outside clamps the right edge");
    approx(right[2], 100.0);
    approx(right[3], 60.0 / scale);

    // Entirely outside the page on one side clamps to an empty rect.
    assert!(
        region_to_display_rect(origin, zoom, size, pos2(200.0, 20.0), pos2(300.0, 60.0)).is_none()
    );
    assert!(
        region_to_display_rect(origin, zoom, size, pos2(20.0, -80.0), pos2(80.0, -10.0)).is_none()
    );
}

#[test]
fn drag_smaller_than_two_pixels_is_ignored() {
    let origin = pos2(0.0, 0.0);
    let zoom = 1.0_f32;
    let size = [595.0, 842.0];
    assert!(
        region_to_display_rect(origin, zoom, size, pos2(100.0, 100.0), pos2(101.9, 160.0))
            .is_none()
    );
    assert!(
        region_to_display_rect(origin, zoom, size, pos2(100.0, 100.0), pos2(200.0, 101.9))
            .is_none()
    );
    assert!(
        region_to_display_rect(origin, zoom, size, pos2(100.0, 100.0), pos2(100.5, 100.5))
            .is_none()
    );
    // Exactly 2 px on both axes is accepted.
    assert!(
        region_to_display_rect(origin, zoom, size, pos2(100.0, 100.0), pos2(102.0, 102.0))
            .is_some()
    );
    // Invalid zoom never maps.
    assert!(
        region_to_display_rect(origin, 0.0, size, pos2(100.0, 100.0), pos2(200.0, 160.0)).is_none()
    );
}

#[test]
fn region_screen_rect_round_trips_to_the_drag_rectangle() {
    let origin = pos2(50.0, 30.0);
    let zoom = 1.5_f32;
    let size = [500.0, 700.0];
    let drag_start = pos2(100.0, 100.0);
    let drag_end = pos2(250.0, 220.0);
    let rect_pt = region_to_display_rect(origin, zoom, size, drag_start, drag_end).unwrap();
    let screen = region_screen_rect(origin, zoom, rect_pt);
    approx_pos(screen.min, drag_start);
    approx_pos(screen.max, drag_end);

    // Clamped drag round-trips to the clamped screen rectangle.
    let clamped = region_to_display_rect(
        origin,
        zoom,
        [100.0, 100.0],
        pos2(-30.0, -10.0),
        pos2(400.0, 400.0),
    )
    .unwrap();
    let clamped_screen = region_screen_rect(origin, zoom, clamped);
    let scale = f64::from(zoom * PIXELS_PER_POINT);
    approx_pos(clamped_screen.min, origin);
    approx(
        f64::from(clamped_screen.max.x),
        f64::from(origin.x) + 100.0 * scale,
    );
    approx(
        f64::from(clamped_screen.max.y),
        f64::from(origin.y) + 100.0 * scale,
    );

    // Reverse rect stored in display points still maps to a well-formed rect.
    let reversed = region_screen_rect(
        origin,
        zoom,
        [rect_pt[2], rect_pt[3], rect_pt[0], rect_pt[1]],
    );
    approx_pos(reversed.min, drag_start);
    approx_pos(reversed.max, drag_end);
}

#[test]
fn rotated_pages_swap_displayed_size_for_region_mapping() {
    let base = [595.28, 841.89];
    let swapped = displayed_size_pt(base, 90);
    approx(swapped[0], base[1]);
    approx(swapped[1], base[0]);
    approx_rect(
        [
            displayed_size_pt(base, 270)[0],
            displayed_size_pt(base, 270)[1],
            0.0,
            0.0,
        ],
        [swapped[0], swapped[1], 0.0, 0.0],
    );
    approx(displayed_size_pt(base, 180)[0], base[0]);
    approx(displayed_size_pt(base, 180)[1], base[1]);

    // A drag beyond the unrotated width but inside the rotated width clamps
    // to the swapped displayed width.
    let origin = pos2(0.0, 0.0);
    let zoom = 1.0_f32;
    let scale = f64::from(zoom * PIXELS_PER_POINT);
    let far_x = ((base[1] + 100.0) * scale) as f32;
    let rect = region_to_display_rect(
        origin,
        zoom,
        swapped,
        pos2(10.0, 10.0),
        pos2(far_x, (base[0] * 0.5 * scale) as f32),
    )
    .expect("rotated drag maps");
    approx(rect[2], base[1]);
    approx(rect[0], 10.0 / scale);
    approx(rect[3], base[0] * 0.5);

    // On a real PDF page, rotated 90 text glyphs stay inside the swapped size.
    if page2bit_core::pdfium::pdfium_available() {
        let sample =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples/quarterly-review.pdf");
        let pdfium = page2bit_core::pdfium::pdfium().unwrap();
        let document = pdfium.load_pdf_from_file(&sample, None).unwrap();
        let page = document.pages().get(0).unwrap();
        let base_from_pdf = [
            f64::from(page.width().value),
            f64::from(page.height().value),
        ];
        drop(page);
        let rotated = page2bit_core::pdf_view::page_text(&document, 0, 90).unwrap();
        assert!(!rotated.glyphs.is_empty());
        let size = displayed_size_pt(base_from_pdf, 90);
        for glyph in &rotated.glyphs {
            let [x0, y0, x1, y1] = glyph.bbox;
            assert!(
                x0 >= -0.5 && x1 <= size[0] + 0.5,
                "x {:?} outside 0..{}",
                glyph.bbox,
                size[0]
            );
            assert!(
                y0 >= -0.5 && y1 <= size[1] + 0.5,
                "y {:?} outside 0..{}",
                glyph.bbox,
                size[1]
            );
        }
    }
}

#[test]
fn region_tool_starts_idle() {
    let tool = RegionTool::default();
    assert!(!tool.active);
    assert!(tool.drag.is_none());
    assert!(tool.selection.is_none());
}
