//! Error types mirroring the Python API's status-code mapping.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Input,
    Value,
    Engine,
    Cancelled,
    PackConfig,
    Pack,
    Io,
}

#[derive(Debug, Clone)]
pub struct PdftoallError {
    pub kind: ErrorKind,
    pub message: String,
}

impl PdftoallError {
    pub fn input(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Input,
            message: message.into(),
        }
    }

    pub fn value(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Value,
            message: message.into(),
        }
    }

    pub fn engine(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Engine,
            message: message.into(),
        }
    }

    pub fn cancelled() -> Self {
        Self {
            kind: ErrorKind::Cancelled,
            message: "conversion cancelled".to_string(),
        }
    }

    pub fn pack_config(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::PackConfig,
            message: message.into(),
        }
    }

    pub fn pack(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Pack,
            message: message.into(),
        }
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Io,
            message: message.into(),
        }
    }

    /// HTTP status for FastAPI-compatible endpoints.
    pub fn http_status(&self) -> u16 {
        match self.kind {
            ErrorKind::Input | ErrorKind::Value => 422,
            ErrorKind::Engine => 501,
            ErrorKind::Cancelled => 409,
            ErrorKind::PackConfig => 400,
            ErrorKind::Pack => 502,
            ErrorKind::Io => 500,
        }
    }
}

impl fmt::Display for PdftoallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PdftoallError {}

impl From<std::io::Error> for PdftoallError {
    fn from(err: std::io::Error) -> Self {
        Self::io(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, PdftoallError>;
