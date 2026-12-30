//! OCR model, conversion source selection, cached rendering, job lifecycle and
//! output naming.

use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use page2bit_core::page_set::{page_plain_text, PageId, PageSet, SourceInfo, SourceKind};
use page2bit_render::docx::render_docx_mode_bytes;
use page2bit_render::model::{Block, Document, Page, TextLine, TextRun};
use page2bit_render::render_markdown;
use page2bit_viewer::jobs::{
    parse_convert_output, render_document_bytes, spawn_cached_conversion, unique_output_path,
    ConversionJob, JobState, TargetFormat,
};
use page2bit_viewer::ocr::{
    choose_conversion_source, map_install_progress, map_ocr_pages, search_ocr_text,
    ConversionSource,
};

fn text_block(text: &str) -> Block {
    Block {
        kind: "text".to_string(),
        text: text.to_string(),
        font_size: 12.0,
        font_name: "Arial".to_string(),
        lines: vec![TextLine {
            text: text.to_string(),
            bbox: [40.0, 40.0, 400.0, 56.0],
            font_size: 12.0,
            font_name: "Arial".to_string(),
            runs: vec![TextRun {
                text: text.to_string(),
                font_name: "Arial".to_string(),
                font_size: 12.0,
                ..TextRun::default()
            }],
            ..TextLine::default()
        }],
        ..Block::default()
    }
}

fn sample_page(text: &str) -> Page {
    Page {
        number: 1,
        width: 595.28,
        height: 841.89,
        blocks: vec![text_block(text)],
        ..Page::default()
    }
}

fn sample_document(text: &str) -> Document {
    Document {
        pages: vec![sample_page(text)],
        source: String::new(),
        engine: "unidoc".to_string(),
        title: String::new(),
        scanned: false,
    }
}

fn synthetic_set(page_count: usize) -> (PageSet, Vec<PageId>) {
    let mut set = PageSet::new();
    let source = set.add_source(SourceInfo {
        kind: SourceKind::Pdf(PathBuf::from("synthetic.pdf")),
        page_count,
        page_sizes_pt: vec![[200.0, 300.0]; page_count],
        page_rotations: vec![0; page_count],
    });
    set.insert_source(source, None, None).unwrap();
    let ids = set.pages().iter().map(|page| page.id).collect();
    (set, ids)
}

#[test]
fn choose_conversion_source_uses_cache_only_when_all_selected_have_ocr() {
    assert_eq!(choose_conversion_source(true), ConversionSource::CachedOcr);
    assert_eq!(
        choose_conversion_source(false),
        ConversionSource::ChildProcess
    );
}

#[test]
fn map_ocr_pages_preserves_page_id_order_and_rejects_count_mismatch() {
    let document = Document {
        pages: vec![sample_page("first"), sample_page("second")],
        ..Document::default()
    };
    let ids = [PageId(7), PageId(3)];
    let mapped = map_ocr_pages(document, &ids).expect("matching count");
    assert_eq!(mapped.len(), 2);
    assert_eq!(mapped[0].0, PageId(7));
    assert_eq!(mapped[1].0, PageId(3));
    assert_eq!(page_plain_text(&mapped[0].1), "first");
    assert_eq!(page_plain_text(&mapped[1].1), "second");

    let error = map_ocr_pages(sample_document("only one"), &ids).unwrap_err();
    assert_eq!(error, "OCR returned 1 pages, expected 2");
}

#[test]
fn document_json_round_trip_and_minimal_fixture_parse() {
    let document = sample_document("Round trip OCR text");
    let json = serde_json::to_string(&document).unwrap();
    let parsed: Document = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed, document);

    let minimal: Document =
        serde_json::from_str(r#"{"pages":[{"blocks":[{"kind":"text","text":"Hi"}]}]}"#).unwrap();
    assert_eq!(minimal.pages.len(), 1);
    assert_eq!(minimal.pages[0].blocks.len(), 1);
    assert_eq!(minimal.pages[0].blocks[0].text, "Hi");
    assert_eq!(minimal.engine, "");
    assert!(!minimal.scanned);
}

#[test]
fn search_ocr_text_is_case_insensitive_bounded_and_skips_unrecognized_pages() {
    let (mut set, ids) = synthetic_set(4);
    set.set_ocr(ids[0], Arc::new(sample_page("Alpha project notes")));
    let long_text = format!("{} needle {} {}", "x".repeat(60), "tail", "y".repeat(60));
    set.set_ocr(
        ids[3],
        Arc::new(Page {
            blocks: vec![Block {
                kind: "text".to_string(),
                text: long_text,
                ..Block::default()
            }],
            ..Page::default()
        }),
    );

    let hits = search_ocr_text(&set, "ALPHA");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].page_index, 0);
    assert_eq!(hits[0].page_id, ids[0]);
    assert!(hits[0].snippet.to_lowercase().contains("alpha"));
    assert!(hits[0].snippet.chars().count() <= 80);

    let hits = search_ocr_text(&set, "needle");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].page_index, 3);
    assert_eq!(hits[0].page_id, ids[3]);
    assert!(hits[0].snippet.contains("needle"));
    assert!(hits[0].snippet.chars().count() <= 80);

    assert!(search_ocr_text(&set, "alpha needle").is_empty());
    assert!(search_ocr_text(&set, "").is_empty());
    assert!(search_ocr_text(&set, "   ").is_empty());

    let repeated = Page {
        blocks: vec![Block {
            kind: "text".to_string(),
            text: "needle needle".to_string(),
            ..Block::default()
        }],
        ..Page::default()
    };
    set.set_ocr(ids[1], Arc::new(repeated));
    let hits = search_ocr_text(&set, "needle");
    assert_eq!(
        hits.iter().map(|hit| hit.page_index).collect::<Vec<_>>(),
        vec![1, 3],
        "one hit per matching session page in session order"
    );
}

#[test]
fn cached_document_renders_docx_and_markdown_with_ocr_text() {
    let document = sample_document("Hello cached OCR text");
    let bytes = render_docx_mode_bytes(&document, "flow").expect("flow DOCX renders");
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut xml = String::new();
    archive
        .by_name("word/document.xml")
        .unwrap()
        .read_to_string(&mut xml)
        .unwrap();
    assert!(
        xml.contains("Hello cached OCR text"),
        "DOCX body missing OCR text: {xml}"
    );

    let markdown = render_markdown(&document);
    assert!(
        markdown.contains("Hello cached OCR text"),
        "Markdown missing OCR text: {markdown}"
    );

    for format in TargetFormat::ALL {
        let rendered = render_document_bytes(&document, format)
            .unwrap_or_else(|err| panic!("render {format:?} failed: {err}"));
        assert!(!rendered.is_empty(), "empty output for {format:?}");
    }
}

#[test]
fn target_format_parses_aliases_and_unique_output_path_numbers_collisions() {
    assert_eq!(TargetFormat::parse("docx"), Some(TargetFormat::Docx));
    assert_eq!(TargetFormat::parse("XLSX"), Some(TargetFormat::Xlsx));
    assert_eq!(TargetFormat::parse("pptx"), Some(TargetFormat::Pptx));
    assert_eq!(TargetFormat::parse("md"), Some(TargetFormat::Md));
    assert_eq!(TargetFormat::parse("markdown"), Some(TargetFormat::Md));
    assert_eq!(TargetFormat::parse("pdf"), None);
    assert_eq!(TargetFormat::parse(""), None);
    assert_eq!(TargetFormat::Docx.extension(), "docx");
    assert_eq!(TargetFormat::Xlsx.extension(), "xlsx");
    assert_eq!(TargetFormat::Pptx.extension(), "pptx");
    assert_eq!(TargetFormat::Md.extension(), "md");
    assert_eq!(TargetFormat::Docx.cli_name(), "docx");
    assert_eq!(TargetFormat::Md.cli_name(), "md");
    assert_eq!(TargetFormat::Md.label(), "Markdown");

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("report.pdf");
    assert_eq!(
        unique_output_path(&source, TargetFormat::Docx),
        temp.path().join("report.docx")
    );
    fs::write(temp.path().join("report.docx"), b"existing").unwrap();
    assert_eq!(
        unique_output_path(&source, TargetFormat::Docx),
        temp.path().join("report (2).docx")
    );
    fs::write(temp.path().join("report (2).docx"), b"existing").unwrap();
    assert_eq!(
        unique_output_path(&source, TargetFormat::Docx),
        temp.path().join("report (3).docx")
    );
    assert_eq!(
        unique_output_path(&source, TargetFormat::Md),
        temp.path().join("report.md")
    );
}

#[test]
fn convert_output_json_is_parsed_and_missing_or_invalid_outputs_fail() {
    let stdout = serde_json::json!({"docx": "/tmp/out.docx"}).to_string();
    assert_eq!(
        parse_convert_output(stdout.as_bytes(), TargetFormat::Docx).unwrap(),
        PathBuf::from("/tmp/out.docx")
    );
    assert!(parse_convert_output(b"{}", TargetFormat::Docx).is_err());
    assert!(parse_convert_output(b"not json", TargetFormat::Docx).is_err());
}

#[test]
fn install_progress_maps_to_bounded_fraction_and_stage() {
    let (fraction, stage) = map_install_progress(&serde_json::json!({
        "stage": "download",
        "downloaded": 5_000_000,
        "total": 10_000_000
    }));
    assert!(fraction > 0.0 && fraction < 0.65, "fraction: {fraction}");
    assert!(!stage.is_empty());

    let (unknown, _) = map_install_progress(
        &serde_json::json!({"stage": "download", "downloaded": 1, "total": 0}),
    );
    assert!((0.0..1.0).contains(&unknown));

    let (done, stage) =
        map_install_progress(&serde_json::json!({"stage": "done", "installed": true}));
    assert_eq!(done, 1.0);
    assert!(!stage.is_empty());
}

#[test]
fn cached_conversion_job_writes_output_and_cleans_temp_dir() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("out.md");
    let document = sample_document("Job cached text");
    let mut job = spawn_cached_conversion(
        1,
        "test".to_string(),
        TargetFormat::Md,
        target.clone(),
        document.clone(),
    )
    .unwrap();
    let temp = job.temp_dir.path().to_path_buf();
    let start = Instant::now();
    while !job.is_terminal() {
        job.poll();
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "job stuck: {:?}",
            job.state
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        job.state,
        JobState::Done {
            target: target.clone()
        }
    );
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        render_markdown(&document)
    );
    assert!(temp.exists());
    drop(job);
    assert!(
        !temp.exists(),
        "temp dir must be removed when the job is dropped"
    );
}

#[test]
fn child_conversion_job_cancelled_before_start_reports_cancelled_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("out.docx");
    let cancel = Arc::new(AtomicBool::new(true));
    let job = ConversionJob::new_preparing(
        7,
        "cancel".to_string(),
        TargetFormat::Docx,
        target.clone(),
        cancel,
    )
    .unwrap();
    let temp = job.temp_dir.path().to_path_buf();
    let missing = dir.path().join("missing.pdf");
    let mut job = job.start_child_process(PathBuf::from("does-not-exist-page2bit"), missing);
    let start = Instant::now();
    while !job.is_terminal() {
        job.poll();
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "job stuck: {:?}",
            job.state
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(job.state, JobState::Cancelled);
    assert!(!target.exists());
    drop(job);
    assert!(!temp.exists());
}

#[test]
fn child_conversion_job_runs_page2bit_convert_when_unidoc_is_installed() {
    if !page2bit_core::unidoc_pack::unidoc_status().installed {
        return;
    }
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_page2bit"));
    let sample =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples/quarterly-review.pdf");
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("quarterly-review.md");
    let cancel = Arc::new(AtomicBool::new(false));
    let job = ConversionJob::new_preparing(
        9,
        "quarterly-review".to_string(),
        TargetFormat::Md,
        target.clone(),
        cancel,
    )
    .unwrap();
    let temp = job.temp_dir.path().to_path_buf();
    let mut job = job.start_child_process(binary, sample);
    let start = Instant::now();
    while !job.is_terminal() {
        job.poll();
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "child conversion stuck: {:?}",
            job.state
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    match &job.state {
        JobState::Done { target: produced } => assert_eq!(produced, &target),
        other => panic!("unexpected child conversion state: {other:?}"),
    }
    let markdown = fs::read_to_string(&target).unwrap();
    assert!(
        markdown.contains("Quarterly"),
        "converted markdown missing sample text: {markdown}"
    );
    drop(job);
    assert!(!temp.exists(), "temp dir must be cleaned after child job");
}
