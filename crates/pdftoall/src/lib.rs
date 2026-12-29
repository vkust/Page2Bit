//! PdfToAll Rust port: pipeline, CLI, local HTTP API, jobs and UniDoc pack.

pub mod api;
pub mod cli;
pub mod engines;
pub mod error;
pub mod image_input;
pub mod jobs;
pub mod libreoffice;
pub mod pipeline;
pub mod unidoc;
pub mod unidoc_pack;
pub mod word_positions;

pub use error::{ErrorKind, PdftoallError, Result};
pub use libreoffice::convert_with_libreoffice;
pub use pipeline::{
    convert, detect, normalize_format, parse, ConvertOptions, DetectInfo, SUPPORTED,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
