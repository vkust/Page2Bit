use std::env;
use std::fs;
use std::process::ExitCode;

use pdftoall_render::model::Document;
use pdftoall_render::{markdown::render_markdown, xlsx::render_xlsx_bytes};

fn usage() -> ! {
    eprintln!("usage: pdftoall-render [markdown|xlsx] <document.json> <output>");
    std::process::exit(2);
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let (format, input_path, output_path) = match args.len() {
        3 => {
            let format = if args[2].to_lowercase().ends_with(".xlsx") {
                "xlsx"
            } else {
                "markdown"
            };
            (format, &args[1], &args[2])
        }
        4 => (args[1].as_str(), &args[2], &args[3]),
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
