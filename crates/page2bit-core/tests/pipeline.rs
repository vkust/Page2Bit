//! Conversion pipeline tests: UniDoc end-to-end, images, detection, errors.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use image::RgbaImage;
use page2bit_core::error::ErrorKind;
use page2bit_core::libreoffice::validate_libreoffice_output;
use page2bit_core::pipeline::{convert, detect, has_dominant_merged_table, parse, ConvertOptions};
use zip::ZipArchive;

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn sample_pdf() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("samples")
        .join("quarterly-review.pdf")
}

fn make_png(path: &Path) {
    let mut image = RgbaImage::new(320, 200);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        *pixel = image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255]);
    }
    image.save(path).unwrap();
}

fn zip_names(path: &Path) -> Vec<String> {
    let file = fs::File::open(path).unwrap();
    let mut archive = ZipArchive::new(file).unwrap();
    (0..archive.len())
        .map(|index| archive.by_index(index).unwrap().name().to_string())
        .collect()
}

fn zip_text(path: &Path, name: &str) -> String {
    let file = fs::File::open(path).unwrap();
    let mut archive = ZipArchive::new(file).unwrap();
    let mut entry = archive.by_name(name).unwrap();
    let mut text = String::new();
    std::io::Read::read_to_string(&mut entry, &mut text).unwrap();
    text
}

fn produced_path(produced: &[(String, String)], format: &str) -> String {
    produced
        .iter()
        .find(|(fmt, _)| fmt == format)
        .map(|(_, path)| path.clone())
        .unwrap_or_else(|| panic!("missing format {format}"))
}

/// Concatenate all `<w:t>` text nodes in a `word/document.xml` string.
fn document_xml_text(xml: &str) -> String {
    let mut text = String::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<w:t") {
        let after_name = &rest[start..];
        let Some(open_end) = after_name.find('>') else {
            break;
        };
        if after_name[..open_end].contains('/') {
            rest = &after_name[open_end + 1..];
            continue;
        }
        let content_start = start + open_end + 1;
        let Some(close) = rest[content_start..].find("</w:t>") else {
            break;
        };
        text.push_str(&rest[content_start..content_start + close]);
        rest = &rest[content_start + close + 6..];
    }
    text
}

#[test]
fn image_native_renders_all_formats_and_detects() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    make_png(&png);
    let src = png.to_string_lossy().into_owned();
    let info = detect(&src).unwrap();
    assert!(info.scanned);
    assert_eq!(info.pages, 1);
    assert_eq!(info.chars, 0);
    assert_eq!(info.tables, 0);
    assert_eq!(info.columns, 1);
    assert!(!info.multi_column);
    assert_eq!(info.recommended_engine, "unidoc");

    let out = tmp.path().join("out");
    let formats: Vec<String> = ["docx", "pptx", "xlsx", "md"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let produced = convert(
        &src,
        Some(&out.to_string_lossy()),
        ConvertOptions {
            formats: &formats,
            engine: "native",
            stem: None,
            docx_mode: "layout",
            progress: None,
            cancel: None,
        },
    )
    .unwrap();
    assert_eq!(produced.len(), 4);
    let docx = PathBuf::from(produced_path(&produced, "docx"));
    let document_xml = zip_text(&docx, "word/document.xml");
    assert!(document_xml.contains("<wp:anchor"));
    assert!(document_xml.contains("<a:blip"));
    assert!(zip_names(&docx)
        .iter()
        .any(|name| name.starts_with("word/media/")));

    // Flow DOCX keeps an inline picture.
    let flow_dir = tmp.path().join("flow");
    let docx_only = vec!["docx".to_string()];
    let flow = convert(
        &src,
        Some(&flow_dir.to_string_lossy()),
        ConvertOptions {
            formats: &docx_only,
            engine: "native",
            stem: Some("photo-flow"),
            docx_mode: "flow",
            progress: None,
            cancel: None,
        },
    )
    .unwrap();
    let flow_path = PathBuf::from(&flow[0].1);
    assert_eq!(flow_path.file_name().unwrap(), "photo-flow.docx");
    let flow_xml = zip_text(&flow_path, "word/document.xml");
    assert!(flow_xml.contains("inline") || flow_xml.contains("<w:drawing"));

    let pptx = PathBuf::from(produced_path(&produced, "pptx"));
    assert!(zip_names(&pptx)
        .iter()
        .any(|name| name == "ppt/slides/slide1.xml"));
    let xlsx = PathBuf::from(produced_path(&produced, "xlsx"));
    let workbook = zip_text(&xlsx, "xl/workbook.xml");
    assert!(workbook.contains("Документ"));
    assert!(workbook.contains("Index"));
    let md = fs::read_to_string(produced_path(&produced, "md")).unwrap();
    assert!(md.contains("data:image/png;base64,"));
}

#[test]
fn broken_image_and_invalid_formats_are_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let bad = tmp.path().join("broken.png");
    fs::write(&bad, b"not an image".repeat(20)).unwrap();
    let src = bad.to_string_lossy().into_owned();
    let info = detect(&src).unwrap_err();
    assert_eq!(info.kind, ErrorKind::Input);
    assert!(info.message.contains("cannot read image"));

    let formats = vec!["exe".to_string()];
    let err = convert(
        &src,
        Some(&tmp.path().join("out").to_string_lossy()),
        ConvertOptions {
            formats: &formats,
            engine: "native",
            stem: None,
            docx_mode: "layout",
            progress: None,
            cancel: None,
        },
    )
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Value);
    assert!(err.message.contains("unsupported target 'exe'"));
    assert!(err.message.contains("docx, pptx, xlsx, md"));

    let empty: Vec<String> = Vec::new();
    let err = convert(
        &src,
        None,
        ConvertOptions {
            formats: &empty,
            engine: "native",
            stem: None,
            docx_mode: "flow",
            progress: None,
            cancel: None,
        },
    )
    .unwrap_err();
    assert!(err.message.contains("no target formats requested"));

    let formats = vec!["docx".to_string()];
    let err = convert(
        &src,
        Some(&tmp.path().join("out").to_string_lossy()),
        ConvertOptions {
            formats: &formats,
            engine: "native",
            stem: None,
            docx_mode: "bogus",
            progress: None,
            cancel: None,
        },
    )
    .unwrap_err();
    assert!(err.message.contains("DOCX layout mode"));
}

#[test]
fn convert_progress_and_cancel_callbacks() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    make_png(&png);
    let src = png.to_string_lossy().into_owned();
    let formats = vec!["docx".to_string(), "md".to_string()];
    let mut events: Vec<(f64, String)> = Vec::new();
    let mut progress = |fraction: f64, stage: &str| {
        events.push((fraction, stage.to_string()));
    };
    let out = tmp.path().join("out");
    convert(
        &src,
        Some(&out.to_string_lossy()),
        ConvertOptions {
            formats: &formats,
            engine: "native",
            stem: None,
            docx_mode: "layout",
            progress: Some(&mut progress),
            cancel: None,
        },
    )
    .unwrap();
    let stages: Vec<&str> = events.iter().map(|(_, stage)| stage.as_str()).collect();
    assert_eq!(stages[0], "parse");
    assert_eq!(stages[1], "parsed");
    assert!(stages.contains(&"render docx"));
    assert!(stages.contains(&"rendered docx"));
    assert!(stages.contains(&"render md"));
    assert_eq!(stages.last().copied(), Some("done"));
    assert_eq!(events.last().unwrap().0, 1.0);

    let cancelled = || true;
    let err = convert(
        &src,
        Some(&out.to_string_lossy()),
        ConvertOptions {
            formats: &formats,
            engine: "native",
            stem: None,
            docx_mode: "layout",
            progress: None,
            cancel: Some(&cancelled),
        },
    )
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Cancelled);
}

#[test]
fn libreoffice_validation_and_unsupported_format() {
    let tmp = tempfile::tempdir().unwrap();
    let tiny = tmp.path().join("tiny.docx");
    fs::write(&tiny, b"x").unwrap();
    let err = validate_libreoffice_output(&tiny.to_string_lossy()).unwrap_err();
    assert!(err.message.contains("no usable file"), "{}", err.message);

    let error_doc = tmp.path().join("error.docx");
    let payload = format!("{:>300}", "This PDF file is encrypted and can't be opened.");
    fs::write(&error_doc, payload).unwrap();
    let err = validate_libreoffice_output(&error_doc.to_string_lossy()).unwrap_err();
    assert!(
        err.message.contains("PDF import is not working"),
        "{}",
        err.message
    );

    let err =
        page2bit_core::convert_with_libreoffice("/nonexistent.pdf", "xlsx", None).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Value);
    assert!(
        err.message.contains("LibreOffice path supports"),
        "{}",
        err.message
    );
}

fn unidoc_available() -> bool {
    page2bit_core::unidoc::unidoc_bin().is_some()
}

#[test]
fn image_to_pdf_is_readable_by_unidoc() {
    let _lock = ENV_LOCK.lock().unwrap();
    if !unidoc_available() {
        eprintln!("skipping: unidoc-engine not installed");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    make_png(&png);
    let pdf = tmp.path().join("wrapped.pdf");
    page2bit_core::image_input::image_to_pdf(&png.to_string_lossy(), &pdf.to_string_lossy())
        .unwrap();
    let src = pdf.to_string_lossy().into_owned();
    let info = detect(&src).unwrap();
    assert_eq!(info.pages, 1);
    assert!(info.scanned);
    let doc = parse(&src, "unidoc").unwrap();
    assert_eq!(doc.pages.len(), 1);
}

#[test]
fn word_positions_are_attached_via_pdfium() {
    let _lock = ENV_LOCK.lock().unwrap();
    if !unidoc_available() || !page2bit_core::word_positions::pdfium_available() {
        eprintln!("skipping: unidoc-engine or PDFium library not installed");
        return;
    }
    let src = sample_pdf().to_string_lossy().into_owned();
    let mut doc = parse(&src, "unidoc").unwrap();
    assert!(page2bit_core::word_positions::needs_word_positions(&doc));
    let lines_before: usize = doc
        .pages
        .iter()
        .flat_map(|page| page.blocks.iter())
        .flat_map(|block| block.lines.iter())
        .filter(|line| !line.text.trim().is_empty())
        .count();
    assert!(lines_before > 0);
    page2bit_core::word_positions::attach_word_positions(&mut doc, &src);
    let with_boxes: Vec<&page2bit_render::model::TextLine> = doc
        .pages
        .iter()
        .flat_map(|page| page.blocks.iter())
        .flat_map(|block| block.lines.iter())
        .filter(|line| !line.word_boxes.is_empty())
        .collect();
    assert!(!with_boxes.is_empty());
    let heading = with_boxes
        .iter()
        .find(|line| line.text.contains("Quarterly Operations Review"))
        .expect("heading line carries word boxes");
    assert_eq!(
        heading.word_boxes.len(),
        heading.text.split_whitespace().count()
    );
    // Non-empty lines should mostly be matched; unmatched ones simply keep no boxes.
    assert!(with_boxes.len() >= lines_before / 2);
}

#[test]
fn unidoc_parse_convert_detect_sample() {
    let _lock = ENV_LOCK.lock().unwrap();
    if !unidoc_available() {
        eprintln!("skipping: unidoc-engine not installed");
        return;
    }
    let pdf = sample_pdf();
    let src = pdf.to_string_lossy().into_owned();
    let doc = parse(&src, "unidoc").unwrap();
    assert_eq!(doc.engine, "unidoc");
    assert_eq!(doc.title, "Quarterly Operations Review");
    assert_eq!(doc.pages.len(), 3);
    assert!(!doc.scanned);
    assert_eq!(
        Path::new(&doc.source).file_name().unwrap(),
        "quarterly-review.pdf"
    );
    let tables: usize = doc
        .pages
        .iter()
        .flat_map(|page| page.blocks.iter())
        .filter(|block| block.kind == "table" && block.table.is_some())
        .count();
    assert!(
        tables >= 2,
        "both tables on the sample PDF must be detected"
    );

    let info = detect(&src).unwrap();
    assert_eq!(info.recommended_engine, "unidoc");
    assert!(!info.scanned);
    assert!(info.tables >= 2);
    assert_eq!(info.pages, 3);

    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("out");
    let formats: Vec<String> = ["docx", "xlsx", "pptx", "md"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let produced = convert(
        &src,
        Some(&out.to_string_lossy()),
        ConvertOptions {
            formats: &formats,
            engine: "unidoc",
            stem: None,
            docx_mode: "flow",
            progress: None,
            cancel: None,
        },
    )
    .unwrap();
    for (fmt, path) in &produced {
        let min = if fmt == "md" { 100 } else { 1000 };
        assert!(
            fs::metadata(path).unwrap().len() > min,
            "{fmt} too small at {path}"
        );
    }
    let docx = PathBuf::from(produced_path(&produced, "docx"));
    let xml = zip_text(&docx, "word/document.xml");
    let flow_text = document_xml_text(&xml);
    let normalized: String = flow_text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(normalized.contains("Quarterly Operations Review"));
    assert!(normalized.contains("Highlights"));
    let md = fs::read_to_string(produced_path(&produced, "md")).unwrap();
    assert!(md.starts_with("# Quarterly Operations Review"));
    assert!(md.contains("Highlights"));

    // Layout DOCX: VML textboxes and floating tables.
    let layout_dir = tmp.path().join("layout");
    let docx_only = vec!["docx".to_string()];
    let layout = convert(
        &src,
        Some(&layout_dir.to_string_lossy()),
        ConvertOptions {
            formats: &docx_only,
            engine: "unidoc",
            stem: None,
            docx_mode: "layout",
            progress: None,
            cancel: None,
        },
    )
    .unwrap();
    let layout_path = PathBuf::from(&layout[0].1);
    let layout_xml = zip_text(&layout_path, "word/document.xml");
    assert!(layout_xml.contains("txbxContent"));
    assert!(layout_xml.contains("tblpPr"));
    assert!(layout_xml.contains("Quarterly Operations Review"));
}

#[test]
fn detect_counts_two_and_three_columns_on_corpus() {
    let _lock = ENV_LOCK.lock().unwrap();
    if !unidoc_available() {
        eprintln!("skipping: unidoc-engine not installed");
        return;
    }
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("benchmarks")
        .join("corpus");
    for (name, columns) in [("02_two_column.pdf", 2), ("07_three_column.pdf", 3)] {
        let path = corpus.join(name);
        if !path.is_file() {
            continue;
        }
        let info = detect(&path.to_string_lossy()).unwrap();
        assert_eq!(info.columns, columns, "{name}");
        assert!(info.multi_column, "{name}");
        assert!(!info.scanned, "{name}");
    }
}

#[test]
fn dominant_merged_table_detection() {
    use page2bit_render::model::{Block, Document, Page, Table, TableCell};
    let cell = TableCell {
        rowspan: 2,
        colspan: 1,
        ..TableCell::default()
    };
    let table = Table {
        rows: vec![vec!["A".into(), "B".into()], vec!["1".into(), "2".into()]],
        bbox: Some([10.0, 10.0, 590.0, 400.0]),
        cells: vec![vec![Some(cell), None]],
        ..Table::default()
    };
    let doc = Document {
        pages: vec![Page {
            width: 600.0,
            height: 800.0,
            blocks: vec![Block {
                kind: "table".into(),
                bbox: [10.0, 10.0, 590.0, 400.0],
                table: Some(table),
                ..Block::default()
            }],
            ..Page::default()
        }],
        ..Document::default()
    };
    assert!(has_dominant_merged_table(&doc));
}

#[test]
fn missing_unidoc_reports_engine_error_and_native_image_still_works() {
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    make_png(&png);
    let pdf = sample_pdf();
    let previous = [
        ("UNIDOC_ENGINE_BIN", env::var_os("UNIDOC_ENGINE_BIN")),
        ("PDFTOALL_UNIDOC_DIR", env::var_os("PDFTOALL_UNIDOC_DIR")),
        ("PATH", env::var_os("PATH")),
    ];
    env::set_var("UNIDOC_ENGINE_BIN", tmp.path().join("missing-engine.exe"));
    env::set_var("PDFTOALL_UNIDOC_DIR", tmp.path().join("no-pack"));
    env::set_var("PATH", "");

    let err = parse(&pdf.to_string_lossy(), "auto").unwrap_err();
    assert_eq!(err.kind, ErrorKind::Engine);
    assert!(err.message.contains("UniDoc"), "{}", err.message);

    let err = parse(&pdf.to_string_lossy(), "native").unwrap_err();
    assert_eq!(err.kind, ErrorKind::Engine);

    // Explicit native images still embed pictures without UniDoc.
    let doc = parse(&png.to_string_lossy(), "native").unwrap();
    assert_eq!(doc.engine, "native");
    assert_eq!(doc.pages[0].blocks[0].kind, "image");

    for (key, value) in previous {
        match value {
            Some(value) => env::set_var(key, value),
            None => env::remove_var(key),
        }
    }
}
