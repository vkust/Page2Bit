//! In-memory background conversion jobs for the local API.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use page2bit_core::error::{ErrorKind, PdftoallError, Result};
use page2bit_core::image_input::is_supported_input_name;
use page2bit_core::libreoffice::{convert_with_libreoffice, uno_filter};
use page2bit_core::pipeline::{convert, normalize_format, ConvertOptions, SUPPORTED};

const UNSAFE_NAME_CHARS: [char; 9] = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

fn now_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

fn py_list(items: &[String]) -> String {
    let inner: Vec<String> = items.iter().map(|item| format!("'{item}'")).collect();
    format!("[{}]", inner.join(", "))
}

fn splitext(name: &str) -> (String, String) {
    match name.rfind('.') {
        Some(index) if index > 0 && index + 1 < name.len() => {
            (name[..index].to_string(), name[index..].to_string())
        }
        _ => (name.to_string(), String::new()),
    }
}

fn safe_upload_name(name: &str, index: usize) -> String {
    let trimmed = name.trim();
    let base_raw = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .to_string();
    let mut base: String = base_raw
        .chars()
        .map(|ch| {
            if UNSAFE_NAME_CHARS.contains(&ch) || (ch as u32) <= 0x1f {
                '_'
            } else {
                ch
            }
        })
        .collect();
    if base.is_empty() {
        base = format!("input-{}.pdf", index + 1);
    }
    if !is_supported_input_name(&base) {
        base.push_str(".pdf");
    }
    base
}

fn validate_formats(formats: &[String]) -> Result<Vec<String>> {
    let normalized: Vec<String> = formats
        .iter()
        .map(|format| normalize_format(format))
        .filter(|format| !format.is_empty())
        .collect();
    if normalized.is_empty() {
        return Err(PdftoallError::value("no target formats requested"));
    }
    let bad: Vec<String> = normalized
        .iter()
        .filter(|format| !SUPPORTED.contains(&format.as_str()))
        .cloned()
        .collect();
    if !bad.is_empty() {
        let supported: Vec<String> = SUPPORTED.iter().map(|item| item.to_string()).collect();
        return Err(PdftoallError::value(format!(
            "unsupported formats: {}; supported: {}",
            py_list(&bad),
            py_list(&supported)
        )));
    }
    Ok(normalized)
}

fn validate_mode(docx_mode: &str) -> Result<String> {
    let raw = docx_mode.trim();
    let mode = if raw.is_empty() {
        "layout".to_string()
    } else {
        raw.to_lowercase()
    };
    if mode != "layout" && mode != "flow" {
        return Err(PdftoallError::value(format!(
            "unknown DOCX layout mode '{mode}'; supported: layout, flow"
        )));
    }
    Ok(mode)
}

#[derive(Debug, Default)]
struct JobInner {
    status: String,
    progress: f64,
    stage: String,
    error: Option<String>,
    result_path: Option<PathBuf>,
    updated_at: f64,
}

struct Job {
    id: String,
    files: Vec<String>,
    formats: Vec<String>,
    engine: String,
    libreoffice: bool,
    work_dir: PathBuf,
    docx_mode: String,
    created_at: f64,
    cancel: AtomicBool,
    inner: Mutex<JobInner>,
}

impl Job {
    fn set(&self, update: impl FnOnce(&mut JobInner)) {
        let mut inner = self.inner.lock().unwrap();
        update(&mut inner);
        inner.updated_at = now_seconds();
    }

    fn snapshot(&self) -> Value {
        let inner = self.inner.lock().unwrap();
        let ready = inner.status == "done"
            && inner
                .result_path
                .as_ref()
                .map(|path| path.exists())
                .unwrap_or(false);
        let progress = (inner.progress * 10000.0).round() / 10000.0;
        json!({
            "id": self.id,
            "status": inner.status,
            "progress": progress,
            "stage": inner.stage,
            "files": self.files,
            "total_files": self.files.len(),
            "formats": self.formats,
            "engine": self.engine,
            "libreoffice": self.libreoffice,
            "docx_mode": self.docx_mode,
            "error": inner.error,
            "result_ready": ready,
            "download_url": if ready { Some(format!("/jobs/{}/result", self.id)) } else { None },
            "created_at": self.created_at,
            "updated_at": inner.updated_at,
        })
    }
}

fn fail_job(job: &Job, message: String) {
    let _ = fs::remove_dir_all(&job.work_dir);
    job.set(|inner| {
        inner.status = "failed".to_string();
        inner.stage = "failed".to_string();
        inner.error = Some(message);
    });
}

fn cancel_job(job: &Job) {
    let _ = fs::remove_dir_all(&job.work_dir);
    job.set(|inner| {
        inner.status = "cancelled".to_string();
        inner.stage = "cancelled".to_string();
        inner.error = None;
    });
}

fn cancelled(job: &Job) -> bool {
    job.cancel.load(AtomicOrdering::Relaxed)
}

fn error_message(err: PdftoallError) -> String {
    match err.kind {
        ErrorKind::Cancelled => "cancelled".to_string(),
        ErrorKind::Io => format!("OSError: {}", err.message),
        _ => err.message,
    }
}

fn build_result_zip(outputs: &[String], bundle_path: &Path) -> std::result::Result<(), String> {
    let file = File::create(bundle_path).map_err(|err| err.to_string())?;
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut used: HashSet<String> = HashSet::new();
    for path in outputs {
        let base = Path::new(path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (stem, ext) = splitext(&base);
        let mut arc = base;
        let mut counter = 2;
        while used.contains(&arc.to_lowercase()) {
            arc = format!("{stem}-{counter}{ext}");
            counter += 1;
        }
        used.insert(arc.to_lowercase());
        let bytes = fs::read(path).map_err(|err| err.to_string())?;
        writer
            .start_file(&arc, options)
            .map_err(|err| err.to_string())?;
        writer.write_all(&bytes).map_err(|err| err.to_string())?;
    }
    writer.finish().map_err(|err| err.to_string())?;
    Ok(())
}

fn run_job(
    job: Arc<Job>,
    inputs: Vec<(String, PathBuf)>,
    formats: Vec<String>,
    engine: String,
    libreoffice: bool,
    docx_mode: String,
) {
    job.set(|inner| {
        inner.status = "running".to_string();
        inner.stage = "starting".to_string();
        inner.progress = 0.0;
    });
    if libreoffice {
        if let Some(bad) = formats.iter().find(|fmt| uno_filter(fmt).is_none()) {
            let _ = bad;
            fail_job(
                &job,
                "LibreOffice path supports docx, odt, rtf, pptx, odp; use the native engine for XLSX"
                    .to_string(),
            );
            return;
        }
    }
    let count = inputs.len() as f64;
    let mut outputs: Vec<String> = Vec::new();
    for (index, (name, path)) in inputs.iter().enumerate() {
        if cancelled(&job) {
            cancel_job(&job);
            return;
        }
        let out_dir = job.work_dir.join("out").join(index.to_string());
        if let Err(err) = fs::create_dir_all(&out_dir) {
            fail_job(&job, format!("OSError: {err}"));
            return;
        }
        let out_dir_str = out_dir.to_string_lossy().into_owned();
        let input_path = path.to_string_lossy().into_owned();
        if libreoffice {
            let total = formats.len() as f64;
            let mut produced: Vec<(String, String)> = Vec::new();
            for (fmt_index, fmt) in formats.iter().enumerate() {
                if cancelled(&job) {
                    cancel_job(&job);
                    return;
                }
                let progress = 0.4 + 0.6 * fmt_index as f64 / total;
                job.set(|inner| {
                    inner.progress = ((index as f64 + progress) / count).min(0.99);
                    inner.stage = format!("{name}: render {fmt}");
                });
                match convert_with_libreoffice(&input_path, fmt, Some(&out_dir_str)) {
                    Ok(output) => produced.push((fmt.clone(), output)),
                    Err(err) => {
                        fail_job(&job, error_message(err));
                        return;
                    }
                }
                if cancelled(&job) {
                    cancel_job(&job);
                    return;
                }
                let progress = 0.4 + 0.6 * (fmt_index + 1) as f64 / total;
                job.set(|inner| {
                    inner.progress = ((index as f64 + progress) / count).min(0.99);
                    inner.stage = format!("{name}: rendered {fmt}");
                });
            }
            job.set(|inner| {
                inner.progress = ((index as f64 + 1.0) / count).min(0.99);
                inner.stage = format!("{name}: done");
            });
            outputs.extend(produced.into_iter().map(|(_, path)| path));
        } else {
            let mut on_progress = |fraction: f64, stage: &str| {
                if cancelled(&job) {
                    return;
                }
                let overall = ((index as f64 + fraction.clamp(0.0, 1.0)) / count).min(0.99);
                job.set(|inner| {
                    inner.progress = overall;
                    inner.stage = format!("{name}: {stage}");
                });
            };
            let cancel_check = || cancelled(&job);
            let options = ConvertOptions {
                formats: &formats,
                engine: &engine,
                stem: None,
                docx_mode: &docx_mode,
                progress: Some(&mut on_progress),
                cancel: Some(&cancel_check),
            };
            match convert(&input_path, Some(&out_dir_str), options) {
                Ok(produced) => {
                    if cancelled(&job) {
                        cancel_job(&job);
                        return;
                    }
                    outputs.extend(produced.into_iter().map(|(_, path)| path));
                    job.set(|inner| {
                        inner.progress = ((index as f64 + 1.0) / count).min(0.99);
                        inner.stage = format!("{name}: done");
                    });
                }
                Err(err) => {
                    if err.kind == ErrorKind::Cancelled {
                        cancel_job(&job);
                    } else {
                        fail_job(&job, error_message(err));
                    }
                    return;
                }
            }
        }
    }
    if cancelled(&job) {
        cancel_job(&job);
        return;
    }
    job.set(|inner| {
        inner.stage = "packaging".to_string();
        inner.progress = 0.99;
    });
    let bundle = job.work_dir.join("result.zip");
    if let Err(err) = build_result_zip(&outputs, &bundle) {
        fail_job(&job, format!("OSError: {err}"));
        return;
    }
    let cancelled_now = {
        let mut inner = job.inner.lock().unwrap();
        if cancelled(&job) {
            true
        } else {
            inner.status = "done".to_string();
            inner.stage = "done".to_string();
            inner.progress = 1.0;
            inner.result_path = Some(bundle);
            inner.error = None;
            inner.updated_at = now_seconds();
            false
        }
    };
    if cancelled_now {
        cancel_job(&job);
    }
}

/// Thread-safe in-memory job runner.
#[derive(Clone)]
pub struct JobManager {
    jobs: Arc<Mutex<HashMap<String, Arc<Job>>>>,
}

impl Default for JobManager {
    fn default() -> Self {
        Self::new()
    }
}

impl JobManager {
    pub fn new() -> Self {
        Self {
            jobs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn submit(
        &self,
        uploads: Vec<(String, Vec<u8>)>,
        formats: &[String],
        engine: &str,
        libreoffice: bool,
        docx_mode: &str,
    ) -> Result<Value> {
        if uploads.is_empty() {
            return Err(PdftoallError::value("no files uploaded"));
        }
        let fmt_list = validate_formats(formats)?;
        let mode = validate_mode(docx_mode)?;
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let work_dir = tempfile::Builder::new()
            .prefix(&format!("pdftoall-job-{id}-"))
            .tempdir()
            .map_err(|err| PdftoallError::io(err.to_string()))?
            .keep();
        let result: Result<Value> = (|| {
            let in_dir = work_dir.join("in");
            fs::create_dir_all(&in_dir).map_err(|err| PdftoallError::io(err.to_string()))?;
            let mut inputs: Vec<(String, PathBuf)> = Vec::new();
            let mut used: HashSet<String> = HashSet::new();
            for (index, (raw_name, payload)) in uploads.into_iter().enumerate() {
                let name = safe_upload_name(&raw_name, index);
                let (stem, ext) = splitext(&name);
                let mut candidate = name.clone();
                let mut counter = 2;
                while used.contains(&candidate.to_lowercase()) {
                    candidate = format!("{stem}-{counter}{ext}");
                    counter += 1;
                }
                used.insert(candidate.to_lowercase());
                let path = in_dir.join(&candidate);
                fs::write(&path, &payload).map_err(|err| PdftoallError::io(err.to_string()))?;
                inputs.push((candidate, path));
            }
            let files: Vec<String> = inputs.iter().map(|(name, _)| name.clone()).collect();
            let job = Arc::new(Job {
                id: id.clone(),
                files,
                formats: fmt_list.clone(),
                engine: engine.to_string(),
                libreoffice,
                work_dir: work_dir.clone(),
                docx_mode: mode.clone(),
                created_at: now_seconds(),
                cancel: AtomicBool::new(false),
                inner: Mutex::new(JobInner {
                    status: "queued".to_string(),
                    progress: 0.0,
                    stage: "queued".to_string(),
                    error: None,
                    result_path: None,
                    updated_at: now_seconds(),
                }),
            });
            {
                let mut map = self.jobs.lock().unwrap();
                map.insert(id.clone(), job.clone());
            }
            let thread_job = job.clone();
            let thread_inputs = inputs;
            let thread_formats = fmt_list;
            let thread_engine = engine.to_string();
            let thread_mode = mode;
            let spawn = thread::Builder::new()
                .name(format!("pdftoall-job-{id}"))
                .spawn(move || {
                    run_job(
                        thread_job,
                        thread_inputs,
                        thread_formats,
                        thread_engine,
                        libreoffice,
                        thread_mode,
                    );
                });
            if let Err(err) = spawn {
                self.jobs.lock().unwrap().remove(&id);
                let _ = fs::remove_dir_all(&work_dir);
                return Err(PdftoallError::io(err.to_string()));
            }
            Ok(job.snapshot())
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&work_dir);
        }
        result
    }

    pub fn get(&self, job_id: &str) -> Option<Value> {
        let job = {
            let map = self.jobs.lock().unwrap();
            map.get(job_id).cloned()
        }?;
        Some(job.snapshot())
    }

    pub fn list_jobs(&self) -> Vec<Value> {
        let mut jobs: Vec<Arc<Job>> = {
            let map = self.jobs.lock().unwrap();
            map.values().cloned().collect()
        };
        jobs.sort_by(|a, b| {
            b.created_at
                .partial_cmp(&a.created_at)
                .unwrap_or(Ordering::Equal)
        });
        jobs.iter().map(|job| job.snapshot()).collect()
    }

    pub fn cancel(&self, job_id: &str) -> Option<Value> {
        let job = {
            let map = self.jobs.lock().unwrap();
            map.get(job_id).cloned()
        }?;
        {
            let mut inner = job.inner.lock().unwrap();
            let terminal = matches!(inner.status.as_str(), "done" | "failed" | "cancelled");
            if !terminal {
                job.cancel.store(true, AtomicOrdering::Relaxed);
                inner.status = "cancelling".to_string();
                inner.stage = "cancelling".to_string();
                inner.updated_at = now_seconds();
            }
        }
        Some(job.snapshot())
    }

    pub fn result_path(&self, job_id: &str) -> Option<PathBuf> {
        let job = {
            let map = self.jobs.lock().unwrap();
            map.get(job_id).cloned()
        }?;
        let inner = job.inner.lock().unwrap();
        if inner.status != "done" {
            return None;
        }
        let path = inner.result_path.as_ref()?;
        if path.exists() {
            Some(path.clone())
        } else {
            None
        }
    }

    pub fn delete(&self, job_id: &str) -> bool {
        let job = {
            let mut map = self.jobs.lock().unwrap();
            map.remove(job_id)
        };
        match job {
            None => false,
            Some(job) => {
                job.cancel.store(true, AtomicOrdering::Relaxed);
                let _ = fs::remove_dir_all(&job.work_dir);
                true
            }
        }
    }
}
