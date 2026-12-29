use std::io::{Cursor, Read};

use pdftoall_render::docx::{render_docx_bytes, render_docx_mode_bytes};
use pdftoall_render::model::Document;

const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

fn zip_entries(bytes: Vec<u8>) -> Vec<(String, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("zip archive");
    (0..archive.len())
        .map(|index| {
            let mut file = archive.by_index(index).expect("entry");
            let name = file.name().to_string();
            let mut data = Vec::new();
            file.read_to_end(&mut data).expect("entry bytes");
            (name, data)
        })
        .collect()
}

fn entry_text(entries: &[(String, Vec<u8>)], name: &str) -> String {
    let (_, bytes) = entries
        .iter()
        .find(|(entry, _)| entry == name)
        .unwrap_or_else(|| panic!("missing zip entry {name}"));
    String::from_utf8(bytes.clone()).expect("utf-8 xml")
}

#[test]
fn layout_renders_textboxes_floating_tables_anchors_and_sections() {
    let json = format!(
        r##"{{
          "title": "Doc Title",
          "engine": "native",
          "pages": [
            {{
              "number": 1, "width": 595.0, "height": 842.0,
              "background": {{"data_b64": "{PNG_B64}", "ext": "png", "width": 1, "height": 1}},
              "blocks": [
                {{"kind": "heading", "text": "Title", "bbox": [50, 40, 300, 70], "font_size": 20.0, "font_name": "Arial", "bold": true, "color": "#123456"}},
                {{"kind": "paragraph", "text": "Hello world", "bbox": [50, 80, 300, 100], "font_size": 10.0, "font_name": "Georgia"}},
                {{"kind": "image", "bbox": [50, 120, 150, 170], "image": {{"data_b64": "{PNG_B64}", "ext": "png", "width": 1, "height": 1}}}},
                {{"kind": "table", "bbox": [50, 200, 300, 300], "table": {{
                  "rows": [["A", "B"], ["1", "2"]],
                  "bbox": [50, 200, 300, 300],
                  "col_edges": [50, 175, 300], "row_edges": [200, 250, 300],
                  "border_color": "#808080", "border_width": 1.0,
                  "cells": [[{{"text": "A", "bold": true}}, {{"text": "B"}}], [{{"text": "1"}}, {{"text": "2"}}]]
                }}}}
              ],
              "furniture": [{{"kind": "footer", "text": "page 1", "bbox": [250, 800, 350, 815], "font_size": 8.0}}]
            }},
            {{"number": 2, "width": 842.0, "height": 595.0, "blocks": [
              {{"kind": "paragraph", "text": "Landscape", "bbox": [50, 50, 300, 70], "font_size": 10.0}}
            ]}}
          ]
        }}"##
    );
    let doc: Document = serde_json::from_str(&json).expect("document");
    let entries = zip_entries(render_docx_bytes(&doc, "layout").expect("layout docx"));
    let names: Vec<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
    for required in [
        "[Content_Types].xml",
        "_rels/.rels",
        "docProps/app.xml",
        "docProps/core.xml",
        "word/document.xml",
        "word/_rels/document.xml.rels",
        "word/styles.xml",
        "word/numbering.xml",
        "word/media/image1.png",
    ] {
        assert!(names.contains(&required), "missing {required} in {names:?}");
    }
    let document = entry_text(&entries, "word/document.xml");
    assert!(document.contains("<w:txbxContent>"));
    assert!(document.contains("PdfToAllTextBox"));
    assert!(document.contains("PdfToAllTextBox1"));
    assert!(document.contains("<w:tblpPr"));
    assert!(document.contains("w:tblpX="));
    assert!(document.contains("<wp:anchor"));
    assert!(document.contains(r#"behindDoc="1""#));
    assert_eq!(document.matches("<w:sectPr").count(), 2);
    assert!(document.contains(r#"w:w="16840" w:h="11900" w:orient="landscape""#));
    assert!(document.contains("Hello world"));
    assert!(document.contains("page 1"));
    assert!(document.contains("Landscape"));
    let styles = entry_text(&entries, "word/styles.xml");
    assert!(styles.contains(r#"w:styleId="Normal""#));
    assert!(styles.contains(r#"w:ascii="Georgia" w:hAnsi="Georgia""#));
    assert!(styles.contains(r#"<w:sz w:val="20"/>"#));
    let core = entry_text(&entries, "docProps/core.xml");
    assert!(core.contains("<dc:title>Doc Title</dc:title>"));
    assert!(core.contains("engine: native, layout: exact"));
    assert!(core.contains("<cp:category>PdfToAll DOCX layout</cp:category>"));
}

#[test]
fn flow_renders_styles_lists_numbering_tables_and_inline_picture() {
    let json = format!(
        r##"{{
          "title": "Flow Title",
          "engine": "native",
          "pages": [{{
            "number": 1, "width": 595.0, "height": 842.0,
            "blocks": [
              {{"kind": "heading", "level": 1, "text": "Heading One", "bbox": [50, 40, 400, 70], "font_size": 18.0, "font_name": "Arial", "bold": true}},
              {{"kind": "paragraph", "text": "Body paragraph with bold text.", "bbox": [50, 80, 400, 100], "font_size": 11.0, "font_name": "Georgia",
                "runs": [{{"text": "Body paragraph ", "font_name": "Georgia", "font_size": 11.0}}, {{"text": "with bold text.", "font_name": "Georgia", "font_size": 11.0, "bold": true}}]}},
              {{"kind": "bullet", "marker": "1.", "text": "First step", "bbox": [50, 120, 400, 140], "font_size": 11.0, "font_name": "Arial"}},
              {{"kind": "bullet", "marker": "2.", "text": "Second step", "bbox": [50, 150, 400, 170], "font_size": 11.0, "font_name": "Arial"}},
              {{"kind": "bullet", "marker": "-", "text": "Bullet item", "bbox": [50, 180, 400, 200], "font_size": 11.0, "font_name": "Arial"}},
              {{"kind": "image", "bbox": [50, 210, 150, 260], "image": {{"data_b64": "{PNG_B64}", "ext": "png", "width": 1, "height": 1}}}},
              {{"kind": "table", "bbox": [50, 280, 520, 340], "table": {{
                "rows": [["Header", ""], ["Value", "1"]],
                "col_edges": [50, 280, 520], "row_edges": [280, 310, 340],
                "border_color": "#000000", "border_width": 1.0,
                "cells": [
                  [{{"text": "Header", "colspan": 2, "bold": true, "align": "center"}}, null],
                  [{{"text": "Value", "align": "left"}}, {{"text": "1", "align": "right"}}]
                ]
              }}}}
            ]
          }}]
        }}"##
    );
    let doc: Document = serde_json::from_str(&json).expect("document");
    let entries = zip_entries(render_docx_bytes(&doc, "flow").expect("flow docx"));
    let document = entry_text(&entries, "word/document.xml");
    assert!(document.contains(r#"<w:pStyle w:val="Heading1"/>"#));
    assert!(document.contains(r#"<w:pStyle w:val="ListNumber"/>"#));
    assert!(document.contains(r#"<w:pStyle w:val="ListBullet"/>"#));
    assert!(document.contains(r#"<w:numId w:val="10"/>"#));
    assert!(document.contains("<wp:inline"));
    assert!(document.contains("<w:tbl>"));
    assert!(document.contains(r#"<w:gridSpan w:val="2"/>"#));
    assert!(document.contains("<w:tblBorders>"));
    assert!(document.contains("Body paragraph "));
    assert!(document.contains("with bold text."));
    assert!(!document.contains("<w:txbxContent>"));
    let numbering = entry_text(&entries, "word/numbering.xml");
    assert!(numbering.contains(r#"<w:num w:numId="10">"#));
    assert!(numbering.contains(r#"<w:startOverride w:val="1"/>"#));
    let styles = entry_text(&entries, "word/styles.xml");
    assert!(styles.contains(r#"<w:color w:val="000000"/>"#));
    let core = entry_text(&entries, "docProps/core.xml");
    assert!(core.contains("<dc:title>Flow Title</dc:title>"));
    assert!(core.contains("<cp:category>PdfToAll DOCX flow</cp:category>"));
    assert!(entry_text(&entries, "word/_rels/document.xml.rels")
        .contains(r#"Target="media/image1.png""#));
}

#[test]
fn flow_drops_tiny_trailing_empty_table_row_and_handles_ocr_blocks() {
    let json = r##"{
      "title": "OCR Doc",
      "engine": "unidoc",
      "pages": [{
        "number": 1, "width": 300.0, "height": 200.0,
        "blocks": [
          {"kind": "heading", "level": 2, "text": "OCR Heading", "bbox": [20, 10, 280, 30], "font_size": 14.0, "font_name": "Arial", "bold": true, "ocr_line": true},
          {"kind": "paragraph", "text": "OCR paragraph", "bbox": [20, 40, 280, 55], "font_size": 11.0, "font_name": "Arial", "ocr_line": true},
          {"kind": "bullet", "marker": "•", "text": "OCR item", "bbox": [20, 60, 280, 75], "font_size": 11.0, "font_name": "Arial", "ocr_line": true},
          {"kind": "caption", "text": "OCR caption", "bbox": [20, 80, 280, 95], "font_size": 11.0, "font_name": "Arial", "ocr_line": true},
          {"kind": "table", "bbox": [10, 100, 290, 122], "ocr_line": true, "table": {
            "rows": [["Header"], [""]],
            "col_edges": [10, 290], "row_edges": [100, 120, 122]
          }}
        ]
      }]
    }"##;
    let doc: Document = serde_json::from_str(json).expect("document");
    let entries = zip_entries(render_docx_bytes(&doc, "flow").expect("ocr flow docx"));
    let document = entry_text(&entries, "word/document.xml");
    assert!(document.contains(r#"<w:pStyle w:val="Heading2"/>"#));
    assert!(document.contains(r#"<w:pStyle w:val="ListBullet"/>"#));
    assert!(document.contains("OCR caption"));
    assert!(document.contains(r#"<w:jc w:val="center"/>"#));
    assert_eq!(document.matches("<w:tr>").count(), 1);
    let styles = entry_text(&entries, "word/styles.xml");
    assert!(styles.contains(r#"w:styleId="Heading2Char""#));
    assert!(styles.contains(r#"<w:color w:val="000000"/>"#));
}

#[test]
fn unknown_mode_is_rejected() {
    let doc = Document::default();
    assert!(render_docx_mode_bytes(&doc, "bogus").is_err());
    assert!(render_docx_bytes(&doc, "layout").is_ok());
    assert!(render_docx_bytes(&doc, "").is_ok());
}
