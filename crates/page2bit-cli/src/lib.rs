//! Page2Bit CLI: `pdftoall` / `page2bit`, matching `cli.py`.

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

mod protocol;

use page2bit_api::serve;
use page2bit_core::engines::available_engines;
use page2bit_core::error::PdftoallError;
use page2bit_core::image_input::is_image_file;
use page2bit_core::libreoffice::{convert_with_libreoffice, uno_filter, uno_supported_formats};
use page2bit_core::pipeline::{convert, detect, normalize_format, ConvertOptions, ProgressRef};
use page2bit_core::unidoc_pack::normalize_path;
use page2bit_core::VERSION;

type ProgressBox = Box<dyn FnMut(f64, &str)>;

#[cfg(windows)]
fn install_interrupt_handler() {
    type Handler = Option<unsafe extern "system" fn(u32) -> i32>;
    #[link(name = "kernel32")]
    extern "system" {
        fn SetConsoleCtrlHandler(handler: Handler, add: i32) -> i32;
    }
    unsafe extern "system" fn on_ctrl(event: u32) -> i32 {
        if event == 0 || event == 1 {
            eprintln!("cancelled");
            std::process::exit(130);
        }
        0
    }
    unsafe {
        SetConsoleCtrlHandler(Some(on_ctrl), 1);
    }
}

#[cfg(not(windows))]
fn install_interrupt_handler() {}

fn usage(program: &str) -> String {
    format!("usage: {program} {{convert,info,engines,serve,integrate}} ...")
}

pub(crate) fn error(code: i32, message: &str) -> i32 {
    eprintln!("error: {message}");
    code
}

fn split_sources(raw_sources: &[String]) -> Result<Vec<String>, String> {
    let mut sources: Vec<String> = Vec::new();
    for raw in raw_sources {
        let path = Path::new(raw);
        if path.is_dir() {
            let mut found: Vec<String> = Vec::new();
            collect_dir(path, &mut found);
            found.sort();
            if found.is_empty() {
                return Err(format!("no PDF or image files found in directory: {raw}"));
            }
            sources.extend(found);
        } else {
            sources.push(raw.clone());
        }
    }
    Ok(sources)
}

fn collect_dir(dir: &Path, out: &mut Vec<String>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_dir(&path, out);
        } else if path.is_file() {
            let text = path.to_string_lossy().into_owned();
            let suffix = path
                .extension()
                .map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase()))
                .unwrap_or_default();
            if suffix == ".pdf" || is_image_file(&text) {
                out.push(text);
            }
        }
    }
}

fn absolute_path(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    normalize_path(&joined)
}

fn parent_dir(src: &str) -> String {
    let abs = absolute_path(Path::new(src));
    abs.parent()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".".to_string())
}

fn file_stem(src: &str) -> String {
    Path::new(src)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn choose_stem(src: &str, out_dir: &str, used: &mut Vec<String>) -> String {
    let base = file_stem(src);
    let mut candidate = base.clone();
    let mut counter = 2;
    let dir_key = absolute_path(Path::new(out_dir))
        .to_string_lossy()
        .to_lowercase();
    loop {
        let key = format!("{dir_key}\u{0}{}", candidate.to_lowercase());
        if !used.contains(&key) {
            used.push(key);
            return candidate;
        }
        candidate = format!("{base}-{counter}");
        counter += 1;
    }
}

struct ConvertArgs {
    sources: Vec<String>,
    out_dir: Option<String>,
    formats: String,
    engine: String,
    docx_mode: String,
    libreoffice: bool,
    progress: bool,
    progress_json: bool,
    json: bool,
}

fn parse_convert_args(program: &str, args: &[String]) -> Result<Option<ConvertArgs>, String> {
    let mut parsed = ConvertArgs {
        sources: Vec::new(),
        out_dir: None,
        formats: "docx,pptx,xlsx,md".to_string(),
        engine: "auto".to_string(),
        docx_mode: "layout".to_string(),
        libreoffice: false,
        progress: false,
        progress_json: false,
        json: false,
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
            println!("{}", usage(program));
            return Ok(None);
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
            "-o" | "--out-dir" => parsed.out_dir = Some(take_value(flag)?),
            "-f" | "--formats" => parsed.formats = take_value(flag)?,
            "-e" | "--engine" => parsed.engine = take_value(flag)?,
            "--docx-mode" => {
                let value = take_value(flag)?;
                if value != "layout" && value != "flow" {
                    return Err(format!(
                        "argument --docx-mode: invalid choice: '{value}' (choose from 'layout', 'flow')"
                    ));
                }
                parsed.docx_mode = value;
            }
            "--libreoffice" => parsed.libreoffice = true,
            "--progress" => parsed.progress = true,
            "--progress-json" => parsed.progress_json = true,
            "--json" => parsed.json = true,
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
    Ok(Some(parsed))
}

fn parse_formats_arg(raw: &str) -> Result<Vec<String>, String> {
    let formats: Vec<String> = raw
        .split(',')
        .filter(|part| !part.trim().is_empty())
        .map(normalize_format)
        .collect();
    if formats.is_empty() {
        return Err("no target formats requested".to_string());
    }
    Ok(formats)
}

fn progress_printer(src: &str, index: usize, total: usize) -> impl FnMut(f64, &str) {
    let basename = Path::new(src)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    move |fraction: f64, stage: &str| {
        let percent = (fraction.clamp(0.0, 1.0) * 100.0).round() as i64;
        eprintln!(
            "[{}/{}] {} {:>3}% {}",
            index + 1,
            total,
            basename,
            percent,
            stage
        );
        let _ = std::io::stderr().flush();
    }
}

fn run_libreoffice_cli(
    src: &str,
    formats: &[String],
    out_dir: Option<&str>,
    progress: &mut ProgressRef<'_>,
) -> Result<Vec<(String, String)>, String> {
    let total = formats.len() as f64;
    if let Some(callback) = progress.as_deref_mut() {
        callback(0.0, "parse");
    }
    let mut produced = Vec::new();
    for (index, fmt) in formats.iter().enumerate() {
        if let Some(callback) = progress.as_deref_mut() {
            callback(0.4 + 0.6 * index as f64 / total, &format!("render {fmt}"));
        }
        let path = convert_with_libreoffice(src, fmt, out_dir).map_err(|err| err.message)?;
        produced.push((fmt.clone(), path));
        if let Some(callback) = progress.as_deref_mut() {
            callback(
                0.4 + 0.6 * (index + 1) as f64 / total,
                &format!("rendered {fmt}"),
            );
        }
    }
    if let Some(callback) = progress.as_deref_mut() {
        callback(1.0, "done");
    }
    Ok(produced)
}

fn convert_command(program: &str, args: &[String]) -> i32 {
    install_interrupt_handler();
    let parsed = match parse_convert_args(program, args) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => return 0,
        Err(err) => return error(2, &err),
    };
    let formats = match parse_formats_arg(&parsed.formats) {
        Ok(formats) => formats,
        Err(err) => return error(2, &err),
    };
    let sources = match split_sources(&parsed.sources) {
        Ok(sources) => sources,
        Err(err) => return error(2, &err),
    };
    if sources.is_empty() {
        return error(2, "no PDF or image files to convert");
    }
    let batch = sources.len() > 1;
    let mut formats_to_run = formats.clone();
    if parsed.libreoffice {
        let usable: Vec<String> = formats
            .iter()
            .filter(|fmt| uno_filter(fmt).is_some())
            .cloned()
            .collect();
        let skipped: Vec<String> = formats
            .iter()
            .filter(|fmt| uno_filter(fmt).is_none())
            .cloned()
            .collect();
        if !skipped.is_empty() {
            eprintln!(
                "note: LibreOffice path cannot produce {}; skipped",
                skipped.join(", ")
            );
        }
        if usable.is_empty() {
            return error(
                2,
                &format!(
                    "LibreOffice path supports {}",
                    uno_supported_formats().join(", ")
                ),
            );
        }
        formats_to_run = usable;
    }
    let mut used_stems: Vec<String> = Vec::new();
    let mut results: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut errors: Vec<(String, String)> = Vec::new();
    for (index, src) in sources.iter().enumerate() {
        let out_dir = parsed.out_dir.clone().unwrap_or_else(|| parent_dir(src));
        let mut progress_callback: Option<ProgressBox> = if parsed.progress_json {
            Some(Box::new(|fraction: f64, stage: &str| {
                protocol::emit_progress_json(fraction, stage);
            }))
        } else if parsed.progress {
            Some(Box::new(progress_printer(src, index, sources.len())))
        } else {
            None
        };
        let mut progress_ref: ProgressRef<'_> = progress_callback
            .as_mut()
            .map(|callback| callback.as_mut() as &mut dyn FnMut(f64, &str));
        let outcome = if parsed.libreoffice {
            run_libreoffice_cli(src, &formats_to_run, Some(&out_dir), &mut progress_ref)
                .map_err(PdftoallError::engine)
        } else {
            let stem = choose_stem(src, &out_dir, &mut used_stems);
            convert(
                src,
                Some(&out_dir),
                ConvertOptions {
                    formats: &formats_to_run,
                    engine: &parsed.engine,
                    stem: Some(&stem),
                    docx_mode: &parsed.docx_mode,
                    progress: progress_ref,
                    cancel: None,
                },
            )
        };
        match outcome {
            Ok(produced) => results.push((src.clone(), produced)),
            Err(err) => {
                if !batch {
                    return error(2, &err.message);
                }
                errors.push((src.clone(), err.message.clone()));
                eprintln!("error: {src}: {}", err.message);
            }
        }
    }
    if parsed.json {
        let value = if batch {
            let mut results_map = Map::new();
            for (src, produced) in &results {
                let mut inner = Map::new();
                for (fmt, path) in produced {
                    inner.insert(fmt.clone(), Value::String(path.clone()));
                }
                results_map.insert(src.clone(), Value::Object(inner));
            }
            let mut errors_map = Map::new();
            for (src, message) in &errors {
                errors_map.insert(src.clone(), Value::String(message.clone()));
            }
            let mut outer = Map::new();
            outer.insert("results".to_string(), Value::Object(results_map));
            outer.insert("errors".to_string(), Value::Object(errors_map));
            Value::Object(outer)
        } else {
            let mut map = Map::new();
            if let Some((_, produced)) = results.first() {
                for (fmt, path) in produced {
                    map.insert(fmt.clone(), Value::String(path.clone()));
                }
            }
            Value::Object(map)
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string())
        );
    } else if batch {
        for (src, produced) in &results {
            println!("{src}");
            for (fmt, path) in produced {
                println!("  {:<6}{}", fmt, path);
            }
        }
    } else if let Some((_, produced)) = results.first() {
        for (fmt, path) in produced {
            println!("{:<6}{}", fmt, path);
        }
    }
    if errors.is_empty() {
        0
    } else {
        2
    }
}

fn info_command(args: &[String]) -> i32 {
    if args.len() != 1 {
        return error(2, "the following arguments are required: src");
    }
    match detect(&args[0]) {
        Ok(info) => {
            match serde_json::to_string_pretty(&json!({
                "pages": info.pages,
                "chars": info.chars,
                "tables": info.tables,
                "scanned": info.scanned,
                "columns": info.columns,
                "multi_column": info.multi_column,
                "dominant_merged_table": info.dominant_merged_table,
                "recommended_engine": info.recommended_engine,
            })) {
                Ok(text) => println!("{text}"),
                Err(err) => return error(2, &err.to_string()),
            }
            0
        }
        Err(err) => error(2, &err.message),
    }
}

fn engines_command() -> i32 {
    let available = available_engines();
    println!(
        "{:<10}{}",
        "native",
        if available.native {
            "available"
        } else {
            "not installed"
        }
    );
    println!(
        "{:<10}{}",
        "unidoc",
        if available.unidoc {
            "available"
        } else {
            "not installed"
        }
    );
    0
}

fn serve_command(args: &[String]) -> i32 {
    let mut host = "127.0.0.1".to_string();
    let mut port: u16 = 8765;
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with('-') => (flag, Some(value.to_string())),
            _ => (arg, None),
        };
        match flag {
            "--host" => {
                let value = match inline {
                    Some(value) => value,
                    None => {
                        index += 1;
                        match args.get(index) {
                            Some(value) => value.clone(),
                            None => return error(2, "argument --host: expected one argument"),
                        }
                    }
                };
                host = value;
            }
            "--port" => {
                let value = match inline {
                    Some(value) => value,
                    None => {
                        index += 1;
                        match args.get(index) {
                            Some(value) => value.clone(),
                            None => return error(2, "argument --port: expected one argument"),
                        }
                    }
                };
                port = match value.parse::<u16>() {
                    Ok(port) => port,
                    Err(_) => return error(2, "argument --port: invalid int value"),
                };
            }
            "--log-level" => {
                if inline.is_none() {
                    index += 1;
                }
            }
            other => return error(2, &format!("unrecognized arguments: {other}")),
        }
        index += 1;
    }
    match serve(&host, port) {
        Ok(()) => 0,
        Err(err) => error(2, &format!("cannot start API server: {err}")),
    }
}

fn integrate_command(args: &[String]) -> i32 {
    if args.is_empty() {
        return error(2, "the following arguments are required: action");
    }
    if args.len() > 1 {
        return error(
            2,
            &format!("unrecognized arguments: {}", args[1..].join(" ")),
        );
    }
    let action = args[0].as_str();
    match action {
        "install" => {
            let exe = match env::current_exe() {
                Ok(exe) => exe,
                Err(err) => {
                    return error(2, &format!("cannot determine current executable: {err}"))
                }
            };
            match page2bit_platform::windows_shell::install_context_menu(&exe) {
                Ok(()) => {
                    println!("context menu installed");
                    0
                }
                Err(err) => error(2, &err),
            }
        }
        "uninstall" => match page2bit_platform::windows_shell::uninstall_context_menu() {
            Ok(()) => {
                println!("context menu uninstalled");
                0
            }
            Err(err) => error(2, &err),
        },
        "status" => match page2bit_platform::windows_shell::context_menu_installed() {
            Ok(true) => {
                println!("installed");
                0
            }
            Ok(false) => {
                println!("not installed");
                0
            }
            Err(err) => error(2, &err),
        },
        other => error(
            2,
            &format!("invalid choice: '{other}' (choose from 'install', 'uninstall', 'status')"),
        ),
    }
}

/// Entry point used by the binaries and tests. `program` is the displayed
/// binary name (`pdftoall` for compatibility bins, `page2bit` for the viewer).
pub fn run(program: &str, args: Vec<String>) -> i32 {
    if args.is_empty() {
        eprintln!("{}", usage(program));
        return 2;
    }
    let first = args[0].as_str();
    if first == "--version" {
        println!("{program} {VERSION}");
        return 0;
    }
    if first == "-h" || first == "--help" {
        println!("{}", usage(program));
        return 0;
    }
    let rest = &args[1..];
    if matches!(first, "convert" | "parse" | "info" | "engines" | "serve") {
        // Every CLI/compat entry point that can resolve UniDoc migrates a
        // complete legacy PdfToAll pack into the Page2Bit location. Overrides
        // (PAGE2BIT_UNIDOC_DIR/PDFTOALL_UNIDOC_DIR) disable migration inside.
        if let Err(err) = page2bit_core::migrate::maybe_migrate_on_startup() {
            eprintln!("warning: UniDoc pack migration failed: {}", err.message);
        }
    }
    match first {
        "convert" => convert_command(program, rest),
        "parse" => protocol::parse_command(program, rest),
        "info" => info_command(rest),
        "engines" => {
            if !rest.is_empty() {
                return error(2, &format!("unrecognized arguments: {}", rest.join(" ")));
            }
            engines_command()
        }
        "serve" => serve_command(rest),
        "integrate" => integrate_command(rest),
        other => error(
            2,
            &format!(
                "invalid choice: '{other}' (choose from 'convert', 'info', 'engines', 'serve', 'integrate')"
            ),
        ),
    }
}
