use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use page2bit_core::page_set::{probe_source, save_plan, PageSet, SourceKind};
use page2bit_core::pdf_view::{ExportScale, ImageExportFormat, PageText};
use page2bit_viewer::view::displayed_size_pt;
use page2bit_viewer::worker::{
    rerender_allowed, same_file_path, PdfWorker, WorkerCommand, WorkerEvent, WorkerPage,
};

/// PDFium is a process-wide global in the core crate; serialize tests that
/// touch it so each worker is the only thread using it.
static PDFIUM_LOCK: Mutex<()> = Mutex::new(());

fn sample_pdf() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples/quarterly-review.pdf")
}

fn wait_event(worker: &PdfWorker, timeout: Duration) -> WorkerEvent {
    let start = Instant::now();
    loop {
        if let Some(event) = worker.poll().into_iter().next() {
            return event;
        }
        assert!(
            start.elapsed() < timeout,
            "timed out after {timeout:?} waiting for worker event"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn worker_page(path: &Path, kind: &SourceKind, page_index: usize, rotation: i32) -> WorkerPage {
    let _ = path;
    WorkerPage {
        source_path: match kind {
            SourceKind::Pdf(path) | SourceKind::Image(path) => path.clone(),
        },
        source_kind: kind.clone(),
        page_index,
        rotation,
    }
}

#[test]
fn rerender_allowed_matches_generation() {
    assert!(rerender_allowed(0, 0));
    assert!(rerender_allowed(7, 7));
    assert!(!rerender_allowed(6, 7));
    assert!(!rerender_allowed(8, 7));
}

#[test]
fn same_file_path_matches_equal_and_canonical_equivalent_paths() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("doc.pdf");
    std::fs::write(&file, b"x").unwrap();
    let other = temp.path().join("other.pdf");
    std::fs::write(&other, b"y").unwrap();

    // Exact equality (including non-existent paths).
    assert!(same_file_path(&file, &file));
    assert!(same_file_path(
        Path::new("missing/a.pdf"),
        Path::new("missing/a.pdf")
    ));
    // Canonicalize fallback: an explicit `.` segment resolves to the same file.
    let dotted = PathBuf::from(format!("{}/./doc.pdf", temp.path().display()));
    assert!(same_file_path(&dotted, &file));
    // Different files and one missing path are not equal.
    assert!(!same_file_path(&file, &other));
    assert!(!same_file_path(
        Path::new("missing/a.pdf"),
        Path::new("missing/b.pdf")
    ));
    assert!(!same_file_path(&file, Path::new("missing/a.pdf")));
}

#[test]
fn pdfium_worker_probe_render_text_thumbnail_region_write_and_survive_corrupt() {
    let _guard = PDFIUM_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !page2bit_core::pdfium::pdfium_available() {
        eprintln!("skipping PDFium worker test: PDFium library not available");
        return;
    }
    let sample = sample_pdf();
    assert!(sample.is_file(), "sample PDF missing: {}", sample.display());
    let worker = PdfWorker::spawn();

    // Probe the sample PDF.
    worker.send(WorkerCommand::ProbeSource {
        path: sample.clone(),
        request_id: 1,
    });
    let info = match wait_event(&worker, Duration::from_secs(30)) {
        WorkerEvent::SourceProbed {
            request_id: 1,
            path,
            result: Ok(info),
        } => {
            assert_eq!(path, sample);
            assert_eq!(info.page_count, 3);
            assert!(matches!(&info.kind, SourceKind::Pdf(p) if p == sample.as_path()));
            assert_eq!(info.page_sizes_pt.len(), 3);
            assert_eq!(info.page_rotations.len(), 3);
            info
        }
        other => panic!("unexpected event: {other:?}"),
    };

    // Render page 0 at scale 1.0 (72 dpi).
    let page0 = worker_page(&sample, &info.kind, 0, info.page_rotations[0]);
    worker.send(WorkerCommand::RenderPage {
        page: page0.clone(),
        scale: 1.0,
        generation: 7,
        request_id: 2,
    });
    match wait_event(&worker, Duration::from_secs(30)) {
        WorkerEvent::PageRendered {
            request_id: 2,
            generation: 7,
            page,
            result: Ok(rendered),
        } => {
            assert_eq!(page.page_index, 0);
            assert!(!rendered.rgba.is_empty());
            assert_eq!(rendered.rgba.len(), rendered.width * rendered.height * 4);
            let displayed = displayed_size_pt(info.page_sizes_pt[0], info.page_rotations[0]);
            let expected_w = displayed[0].round() as usize;
            let expected_h = displayed[1].round() as usize;
            assert!(
                rendered.width.abs_diff(expected_w) <= 1,
                "width {} vs {expected_w}",
                rendered.width
            );
            assert!(
                rendered.height.abs_diff(expected_h) <= 1,
                "height {} vs {expected_h}",
                rendered.height
            );
            // The page has white margins so at least one pixel must be opaque.
            assert!(rendered
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[3] == 255));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Corrupt PDF: render must fail, worker must remain alive.
    let temp = tempfile::tempdir().unwrap();
    let corrupt = temp.path().join("corrupt.pdf");
    std::fs::write(&corrupt, b"this is definitely not a PDF file").unwrap();
    let corrupt_kind = SourceKind::Pdf(corrupt.clone());
    worker.send(WorkerCommand::RenderPage {
        page: worker_page(&corrupt, &corrupt_kind, 0, 0),
        scale: 1.0,
        generation: 1,
        request_id: 3,
    });
    match wait_event(&worker, Duration::from_secs(20)) {
        WorkerEvent::PageRendered {
            request_id: 3,
            result: Err(message),
            ..
        } => assert!(!message.is_empty()),
        other => panic!("expected render error, got {other:?}"),
    }

    // A corrupt probe fails too, and the worker stays usable afterwards.
    worker.send(WorkerCommand::ProbeSource {
        path: corrupt.clone(),
        request_id: 4,
    });
    match wait_event(&worker, Duration::from_secs(20)) {
        WorkerEvent::SourceProbed {
            request_id: 4,
            result: Err(message),
            ..
        } => assert!(!message.is_empty()),
        other => panic!("expected probe error, got {other:?}"),
    }
    worker.send(WorkerCommand::ProbeSource {
        path: sample.clone(),
        request_id: 5,
    });
    match wait_event(&worker, Duration::from_secs(20)) {
        WorkerEvent::SourceProbed {
            request_id: 5,
            result: Ok(info),
            ..
        } => assert_eq!(info.page_count, 3),
        other => panic!("worker did not survive corrupt input: {other:?}"),
    }

    // Thumbnail height 160 px.
    worker.send(WorkerCommand::RenderThumbnail {
        page: page0.clone(),
        height_px: 160,
        request_id: 6,
    });
    match wait_event(&worker, Duration::from_secs(30)) {
        WorkerEvent::ThumbnailRendered {
            request_id: 6,
            page,
            result: Ok(rendered),
        } => {
            assert_eq!(page.page_index, 0);
            assert!(
                rendered.height.abs_diff(160) <= 2,
                "thumbnail height {}",
                rendered.height
            );
            assert!(rendered.width > 0);
            assert_eq!(rendered.rgba.len(), rendered.width * rendered.height * 4);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Text extraction.
    worker.send(WorkerCommand::ExtractText {
        page: page0.clone(),
        request_id: 7,
    });
    match wait_event(&worker, Duration::from_secs(30)) {
        WorkerEvent::TextExtracted {
            request_id: 7,
            result: Ok(text),
            ..
        } => {
            assert!(!text.text.is_empty(), "expected text from sample PDF");
            assert!(!text.glyphs.is_empty());
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Region render at 72 dpi for a 100x80 pt clip.
    worker.send(WorkerCommand::RenderRegion {
        page: page0.clone(),
        region_pt: [0.0, 0.0, 100.0, 80.0],
        dpi: 72.0,
        request_id: 8,
    });
    match wait_event(&worker, Duration::from_secs(30)) {
        WorkerEvent::RegionRendered {
            request_id: 8,
            result: Ok(rendered),
            ..
        } => {
            assert!(
                rendered.width.abs_diff(100) <= 1,
                "region width {}",
                rendered.width
            );
            assert!(
                rendered.height.abs_diff(80) <= 1,
                "region height {}",
                rendered.height
            );
            assert_eq!(rendered.rgba.len(), rendered.width * rendered.height * 4);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // WritePdf a single-page plan, then probe the saved file.
    let mut set = PageSet::new();
    let source_id = set.add_source(info.clone());
    set.insert_source(source_id, Some(&[0]), None).unwrap();
    let plan = save_plan(&set, None).unwrap();
    let out = temp.path().join("saved.pdf");
    worker.send(WorkerCommand::WritePdf {
        plan,
        out: out.clone(),
        request_id: 9,
    });
    match wait_event(&worker, Duration::from_secs(30)) {
        WorkerEvent::PdfWritten {
            request_id: 9,
            out: event_out,
            result: Ok(()),
        } => assert_eq!(event_out, out),
        other => panic!("unexpected event: {other:?}"),
    }
    assert!(out.is_file(), "saved PDF missing");
    assert!(std::fs::metadata(&out).unwrap().len() > 0);

    worker.send(WorkerCommand::ProbeSource {
        path: out.clone(),
        request_id: 10,
    });
    match wait_event(&worker, Duration::from_secs(30)) {
        WorkerEvent::SourceProbed {
            request_id: 10,
            result: Ok(saved_info),
            ..
        } => assert_eq!(saved_info.page_count, 1),
        other => panic!("unexpected event: {other:?}"),
    }

    // CloseSource drops the cached document; the worker still responds.
    worker.send(WorkerCommand::CloseSource {
        path: sample.clone(),
    });
    worker.send(WorkerCommand::ProbeSource {
        path: sample.clone(),
        request_id: 11,
    });
    match wait_event(&worker, Duration::from_secs(30)) {
        WorkerEvent::SourceProbed {
            request_id: 11,
            result: Ok(info),
            ..
        } => assert_eq!(info.page_count, 3),
        other => panic!("unexpected event: {other:?}"),
    }

    drop(worker);
    std::thread::sleep(Duration::from_millis(50));
}

#[test]
fn pdfium_worker_write_pdf_over_open_source_succeeds_and_reloads() {
    let _guard = PDFIUM_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !page2bit_core::pdfium::pdfium_available() {
        eprintln!("skipping PDFium worker overwrite test: PDFium library not available");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let copy = temp.path().join("doc.pdf");
    std::fs::copy(sample_pdf(), &copy).unwrap();
    let worker = PdfWorker::spawn();

    worker.send(WorkerCommand::ProbeSource {
        path: copy.clone(),
        request_id: 1,
    });
    let info = match wait_event(&worker, Duration::from_secs(30)) {
        WorkerEvent::SourceProbed {
            request_id: 1,
            result: Ok(info),
            ..
        } => info,
        other => panic!("unexpected event: {other:?}"),
    };
    assert_eq!(info.page_count, 3);

    // Rendering loads the document into the worker's open-document cache; on
    // Windows an open PDFium handle must not block atomically replacing the
    // same file on Save.
    let page0 = worker_page(&copy, &info.kind, 0, 0);
    worker.send(WorkerCommand::RenderPage {
        page: page0.clone(),
        scale: 0.5,
        generation: 1,
        request_id: 2,
    });
    match wait_event(&worker, Duration::from_secs(30)) {
        WorkerEvent::PageRendered {
            request_id: 2,
            result: Ok(_),
            ..
        } => {}
        other => panic!("unexpected event: {other:?}"),
    }

    // Overwrite the open source with a 2-page subset.
    let mut set = PageSet::new();
    let source_id = set.add_source(info.clone());
    set.insert_source(source_id, Some(&[0, 2]), None).unwrap();
    let plan = save_plan(&set, None).unwrap();
    worker.send(WorkerCommand::WritePdf {
        plan,
        out: copy.clone(),
        request_id: 3,
    });
    match wait_event(&worker, Duration::from_secs(30)) {
        WorkerEvent::PdfWritten {
            request_id: 3,
            result: Ok(()),
            ..
        } => {}
        other => panic!("saving over an open source failed: {other:?}"),
    }

    // The worker must see the new file contents afterwards (2 pages, renders).
    worker.send(WorkerCommand::ProbeSource {
        path: copy.clone(),
        request_id: 4,
    });
    let reloaded = match wait_event(&worker, Duration::from_secs(30)) {
        WorkerEvent::SourceProbed {
            request_id: 4,
            result: Ok(info),
            ..
        } => info,
        other => panic!("unexpected event: {other:?}"),
    };
    assert_eq!(reloaded.page_count, 2);
    let page0_new = worker_page(&copy, &reloaded.kind, 0, 0);
    worker.send(WorkerCommand::RenderPage {
        page: page0_new,
        scale: 0.5,
        generation: 2,
        request_id: 5,
    });
    match wait_event(&worker, Duration::from_secs(30)) {
        WorkerEvent::PageRendered {
            request_id: 5,
            result: Ok(rendered),
            ..
        } => assert!(!rendered.rgba.is_empty()),
        other => panic!("unexpected event: {other:?}"),
    }
    drop(worker);
    std::thread::sleep(Duration::from_millis(50));
}

#[test]
fn image_source_worker_works_without_pdfium() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("page.png");
    let image = image::RgbaImage::from_pixel(64, 48, image::Rgba([10, 120, 220, 255]));
    image.save(&path).unwrap();

    let worker = PdfWorker::spawn();
    worker.send(WorkerCommand::ProbeSource {
        path: path.clone(),
        request_id: 1,
    });
    let info = match wait_event(&worker, Duration::from_secs(10)) {
        WorkerEvent::SourceProbed {
            request_id: 1,
            path: event_path,
            result: Ok(info),
        } => {
            assert_eq!(event_path, path);
            assert_eq!(info.page_count, 1);
            assert_eq!(info.page_rotations, vec![0]);
            assert!(matches!(&info.kind, SourceKind::Image(p) if p == path.as_path()));
            info
        }
        other => panic!("unexpected event: {other:?}"),
    };
    // Natural geometry at the default 96 dpi: 64x48 px -> 48x36 pt.
    assert!((info.page_sizes_pt[0][0] - 48.0).abs() < 1e-6);
    assert!((info.page_sizes_pt[0][1] - 36.0).abs() < 1e-6);

    let page = worker_page(&path, &info.kind, 0, 0);
    worker.send(WorkerCommand::RenderPage {
        page: page.clone(),
        scale: 1.0,
        generation: 3,
        request_id: 2,
    });
    match wait_event(&worker, Duration::from_secs(10)) {
        WorkerEvent::PageRendered {
            request_id: 2,
            generation: 3,
            result: Ok(rendered),
            ..
        } => {
            assert_eq!((rendered.width, rendered.height), (48, 36));
            assert_eq!(rendered.rgba.len(), 48 * 36 * 4);
            assert_eq!(&rendered.rgba[0..4], &[10, 120, 220, 255]);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Rotated render swaps dimensions.
    worker.send(WorkerCommand::RenderPage {
        page: worker_page(&path, &info.kind, 0, 90),
        scale: 1.0,
        generation: 4,
        request_id: 3,
    });
    match wait_event(&worker, Duration::from_secs(10)) {
        WorkerEvent::PageRendered {
            request_id: 3,
            result: Ok(rendered),
            ..
        } => assert_eq!((rendered.width, rendered.height), (36, 48)),
        other => panic!("unexpected event: {other:?}"),
    }

    // Images have no text layer.
    worker.send(WorkerCommand::ExtractText {
        page: page.clone(),
        request_id: 4,
    });
    match wait_event(&worker, Duration::from_secs(10)) {
        WorkerEvent::TextExtracted {
            request_id: 4,
            result: Ok(text),
            ..
        } => assert_eq!(text, PageText::default()),
        other => panic!("unexpected event: {other:?}"),
    }

    // Thumbnail with height 96 px.
    worker.send(WorkerCommand::RenderThumbnail {
        page: page.clone(),
        height_px: 96,
        request_id: 5,
    });
    match wait_event(&worker, Duration::from_secs(10)) {
        WorkerEvent::ThumbnailRendered {
            request_id: 5,
            result: Ok(rendered),
            ..
        } => {
            assert!(
                rendered.height.abs_diff(96) <= 2,
                "thumbnail height {}",
                rendered.height
            );
            assert!(
                rendered.width.abs_diff(128) <= 2,
                "thumbnail width {}",
                rendered.width
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Region render at 144 dpi of a 12x9 pt clip -> 24x18 px.
    worker.send(WorkerCommand::RenderRegion {
        page,
        region_pt: [0.0, 0.0, 12.0, 9.0],
        dpi: 144.0,
        request_id: 6,
    });
    match wait_event(&worker, Duration::from_secs(10)) {
        WorkerEvent::RegionRendered {
            request_id: 6,
            result: Ok(rendered),
            ..
        } => {
            assert!(
                rendered.width.abs_diff(24) <= 1,
                "region width {}",
                rendered.width
            );
            assert!(
                rendered.height.abs_diff(18) <= 1,
                "region height {}",
                rendered.height
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Missing image page fails cleanly.
    worker.send(WorkerCommand::RenderPage {
        page: worker_page(&path, &info.kind, 5, 0),
        scale: 1.0,
        generation: 5,
        request_id: 7,
    });
    match wait_event(&worker, Duration::from_secs(10)) {
        WorkerEvent::PageRendered {
            request_id: 7,
            result: Err(message),
            ..
        } => assert!(!message.is_empty()),
        other => panic!("expected error for missing page, got {other:?}"),
    }
}

#[test]
fn pdfium_worker_exports_page_images_and_reports_invalid_dpi() {
    let _guard = PDFIUM_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !page2bit_core::pdfium::pdfium_available() {
        eprintln!("skipping PDFium worker export test: PDFium library not available");
        return;
    }
    let sample = sample_pdf();
    let info = probe_source(&sample).expect("sample source probes");
    let mut set = PageSet::new();
    let source_id = set.add_source(info);
    set.insert_source(source_id, Some(&[0]), None).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let worker = PdfWorker::spawn();

    worker.send(WorkerCommand::ExportPageImages {
        set: set.clone(),
        indices: vec![0],
        scale: ExportScale::Dpi(72.0),
        format: ImageExportFormat::Png,
        out_dir: temp.path().to_path_buf(),
        pattern: "{name}-page-{n}".to_string(),
        request_id: 31,
    });
    match wait_event(&worker, Duration::from_secs(30)) {
        WorkerEvent::ImagesExported {
            request_id: 31,
            result: Ok(paths),
        } => {
            assert_eq!(paths.len(), 1);
            assert!(paths[0].is_file(), "exported image missing: {:?}", paths[0]);
            assert!(
                paths[0]
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name == "quarterly-review-page-1.png"),
                "unexpected file name: {:?}",
                paths[0]
            );
            assert!(std::fs::metadata(&paths[0]).unwrap().len() > 0);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Invalid DPI is rejected by core validation and reported as an error
    // event; the worker thread stays alive for subsequent commands.
    worker.send(WorkerCommand::ExportPageImages {
        set: set.clone(),
        indices: vec![0],
        scale: ExportScale::Dpi(10.0),
        format: ImageExportFormat::Png,
        out_dir: temp.path().to_path_buf(),
        pattern: "{name}-page-{n}".to_string(),
        request_id: 32,
    });
    match wait_event(&worker, Duration::from_secs(20)) {
        WorkerEvent::ImagesExported {
            request_id: 32,
            result: Err(message),
        } => assert!(
            message.contains("72") && message.contains("600"),
            "unexpected error: {message}"
        ),
        other => panic!("expected export error, got {other:?}"),
    }

    worker.send(WorkerCommand::ProbeSource {
        path: sample,
        request_id: 33,
    });
    match wait_event(&worker, Duration::from_secs(20)) {
        WorkerEvent::SourceProbed {
            request_id: 33,
            result: Ok(probed),
            ..
        } => assert_eq!(probed.page_count, 3),
        other => panic!("worker did not survive export error: {other:?}"),
    }
    drop(worker);
    std::thread::sleep(Duration::from_millis(50));
}
