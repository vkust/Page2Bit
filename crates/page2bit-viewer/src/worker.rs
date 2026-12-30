//! Single background thread owning all in-process PDFium calls.
//!
//! The UI thread never touches PDFium: it sends [`WorkerCommand`]s and polls
//! [`WorkerEvent`]s. Open PDF documents are cached by path and dropped on
//! [`WorkerCommand::CloseSource`] or when the worker is shut down.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Mutex;
use std::thread;

use page2bit_core::image_input::is_image_file;
use page2bit_core::page_set::{probe_source, write_pdf, SavePlan, SourceInfo, SourceKind};
use page2bit_core::pdf_view::{
    page_text, render_image_page, render_pdf_page, PageText, RenderedPage,
};
use pdfium_render::prelude::{PdfDocument, PdfPageRenderRotation, Pdfium};

use crate::view::displayed_size_pt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerPage {
    pub source_path: PathBuf,
    pub source_kind: SourceKind,
    pub page_index: usize,
    /// Absolute final clockwise rotation (effective page + view rotation).
    pub rotation: i32,
}

#[derive(Debug)]
pub enum WorkerCommand {
    ProbeSource {
        path: PathBuf,
        request_id: u64,
    },
    RenderPage {
        page: WorkerPage,
        scale: f32,
        generation: u64,
        request_id: u64,
    },
    RenderThumbnail {
        page: WorkerPage,
        height_px: u32,
        request_id: u64,
    },
    ExtractText {
        page: WorkerPage,
        request_id: u64,
    },
    RenderRegion {
        page: WorkerPage,
        region_pt: [f64; 4],
        dpi: f32,
        request_id: u64,
    },
    WritePdf {
        plan: SavePlan,
        out: PathBuf,
        request_id: u64,
    },
    CloseSource {
        path: PathBuf,
    },
}

#[derive(Debug)]
pub enum WorkerEvent {
    SourceProbed {
        request_id: u64,
        path: PathBuf,
        result: Result<SourceInfo, String>,
    },
    PageRendered {
        request_id: u64,
        generation: u64,
        page: WorkerPage,
        result: Result<RenderedPage, String>,
    },
    ThumbnailRendered {
        request_id: u64,
        page: WorkerPage,
        result: Result<RenderedPage, String>,
    },
    TextExtracted {
        request_id: u64,
        page: WorkerPage,
        result: Result<PageText, String>,
    },
    RegionRendered {
        request_id: u64,
        page: WorkerPage,
        result: Result<RenderedPage, String>,
    },
    PdfWritten {
        request_id: u64,
        out: PathBuf,
        result: Result<(), String>,
    },
}

/// Handle to the background PDFium worker thread. The thread exits once every
/// handle (and clone of the command sender) is dropped.
pub struct PdfWorker {
    commands: Sender<WorkerCommand>,
    events: Mutex<Receiver<WorkerEvent>>,
}

impl PdfWorker {
    pub fn spawn() -> Self {
        let (command_tx, command_rx) = mpsc::channel::<WorkerCommand>();
        let (event_tx, event_rx) = mpsc::channel::<WorkerEvent>();
        thread::Builder::new()
            .name("page2bit-pdfium-worker".to_string())
            .spawn(move || worker_main(command_rx, event_tx))
            .expect("failed to spawn Page2Bit PDF worker thread");
        Self {
            commands: command_tx,
            events: Mutex::new(event_rx),
        }
    }

    pub fn send(&self, cmd: WorkerCommand) {
        let _ = self.commands.send(cmd);
    }

    /// Drain all events that arrived since the last poll.
    pub fn poll(&self) -> Vec<WorkerEvent> {
        let receiver = match self.events.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let mut events = Vec::new();
        while let Ok(event) = receiver.try_recv() {
            events.push(event);
        }
        events
    }
}

/// Whether a render response for `response_generation` may be applied to a
/// view that is currently at `current_generation`.
pub fn rerender_allowed(response_generation: u64, current_generation: u64) -> bool {
    response_generation == current_generation
}

fn worker_main(commands: Receiver<WorkerCommand>, events: Sender<WorkerEvent>) {
    let mut state = WorkerState::default();
    while let Ok(command) = commands.recv() {
        let fallback = panic_fallback(&command);
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            handle_command(&mut state, command, &events);
        }));
        if outcome.is_err() {
            if let Some(event) = fallback {
                let _ = events.send(event);
            }
        }
    }
    state.documents.clear();
}

#[derive(Default)]
struct WorkerState {
    documents: HashMap<PathBuf, PdfDocument<'static>>,
}

impl WorkerState {
    fn pdfium() -> Result<&'static Pdfium, String> {
        page2bit_core::pdfium::pdfium().ok_or_else(|| "PDFium library not found".to_string())
    }

    fn document(&mut self, path: &Path) -> Result<&PdfDocument<'static>, String> {
        if !self.documents.contains_key(path) {
            if !path.is_file() {
                return Err(format!("PDF file not found: {}", path.display()));
            }
            let pdfium = Self::pdfium()?;
            let document = pdfium
                .load_pdf_from_file(path, None)
                .map_err(|err| format!("cannot open PDF {}: {err}", path.display()))?;
            self.documents.insert(path.to_path_buf(), document);
        }
        self.documents
            .get(path)
            .ok_or_else(|| format!("PDF document was not loaded: {}", path.display()))
    }
}

fn pdf_rotation_degrees(rotation: PdfPageRenderRotation) -> i32 {
    match rotation {
        PdfPageRenderRotation::None => 0,
        PdfPageRenderRotation::Degrees90 => 90,
        PdfPageRenderRotation::Degrees180 => 180,
        PdfPageRenderRotation::Degrees270 => 270,
    }
}

fn probe(state: &mut WorkerState, path: &Path) -> Result<SourceInfo, String> {
    let path_string = path.to_string_lossy();
    if is_image_file(&path_string) {
        return probe_source(path).map_err(|err| err.message);
    }
    if !path.is_file() {
        return Err(format!("PDF file not found: {}", path.display()));
    }
    let pdfium = WorkerState::pdfium()?;
    let document = pdfium
        .load_pdf_from_file(path, None)
        .map_err(|err| format!("cannot open PDF: {err}"))?;
    let page_count = document.pages().len();
    if page_count <= 0 {
        return Err("PDF has no pages".to_string());
    }
    let mut page_sizes_pt = Vec::with_capacity(page_count as usize);
    let mut page_rotations = Vec::with_capacity(page_count as usize);
    for index in 0..page_count {
        let page = document
            .pages()
            .get(index)
            .map_err(|err| format!("cannot read PDF page {}: {err}", index + 1))?;
        let rotation = page.rotation().map(pdf_rotation_degrees).unwrap_or(0);
        let width = f64::from(page.width().value);
        let height = f64::from(page.height().value);
        // PDFium reports dimensions with the intrinsic /Rotate already
        // applied; store the unrotated base size plus the rotation separately.
        let size = if rotation == 90 || rotation == 270 {
            [height, width]
        } else {
            [width, height]
        };
        page_sizes_pt.push(size);
        page_rotations.push(rotation);
    }
    state.documents.insert(path.to_path_buf(), document);
    Ok(SourceInfo {
        kind: SourceKind::Pdf(path.to_path_buf()),
        page_count: page_count as usize,
        page_sizes_pt,
        page_rotations,
    })
}

fn render_page(
    state: &mut WorkerState,
    page: &WorkerPage,
    scale: f32,
    clip_pt: Option<[f64; 4]>,
) -> Result<RenderedPage, String> {
    match &page.source_kind {
        SourceKind::Pdf(path) => {
            let document = state.document(path)?;
            render_pdf_page(document, page.page_index, page.rotation, scale, clip_pt)
                .map_err(|err| err.message)
        }
        SourceKind::Image(path) => {
            render_image_page(path, page.page_index, page.rotation, scale, clip_pt)
                .map_err(|err| err.message)
        }
    }
}

/// Displayed size of a page in points at `page.rotation` (absolute final).
fn displayed_page_size(state: &mut WorkerState, page: &WorkerPage) -> Result<[f64; 2], String> {
    match &page.source_kind {
        SourceKind::Pdf(path) => {
            let document = state.document(path)?;
            let count = document.pages().len();
            if page.page_index >= count as usize {
                return Err(format!(
                    "page index {} out of range ({count} pages)",
                    page.page_index
                ));
            }
            let pdf_page = document
                .pages()
                .get(page.page_index as i32)
                .map_err(|err| format!("cannot read PDF page {}: {err}", page.page_index + 1))?;
            let intrinsic = pdf_page.rotation().map(pdf_rotation_degrees).unwrap_or(0);
            let width = f64::from(pdf_page.width().value);
            let height = f64::from(pdf_page.height().value);
            let base = if intrinsic == 90 || intrinsic == 270 {
                [height, width]
            } else {
                [width, height]
            };
            Ok(displayed_size_pt(base, page.rotation))
        }
        SourceKind::Image(path) => {
            let info = probe_source(path).map_err(|err| err.message)?;
            let base = info
                .page_sizes_pt
                .get(page.page_index)
                .copied()
                .ok_or_else(|| {
                    format!(
                        "image page index {} out of range ({} pages)",
                        page.page_index, info.page_count
                    )
                })?;
            Ok(displayed_size_pt(base, page.rotation))
        }
    }
}

fn render_thumbnail(
    state: &mut WorkerState,
    page: &WorkerPage,
    height_px: u32,
) -> Result<RenderedPage, String> {
    if height_px == 0 {
        return Err("thumbnail height must be positive".to_string());
    }
    let displayed = displayed_page_size(state, page)?;
    let height_pt = displayed[1];
    if !height_pt.is_finite() || height_pt <= 0.0 {
        return Err(format!("page height is invalid: {height_pt}"));
    }
    let scale = f64::from(height_px) / height_pt;
    if !scale.is_finite() || scale <= 0.0 || scale > f64::from(f32::MAX) {
        return Err(format!("invalid thumbnail scale: {scale}"));
    }
    render_page(state, page, scale as f32, None)
}

fn extract_text(state: &mut WorkerState, page: &WorkerPage) -> Result<PageText, String> {
    match &page.source_kind {
        SourceKind::Pdf(path) => {
            let document = state.document(path)?;
            page_text(document, page.page_index, page.rotation).map_err(|err| err.message)
        }
        SourceKind::Image(_) => Ok(PageText::default()),
    }
}

fn handle_command(state: &mut WorkerState, command: WorkerCommand, events: &Sender<WorkerEvent>) {
    let event = match command {
        WorkerCommand::ProbeSource { path, request_id } => {
            let result = guarded(|| probe(state, &path));
            WorkerEvent::SourceProbed {
                request_id,
                path,
                result,
            }
        }
        WorkerCommand::RenderPage {
            page,
            scale,
            generation,
            request_id,
        } => {
            let result = guarded(|| render_page(state, &page, scale, None));
            WorkerEvent::PageRendered {
                request_id,
                generation,
                page,
                result,
            }
        }
        WorkerCommand::RenderThumbnail {
            page,
            height_px,
            request_id,
        } => {
            let result = guarded(|| render_thumbnail(state, &page, height_px));
            WorkerEvent::ThumbnailRendered {
                request_id,
                page,
                result,
            }
        }
        WorkerCommand::ExtractText { page, request_id } => {
            let result = guarded(|| extract_text(state, &page));
            WorkerEvent::TextExtracted {
                request_id,
                page,
                result,
            }
        }
        WorkerCommand::RenderRegion {
            page,
            region_pt,
            dpi,
            request_id,
        } => {
            let result = guarded(|| render_page(state, &page, dpi / 72.0, Some(region_pt)));
            WorkerEvent::RegionRendered {
                request_id,
                page,
                result,
            }
        }
        WorkerCommand::WritePdf {
            plan,
            out,
            request_id,
        } => {
            let result = guarded(|| write_pdf(&plan, &out).map_err(|err| err.message));
            WorkerEvent::PdfWritten {
                request_id,
                out,
                result,
            }
        }
        WorkerCommand::CloseSource { path } => {
            state.documents.remove(&path);
            return;
        }
    };
    let _ = events.send(event);
}

/// Last-resort error event if command handling itself panics outside one of
/// the guarded PDFium operations.
fn panic_fallback(command: &WorkerCommand) -> Option<WorkerEvent> {
    let message = || "internal PDF worker error".to_string();
    match command {
        WorkerCommand::ProbeSource { path, request_id } => Some(WorkerEvent::SourceProbed {
            request_id: *request_id,
            path: path.clone(),
            result: Err(message()),
        }),
        WorkerCommand::RenderPage {
            page,
            generation,
            request_id,
            ..
        } => Some(WorkerEvent::PageRendered {
            request_id: *request_id,
            generation: *generation,
            page: page.clone(),
            result: Err(message()),
        }),
        WorkerCommand::RenderThumbnail {
            page, request_id, ..
        } => Some(WorkerEvent::ThumbnailRendered {
            request_id: *request_id,
            page: page.clone(),
            result: Err(message()),
        }),
        WorkerCommand::ExtractText { page, request_id } => Some(WorkerEvent::TextExtracted {
            request_id: *request_id,
            page: page.clone(),
            result: Err(message()),
        }),
        WorkerCommand::RenderRegion {
            page, request_id, ..
        } => Some(WorkerEvent::RegionRendered {
            request_id: *request_id,
            page: page.clone(),
            result: Err(message()),
        }),
        WorkerCommand::WritePdf {
            out, request_id, ..
        } => Some(WorkerEvent::PdfWritten {
            request_id: *request_id,
            out: out.clone(),
            result: Err(message()),
        }),
        WorkerCommand::CloseSource { .. } => None,
    }
}

fn guarded<T>(operation: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    match catch_unwind(AssertUnwindSafe(operation)) {
        Ok(result) => result,
        Err(payload) => Err(format!(
            "PDF worker error: {}",
            panic_message(payload.as_ref())
        )),
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic".to_string()
    }
}
