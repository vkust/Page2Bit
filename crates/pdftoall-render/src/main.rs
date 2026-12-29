use std::env;
use std::fs;
use std::process::ExitCode;

use pdftoall_render::model::Document;
use pdftoall_render::pptx::render_pptx_bytes;
use pdftoall_render::{
    docx::render_docx_mode_bytes, markdown::render_markdown, xlsx::render_xlsx_bytes,
};

fn usage() -> ! {
    eprintln!(
        "usage: pdftoall-render [markdown|xlsx|pptx|docx] <document.json> <output> [layout|flow]"
    );
    std::process::exit(2);
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let (format, input_path, output_path, docx_mode) = match args.len() {
        3 => {
            let lower = args[2].to_lowercase();
            let format = if lower.ends_with(".xlsx") {
                "xlsx"
            } else if lower.ends_with(".pptx") {
                "pptx"
            } else if lower.ends_with(".docx") {
                "docx"
            } else {
                "markdown"
            };
            (format, &args[1], &args[2], "layout")
        }
        4 => (args[1].as_str(), &args[2], &args[3], "layout"),
        5 if args[1] == "docx" => (args[1].as_str(), &args[2], &args[3], args[4].as_str()),
        _ => usage(),
    };
    let input = match fs::read_to_string(input_path) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("cannot read {input_path}: {err}");
            return ExitCode::from(2);
        }
    };
    let doc: Document = match serde_json::from_str(&input) {
        Ok(doc) => doc,
        Err(err) => {
            eprintln!("cannot parse {input_path}: {err}");
            return ExitCode::from(2);
        }
    };
    let bytes: Vec<u8> = match format {
        "markdown" | "md" => render_markdown(&doc).into_bytes(),
        "xlsx" => match render_xlsx_bytes(&doc) {
            Ok(bytes) => bytes,
            Err(err) => {
                eprintln!("xlsx render failed: {err}");
                return ExitCode::from(2);
            }
        },
        "pptx" => match render_pptx_bytes(&doc, true) {
            Ok(bytes) => bytes,
            Err(err) => {
                eprintln!("pptx render failed: {err}");
                return ExitCode::from(2);
            }
        },
        "docx" => match render_docx_mode_bytes(&doc, docx_mode) {
            Ok(bytes) => bytes,
            Err(err) => {
                eprintln!("docx render failed: {err}");
                return ExitCode::from(2);
            }
        },
        other => {
            eprintln!("unknown format: {other}");
            return ExitCode::from(2);
        }
    };
    if let Err(err) = fs::write(output_path, bytes) {
        eprintln!("cannot write {output_path}: {err}");
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}
