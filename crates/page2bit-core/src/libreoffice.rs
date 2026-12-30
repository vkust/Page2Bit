//! LibreOffice bridge (experimental): layout-preserving fallback through
//! LibreOffice's PDF import filters, mirroring `convert.py`.

use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::engines::{soffice_path, unoconvert_path};
use crate::error::{PdftoallError, Result};
use crate::image_input::{image_as_pdf, is_image_file};
use crate::unidoc_pack::normalize_path;

/// LibreOffice PDF import filters. They are *input* filters, so they are
/// passed via `unoconvert --input-filter` or `soffice --infilter`.
pub const UNO_INPUT_FILTERS: [(&str, &str); 5] = [
    ("docx", "writer_pdf_import"),
    ("odt", "writer_pdf_import"),
    ("rtf", "writer_pdf_import"),
    ("pptx", "impress_pdf_import"),
    ("odp", "impress_pdf_import"),
];

pub const IMPORT_ERROR_MARKER: &str = "encrypted and can";

pub fn uno_filter(fmt: &str) -> Option<&'static str> {
    UNO_INPUT_FILTERS
        .iter()
        .find(|(name, _)| *name == fmt)
        .map(|(_, filter)| *filter)
}

pub fn uno_supported_formats() -> Vec<&'static str> {
    UNO_INPUT_FILTERS.iter().map(|(name, _)| *name).collect()
}

pub fn uno_port() -> u16 {
    env::var("PDFTOALL_UNO_PORT")
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok())
        .unwrap_or(2003)
}

fn port_open(port: u16, host: &str) -> bool {
    let address = format!("{host}:{port}");
    let socket: SocketAddr = match address.parse() {
        Ok(socket) => socket,
        Err(_) => return false,
    };
    TcpStream::connect_timeout(&socket, Duration::from_millis(400)).is_ok()
}

fn child_running(child: &mut Child) -> bool {
    matches!(child.try_wait(), Ok(None))
}

fn log_tail(path: &Path, lines: usize) -> Vec<String> {
    let text = fs::read_to_string(path).unwrap_or_default();
    let all: Vec<&str> = text.trim().lines().collect();
    let start = all.len().saturating_sub(lines);
    all[start..].iter().map(|line| line.to_string()).collect()
}

fn ensure_unoserver(port: u16, wait_s: f64) -> Result<Option<Child>> {
    if port_open(port, "127.0.0.1") {
        return Ok(None);
    }
    let server = unoconvert_path()
        .map(|conv| {
            PathBuf::from(&conv)
                .with_file_name("unoserver")
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or_else(|| "unoserver".to_string());
    let dir = tempfile::Builder::new()
        .prefix("unoserver-")
        .tempdir()
        .map_err(|err| PdftoallError::engine(format!("unoserver log failed: {err}")))?;
    let log_path = dir.path().join("unoserver.log");
    let log = File::create(&log_path)
        .map_err(|err| PdftoallError::engine(format!("unoserver log failed: {err}")))?;
    let log_err = log
        .try_clone()
        .map_err(|err| PdftoallError::engine(format!("unoserver log failed: {err}")))?;
    let mut child = Command::new(&server)
        .args(["--port", &port.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .spawn()
        .map_err(|err| {
            PdftoallError::engine(format!(
                "unoserver did not start on port {port}: {err}. Start it manually: unoserver --port {port}"
            ))
        })?;
    let deadline = Instant::now() + Duration::from_secs_f64(wait_s);
    while Instant::now() < deadline {
        if port_open(port, "127.0.0.1") {
            return Ok(Some(child));
        }
        if !child_running(&mut child) {
            break;
        }
        thread::sleep(Duration::from_millis(250));
    }
    let _ = child.kill();
    let _ = child.wait();
    let tail = log_tail(&log_path, 4);
    let detail = if tail.is_empty() {
        "no output".to_string()
    } else {
        tail.join(" / ")
    };
    Err(PdftoallError::engine(format!(
        "unoserver did not start on port {port}: {detail}. Start it manually: unoserver --port {port}"
    )))
}

fn extracted_text(path: &str) -> String {
    match File::open(path).and_then(|file| {
        let mut archive = zip::ZipArchive::new(file)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        let mut chunks: Vec<String> = Vec::new();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            let name = entry.name().to_string();
            if (name.ends_with(".xml") || name.ends_with(".rtf"))
                && (name.contains("document") || name.contains("slide") || name.contains("content"))
            {
                let mut data = Vec::new();
                entry.read_to_end(&mut data)?;
                chunks.push(String::from_utf8_lossy(&data).into_owned());
            }
        }
        Ok::<String, std::io::Error>(chunks.join(" "))
    }) {
        Ok(raw) => strip_markup(&raw),
        Err(_) => {
            let bytes = fs::read(path).unwrap_or_default();
            let take = bytes.len().min(20_000);
            strip_markup(&String::from_utf8_lossy(&bytes[..take]))
        }
    }
}

fn strip_markup(text: &str) -> String {
    let mut without_tags = String::with_capacity(text.len());
    let mut in_tag = false;
    for ch in text.chars() {
        if in_tag {
            if ch == '>' {
                in_tag = false;
                without_tags.push(' ');
            }
        } else if ch == '<' {
            in_tag = true;
        } else {
            without_tags.push(ch);
        }
    }
    html_unescape(&without_tags)
}

fn html_unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find('&') {
        out.push_str(&rest[..index]);
        let after = &rest[index..];
        if let Some(end) = after.find(';') {
            let entity = &after[1..end];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                other => {
                    if let Some(hex) = other
                        .strip_prefix("#x")
                        .or_else(|| other.strip_prefix("#X"))
                    {
                        u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                    } else if let Some(dec) = other.strip_prefix('#') {
                        dec.parse::<u32>().ok().and_then(char::from_u32)
                    } else {
                        None
                    }
                }
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after[end + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &after[1..];
    }
    out.push_str(rest);
    out
}

pub fn validate_libreoffice_output(path: &str) -> Result<()> {
    let metadata = fs::metadata(path).ok();
    let size = metadata.as_ref().map(|m| m.len()).unwrap_or(0);
    if !Path::new(path).exists() || size < 200 {
        return Err(PdftoallError::engine(format!(
            "LibreOffice produced no usable file at {path}"
        )));
    }
    if extracted_text(path)
        .to_lowercase()
        .contains(IMPORT_ERROR_MARKER)
    {
        return Err(PdftoallError::engine(
            "LibreOffice PDF import is not working here: it returned its \
             'PDF file is encrypted and can't be opened' error document. \
             Install a desktop LibreOffice with the PDF import filter \
             (libreoffice-draw + writer/impress), or use the native engine.",
        ));
    }
    Ok(())
}

struct CommandResult {
    success: bool,
    stdout: String,
    stderr: String,
}

fn run_command(mut command: Command, timeout: Duration) -> Result<CommandResult> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|err| PdftoallError::engine(format!("failed to start process: {err}")))?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_reader = thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });
    let stderr_reader = thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(PdftoallError::engine(format!(
                        "LibreOffice conversion timed out after {}s",
                        timeout.as_secs()
                    )));
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                return Err(PdftoallError::engine(format!(
                    "LibreOffice process failed: {err}"
                )))
            }
        }
    };
    let stdout = String::from_utf8_lossy(&stdout_reader.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&stderr_reader.join().unwrap_or_default()).into_owned();
    Ok(CommandResult {
        success: status.success(),
        stdout,
        stderr,
    })
}

fn absolute_path(path: &str) -> String {
    let raw = Path::new(path);
    let normalized = if raw.is_absolute() {
        normalize_path(raw)
    } else {
        normalize_path(
            &env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(raw),
        )
    };
    normalized.to_string_lossy().into_owned()
}

fn path_to_file_uri(path: &Path) -> String {
    let mut text = path.to_string_lossy().replace('\\', "/");
    if !text.starts_with('/') {
        text.insert(0, '/');
    }
    format!("file://{text}")
}

#[allow(clippy::too_many_arguments)]
fn run_libreoffice_bridge(
    pdf_src: &str,
    fmt: &str,
    out_dir: &str,
    output_stem: &str,
    conv: Option<&str>,
    soffice: Option<&str>,
) -> Result<String> {
    let filter = uno_filter(fmt)
        .ok_or_else(|| PdftoallError::value(format!("unsupported LibreOffice format '{fmt}'")))?;
    let target = Path::new(out_dir).join(format!("{output_stem}.{fmt}"));
    if target.exists() {
        let _ = fs::remove_file(&target);
    }
    let result = if let Some(conv) = conv {
        let mut started = ensure_unoserver(uno_port(), 30.0)?;
        let mut command = Command::new(conv);
        command.args([
            "--input-filter",
            filter,
            "--convert-to",
            fmt,
            &absolute_path(pdf_src),
            &target.to_string_lossy(),
        ]);
        let outcome = run_command(command, Duration::from_secs(240));
        if let Some(child) = started.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        outcome?
    } else {
        let soffice = soffice.ok_or_else(|| {
            PdftoallError::engine(
                "LibreOffice bridge not found: install LibreOffice (soffice) and/or unoconvert \
                 (apt install libreoffice unoconvert python3-uno && pip install unoserver), \
                 or set PDFTOALL_SOFFICE to soffice.com/soffice",
            )
        })?;
        let profile = tempfile::Builder::new()
            .prefix("pdftoall-lo-profile-")
            .tempdir()
            .map_err(|err| PdftoallError::io(err.to_string()))?;
        let profile_uri = path_to_file_uri(profile.path());
        let mut command = Command::new(soffice);
        command.args([
            "--headless",
            "--nologo",
            "--nodefault",
            "--norestore",
            &format!("-env:UserInstallation={profile_uri}"),
            &format!("--infilter={filter}"),
            "--convert-to",
            fmt,
            "--outdir",
            out_dir,
            &absolute_path(pdf_src),
        ]);
        let outcome = run_command(command, Duration::from_secs(240));
        drop(profile);
        outcome?
    };
    if !result.success {
        let detail = if !result.stderr.trim().is_empty() {
            result.stderr.trim().to_string()
        } else {
            result.stdout.trim().to_string()
        };
        let limited: String = detail.chars().take(400).collect();
        return Err(PdftoallError::engine(format!(
            "LibreOffice conversion failed: {limited}"
        )));
    }
    let target_str = target.to_string_lossy().into_owned();
    validate_libreoffice_output(&target_str)?;
    Ok(target_str)
}

/// Layout-preserving fallback through LibreOffice's PDF import filters.
pub fn convert_with_libreoffice(src: &str, fmt: &str, out_dir: Option<&str>) -> Result<String> {
    let fmt = fmt.trim_matches('.').to_lowercase();
    if uno_filter(&fmt).is_none() {
        return Err(PdftoallError::value(format!(
            "LibreOffice path supports {}; use the native engine for XLSX",
            uno_supported_formats().join(", ")
        )));
    }
    let conv = unoconvert_path();
    let soffice = if conv.is_none() { soffice_path() } else { None };
    if conv.is_none() && soffice.is_none() {
        return Err(PdftoallError::engine(
            "LibreOffice bridge not found: install LibreOffice (soffice) and/or unoconvert \
             (apt install libreoffice unoconvert python3-uno && pip install unoserver), \
             or set PDFTOALL_SOFFICE to soffice.com/soffice",
        ));
    }
    let out_dir_path = match out_dir {
        Some(dir) => PathBuf::from(dir),
        None => {
            let abs = Path::new(src);
            let absolute = if abs.is_absolute() {
                abs.to_path_buf()
            } else {
                env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join(abs)
            };
            absolute
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."))
        }
    };
    fs::create_dir_all(&out_dir_path).map_err(|err| PdftoallError::io(err.to_string()))?;
    let out_dir_str = out_dir_path.to_string_lossy().into_owned();
    let output_stem = Path::new(src)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    if is_image_file(src) {
        let temp_pdf = image_as_pdf(src, Some(&output_stem))?;
        return run_libreoffice_bridge(
            &temp_pdf.path,
            &fmt,
            &out_dir_str,
            &output_stem,
            conv.as_deref(),
            soffice.as_deref(),
        );
    }
    run_libreoffice_bridge(
        src,
        &fmt,
        &out_dir_str,
        &output_stem,
        conv.as_deref(),
        soffice.as_deref(),
    )
}
