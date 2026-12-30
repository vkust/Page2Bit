//! Page2Bit product binary: native egui viewer plus CLI compatibility
//! dispatch (`page2bit convert|info|engines|serve|integrate|parse|...`).

mod app;
mod ocr_panel;
mod tab;

use std::path::PathBuf;
use std::process;

use app::Page2BitApp;

const CLI_FIRST_ARGS: [&str; 9] = [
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

fn run_gui(paths: Vec<PathBuf>) -> i32 {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Page2Bit")
            .with_app_id("Page2Bit")
            .with_inner_size([1280.0, 860.0])
            .with_min_inner_size([720.0, 480.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Page2Bit",
        options,
        Box::new(move |cc| Ok(Box::new(Page2BitApp::new(cc, paths)))),
    );
    match result {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("error: cannot start viewer: {err}");
            1
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        process::exit(run_gui(Vec::new()));
    }
    let first = args[0].as_str();
    if CLI_FIRST_ARGS.contains(&first) {
        // CLI dispatch happens before any window/GL/eframe initialization.
        let code = page2bit_cli::run("page2bit", args);
        process::exit(code);
    }
    if first.starts_with('-') {
        eprintln!("error: unrecognized arguments: {first}");
        process::exit(2);
    }
    let paths: Vec<PathBuf> = args.into_iter().map(PathBuf::from).collect();
    process::exit(run_gui(paths));
}
