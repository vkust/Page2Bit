//! Hidden child-process protocol: the `parse` command and JSON progress lines.
//!
//! The viewer runs OCR/conversion in a child `page2bit` process and consumes
//! stderr lines with `page2bit_platform::process::run_with_json_progress`.

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use serde_json::json;

#[derive(Default)]
struct ParseArgs {
    sources: Vec<String>,
    engine: String,
    json_out: Option<PathBuf>,
    progress_json: bool,
    help: bool,
}

/// Emit one machine-readable progress line on stderr.
pub fn emit_progress_json(fraction: f64, stage: &str) {
    let line = json!({ "fraction": fraction, "stage": stage });
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{line}");
    let _ = stderr.flush();
}

fn parse_arguments(args: &[String]) -> Result<ParseArgs, String> {
    let mut parsed = ParseArgs {
        engine: "auto".to_string(),
        ..ParseArgs::default()
    };
    let mut index = 0;
    let mut positional_only = false;
    while index < args.len() {
        let arg = args[index].as_str();
        if positional_only {
            parsed.sources.push(arg.to_string());
            index += 1;
            continue;
        }
        if arg == "--" {
            positional_only = true;
            index += 1;
            continue;
        }
        if arg == "-h" || arg == "--help" {
            parsed.help = true;
            return Ok(parsed);
        }
        let (flag, inline_value) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with('-') => (flag, Some(value.to_string())),
            _ => (arg, None),
        };
        let mut take_value = |name: &str| -> Result<String, String> {
            if let Some(value) = inline_value.clone() {
                return Ok(value);
            }
            index += 1;
            args.get(index)
                .cloned()
                .ok_or_else(|| format!("argument {name}: expected one argument"))
        };
        match flag {
            "-e" | "--engine" => {
                let value = take_value(flag)?;
                if !matches!(value.as_str(), "auto" | "unidoc" | "native") {
                    return Err(format!(
                        "argument --engine: invalid choice: '{value}' (choose from 'auto', 'unidoc', 'native')"
                    ));
                }
                parsed.engine = value;
            }
            "--json-out" => {
                let value = take_value(flag)?;
                if value.is_empty() {
                    return Err("argument --json-out: expected one argument".to_string());
                }
                parsed.json_out = Some(PathBuf::from(value));
            }
            "--progress-json" => parsed.progress_json = true,
            other if other.starts_with('-') && other.len() > 1 => {
                return Err(format!("unrecognized arguments: {other}"));
            }
            _ => parsed.sources.push(arg.to_string()),
        }
        index += 1;
    }
    if parsed.sources.is_empty() {
        return Err("the following arguments are required: src".to_string());
    }
    if parsed.sources.len() > 1 {
        return Err(format!(
            "unrecognized arguments: {}",
            parsed.sources[1..].join(" ")
        ));
    }
    if parsed.json_out.is_none() {
        return Err("the following arguments are required: --json-out".to_string());
    }
    Ok(parsed)
}

/// Hidden `parse <src> --engine <auto|unidoc|native> --json-out <path>` command.
pub fn parse_command(program: &str, args: &[String]) -> i32 {
    let parsed = match parse_arguments(args) {
        Ok(parsed) => parsed,
        Err(err) => return crate::error(2, &err),
    };
    if parsed.help {
        println!(
            "usage: {program} parse <src> --engine <auto|unidoc|native> --json-out <path> [--progress-json]"
        );
        return 0;
    }
    let source = match parsed.sources.first() {
        Some(source) => source.clone(),
        None => return crate::error(2, "the following arguments are required: src"),
    };
    let json_out = match parsed.json_out {
        Some(path) => path,
        None => return crate::error(2, "the following arguments are required: --json-out"),
    };
    if parsed.progress_json {
        emit_progress_json(0.0, "parse");
    }
    let document = match page2bit_core::parse(&source, &parsed.engine) {
        Ok(document) => document,
        Err(err) => return crate::error(2, &err.message),
    };
    let bytes = match serde_json::to_vec(&document) {
        Ok(bytes) => bytes,
        Err(err) => return crate::error(2, &err.to_string()),
    };
    if let Err(err) = fs::write(&json_out, &bytes) {
        return crate::error(2, &err.to_string());
    }
    if parsed.progress_json {
        emit_progress_json(1.0, "done");
    }
    0
}
