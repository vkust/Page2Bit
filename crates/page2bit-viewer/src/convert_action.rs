//! Launch parsing (`--convert-to`), single-instance conversion request
//! validation and output-target helpers for the viewer.

use std::path::{Path, PathBuf};

use crate::jobs::{unique_output_path, TargetFormat};

/// First CLI arguments that are dispatched to `page2bit_cli` before any GUI or
/// single-instance work. `parse` stays hidden from the usage text.
pub const CLI_FIRST_ARGS: [&str; 9] = [
    "convert",
    "info",
    "engines",
    "serve",
    "integrate",
    "parse",
    "-h",
    "--help",
    "--version",
];

/// Validated `--convert-to` request: target format and source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConvertRequest {
    pub format: TargetFormat,
    pub path: PathBuf,
}

/// What a process launch should do with its arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchPlan {
    /// Dispatch the original arguments to `page2bit_cli::run`.
    Cli,
    /// Start (or hand off to) the GUI.
    Gui {
        files: Vec<PathBuf>,
        convert: Option<ConvertRequest>,
    },
}

fn absolutize(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn validate_source_file(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("file not found: {}", path.display()));
    }
    if !path.is_file() {
        return Err(format!("not a regular file: {}", path.display()));
    }
    Ok(())
}

/// Parse `--convert-to <fmt> <file>` or `--convert-to=<fmt> <file>`.
///
/// Exactly one source file is accepted; the format must be one of the
/// [`TargetFormat`] names and the source must be an existing regular file.
pub fn parse_convert_to_args(args: &[String]) -> Result<ConvertRequest, String> {
    const EXPECTED: &str = "argument --convert-to: expected <format> <file>";
    let Some(first) = args.first() else {
        return Err(EXPECTED.to_string());
    };
    let (format_text, rest): (String, &[String]) = if first == "--convert-to" {
        if args.len() < 3 {
            return Err(EXPECTED.to_string());
        }
        (args[1].clone(), &args[2..])
    } else if let Some(value) = first.strip_prefix("--convert-to=") {
        if args.len() < 2 {
            return Err(EXPECTED.to_string());
        }
        (value.to_string(), &args[1..])
    } else {
        return Err(format!("unrecognized arguments: {first}"));
    };
    if rest.len() > 1 {
        return Err(format!("unrecognized arguments: {}", rest[1..].join(" ")));
    }
    let Some(path_arg) = rest.first() else {
        return Err(EXPECTED.to_string());
    };
    let format = TargetFormat::parse(&format_text)
        .ok_or_else(|| format!("unsupported format '{format_text}'"))?;
    let path = absolutize(Path::new(path_arg));
    validate_source_file(&path)?;
    Ok(ConvertRequest { format, path })
}

/// Decide whether `args` belong to the CLI or launch the GUI.
pub fn plan_launch(args: &[String]) -> Result<LaunchPlan, String> {
    let Some(first) = args.first() else {
        return Ok(LaunchPlan::Gui {
            files: Vec::new(),
            convert: None,
        });
    };
    if CLI_FIRST_ARGS.contains(&first.as_str()) {
        return Ok(LaunchPlan::Cli);
    }
    if first == "--convert-to" || first.starts_with("--convert-to=") {
        let convert = parse_convert_to_args(args)?;
        return Ok(LaunchPlan::Gui {
            files: Vec::new(),
            convert: Some(convert),
        });
    }
    if first.starts_with('-') {
        return Err(format!("unrecognized arguments: {first}"));
    }
    let files = args.iter().map(|arg| absolutize(Path::new(arg))).collect();
    Ok(LaunchPlan::Gui {
        files,
        convert: None,
    })
}

/// Validate a `ConvertTo` request received over single-instance IPC.
pub fn convert_request_from_instance(
    format: &str,
    path: PathBuf,
) -> Result<ConvertRequest, String> {
    let format =
        TargetFormat::parse(format).ok_or_else(|| format!("unsupported format '{format}'"))?;
    let path = absolutize(&path);
    validate_source_file(&path)?;
    Ok(ConvertRequest { format, path })
}

/// Output path for converting `source` to `format`: next to the source with a
/// collision-safe ` (N)` suffix.
pub fn conversion_target(source: &Path, format: TargetFormat) -> PathBuf {
    unique_output_path(source, format)
}
