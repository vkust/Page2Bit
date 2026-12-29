//! Rust renderers for the PdfToAll `Document` model.
//!
//! Pilot milestone: Markdown renderer ported from `src/pdftoall/render/markdown.py`.

pub mod flow;
pub mod markdown;
pub mod model;

pub use markdown::render_markdown;
