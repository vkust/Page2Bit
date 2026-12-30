//! Shared conversion jobs used by selected-pages convert, whole-document
//! convert and `--convert-to`:
//!
//! * cached-OCR jobs render a combined OCR `Document` with `page2bit-render`;
//! * child-process jobs run `page2bit convert ... --progress-json --json`
//!   through `page2bit_platform::process::run_with_json_progress` and copy the
//!   produced file atomically to the requested target.
//!
//! Both paths deliver [`JobUpdate`]s over a channel polled by the UI.

use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use page2bit_platform::process::{run_with_json_progress, ChildProgress};
use page2bit_render::docx::render_docx_mode_bytes;
use page2bit_render::model::Document;
use page2bit_render::{render_markdown, render_pptx_bytes, render_xlsx_bytes};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TargetFormat {
    Docx,
    Xlsx,
    Pptx,
    Md,
}

impl TargetFormat {
    pub const ALL: [TargetFormat; 4] = [
        TargetFormat::Docx,
        TargetFormat::Xlsx,
        TargetFormat::Pptx,
        TargetFormat::Md,
    ];

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "docx" => Some(Self::Docx),
            "xlsx" => Some(Self::Xlsx),
            "pptx" => Some(Self::Pptx),
            "md" | "markdown" => Some(Self::Md),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Docx => "docx",
            Self::Xlsx => "xlsx",
            Self::Pptx => "pptx",
            Self::Md => "md",
        }
    }

    pub fn cli_name(self) -> &'static str {
        match self {
            Self::Docx => "docx",
            Self::Xlsx => "xlsx",
            Self::Pptx => "pptx",
            Self::Md => "md",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Docx => "DOCX",
            Self::Xlsx => "XLSX",
            Self::Pptx => "PPTX",
            Self::Md => "Markdown",
        }
    }
}

/// `<stem>.<ext>` next to `source`; collisions become `<stem> (2).<ext>`, etc.
pub fn unique_output_path(source: &Path, format: TargetFormat) -> PathBuf {
    unique_output_path_avoiding(source, format, |_| false)
}

/// Like [`unique_output_path`], but also skips paths for which `taken`
/// returns true (e.g. targets reserved by queued jobs that have not written
/// their output yet).
pub fn unique_output_path_avoiding(
    source: &Path,
    format: TargetFormat,
    taken: impl Fn(&Path) -> bool,
) -> PathBuf {
    let extension = format.extension();
    let parent = source.parent().unwrap_or_else(|| Path::new(""));
    let stem = source
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| "document".to_string());
    let first = parent.join(format!("{stem}.{extension}"));
    if !first.exists() && !taken(&first) {
        return first;
    }
    let mut counter: u32 = 2;
    loop {
        let candidate = parent.join(format!("{stem} ({counter}).{extension}"));
        if !candidate.exists() && !taken(&candidate) {
            return candidate;
        }
        counter = counter.saturating_add(1);
        if counter == u32::MAX {
            return candidate;
        }
    }
}

/// Wait up to `timeout` for a worker thread to finish; returns whether it
/// exited. A timed-out handle is detached.
pub fn join_thread_with_timeout(handle: thread::JoinHandle<()>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if handle.is_finished() {
            let _ = handle.join();
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        thread::sleep((deadline - now).min(Duration::from_millis(10)));
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum JobState {
    Preparing,
    Running { fraction: f64, stage: String },
    Done { target: PathBuf },
    Failed(String),
    Cancelled,
}

impl JobState {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            JobState::Done { .. } | JobState::Failed(_) | JobState::Cancelled
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
enum JobUpdate {
    Running { fraction: f64, stage: String },
    Done { target: PathBuf },
    Failed(String),
    Cancelled,
}

/// Render a cached OCR `Document` directly with the `page2bit-render`
/// renderers matching each target format.
pub fn render_document_bytes(document: &Document, format: TargetFormat) -> Result<Vec<u8>, String> {
    match format {
        TargetFormat::Docx => render_docx_mode_bytes(document, "flow"),
        TargetFormat::Xlsx => render_xlsx_bytes(document),
        TargetFormat::Pptx => render_pptx_bytes(document, false),
        TargetFormat::Md => Ok(render_markdown(document).into_bytes()),
    }
}

/// Write `bytes` through a temporary file in the target directory and an
/// atomic persist, so a failed render never truncates an existing file.
pub fn write_bytes_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    if target.file_name().is_none() {
        return Err(format!("некорректный путь: {}", target.display()));
    }
    let parent = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        return Err(format!(
            "каталог назначения не существует: {}",
            parent.display()
        ));
    }
    let mut temp = tempfile::Builder::new()
        .prefix(".page2bit-job-")
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(|err| format!("не удалось создать временный файл: {err}"))?;
    temp.write_all(bytes)
        .map_err(|err| format!("ошибка записи {}: {err}", target.display()))?;
    temp.flush()
        .map_err(|err| format!("ошибка записи {}: {err}", target.display()))?;
    temp.as_file()
        .sync_all()
        .map_err(|err| format!("ошибка записи {}: {err}", target.display()))?;
    let (file, temp_path) = temp.into_parts();
    drop(file);
    temp_path
        .persist(target)
        .map_err(|err| format!("не удалось заменить {}: {}", target.display(), err.error))?;
    Ok(())
}

/// Copy `source` to `target` atomically (temp file in the target directory).
pub fn copy_file_atomic(source: &Path, target: &Path) -> Result<(), String> {
    let bytes = fs::read(source)
        .map_err(|err| format!("не удалось прочитать {}: {err}", source.display()))?;
    write_bytes_atomic(target, &bytes)
}

pub fn convert_args(source: &Path, out_dir: &Path, format: TargetFormat) -> Vec<OsString> {
    vec![
        OsString::from("convert"),
        source.as_os_str().to_os_string(),
        OsString::from("-o"),
        out_dir.as_os_str().to_os_string(),
        OsString::from("-f"),
        OsString::from(format.cli_name()),
        OsString::from("-e"),
        OsString::from("unidoc"),
        OsString::from("--docx-mode"),
        OsString::from("flow"),
        OsString::from("--progress-json"),
        OsString::from("--json"),
    ]
}

/// Parse the `{ "<fmt>": "<path>" }` JSON map printed by `page2bit convert
/// --json` and return the produced path for `format`.
pub fn parse_convert_output(stdout: &[u8], format: TargetFormat) -> Result<PathBuf, String> {
    let text = std::str::from_utf8(stdout)
        .map_err(|err| format!("некорректный вывод конвертации: {err}"))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("конвертация не вернула JSON с путём к файлу".to_string());
    }
    let value: serde_json::Value = serde_json::from_str(trimmed)
        .map_err(|err| format!("некорректный JSON конвертации: {err}"))?;
    let path = value
        .get(format.cli_name())
        .and_then(serde_json::Value::as_str)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| format!("в ответе конвертации нет файла {}", format.cli_name()))?;
    Ok(PathBuf::from(path))
}

/// One in-flight conversion. Owns the temporary directory (input subset and
/// child output) until the job is dropped.
pub struct ConversionJob {
    pub id: u64,
    pub label: String,
    pub format: TargetFormat,
    pub target: PathBuf,
    pub temp_dir: tempfile::TempDir,
    pub cancel: Arc<AtomicBool>,
    pub state: JobState,
    updates: Receiver<JobUpdate>,
    sender: Option<Sender<JobUpdate>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl ConversionJob {
    pub fn new_preparing(
        id: u64,
        label: String,
        format: TargetFormat,
        target: PathBuf,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let temp_dir = tempfile::Builder::new()
            .prefix("page2bit-job-")
            .tempdir()
            .map_err(|err| format!("не удалось создать временный каталог: {err}"))?;
        let (sender, updates) = mpsc::channel();
        Ok(Self {
            id,
            label,
            format,
            target,
            temp_dir,
            cancel,
            state: JobState::Preparing,
            updates,
            sender: Some(sender),
            worker: None,
        })
    }

    /// Drain queued progress/terminal updates into `state`.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(update) = self.updates.try_recv() {
            self.state = match update {
                JobUpdate::Running { fraction, stage } => JobState::Running {
                    fraction: if fraction.is_finite() {
                        fraction.clamp(0.0, 1.0)
                    } else {
                        0.0
                    },
                    stage,
                },
                JobUpdate::Done { target } => JobState::Done { target },
                JobUpdate::Failed(message) => JobState::Failed(message),
                JobUpdate::Cancelled => JobState::Cancelled,
            };
            changed = true;
        }
        changed
    }

    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// Request cancellation and wait bounded for the worker thread to kill
    /// any child tree and exit.
    pub fn cancel_and_wait(&mut self, timeout: Duration) -> bool {
        self.request_cancel();
        match self.worker.take() {
            Some(handle) => join_thread_with_timeout(handle, timeout),
            None => true,
        }
    }

    pub fn is_terminal(&self) -> bool {
        self.state.is_terminal()
    }

    pub fn is_active(&self) -> bool {
        !self.state.is_terminal()
    }

    /// Render `document` on a background thread and write it atomically to
    /// `target`. The job must have been created with [`Self::new_preparing`].
    pub fn start_cached(mut self, document: Document) -> Self {
        let Some(sender) = self.sender.take() else {
            return self;
        };
        let format = self.format;
        let target = self.target.clone();
        let cancel = Arc::clone(&self.cancel);
        let id = self.id;
        let spawned = thread::Builder::new()
            .name(format!("page2bit-job-{id}"))
            .spawn(move || {
                let _ = sender.send(JobUpdate::Running {
                    fraction: 0.0,
                    stage: "Рендеринг".to_string(),
                });
                if cancel.load(Ordering::SeqCst) {
                    let _ = sender.send(JobUpdate::Cancelled);
                    return;
                }
                let bytes = match render_document_bytes(&document, format) {
                    Ok(bytes) => bytes,
                    Err(message) => {
                        let _ = sender.send(JobUpdate::Failed(message));
                        return;
                    }
                };
                if cancel.load(Ordering::SeqCst) {
                    let _ = sender.send(JobUpdate::Cancelled);
                    return;
                }
                let update = match write_bytes_atomic(&target, &bytes) {
                    Ok(()) => JobUpdate::Done {
                        target: target.clone(),
                    },
                    Err(message) => JobUpdate::Failed(message),
                };
                let _ = sender.send(update);
            });
        match spawned {
            Ok(handle) => self.worker = Some(handle),
            Err(err) => {
                self.state =
                    JobState::Failed(format!("не удалось запустить поток конвертации: {err}"));
            }
        }
        self
    }

    /// Run `page2bit convert` on `source_pdf` inside the job temp dir and copy
    /// the produced file atomically to `target`. Cancellation kills the child
    /// process tree and reports [`JobState::Cancelled`].
    pub fn start_child_process(mut self, program: PathBuf, source_pdf: PathBuf) -> Self {
        let Some(sender) = self.sender.take() else {
            return self;
        };
        let format = self.format;
        let target = self.target.clone();
        let cancel = Arc::clone(&self.cancel);
        let out_dir = self.temp_dir.path().to_path_buf();
        let id = self.id;
        let spawned = thread::Builder::new()
            .name(format!("page2bit-job-{id}"))
            .spawn(move || {
                let _ = sender.send(JobUpdate::Running {
                    fraction: 0.0,
                    stage: "Запуск…".to_string(),
                });
                let args = convert_args(&source_pdf, &out_dir, format);
                let mut progress = |event: ChildProgress| {
                    let _ = sender.send(JobUpdate::Running {
                        fraction: if event.fraction.is_finite() {
                            event.fraction.clamp(0.0, 1.0)
                        } else {
                            0.0
                        },
                        stage: event.stage,
                    });
                };
                let update = match run_with_json_progress(&program, &args, &mut progress, &cancel) {
                    Err(message) if message == "cancelled" => JobUpdate::Cancelled,
                    Err(message) => JobUpdate::Failed(message),
                    Ok(output) => {
                        if cancel.load(Ordering::SeqCst) {
                            JobUpdate::Cancelled
                        } else {
                            match parse_convert_output(&output.stdout, format) {
                                Ok(produced) => match copy_file_atomic(&produced, &target) {
                                    Ok(()) => JobUpdate::Done {
                                        target: target.clone(),
                                    },
                                    Err(message) => JobUpdate::Failed(format!(
                                        "Не удалось сохранить {}:\n{message}",
                                        target.display()
                                    )),
                                },
                                Err(message) => JobUpdate::Failed(message),
                            }
                        }
                    }
                };
                // Remove the subset PDF and any child output as soon as the
                // job reaches a terminal state (success, failure or cancel).
                let _ = fs::remove_dir_all(&out_dir);
                let _ = sender.send(update);
            });
        match spawned {
            Ok(handle) => self.worker = Some(handle),
            Err(err) => {
                self.state =
                    JobState::Failed(format!("не удалось запустить поток конвертации: {err}"));
            }
        }
        self
    }
}

/// Start a cached-OCR conversion job for a combined `Document`.
pub fn spawn_cached_conversion(
    id: u64,
    label: String,
    format: TargetFormat,
    target: PathBuf,
    document: Document,
) -> Result<ConversionJob, String> {
    let cancel = Arc::new(AtomicBool::new(false));
    let job = ConversionJob::new_preparing(id, label, format, target, cancel)?;
    Ok(job.start_cached(document))
}
