//! Page2Bit product binary: native egui viewer plus CLI compatibility
//! dispatch (`page2bit convert|info|engines|serve|integrate|parse|...`).

mod app;
mod ocr_panel;
mod tab;
mod trace;

use std::path::PathBuf;
use std::process;
use std::sync::mpsc;

use app::{AppSession, Page2BitApp};
use page2bit_platform::instance::{send_to_running, try_start_server, InstanceRequest};
use page2bit_viewer::convert_action::{plan_launch, ConvertRequest, LaunchPlan};

fn run_gui(files: Vec<PathBuf>, convert: Option<ConvertRequest>) -> i32 {
    let state_dir = page2bit_platform::state_dir();
    let startup_request = if let Some(convert) = &convert {
        InstanceRequest::ConvertTo {
            format: convert.format.cli_name().to_string(),
            path: convert.path.clone(),
        }
    } else if !files.is_empty() {
        InstanceRequest::Open {
            files: files.clone(),
        }
    } else {
        InstanceRequest::Activate
    };

    let (sender, receiver) = mpsc::channel::<InstanceRequest>();
    let server = match try_start_server(&state_dir, move |request| {
        let _ = sender.send(request);
    }) {
        Ok(Some(server)) => Some(server),
        Ok(None) => {
            // Another GUI instance is already running: hand this launch over
            // to it and exit without creating a second window.
            if send_to_running(&state_dir, &startup_request) {
                return 0;
            }
            // The running instance vanished between probe and send: fall back
            // to starting a normal window without IPC.
            eprintln!(
                "warning: running Page2Bit instance did not accept the request; starting a new window"
            );
            None
        }
        Err(err) => {
            eprintln!("warning: single-instance IPC unavailable: {err}");
            None
        }
    };
    let (instance_requests, instance_server) = match server {
        Some(server) => (Some(receiver), Some(server)),
        None => (None, None),
    };
    // One-time copy of a legacy PdfToAll UniDoc pack into the Page2Bit
    // location. Skipped when a directory override is set; errors are logged
    // and never prevent the viewer from starting.
    match page2bit_core::migrate::maybe_migrate_on_startup() {
        Ok(true) => eprintln!(
            "migrated legacy UniDoc pack to {}",
            page2bit_core::unidoc_pack::unidoc_pack_dir().display()
        ),
        Ok(false) => {}
        Err(err) => eprintln!("warning: UniDoc pack migration failed: {err}"),
    }
    let session = AppSession {
        paths: if convert.is_some() { Vec::new() } else { files },
        convert,
        instance_requests,
        instance_server,
    };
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
        Box::new(move |cc| Ok(Box::new(Page2BitApp::new(cc, session)))),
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
    trace::trace_start();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match plan_launch(&args) {
        Ok(LaunchPlan::Cli) => process::exit(page2bit_cli::run("page2bit", args)),
        Ok(LaunchPlan::Gui { files, convert }) => process::exit(run_gui(files, convert)),
        Err(message) => {
            eprintln!("error: {message}");
            process::exit(2);
        }
    }
}
