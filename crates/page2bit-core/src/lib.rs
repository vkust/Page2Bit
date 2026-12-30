//! Page2Bit core: conversion pipeline, engines and UniDoc pack.

pub mod engines;
pub mod error;
pub mod image_input;
pub mod image_pdf;
pub mod libreoffice;
pub mod migrate;
pub mod page_set;
pub mod pdf_view;
pub mod pdfium;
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
