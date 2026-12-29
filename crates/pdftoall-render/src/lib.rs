//! Rust renderers for the PdfToAll `Document` model.
//!
//! Pilot milestone: Markdown renderer ported from `src/pdftoall/render/markdown.py`.

pub mod flow;
pub mod markdown;
pub mod model;
pub mod xlsx;

pub use markdown::render_markdown;
pub use xlsx::render_xlsx_bytes;
