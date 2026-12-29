use std::env;
use std::fs;
use std::process::ExitCode;

use pdftoall_render::model::Document;
use pdftoall_render::render_markdown;

fn usage() -> ! {
    eprintln!("usage: pdftoall-render <document.json> <output.md>");
    std::process::exit(2);
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 {
        usage();
    }
    let input = match fs::read_to_string(&args[1]) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("cannot read {}: {err}", args[1]);
            return ExitCode::from(2);
        }
    };
    let doc: Document = match serde_json::from_str(&input) {
        Ok(doc) => doc,
        Err(err) => {
            eprintln!("cannot parse {}: {err}", args[1]);
            return ExitCode::from(2);
        }
    };
    let markdown = render_markdown(&doc);
    if let Err(err) = fs::write(&args[2], markdown) {
        eprintln!("cannot write {}: {err}", args[2]);
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}
