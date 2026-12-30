//! UniDoc JSON contract mapping and validation (mirrors `tests/test_unidoc_engine.py`).

use page2bit_core::error::ErrorKind;
use page2bit_core::unidoc::{document_from_unidoc_payload, unidoc_timeout};
use serde_json::{json, Value};

const TINY_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/p9sAAAAASUVORK5CYII=";

fn payload() -> Value {
    json!({
        "schema": "pdftoall-document/1",
        "engine": "unidoc",
        "source": "x.pdf",
        "title": "Quarterly Operations Review",
        "scanned": false,
        "pages": [{
            "number": 1,
            "width": 595.28,
            "height": 841.89,
            "blocks": [
                {"kind": "heading", "text": "Title", "bbox": [10, 10, 200, 30], "level": 1,
                 "font_size": 20.0, "bold": true, "color": "#112233", "align": "left",
                 "lines": [{"text": "Title", "bbox": [10, 10, 200, 30], "font_size": 20.0,
                            "font_name": "Arial", "bold": true, "color": "#112233",
                            "runs": [{"text": "Title", "font_name": "Arial", "font_size": 20.0,
                                      "bold": true, "color": "#112233"}]}]},
                {"kind": "table", "bbox": [10, 40, 300, 100],
                 "table": {"rows": [["A", "B"], ["1", "2"]], "bbox": [10, 40, 300, 100],
                           "col_edges": [10, 100, 300], "row_edges": [40, 70, 100],
                           "cells": [[
                               {"text": "A", "bbox": [10, 40, 100, 70], "bold": true,
                                "font_name": "Arial", "font_size": 10.0, "align": "left",
                                "pad_left": 2.0,
                                "runs": [{"text": "A", "font_name": "Arial", "font_size": 10.0, "bold": true}]},
                               {"text": "B", "bbox": [100, 40, 300, 70]}
                           ], [
                               {"text": "1", "bbox": [10, 70, 100, 100]},
                               {"text": "2", "bbox": [100, 70, 300, 100]}
                           ]]}},
                {"kind": "image", "bbox": [10, 110, 60, 140],
                 "image": {"data_b64": TINY_PNG_B64, "ext": "png", "width": 1, "height": 1}}
            ],
            "furniture": [{"kind": "footer", "text": "1", "bbox": [290, 800, 305, 815]}],
            "background": {"data_b64": TINY_PNG_B64, "ext": "png", "width": 1, "height": 1}
        }]
    })
}

#[test]
fn maps_contract_json() {
    let doc = document_from_unidoc_payload(&payload()).expect("mapping succeeds");
    assert_eq!(doc.engine, "unidoc");
    assert_eq!(doc.title, "Quarterly Operations Review");
    assert_eq!(doc.pages.len(), 1);
    let page = &doc.pages[0];
    assert_eq!(page.number, 1);
    assert!((page.width - 595.28).abs() < 1e-9);
    assert_eq!(page.blocks.len(), 3);
    let block = &page.blocks[0];
    assert_eq!(block.kind, "heading");
    assert_eq!(block.level, 1);
    assert!(block.lines[0].runs[0].bold);
    let table = page.blocks[1].table.as_ref().expect("table");
    assert_eq!(
        table.rows,
        vec![
            vec!["A".to_string(), "B".to_string()],
            vec!["1".to_string(), "2".to_string()],
        ]
    );
    let cell = table.cells[0][0].as_ref().expect("cell A");
    assert_eq!(cell.pad_left, 2.0);
    assert_eq!(cell.colspan, 1);
    let image = page.blocks[2].image.as_ref().expect("image");
    assert!(image.data.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(image.width, 1);
    assert_eq!(page.furniture[0].text, "1");
    let background = page.background.as_ref().expect("background");
    assert!(background.data.starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[test]
fn rejects_bad_schema_kinds_and_invariants() {
    let mut bad = payload();
    bad["schema"] = json!("other/1");
    let err = document_from_unidoc_payload(&bad).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Engine);
    assert!(err.message.contains("schema"), "{}", err.message);

    let mut bad = payload();
    bad["pages"][0]["blocks"] = json!([{"kind": "bogus", "bbox": [0, 0, 1, 1]}]);
    let err = document_from_unidoc_payload(&bad).unwrap_err();
    assert!(err.message.contains("kind"), "{}", err.message);

    let mut bad = payload();
    bad["pages"][0]["blocks"][0]["ocr_line"] = json!(true);
    let err = document_from_unidoc_payload(&bad).unwrap_err();
    assert!(err.message.contains("ocr_line"), "{}", err.message);

    let mut bad = payload();
    bad["pages"][0]["blocks"][0]["ocr_line"] = json!(1);
    let err = document_from_unidoc_payload(&bad).unwrap_err();
    assert!(err.message.contains("ocr_line"), "{}", err.message);

    let mut bad = payload();
    bad["pages"][0]["blocks"][0]
        .as_object_mut()
        .unwrap()
        .remove("kind");
    let err = document_from_unidoc_payload(&bad).unwrap_err();
    assert!(err.message.contains("missing kind"), "{}", err.message);

    let doc = document_from_unidoc_payload(&payload()).unwrap();
    assert!(doc
        .pages
        .iter()
        .all(|page| page.blocks.iter().all(|block| !block.ocr_line)));

    let mut bad = payload();
    bad["pages"][0]["blocks"][2]["image"]["data_b64"] = json!("%%%not-base64%%%");
    let err = document_from_unidoc_payload(&bad).unwrap_err();
    assert!(
        err.message.contains("invalid unidoc image data"),
        "{}",
        err.message
    );
}

#[test]
fn rejects_non_finite_and_out_of_range_numbers() {
    let mut bad = payload();
    bad["pages"][0]["blocks"][0]["font_size"] = json!("inf");
    let err = document_from_unidoc_payload(&bad).unwrap_err();
    assert!(err.message.contains("non-finite"), "{}", err.message);

    let mut bad = payload();
    bad["pages"][0]["blocks"][0]["bbox"] = json!([0, 0, "inf", 1]);
    let err = document_from_unidoc_payload(&bad).unwrap_err();
    assert!(err.message.contains("bbox"), "{}", err.message);
    assert!(err.message.contains("non-finite"), "{}", err.message);

    let mut bad = payload();
    bad["pages"][0]["blocks"][1]["table"]["col_edges"] = json!([10, "NaN", 300]);
    let err = document_from_unidoc_payload(&bad).unwrap_err();
    assert!(err.message.contains("non-finite"), "{}", err.message);

    let mut bad = payload();
    bad["pages"][0]["blocks"][2]["image"]["width"] = json!("inf");
    let err = document_from_unidoc_payload(&bad).unwrap_err();
    assert!(err.message.contains("image width"), "{}", err.message);

    let mut bad = payload();
    bad["pages"][0]["blocks"][0]["level"] = json!([1]);
    let err = document_from_unidoc_payload(&bad).unwrap_err();
    assert!(err.message.contains("level"), "{}", err.message);

    let mut bad = payload();
    bad["pages"][0]["number"] = json!([1]);
    let err = document_from_unidoc_payload(&bad).unwrap_err();
    assert!(err.message.contains("page number"), "{}", err.message);

    // Missing numeric defaults and minimum clamping.
    let mut defaults = payload();
    defaults["pages"][0]["blocks"][1]["table"]["cells"][0][0]["rowspan"] = json!(0);
    let doc = document_from_unidoc_payload(&defaults).unwrap();
    let cell = doc.pages[0].blocks[1].table.as_ref().unwrap().cells[0][0]
        .as_ref()
        .unwrap();
    assert_eq!(cell.rowspan, 1);
    // Empty base64 image is allowed.
    let mut empty_image = payload();
    empty_image["pages"][0]["blocks"][2]["image"]["data_b64"] = json!("");
    let doc = document_from_unidoc_payload(&empty_image).unwrap();
    assert!(doc.pages[0].blocks[2]
        .image
        .as_ref()
        .unwrap()
        .data
        .is_empty());
}

#[test]
fn timeout_env_parsing() {
    // Serialize env mutation inside this binary.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap();
    let previous = std::env::var_os("UNIDOC_TIMEOUT");
    std::env::set_var("UNIDOC_TIMEOUT", "12.5");
    assert_eq!(unidoc_timeout(), 12.5);
    for value in ["", "abc", "0", "-3", "nan", "inf"] {
        std::env::set_var("UNIDOC_TIMEOUT", value);
        assert_eq!(unidoc_timeout(), 600.0, "{value}");
    }
    std::env::remove_var("UNIDOC_TIMEOUT");
    assert_eq!(unidoc_timeout(), 600.0);
    match previous {
        Some(value) => std::env::set_var("UNIDOC_TIMEOUT", value),
        None => std::env::remove_var("UNIDOC_TIMEOUT"),
    }
}
