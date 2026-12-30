//! DOCX renderer ported from `src/pdftoall/render/docx.py` and
//! `src/pdftoall/render/docx_layout.py` (direct OOXML).

pub mod common;
pub mod flow;
pub mod layout;
mod metrics;
mod package;

pub use layout::render_layout_docx_bytes;
pub use package::{
    render_docx, render_docx_bytes, CoreProps, DocxBuilder, SectionProps, StyleConfig,
};

/// Render a Document to DOCX bytes (`mode`: "layout" or "flow").
pub fn render_docx_mode_bytes(doc: &crate::model::Document, mode: &str) -> Result<Vec<u8>, String> {
    let mode = if mode.is_empty() { "layout" } else { mode };
    match mode.to_ascii_lowercase().as_str() {
        "layout" => render_layout_docx_bytes(doc),
        "flow" => flow::render_flow_docx_bytes(doc),
        other => Err(format!(
            "unknown DOCX layout mode '{other}'; supported: layout, flow"
        )),
    }
}
