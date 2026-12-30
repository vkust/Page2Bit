use std::io::{Cursor, Read};

use page2bit_render::model::Document;
use page2bit_render::pptx::render_pptx_bytes;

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
fn rich_fixture_renders_cover_and_slides() {
    let doc: Document =
        serde_json::from_str(include_str!("fixtures/rich.json")).expect("rich fixture");
    let bytes = render_pptx_bytes(&doc, true).expect("pptx bytes");
    let entries = zip_entries(bytes);
    let names: Vec<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
    for required in [
        "[Content_Types].xml",
        "_rels/.rels",
        "docProps/app.xml",
        "docProps/core.xml",
        "ppt/presentation.xml",
        "ppt/_rels/presentation.xml.rels",
        "ppt/slideMasters/slideMaster1.xml",
        "ppt/slideMasters/_rels/slideMaster1.xml.rels",
        "ppt/slideLayouts/slideLayout1.xml",
        "ppt/slideLayouts/slideLayout7.xml",
        "ppt/theme/theme1.xml",
        "ppt/tableStyles.xml",
        "ppt/slides/slide1.xml",
        "ppt/slides/slide2.xml",
        "ppt/slides/slide3.xml",
        "ppt/slides/_rels/slide1.xml.rels",
        "ppt/media/image1.png",
    ] {
        assert!(names.contains(&required), "missing {required} in {names:?}");
    }

    let presentation = entry_text(&entries, "ppt/presentation.xml");
    assert_eq!(presentation.matches("<p:sldId ").count(), 3);
    assert!(presentation.contains(r#"cx="12191695" cy="6858000""#));

    let cover = entry_text(&entries, "ppt/slides/slide1.xml");
    assert!(cover.contains("Ignored title"));
    assert!(cover.contains("Converted from PDF · 2 pages"));
    assert!(cover.contains(r#"anchor="ctr""#));

    let slide2 = entry_text(&entries, "ppt/slides/slide2.xml");
    assert!(slide2.contains("Centered") || slide2.contains("Title"));
    let slide3 = entry_text(&entries, "ppt/slides/slide3.xml");
    assert!(slide3.contains("Table") || slide3.contains("<p:sp"));
}

#[test]
fn table_merges_borders_rotation_and_picture() {
    let doc: Document = serde_json::from_str(
        r##"{
          "pages": [{
            "number": 1,
            "width": 595.0,
            "height": 842.0,
            "blocks": [
              {
                "kind": "table",
                "bbox": [20.0, 40.0, 400.0, 240.0],
                "table": {
                  "rows": [["Итого", "B", "C"], ["D", "E", "F"], ["G", "H", "I"]],
                  "bbox": [20.0, 40.0, 400.0, 240.0],
                  "col_edges": [20.0, 140.0, 280.0, 400.0],
                  "row_edges": [40.0, 110.0, 180.0, 240.0],
                  "border_color": "#1F2937",
                  "border_width": 1.2,
                  "cells": [
                    [{"text": "Итого", "colspan": 2, "rowspan": 2, "font_size": 10.0, "align": "center", "fill": "#FFEE00", "bold": true}, null, {"text": "C"}],
                    [null, null, {"text": "F", "rotation": 90.0, "font_name": "Times New Roman", "font_size": 12.0, "align": "left"}],
                    [{"text": "G"}, {"text": "H"}, {"text": "1", "align": "right", "font_name": "Arial", "font_size": 11.0, "italic": true, "color": "#FF0000"}]
                  ]
                }
              },
              {
                "kind": "image",
                "bbox": [100.0, 400.0, 200.0, 450.0],
                "image": {"data_b64": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==", "ext": "png", "width": 1, "height": 1}
              }
            ]
          }]
        }"##,
    )
    .expect("table document");
    let bytes = render_pptx_bytes(&doc, false).expect("pptx bytes");
    let entries = zip_entries(bytes);
    let presentation = entry_text(&entries, "ppt/presentation.xml");
    assert_eq!(presentation.matches("<p:sldId ").count(), 1);
    let slide = entry_text(&entries, "ppt/slides/slide1.xml");
    assert!(slide.contains(r#"name="Table 1""#));
    assert!(slide.contains(r#"rowSpan="2" gridSpan="2""#));
    assert!(slide.contains(r#"hMerge="1""#));
    assert!(slide.contains(r#"vMerge="1""#));
    assert!(slide.contains(r#"vert="vert270""#));
    assert!(slide.contains("<a:lnL "));
    assert!(slide
        .contains(r#"<a:tableStyleId>{2D5ABB26-0587-4C30-8999-92F81FD0307C}</a:tableStyleId>"#));
    assert!(slide.contains(r#"<a:srgbClr val="FFEE00"/>"#));
    assert!(slide.contains(r#"<a:noFill/>"#));
    assert!(slide.contains(r#"name="Picture 2""#));
    assert!(slide.contains(r#"descr="image.png""#));
    assert!(slide.contains(r#"<a:blip r:embed="rId2"/>"#));
    let rels = entry_text(&entries, "ppt/slides/_rels/slide1.xml.rels");
    assert!(rels.contains(r#"Target="../slideLayouts/slideLayout7.xml""#));
    assert!(rels.contains(r#"Target="../media/image1.png""#));
}

#[test]
fn long_table_splits_with_repeated_header_and_title_flag() {
    let mut rows = vec![vec!["Header 0".to_string(), "Header 1".to_string()]];
    for index in 1..18 {
        rows.push(vec![format!("r{index}c0"), format!("r{index}c1")]);
    }
    let doc = Document {
        title: "Deck".to_string(),
        pages: vec![page2bit_render::model::Page {
            number: 1,
            width: 595.0,
            height: 842.0,
            blocks: vec![page2bit_render::model::Block {
                kind: "table".to_string(),
                bbox: [30.0, 60.0, 560.0, 780.0],
                table: Some(page2bit_render::model::Table {
                    rows,
                    bbox: Some([30.0, 60.0, 560.0, 780.0]),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    };
    let without_cover = zip_entries(render_pptx_bytes(&doc, false).expect("pptx bytes"));
    let presentation = entry_text(&without_cover, "ppt/presentation.xml");
    assert_eq!(presentation.matches("<p:sldId ").count(), 2);
    let slide1 = entry_text(&without_cover, "ppt/slides/slide1.xml");
    let slide2 = entry_text(&without_cover, "ppt/slides/slide2.xml");
    assert!(slide1.contains("r15c0"));
    assert!(!slide1.contains("r16c0"));
    assert!(slide2.contains("Header 0") && slide2.contains("Header 1"));
    assert!(slide2.contains("r16c0") && slide2.contains("r17c1"));
    assert!(slide1.contains(r#"name="Table 1""#));
    assert!(slide2.contains(r#"name="Table 1""#));

    let with_cover = zip_entries(render_pptx_bytes(&doc, true).expect("pptx bytes"));
    let presentation = entry_text(&with_cover, "ppt/presentation.xml");
    assert_eq!(presentation.matches("<p:sldId ").count(), 3);
    let cover = entry_text(&with_cover, "ppt/slides/slide1.xml");
    assert!(cover.contains("Deck"));
    assert!(cover.contains("Converted from PDF · 1 pages"));
}
