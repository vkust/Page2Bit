use pdftoall_render::model::Document;
use pdftoall_render::render_markdown;

#[test]
fn matches_python_rich_fixture() {
    let doc: Document =
        serde_json::from_str(include_str!("fixtures/rich.json")).expect("rich fixture JSON");
    let expected = include_str!("fixtures/rich.md");
    let actual = render_markdown(&doc);
    assert_eq!(actual, expected);
}

#[test]
fn empty_document_renders_empty() {
    assert_eq!(render_markdown(&Document::default()), "");
}
