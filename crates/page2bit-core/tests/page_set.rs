//! PageSet model, source probing, save plans and PDF materialization.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::RgbImage;
use page2bit_core::error::ErrorKind;
use page2bit_core::page_set::{
    materialize_pdf, page_plain_text, probe_source, save_pdf, save_plan, write_pdf, PageId,
    PageSet, SavePage, SavePlan, SourceId, SourceInfo, SourceKind,
};
use page2bit_render::model::{Block, Page, Table, TableCell, TextLine, TextRun};

fn sample_pdf() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/quarterly-review.pdf")
}

fn pdfium_ready() -> bool {
    page2bit_core::pdfium::pdfium_available()
}

fn synthetic_source(name: &str, sizes: &[[f64; 2]], rotations: &[i32]) -> SourceInfo {
    SourceInfo {
        kind: SourceKind::Pdf(PathBuf::from(name)),
        page_count: sizes.len(),
        page_sizes_pt: sizes.to_vec(),
        page_rotations: rotations.to_vec(),
    }
}

fn basic_set() -> (PageSet, SourceId) {
    let mut set = PageSet::new();
    let source = set.add_source(synthetic_source(
        "one.pdf",
        &[[200.0, 300.0], [400.0, 500.0], [600.0, 700.0]],
        &[0, 0, 0],
    ));
    (set, source)
}

fn write_png_320x200(path: &Path) {
    let mut image = RgbImage::new(320, 200);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        *pixel = image::Rgb([(x % 256) as u8, (y % 256) as u8, 128]);
    }
    image.save(path).unwrap();
}

fn pdf_text(path: &Path) -> String {
    let pdfium = page2bit_core::pdfium::pdfium().unwrap();
    let doc = pdfium.load_pdf_from_file(path, None).unwrap();
    let mut text = String::new();
    for index in 0..doc.pages().len() {
        let page = doc.pages().get(index).unwrap();
        if let Ok(page_text) = page.text() {
            for ch in page_text.chars().iter() {
                if let Some(unicode) = ch.unicode_char() {
                    text.push(unicode);
                }
            }
            text.push('\n');
        };
    }
    text
}

fn rotated_pdf_bytes() -> Vec<u8> {
    // One page with MediaBox 200x300 and intrinsic /Rotate 90.
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Rotate 90 /Resources << >> /Contents 4 0 R >>".to_vec(),
        b"<< /Length 0 >>\nstream\n\nendstream".to_vec(),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in &offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

#[test]
fn new_set_is_empty_and_clean() {
    let set = PageSet::new();
    assert_eq!(set.page_count(), 0);
    assert!(set.pages().is_empty());
    assert!(set.sources().is_empty());
    assert!(!set.dirty());
}

#[test]
fn insert_source_respects_intrinsic_rotations_and_positions() {
    let mut set = PageSet::new();
    let first = set.add_source(synthetic_source(
        "one.pdf",
        &[[200.0, 300.0], [400.0, 500.0], [600.0, 700.0]],
        &[0, 90, 270],
    ));
    assert_eq!(set.sources().len(), 1);
    assert_eq!(set.sources()[0].id, first);
    assert!(!set.dirty(), "adding a source alone is not a page mutation");

    let inserted = set.insert_source(first, None, None).unwrap();
    assert_eq!(inserted, vec![0, 1, 2]);
    assert_eq!(set.page_count(), 3);
    assert!(set.dirty());
    assert_eq!(set.pages()[0].source, first);
    assert_eq!(set.pages()[0].index, 0);
    assert_eq!(set.pages()[0].rotation, 0);
    assert_eq!(set.pages()[1].rotation, 90);
    assert_eq!(set.pages()[2].rotation, 270);
    assert_ne!(set.pages()[0].id, set.pages()[1].id);
    assert_ne!(set.pages()[1].id, set.pages()[2].id);

    assert_eq!(set.page_size_pt(0).unwrap(), [200.0, 300.0]);
    assert_eq!(set.page_size_pt(1).unwrap(), [500.0, 400.0]);
    assert_eq!(set.page_size_pt(2).unwrap(), [700.0, 600.0]);
    assert_eq!(set.page_size_pt(3).unwrap_err().kind, ErrorKind::Value);

    let second = set.add_source(synthetic_source(
        "two.pdf",
        &[[100.0, 100.0], [50.0, 80.0]],
        &[0, 180],
    ));
    let inserted = set
        .insert_source(second, Some(&[1, 0, 1]), Some(1))
        .unwrap();
    assert_eq!(inserted, vec![1, 2]);
    assert_eq!(set.page_count(), 5);
    assert_eq!(set.pages()[0].source, first);
    assert_eq!(set.pages()[0].index, 0);
    assert_eq!(set.pages()[1].source, second);
    assert_eq!(set.pages()[1].index, 0);
    assert_eq!(set.pages()[2].source, second);
    assert_eq!(set.pages()[2].index, 1);
    assert_eq!(set.pages()[2].rotation, 180);
    assert_eq!(set.pages()[3].source, first);
    assert_eq!(set.pages()[3].index, 1);
    assert_eq!(set.page_size_pt(2).unwrap(), [50.0, 80.0]);

    let inserted = set.insert_source(second, Some(&[0]), Some(999)).unwrap();
    assert_eq!(inserted, vec![5]);
    assert_eq!(set.page_count(), 6);
    assert_eq!(set.pages()[5].source, second);
}

#[test]
fn insert_source_validation_and_empty_selection() {
    let mut set = PageSet::new();
    let source = set.add_source(synthetic_source(
        "one.pdf",
        &[[200.0, 300.0], [400.0, 500.0]],
        &[0, 0],
    ));
    let inserted = set.insert_source(source, Some(&[]), None).unwrap();
    assert!(inserted.is_empty());
    assert_eq!(set.page_count(), 0);
    assert!(!set.dirty());

    let err = set.insert_source(SourceId(99), None, None).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Value);
    let err = set.insert_source(source, Some(&[0, 2]), None).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Value);
    assert_eq!(set.page_count(), 0);
    assert!(!set.dirty());
    assert!(!set.undo());
}

#[test]
fn delete_move_rotate_and_duplicate_validate_indices() {
    let (mut set, source) = basic_set();
    set.insert_source(source, None, None).unwrap();

    assert_eq!(set.delete(&[2, 0, 2]).unwrap(), 2);
    assert_eq!(set.page_count(), 1);
    assert_eq!(set.pages()[0].index, 1);
    assert!(set.dirty());

    let before = set.pages().to_vec();
    let err = set.delete(&[1]).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Value);
    assert_eq!(set.pages(), before.as_slice());

    set.insert_source(source, None, None).unwrap();
    // pages are [1, 0, 1, 2]
    assert_eq!(
        set.pages()
            .iter()
            .map(|page| page.index)
            .collect::<Vec<_>>(),
        vec![1, 0, 1, 2]
    );
    set.move_page(0, 3).unwrap();
    assert_eq!(
        set.pages()
            .iter()
            .map(|page| page.index)
            .collect::<Vec<_>>(),
        vec![0, 1, 2, 1]
    );
    set.move_page(3, 0).unwrap();
    assert_eq!(
        set.pages()
            .iter()
            .map(|page| page.index)
            .collect::<Vec<_>>(),
        vec![1, 0, 1, 2]
    );
    let before = set.pages().to_vec();
    set.move_page(2, 2).unwrap();
    assert_eq!(set.pages(), before.as_slice());
    assert_eq!(set.move_page(0, 4).unwrap_err().kind, ErrorKind::Value);
    assert_eq!(set.move_page(4, 0).unwrap_err().kind, ErrorKind::Value);
    assert_eq!(set.pages(), before.as_slice());

    set.rotate(&[0], 90).unwrap();
    assert_eq!(set.pages()[0].rotation, 90);
    set.rotate(&[0], 90).unwrap();
    assert_eq!(set.pages()[0].rotation, 180);
    set.rotate(&[0], 180).unwrap();
    assert_eq!(set.pages()[0].rotation, 0);
    set.rotate(&[0], -90).unwrap();
    assert_eq!(set.pages()[0].rotation, 270);
    set.rotate(&[0], 90).unwrap();
    assert_eq!(set.pages()[0].rotation, 0);
    assert_eq!(set.rotate(&[9], 90).unwrap_err().kind, ErrorKind::Value);
    assert_eq!(set.pages(), before.as_slice());

    // duplicate inserts copies immediately after each selected original
    let (mut set, source) = {
        let mut set = PageSet::new();
        let source = set.add_source(synthetic_source(
            "dup.pdf",
            &[[10.0, 20.0], [30.0, 40.0], [50.0, 60.0]],
            &[0, 90, 180],
        ));
        set.insert_source(source, None, None).unwrap();
        (set, source)
    };
    let original_ids: Vec<_> = set.pages().iter().map(|page| page.id).collect();
    set.duplicate(&[0, 2]).unwrap();
    assert_eq!(set.page_count(), 5);
    assert_eq!(
        set.pages()
            .iter()
            .map(|page| page.index)
            .collect::<Vec<_>>(),
        vec![0, 0, 1, 2, 2]
    );
    assert_eq!(
        set.pages()
            .iter()
            .map(|page| page.rotation)
            .collect::<Vec<_>>(),
        vec![0, 0, 90, 180, 180]
    );
    assert_eq!(set.pages()[0].id, original_ids[0]);
    assert_eq!(set.pages()[2].id, original_ids[1]);
    assert_eq!(set.pages()[3].id, original_ids[2]);
    let duplicate_ids: Vec<_> = set
        .pages()
        .iter()
        .map(|page| page.id)
        .filter(|id| !original_ids.contains(id))
        .collect();
    assert_eq!(duplicate_ids.len(), 2);
    assert_ne!(duplicate_ids[0], duplicate_ids[1]);
    assert_eq!(set.pages()[1].source, source);
    assert_eq!(set.pages()[4].source, source);
    let before = set.pages().to_vec();
    assert_eq!(set.duplicate(&[5]).unwrap_err().kind, ErrorKind::Value);
    assert_eq!(set.pages(), before.as_slice());
}

#[test]
fn extract_clones_only_referenced_sources() {
    let mut set = PageSet::new();
    let a = set.add_source(synthetic_source(
        "a.pdf",
        &[[10.0, 20.0], [30.0, 40.0]],
        &[0, 0],
    ));
    let b = set.add_source(synthetic_source("b.pdf", &[[50.0, 60.0]], &[90]));
    set.insert_source(a, None, None).unwrap();
    set.insert_source(b, None, None).unwrap();

    let mut extracted = set.extract(&[2, 2, 0]).unwrap();
    assert_eq!(extracted.page_count(), 2);
    assert_eq!(extracted.pages()[0].source, a);
    assert_eq!(extracted.pages()[0].index, 0);
    assert_eq!(extracted.pages()[0].rotation, 0);
    assert_eq!(extracted.pages()[1].source, b);
    assert_eq!(extracted.pages()[1].index, 0);
    assert_eq!(extracted.pages()[1].rotation, 90);
    assert_eq!(extracted.sources().len(), 2);
    assert!(!extracted.dirty());
    assert!(!extracted.undo());
    assert!(!extracted.redo());
    assert_eq!(
        set.page_count(),
        3,
        "extract does not mutate the source set"
    );

    let single = set.extract(&[2]).unwrap();
    assert_eq!(single.sources().len(), 1);
    assert_eq!(single.sources()[0].id, b);
    assert_eq!(single.page_count(), 1);

    assert_eq!(set.extract(&[]).unwrap_err().kind, ErrorKind::Value);
    assert_eq!(set.extract(&[3]).unwrap_err().kind, ErrorKind::Value);
}

#[test]
fn undo_redo_restores_pages_rotations_and_dirty_flags() {
    let (mut set, source) = basic_set();
    assert!(!set.dirty());
    set.insert_source(source, None, None).unwrap();
    assert!(set.dirty());
    set.rotate(&[0], 90).unwrap();
    set.delete(&[1]).unwrap();
    assert_eq!(set.page_count(), 2);

    assert!(set.undo());
    assert_eq!(set.page_count(), 3);
    assert_eq!(set.pages()[0].rotation, 90);
    assert_eq!(set.pages()[1].rotation, 0);
    assert!(set.dirty());

    assert!(set.undo());
    assert_eq!(set.page_count(), 3);
    assert_eq!(set.pages()[0].rotation, 0);
    assert!(set.dirty());

    assert!(set.undo());
    assert_eq!(set.page_count(), 0);
    assert!(!set.dirty());
    assert!(!set.undo());

    assert!(set.redo());
    assert_eq!(set.page_count(), 3);
    assert_eq!(set.pages()[0].rotation, 0);
    assert!(set.dirty());

    assert!(set.redo());
    assert_eq!(set.pages()[0].rotation, 90);
    assert!(set.redo());
    assert_eq!(set.page_count(), 2);
    assert!(!set.redo());

    // a new mutation clears redo
    assert!(set.undo());
    assert_eq!(set.page_count(), 3);
    set.rotate(&[2], 90).unwrap();
    assert_eq!(set.pages()[2].rotation, 90);
    assert!(!set.redo());

    // deleting everything leaves an empty dirty set
    set.delete(&[0, 1, 2]).unwrap();
    assert_eq!(set.page_count(), 0);
    assert!(set.dirty());
    assert!(set.undo());
    assert_eq!(set.page_count(), 3);
}

#[test]
fn mark_clean_keeps_undo_and_snapshots_carry_dirty() {
    let (mut set, source) = basic_set();
    set.insert_source(source, None, None).unwrap();
    assert!(set.dirty());
    set.mark_clean();
    assert!(!set.dirty());
    assert!(set.undo());
    assert_eq!(set.page_count(), 0);
    assert!(!set.dirty());
    assert!(set.redo());
    assert_eq!(set.page_count(), 3);
    assert!(!set.dirty(), "redo restores the snapshot dirty flag");
}

#[test]
fn undo_stack_is_limited_to_100_snapshots() {
    let (mut set, source) = basic_set();
    set.insert_source(source, None, None).unwrap();
    for _ in 0..105 {
        set.rotate(&[0], 90).unwrap();
    }
    let mut undos = 0;
    while set.undo() {
        undos += 1;
    }
    assert_eq!(undos, 100);
    // 105 rotations total, 100 undone -> state after 5 rotations (450 mod 360 = 90)
    assert_eq!(set.pages()[0].rotation, 90);
}

#[test]
fn save_plan_preserves_requested_order_and_validates() {
    let mut set = PageSet::new();
    let source = set.add_source(synthetic_source(
        "book.pdf",
        &[[10.0, 20.0], [30.0, 40.0], [50.0, 60.0]],
        &[0, 90, 0],
    ));
    set.insert_source(source, None, None).unwrap();
    let plan = save_plan(&set, None).unwrap();
    assert_eq!(plan.pages.len(), 3);
    assert_eq!(plan.pages[0].source_path, PathBuf::from("book.pdf"));
    assert_eq!(
        plan.pages[0].source_kind,
        SourceKind::Pdf(PathBuf::from("book.pdf"))
    );
    assert_eq!(plan.pages[0].page_index, 0);
    assert_eq!(plan.pages[0].rotation, 0);
    assert_eq!(plan.pages[1].page_index, 1);
    assert_eq!(plan.pages[1].rotation, 90);
    assert_eq!(plan.pages[2].page_index, 2);

    let subset = save_plan(&set, Some(&[2, 0])).unwrap();
    assert_eq!(
        subset
            .pages
            .iter()
            .map(|page| page.page_index)
            .collect::<Vec<_>>(),
        vec![2, 0]
    );
    assert_eq!(subset.pages[1].rotation, 0);
    assert_eq!(
        save_plan(&set, Some(&[])).unwrap_err().kind,
        ErrorKind::Value
    );
    assert_eq!(
        save_plan(&set, Some(&[3])).unwrap_err().kind,
        ErrorKind::Value
    );
    assert_eq!(
        save_plan(&PageSet::new(), None).unwrap_err().kind,
        ErrorKind::Value
    );
}

#[test]
fn image_save_plan_keeps_image_kind_and_path() {
    let mut set = PageSet::new();
    let source = set.add_source(SourceInfo {
        kind: SourceKind::Image(PathBuf::from("photo.png")),
        page_count: 1,
        page_sizes_pt: vec![[240.0, 150.0]],
        page_rotations: vec![0],
    });
    set.insert_source(source, None, None).unwrap();
    let plan = save_plan(&set, None).unwrap();
    assert_eq!(plan.pages.len(), 1);
    assert_eq!(
        plan.pages[0].source_kind,
        SourceKind::Image(PathBuf::from("photo.png"))
    );
    assert_eq!(plan.pages[0].source_path, PathBuf::from("photo.png"));
    assert_eq!(plan.pages[0].page_index, 0);
}

#[test]
fn probe_source_describes_image_without_pdfium() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    write_png_320x200(&png);
    let info = probe_source(&png).unwrap();
    assert_eq!(info.kind, SourceKind::Image(png.clone()));
    assert_eq!(info.page_count, 1);
    assert_eq!(info.page_sizes_pt.len(), 1);
    assert!((info.page_sizes_pt[0][0] - 240.0).abs() < 1e-6);
    assert!((info.page_sizes_pt[0][1] - 150.0).abs() < 1e-6);
    assert_eq!(info.page_rotations, vec![0]);
}

#[test]
fn write_pdf_missing_destination_directory_is_io_error() {
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("missing").join("out.pdf");
    let missing_source = tmp.path().join("absent.pdf");
    let plan = SavePlan {
        pages: vec![SavePage {
            source_path: missing_source.clone(),
            source_kind: SourceKind::Pdf(missing_source),
            page_index: 0,
            rotation: 0,
        }],
    };
    let err = write_pdf(&plan, &target).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Io);
    assert!(!target.parent().unwrap().exists());
}

#[test]
fn probe_source_rejects_corrupt_inputs() {
    let tmp = tempfile::tempdir().unwrap();
    let bad_image = tmp.path().join("broken.png");
    fs::write(&bad_image, b"not an image").unwrap();
    let err = probe_source(&bad_image).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Input);
    assert!(!err.message.is_empty());

    if !pdfium_ready() {
        return;
    }
    let bad_pdf = tmp.path().join("broken.pdf");
    fs::write(&bad_pdf, b"this is not a pdf file at all").unwrap();
    let err = probe_source(&bad_pdf).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Input);
    assert!(!err.message.is_empty());
    fs::write(&bad_pdf, b"%PDF-1.7\nnot really a pdf").unwrap();
    let err = probe_source(&bad_pdf).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Input);
}

#[test]
fn probe_sample_pdf_and_save_roundtrip() {
    if !pdfium_ready() {
        return;
    }
    let path = sample_pdf();
    let info = probe_source(&path).unwrap();
    assert_eq!(info.kind, SourceKind::Pdf(path.clone()));
    assert_eq!(info.page_count, 3);
    assert_eq!(info.page_sizes_pt.len(), 3);
    assert_eq!(info.page_rotations, vec![0, 0, 0]);
    for size in &info.page_sizes_pt {
        assert!((size[0] - 595.28).abs() < 0.2, "width {}", size[0]);
        assert!((size[1] - 841.89).abs() < 0.2, "height {}", size[1]);
    }

    let mut set = PageSet::new();
    let source = set.add_source(info);
    set.insert_source(source, None, None).unwrap();

    let tmp = tempfile::tempdir().unwrap();
    set.rotate(&[0], 90).unwrap();
    let full = tmp.path().join("full.pdf");
    fs::write(&full, b"OLD").unwrap();
    save_pdf(&set, None, &full).unwrap();
    let saved = probe_source(&full).unwrap();
    assert_eq!(saved.page_count, 3);
    assert_eq!(saved.page_rotations, vec![90, 0, 0]);
    for size in &saved.page_sizes_pt {
        assert!((size[0] - 595.28).abs() < 0.2);
        assert!((size[1] - 841.89).abs() < 0.2);
    }
    let text = pdf_text(&full);
    assert!(text.contains("Quarterly"), "{text}");
    assert!(text.contains("Highlights"), "{text}");

    let subset = tmp.path().join("subset.pdf");
    let plan = save_plan(&set, Some(&[2, 0])).unwrap();
    write_pdf(&plan, &subset).unwrap();
    let saved = probe_source(&subset).unwrap();
    assert_eq!(saved.page_count, 2);
    assert_eq!(saved.page_rotations, vec![0, 90]);
    let subset_text = pdf_text(&subset);
    let appendix_at = subset_text.find("Appendix").unwrap();
    let quarterly_at = subset_text.find("Quarterly").unwrap();
    assert!(appendix_at < quarterly_at, "{subset_text}");
    assert!(subset_text.contains("Highlights"));

    let materialized = tmp.path().join("materialized.pdf");
    materialize_pdf(&set, &[1, 2], &materialized).unwrap();
    let saved = probe_source(&materialized).unwrap();
    assert_eq!(saved.page_count, 2);
    assert_eq!(saved.page_rotations, vec![0, 0]);

    let subset_single = tmp.path().join("subset-single.pdf");
    save_pdf(&set, Some(&[1]), &subset_single).unwrap();
    assert_eq!(probe_source(&subset_single).unwrap().page_count, 1);
}

#[test]
fn probe_source_reports_base_size_and_save_rotation_is_absolute() {
    if !pdfium_ready() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("rotated.pdf");
    fs::write(&src, rotated_pdf_bytes()).unwrap();

    let info = probe_source(&src).unwrap();
    assert_eq!(info.page_count, 1);
    assert_eq!(info.page_rotations, vec![90]);
    assert!(
        (info.page_sizes_pt[0][0] - 200.0).abs() < 0.01,
        "{:?}",
        info.page_sizes_pt
    );
    assert!((info.page_sizes_pt[0][1] - 300.0).abs() < 0.01);

    let mut set = PageSet::new();
    let source = set.add_source(info);
    set.insert_source(source, None, None).unwrap();
    assert_eq!(set.pages()[0].rotation, 90);
    assert_eq!(set.page_size_pt(0).unwrap(), [300.0, 200.0]);

    let out90 = tmp.path().join("out90.pdf");
    save_pdf(&set, None, &out90).unwrap();
    let saved = probe_source(&out90).unwrap();
    assert_eq!(saved.page_rotations, vec![90]);
    assert!((saved.page_sizes_pt[0][0] - 200.0).abs() < 0.01);
    assert!((saved.page_sizes_pt[0][1] - 300.0).abs() < 0.01);

    set.rotate(&[0], -90).unwrap();
    assert_eq!(set.pages()[0].rotation, 0);
    let out0 = tmp.path().join("out0.pdf");
    save_pdf(&set, None, &out0).unwrap();
    let saved = probe_source(&out0).unwrap();
    assert_eq!(saved.page_rotations, vec![0]);
    assert!((saved.page_sizes_pt[0][0] - 200.0).abs() < 0.01);
    assert!((saved.page_sizes_pt[0][1] - 300.0).abs() < 0.01);
}

#[test]
fn image_only_page_set_saves_natural_page_size() {
    if !pdfium_ready() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    write_png_320x200(&png);
    let mut set = PageSet::new();
    let info = probe_source(&png).unwrap();
    assert_eq!(info.kind, SourceKind::Image(png.clone()));
    assert_eq!(info.page_count, 1);
    assert_eq!(info.page_rotations, vec![0]);
    assert!((info.page_sizes_pt[0][0] - 240.0).abs() < 1e-6);
    assert!((info.page_sizes_pt[0][1] - 150.0).abs() < 1e-6);
    let source = set.add_source(info);
    set.insert_source(source, None, None).unwrap();

    let out = tmp.path().join("image.pdf");
    save_pdf(&set, None, &out).unwrap();
    let saved = probe_source(&out).unwrap();
    assert_eq!(saved.page_count, 1);
    assert!(
        (saved.page_sizes_pt[0][0] - 240.0).abs() < 0.1,
        "{:?}",
        saved.page_sizes_pt
    );
    assert!((saved.page_sizes_pt[0][1] - 150.0).abs() < 0.1);
}

#[test]
fn failed_write_pdf_keeps_existing_target_and_leaves_no_temp_files() {
    if !pdfium_ready() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("out");
    fs::create_dir(&dir).unwrap();
    let target = dir.join("target.pdf");
    fs::write(&target, b"KEEP").unwrap();
    let missing = dir.join("does-not-exist.pdf");
    let sample = sample_pdf();
    let plan = SavePlan {
        pages: vec![
            SavePage {
                source_path: sample.clone(),
                source_kind: SourceKind::Pdf(sample.clone()),
                page_index: 0,
                rotation: 0,
            },
            SavePage {
                source_path: missing.clone(),
                source_kind: SourceKind::Pdf(missing),
                page_index: 0,
                rotation: 0,
            },
        ],
    };
    let err = write_pdf(&plan, &target).unwrap_err();
    assert!(!err.message.is_empty());
    assert_eq!(fs::read(&target).unwrap(), b"KEEP");
    let mut entries: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        vec!["target.pdf".to_string()],
        "leftover temp files: {entries:?}"
    );
}

fn ocr_page(marker: &str) -> Arc<Page> {
    Arc::new(Page {
        number: 1,
        width: 200.0,
        height: 300.0,
        blocks: vec![Block {
            kind: "text".to_string(),
            text: marker.to_string(),
            ..Block::default()
        }],
        ..Page::default()
    })
}

#[test]
fn ocr_results_survive_undo_duplicate_move_delete_and_extract() {
    let (mut set, source) = basic_set();
    set.insert_source(source, None, None).unwrap();
    set.mark_clean();
    let ids: Vec<PageId> = set.pages().iter().map(|page| page.id).collect();
    let page_a = ocr_page("OCR alpha");

    set.set_ocr(ids[0], page_a.clone());
    assert!(!set.dirty(), "setting OCR must not mark the session dirty");
    assert!(Arc::ptr_eq(set.ocr_page(ids[0]).unwrap(), &page_a));
    assert!(Arc::ptr_eq(set.ocr_for_page_index(0).unwrap(), &page_a));
    assert!(set.ocr_for_page_index(1).is_none());
    assert!(set.ocr_page(PageId(999_999)).is_none());

    assert!(set.undo());
    assert!(set.ocr_page(ids[0]).is_none());
    assert!(!set.dirty());
    assert!(set.redo());
    assert!(Arc::ptr_eq(set.ocr_page(ids[0]).unwrap(), &page_a));
    assert!(!set.dirty());

    // Unknown page ids are a no-op and do not push an undo snapshot.
    let mut fresh = PageSet::new();
    let fresh_source = fresh.add_source(synthetic_source("one.pdf", &[[100.0, 100.0]], &[0]));
    fresh.insert_source(fresh_source, None, None).unwrap();
    fresh.mark_clean();
    fresh.set_ocr(PageId(4242), ocr_page("ghost"));
    assert!(fresh.ocr_page(PageId(4242)).is_none());
    assert!(fresh.undo());
    assert_eq!(
        fresh.page_count(),
        0,
        "unknown set_ocr must not have pushed a snapshot"
    );

    // Duplicate copies the same Arc to the new PageId.
    set.duplicate(&[0]).unwrap();
    assert_eq!(set.page_count(), 4);
    let duplicated: Vec<PageId> = set.pages().iter().map(|page| page.id).collect();
    let dup_id = duplicated[1];
    assert_ne!(dup_id, ids[0]);
    assert!(Arc::ptr_eq(set.ocr_page(dup_id).unwrap(), &page_a));
    assert!(Arc::ptr_eq(
        set.ocr_for_page_index(0).unwrap(),
        set.ocr_for_page_index(1).unwrap()
    ));

    // Move keeps OCR attached to the same PageId at its new index.
    set.move_page(0, 2).unwrap();
    assert_eq!(set.pages()[0].id, dup_id);
    assert_eq!(set.pages()[2].id, ids[0]);
    assert!(Arc::ptr_eq(set.ocr_for_page_index(2).unwrap(), &page_a));
    assert!(Arc::ptr_eq(set.ocr_for_page_index(0).unwrap(), &page_a));
    assert!(set.ocr_for_page_index(1).is_none());

    // Delete drops the OCR entry; undo restores it.
    set.delete(&[2]).unwrap();
    assert!(set.ocr_page(ids[0]).is_none());
    assert!(set.ocr_page(dup_id).is_some());
    assert!(set.undo());
    assert!(Arc::ptr_eq(set.ocr_page(ids[0]).unwrap(), &page_a));

    // Extract carries OCR only for the extracted pages.
    let extracted_index = set
        .pages()
        .iter()
        .position(|page| page.id == ids[0])
        .unwrap();
    let subset = set.extract(&[extracted_index]).unwrap();
    assert!(Arc::ptr_eq(subset.ocr_for_page_index(0).unwrap(), &page_a));
    assert!(subset.ocr_page(dup_id).is_none());
    assert_eq!(subset.ocr_document(&[0]).unwrap().pages.len(), 1);
}

#[test]
fn ocr_document_builds_ordered_document_only_when_all_pages_have_ocr() {
    let (mut set, source) = basic_set();
    set.insert_source(source, None, None).unwrap();
    let ids: Vec<PageId> = set.pages().iter().map(|page| page.id).collect();
    let first = ocr_page("first page");
    let third = ocr_page("third page");
    set.set_ocr(ids[0], first.clone());
    set.set_ocr(ids[2], third.clone());

    assert!(set.ocr_document(&[]).is_none());
    assert!(set.ocr_document(&[0, 1]).is_none());
    assert!(set.ocr_document(&[0, 3]).is_none());
    assert!(set.ocr_document(&[0, usize::MAX]).is_none());

    let document = set.ocr_document(&[2, 0]).expect("all pages have OCR");
    assert_eq!(document.engine, "unidoc");
    assert!(document.source.is_empty());
    assert!(document.title.is_empty());
    assert!(!document.scanned);
    assert_eq!(document.pages.len(), 2);
    assert_eq!(document.pages[0], *third);
    assert_eq!(document.pages[1], *first);
}

#[test]
fn saving_pdf_ignores_the_ocr_cache() {
    if !pdfium_ready() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let sample = sample_pdf();
    let original_text = pdf_text(&sample);
    let mut set = PageSet::new();
    let source = set.add_source(probe_source(&sample).unwrap());
    set.insert_source(source, None, None).unwrap();
    let count = set.page_count();
    let page_id = set.pages()[0].id;
    set.set_ocr(page_id, ocr_page("OCR-ONLY-MARKER-123"));

    let out = tmp.path().join("with-ocr.pdf");
    save_pdf(&set, None, &out).unwrap();
    let reopened_text = pdf_text(&out);
    assert!(
        !reopened_text.contains("OCR-ONLY-MARKER-123"),
        "OCR text must not be embedded into the saved PDF"
    );
    assert_eq!(probe_source(&out).unwrap().page_count, count);
    let first_line = original_text.lines().next().unwrap_or_default();
    let first_word = first_line.split_whitespace().next().unwrap_or_default();
    assert!(
        reopened_text.contains(first_word),
        "saved PDF lost original text"
    );
}

#[test]
fn page_plain_text_joins_blocks_lines_and_table_cells() {
    let page = Page {
        blocks: vec![
            Block {
                kind: "text".to_string(),
                lines: vec![
                    TextLine {
                        text: "ignored when runs exist".to_string(),
                        runs: vec![
                            TextRun {
                                text: "Hello ".to_string(),
                                ..TextRun::default()
                            },
                            TextRun {
                                text: "world".to_string(),
                                ..TextRun::default()
                            },
                        ],
                        ..TextLine::default()
                    },
                    TextLine {
                        text: "second line".to_string(),
                        ..TextLine::default()
                    },
                ],
                ..Block::default()
            },
            Block {
                kind: "text".to_string(),
                text: "Plain\ntext".to_string(),
                ..Block::default()
            },
            Block {
                kind: "table".to_string(),
                table: Some(Table {
                    rows: vec![vec!["fallback".to_string(), "row".to_string()]],
                    cells: vec![
                        vec![
                            Some(TableCell {
                                text: "A1".to_string(),
                                ..TableCell::default()
                            }),
                            Some(TableCell {
                                text: "B1".to_string(),
                                ..TableCell::default()
                            }),
                        ],
                        vec![
                            Some(TableCell {
                                text: "A2".to_string(),
                                ..TableCell::default()
                            }),
                            None,
                            Some(TableCell {
                                text: "  ".to_string(),
                                ..TableCell::default()
                            }),
                        ],
                    ],
                    ..Table::default()
                }),
                ..Block::default()
            },
            Block {
                kind: "table".to_string(),
                table: Some(Table {
                    rows: vec![vec!["Row".to_string(), String::new(), "Two".to_string()]],
                    ..Table::default()
                }),
                ..Block::default()
            },
        ],
        furniture: vec![Block {
            kind: "footer".to_string(),
            text: "Page footer".to_string(),
            ..Block::default()
        }],
        ..Page::default()
    };
    assert_eq!(
        page_plain_text(&page),
        "Hello world\nsecond line\nPlain\ntext\nA1\tB1\nA2\nRow\tTwo"
    );
}
