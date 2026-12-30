//! Rust renderers for the PdfToAll `Document` model.
//!
//! Pilot milestone: Markdown renderer ported from `src/pdftoall/render/markdown.py`.

pub mod docx;
pub mod flow;
pub mod markdown;
pub mod model;
pub mod pptx;
pub mod xlsx;

pub use docx::{render_docx, render_docx_bytes};
pub use markdown::render_markdown;
pub use pptx::render_pptx_bytes;
pub use xlsx::render_xlsx_bytes;
