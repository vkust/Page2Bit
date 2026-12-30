use page2bit_render::model::Document;
use page2bit_render::render_markdown;

fn assert_fixture(json: &str, expected: &str) {
    let doc: Document = serde_json::from_str(json).expect("fixture JSON");
    let actual = render_markdown(&doc);
    assert_eq!(actual, expected);
}

#[test]
fn matches_python_rich_fixture() {
    assert_fixture(
        include_str!("fixtures/rich.json"),
        include_str!("fixtures/rich.md"),
    );
}

#[test]
fn matches_python_ocr_flow_fixture() {
    assert_fixture(
        include_str!("fixtures/ocr.json"),
        include_str!("fixtures/ocr.md"),
    );
}

#[test]
fn empty_document_renders_empty() {
    assert_eq!(render_markdown(&Document::default()), "");
}
