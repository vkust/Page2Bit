use std::io::{Cursor, Read};

use pdftoall_render::model::Document;
use pdftoall_render::xlsx::render_xlsx_bytes;

fn zip_text(name: &str) -> String {
    let doc: Document =
        serde_json::from_str(include_str!("fixtures/rich.json")).expect("rich fixture");
    let bytes = render_xlsx_bytes(&doc).expect("xlsx bytes");
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("zip archive");
    let mut file = archive.by_name(name).expect("zip entry");
    let mut text = String::new();
    file.read_to_string(&mut text).expect("utf-8 entry");
    text
}

#[test]
fn rich_fixture_produces_workbook_with_expected_parts() {
    let doc: Document =
        serde_json::from_str(include_str!("fixtures/rich.json")).expect("rich fixture");
    let bytes = render_xlsx_bytes(&doc).expect("xlsx bytes");
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("zip archive");
    let names: Vec<String> = (0..archive.len())
        .map(|index| archive.by_index(index).expect("entry").name().to_string())
        .collect();
    for required in [
        "[Content_Types].xml",
        "_rels/.rels",
        "xl/workbook.xml",
        "xl/_rels/workbook.xml.rels",
        "xl/styles.xml",
        "xl/worksheets/sheet1.xml",
        "xl/worksheets/sheet4.xml",
        "xl/drawings/drawing1.xml",
        "xl/drawings/_rels/drawing1.xml.rels",
        "xl/media/image1.png",
    ] {
        assert!(
            names.iter().any(|name| name == required),
            "missing {required} in {names:?}"
        );
    }
}

#[test]
fn rich_fixture_sheets_keep_merges_drawing_and_print_area() {
    let workbook = zip_text("xl/workbook.xml");
    assert!(workbook.contains(r#"name="Документ""#));
    assert!(workbook.contains(r#"name="P1_T1""#));
    assert!(workbook.contains(r#"name="Index""#));
    assert!(workbook.contains(r#"name="_xlnm.Print_Area""#));
    let sheet1 = zip_text("xl/worksheets/sheet1.xml");
    assert!(sheet1.contains(r#"<mergeCell ref="A2:G2"/>"#));
    assert!(sheet1.contains(r#"<drawing r:id="rId1"/>"#));
    assert!(sheet1.contains(r#"<rowBreaks"#));
    let sheet2 = zip_text("xl/worksheets/sheet2.xml");
    assert!(!sheet2.contains("<mergeCell "));
    let index = zip_text("xl/worksheets/sheet4.xml");
    assert!(index.contains(r#"state="frozen""#));
    let styles = zip_text("xl/styles.xml");
    assert!(styles.contains("<numFmts "));
    assert!(styles.contains("<cellXfs "));
    assert!(styles.contains(r#"patternType="solid""#));
}
