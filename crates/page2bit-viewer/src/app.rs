//! eframe application: tabs, toolbar, thumbnail sidebar, continuous page
//! canvas, page operations, undo/redo, save, close prompts, status bar, error
//! dialog and worker event handling.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use eframe::CreationContext;
use egui::{
    pos2, Align2, Button, Color32, ColorImage, Context, CursorIcon, DragValue, FontId, Frame, Id,
    Key, Label, Layout, Modal, Pos2, ProgressBar, Rect, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, TextEdit, ThemePreference, Ui, Vec2, ViewportCommand,
};
use page2bit_core::page_set::{page_plain_text, save_plan, PageId, SavePlan, SourceInfo};
use page2bit_core::pdf_view::{
    search_page, ExportScale, ImageExportFormat, PageText, RenderedPage,
};
use page2bit_core::unidoc_pack::{
    install_unidoc_pack_cancellable, unidoc_status, UnidocStatus, UNIDOC_PACK_VERSION,
};
use page2bit_platform::instance::{InstanceRequest, InstanceServer};
use page2bit_platform::process::{run_with_json_progress, ChildProgress};
use page2bit_render::model::Document;
use page2bit_viewer::cache::{CacheKey, TextCacheKey};
use page2bit_viewer::convert_action::{convert_request_from_instance, ConvertRequest};
use page2bit_viewer::jobs::{
    join_thread_with_timeout, render_document_bytes, spawn_cached_conversion,
    unique_output_path_avoiding, write_bytes_atomic, ConversionJob, JobState, TargetFormat,
};
use page2bit_viewer::ocr::{
    choose_conversion_source, map_install_progress, map_ocr_pages, search_ocr_text,
    ConversionSource,
};
use page2bit_viewer::region::{
    region_screen_rect, region_to_display_rect, RegionDrag, RegionSelection, RegionTool,
    DEFAULT_REGION_DPI, MAX_EXPORT_DPI, MIN_EXPORT_DPI,
};
use page2bit_viewer::selection::moved_index;
use page2bit_viewer::text_layer::{
    glyph_at, glyph_containing, selection_rects, selection_text, SearchHit, SelectionPoint,
    TextLayer, TextSelection,
};
use page2bit_viewer::thumbnails::{
    fit_thumbnail_size, reorder_destination, thumbnail_cache_key, THUMBNAIL_CELL_HEIGHT,
    THUMBNAIL_HEIGHT_PX, THUMBNAIL_IMAGE_BOX_HEIGHT, THUMBNAIL_LABEL_HEIGHT,
};
use page2bit_viewer::view::{
    clamp_zoom, current_page_at, displayed_size_pt, effective_rotation, fit_zoom,
    glyph_rect_screen, page_layout, screen_to_display, visible_page_range, FitMode,
    PIXELS_PER_POINT,
};
use page2bit_viewer::worker::{
    rerender_allowed, same_file_path, PdfWorker, WorkerCommand, WorkerEvent, WorkerPage,
};

use crate::ocr_panel::{render_text_panel, TextPanelAction};
use crate::tab::{
    base_sizes_and_rotations, file_title, page_scale_q, thumbnail_worker_page, worker_page_for,
    DocumentTab, SearchRun,
};

#[cfg(test)]
static CHILD_PROGRAM_OVERRIDE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

const STATUS_BAR_HEIGHT: f32 = 26.0;
/// Delay before an edited search query starts a new document search.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);
/// Left-drag distance (screen points) before a press on a page becomes a text
/// selection instead of a plain click.
const TEXT_DRAG_THRESHOLD_PX: f32 = 4.0;
const SCROLL_MATCH_MARGIN_PX: f32 = 24.0;
const EMPTY_STATE_ICON_SIZE: f32 = 18.0;
/// Bounded wait for background OCR/conversion/install workers on window close.
const BACKGROUND_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const INPUT_EXTENSIONS: [&str; 9] = [
    "pdf", "png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "gif",
];
const PDF_EXTENSIONS: [&str; 1] = ["pdf"];
const IMAGE_EXTENSIONS: [&str; 8] = ["png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "gif"];

pub struct Page2BitApp {
    worker: PdfWorker,
    tabs: Vec<DocumentTab>,
    active: usize,
    next_request_id: u64,
    next_tab_id: u64,
    /// In-flight tab-opening probes: request id -> tab id.
    pending_probes: HashMap<u64, u64>,
    /// In-flight reload probes after a save overwrote a source file.
    pending_reloads: HashMap<u64, ReloadProbe>,
    /// In-flight page renders: request id -> tab id.
    pending_renders: HashMap<u64, u64>,
    /// In-flight thumbnail renders: request id -> tab id.
    pending_thumbnails: HashMap<u64, u64>,
    /// In-flight PDF writes (save/save as/extract): request id -> context.
    pending_writes: HashMap<u64, PendingWrite>,
    /// In-flight probes triggered by Insert/Append file.
    pending_inserts: HashMap<u64, PendingInsert>,
    /// Sequential Insert/Append file queues (one in-flight probe per tab).
    insert_batches: Vec<InsertBatch>,
    /// In-flight text layer extractions (visible-page loading, search scans
    /// and export-on-demand): request id -> context.
    pending_text: HashMap<u64, PendingText>,
    /// Export requests waiting for the current page's text layer to arrive.
    pending_text_exports: Vec<PendingTextExport>,
    /// Active left-drag text selection gesture on the canvas.
    text_drag: Option<TextDrag>,
    /// Monotonic search generation; stale worker responses are ignored.
    next_search_generation: u64,
    /// Unsaved-changes close confirmation modal.
    close_prompt: Option<ClosePrompt>,
    /// Tabs that should close once their in-flight save succeeds.
    close_after_save: HashSet<u64>,
    /// True while a "save all dirty tabs then close the window" flow runs.
    close_window_after_saves: bool,
    /// Cached UniDoc pack status (refreshed after installs, never downloaded at
    /// startup).
    unidoc_status: UnidocStatus,
    /// Explicit UniDoc install prompt / progress / result modal.
    install_modal: Option<InstallModal>,
    /// Conversion jobs (cached OCR and child process), shown in a modal queue.
    conversion_jobs: Vec<ConversionJob>,
    next_job_id: u64,
    /// «Выбранные страницы / Вся страница (текущая)» recognition choice.
    recognize_choice: Option<RecognizeChoice>,
    /// Running recognition action (subset PDF + child `parse`).
    ocr_action: Option<OcrAction>,
    /// Rectangular marquee selection tool state.
    region_tool: RegionTool,
    /// In-flight region renders (copy/save/OCR): request id -> request kind.
    pending_regions: HashMap<u64, RegionRequest>,
    /// Running region OCR (region render -> temp PNG -> child `parse`).
    region_ocr_action: Option<RegionOcrAction>,
    /// Transient region OCR result shown in its own modal.
    region_ocr_result: Option<RegionOcrResult>,
    /// DPI dialog for saving the selected region as PNG/JPEG.
    region_save_dialog: Option<RegionSaveDialog>,
    /// «Экспортировать страницы в изображения…» dialog.
    page_export_dialog: Option<PageExportDialog>,
    /// In-flight page image export requests: request id -> context.
    pending_page_exports: HashMap<u64, PendingPageExport>,
    /// In-flight print materialization requests: request id -> temp owner.
    pending_prints: HashMap<u64, PrintRequest>,
    notice: Option<String>,
    error_dialog: Option<String>,
    last_error: Option<String>,
    theme: ThemePreference,
    /// Requests handed over by later invocations via the single-instance
    /// server (only present in the primary GUI instance).
    instance_requests: Option<Receiver<InstanceRequest>>,
    /// Keeps the single-instance listener alive for the app lifetime; dropping
    /// it removes `instance.json`.
    _instance_server: Option<InstanceServer>,
}

/// Startup inputs for the viewer window: initial files, an optional
/// `--convert-to` request and the single-instance request channel/server.
pub struct AppSession {
    pub paths: Vec<PathBuf>,
    pub convert: Option<ConvertRequest>,
    pub instance_requests: Option<Receiver<InstanceRequest>>,
    pub instance_server: Option<InstanceServer>,
}

struct ReloadProbe {
    tab_id: u64,
    path: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileInsertMode {
    InsertAfterSelection,
    Append,
}

struct PendingInsert {
    tab_id: u64,
    mode: FileInsertMode,
}

struct InsertBatch {
    tab_id: u64,
    mode: FileInsertMode,
    remaining: VecDeque<PathBuf>,
    request_id: Option<u64>,
}

enum WriteKind {
    Save {
        path: PathBuf,
    },
    Extract,
    /// Materializing selected pages for recognition into `temp_dir/subset.pdf`.
    OcrSubset,
    /// Materializing selected pages for a child-process conversion job.
    JobSubset {
        job_id: u64,
    },
}

#[derive(Clone, Debug, PartialEq)]
enum PendingAfterInstall {
    Recognize {
        tab_id: u64,
        page_ids: Vec<PageId>,
    },
    Convert {
        tab_id: u64,
        page_ids: Vec<PageId>,
        format: TargetFormat,
        target: PathBuf,
    },
    /// Whole-file conversion of an external source (context menu / CLI
    /// `--convert-to`), resumed after UniDoc installation.
    ConvertFile {
        format: TargetFormat,
        path: PathBuf,
        target: PathBuf,
    },
    RegionOcr {
        tab_id: u64,
        page_index: usize,
        page_id: PageId,
        rect_display_pt: [f64; 4],
        dpi: f32,
    },
}

#[derive(Clone, Debug)]
enum InstallPhase {
    Prompt,
    Installing { fraction: f64, stage: String },
    Installed,
    Failed(String),
}

struct InstallModal {
    phase: InstallPhase,
    updates: Option<Receiver<InstallUpdate>>,
    pending: Option<PendingAfterInstall>,
    cancel: Option<Arc<AtomicBool>>,
    thread: Option<thread::JoinHandle<()>>,
}

enum InstallUpdate {
    Progress { fraction: f64, stage: String },
    Finished(Result<UnidocStatus, String>),
}

#[derive(Clone, Debug)]
struct RecognizeChoice {
    tab_id: u64,
    selected_indices: Vec<usize>,
    current_index: usize,
}

enum OcrPhase {
    Preparing,
    Running { fraction: f64, stage: String },
}

struct OcrAction {
    tab_id: u64,
    page_ids: Vec<PageId>,
    label: String,
    temp_dir: tempfile::TempDir,
    cancel: Arc<AtomicBool>,
    phase: OcrPhase,
    updates: Option<Receiver<OcrUpdate>>,
    thread: Option<thread::JoinHandle<()>>,
}

enum OcrUpdate {
    Running { fraction: f64, stage: String },
    Completed(Document),
    Failed(String),
    Cancelled,
}

#[derive(Debug)]
enum RegionRequest {
    CopyImage,
    SaveImage {
        format: ImageExportFormat,
        path: PathBuf,
    },
    Ocr,
}

struct RegionOcrAction {
    temp_dir: tempfile::TempDir,
    cancel: Arc<AtomicBool>,
    phase: OcrPhase,
    updates: Option<Receiver<OcrUpdate>>,
    thread: Option<thread::JoinHandle<()>>,
}

struct RegionOcrResult {
    document: Document,
    text: String,
}

struct RegionSaveDialog {
    format: ImageExportFormat,
    dpi_text: String,
    error: Option<String>,
}

struct PageExportDialog {
    tab_id: u64,
    indices: Vec<usize>,
    scope_label: String,
    format: ImageExportFormat,
    use_original: bool,
    dpi_text: String,
    out_dir: Option<PathBuf>,
    pattern: String,
    error: Option<String>,
}

struct PageExportSettings {
    scale: ExportScale,
    out_dir: PathBuf,
    pattern: String,
}

struct PendingPageExport {
    out_dir: PathBuf,
}

struct PrintRequest {
    temp_dir: tempfile::TempDir,
}

struct PendingWrite {
    tab_id: u64,
    kind: WriteKind,
}

/// Why a text layer extraction was requested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextRequestPurpose {
    /// Lazy loading of a text layer for a visible page.
    Visible,
    /// Multi-page search scan at `generation`.
    Search { generation: u64 },
    /// Full-page text export waiting on the current page's layer.
    Export,
}

struct PendingText {
    tab_id: u64,
    page_index: usize,
    key: TextCacheKey,
    purpose: TextRequestPurpose,
    /// Tab text epoch at request time; stale responses are ignored.
    epoch: u64,
}

struct PendingTextExport {
    tab_id: u64,
    key: TextCacheKey,
    path: PathBuf,
    /// `Some` exports the snapshot selection, `None` the full page text.
    selection: Option<TextSelection>,
}

#[derive(Clone, Debug)]
struct TextDrag {
    tab_id: u64,
    page_index: usize,
    start_screen: Pos2,
    anchor: Option<SelectionPoint>,
    dragging: bool,
}

enum SearchBarAction {
    StartSearch(String),
    Next,
    Prev,
    Cancel,
    Close,
    ExportText,
    GotoOcrHit(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CloseTarget {
    Tab(u64),
    Window,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ClosePrompt {
    target: CloseTarget,
}

enum Action {
    OpenDialog,
    ActivateTab(usize),
    CloseTab(usize),
    ZoomDelta(f32),
    SetZoom(f32),
    SetFit(FitMode),
    Rotate(i32),
    StepPage(isize),
    GotoPage(usize),
    ToggleTheme,
    Save,
    SaveAs,
    Undo,
    Redo,
    SelectAll,
    DeleteSelected,
    RotatePages(i32),
    DuplicateSelected,
    ExtractSelected,
    InsertFile,
    AppendFile,
    SelectPage {
        index: usize,
        ctrl: bool,
        shift: bool,
    },
    MovePage {
        from: usize,
        to: usize,
    },
    OpenSearch,
    ExportText,
    ToggleTextPanel,
    Recognize,
    RecognizeWholeDocument,
    Convert(TargetFormat),
    ConvertWholeDocument(TargetFormat),
    ToggleRegionTool,
    CopyRegionImage,
    SaveRegionImage(ImageExportFormat),
    RegionOcr,
    ClearRegionSelection,
    ExportPageImages,
    Print,
}

#[derive(Clone)]
struct ToolbarInfo {
    zoom: f32,
    fit: FitMode,
    current_page: usize,
    page_count: usize,
    loaded: bool,
    has_selection: bool,
    saving: bool,
    text_panel_open: bool,
    region_active: bool,
}

struct TabHeader {
    index: usize,
    title: String,
    dirty: bool,
    active: bool,
}

#[derive(Default)]
struct StatusInfo {
    page: usize,
    page_count: usize,
    zoom: f32,
    view_rotation: i32,
    title: String,
    loading: bool,
    pending: bool,
    notice: Option<String>,
    last_error: Option<String>,
}

struct CanvasEnv<'a> {
    worker: &'a PdfWorker,
    pending_renders: &'a mut HashMap<u64, u64>,
    pending_text: &'a mut HashMap<u64, PendingText>,
    text_drag: &'a mut Option<TextDrag>,
    region_tool: &'a mut RegionTool,
    next_request_id: &'a mut u64,
    /// False while a modal dialog is open so clicks behind it never change the
    /// text/region selection.
    text_interaction_enabled: bool,
}

struct SidebarEnv<'a> {
    worker: &'a PdfWorker,
    pending_thumbnails: &'a mut HashMap<u64, u64>,
    next_request_id: &'a mut u64,
}

#[derive(Clone)]
struct ThumbnailDrag {
    tab_id: u64,
    from: usize,
}

struct KeyPresses {
    open: bool,
    close: bool,
    next_tab: bool,
    prev_tab: bool,
    zoom_in: bool,
    zoom_out: bool,
    zoom_100: bool,
    fit_page: bool,
    prev_page: bool,
    next_page: bool,
    save: bool,
    save_as: bool,
    undo: bool,
    redo: bool,
    select_all: bool,
    delete_selected: bool,
    clear_selection: bool,
    find: bool,
    copy: bool,
    enter: bool,
    shift: bool,
}

fn copy_requested(keys_copy: bool, events: &[egui::Event]) -> bool {
    keys_copy
        || events
            .iter()
            .any(|event| matches!(event, egui::Event::Copy))
}

impl Page2BitApp {
    pub fn new(cc: &CreationContext<'_>, session: AppSession) -> Self {
        cc.egui_ctx.set_theme(ThemePreference::System);
        Self::with_session(session)
    }

    #[cfg(test)]
    fn with_paths(initial_paths: Vec<PathBuf>) -> Self {
        Self::with_session(AppSession {
            paths: initial_paths,
            convert: None,
            instance_requests: None,
            instance_server: None,
        })
    }

    fn with_session(session: AppSession) -> Self {
        let mut app = Self {
            worker: PdfWorker::spawn(),
            tabs: Vec::new(),
            active: 0,
            next_request_id: 0,
            next_tab_id: 0,
            pending_probes: HashMap::new(),
            pending_reloads: HashMap::new(),
            pending_renders: HashMap::new(),
            pending_thumbnails: HashMap::new(),
            pending_writes: HashMap::new(),
            pending_inserts: HashMap::new(),
            insert_batches: Vec::new(),
            pending_text: HashMap::new(),
            pending_text_exports: Vec::new(),
            text_drag: None,
            next_search_generation: 0,
            close_prompt: None,
            close_after_save: HashSet::new(),
            close_window_after_saves: false,
            unidoc_status: unidoc_status(),
            install_modal: None,
            conversion_jobs: Vec::new(),
            next_job_id: 0,
            recognize_choice: None,
            ocr_action: None,
            region_tool: RegionTool::default(),
            pending_regions: HashMap::new(),
            region_ocr_action: None,
            region_ocr_result: None,
            region_save_dialog: None,
            page_export_dialog: None,
            pending_page_exports: HashMap::new(),
            pending_prints: HashMap::new(),
            notice: None,
            error_dialog: None,
            last_error: None,
            theme: ThemePreference::System,
            instance_requests: session.instance_requests,
            _instance_server: session.instance_server,
        };
        for path in session.paths {
            app.open_path(path);
        }
        if let Some(request) = session.convert {
            app.start_convert_request(request);
        }
        app
    }

    fn alloc_request_id(&mut self) -> u64 {
        self.next_request_id = self.next_request_id.wrapping_add(1);
        self.next_request_id
    }

    fn find_tab_index(&self, tab_id: u64) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == tab_id)
    }

    fn open_path(&mut self, path: PathBuf) {
        self.clear_region_selection();
        self.next_tab_id = self.next_tab_id.wrapping_add(1);
        let tab_id = self.next_tab_id;
        let request_id = self.alloc_request_id();
        let tab = DocumentTab::new_loading(tab_id, path.clone(), request_id);
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        self.pending_probes.insert(request_id, tab_id);
        self.worker
            .send(WorkerCommand::ProbeSource { path, request_id });
    }

    fn open_dialog(&mut self) {
        let files = rfd::FileDialog::new()
            .set_title("Открыть PDF или изображения")
            .add_filter("PDF и изображения", &INPUT_EXTENSIONS)
            .add_filter("PDF", &PDF_EXTENSIONS)
            .add_filter("Изображения", &IMAGE_EXTENSIONS)
            .pick_files();
        if let Some(paths) = files {
            for path in paths {
                self.open_path(path);
            }
        }
    }

    fn activate_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || index == self.active {
            return;
        }
        self.active = index;
        self.text_drag = None;
        self.clear_region_selection();
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.invalidate();
        }
    }

    fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        self.clear_region_selection();
        let old_active = self.active;
        let tab = self.tabs.remove(index);
        let tab_id = tab.id;
        for path in tab.source_paths() {
            self.worker.send(WorkerCommand::CloseSource { path });
        }
        self.pending_probes.retain(|_, id| *id != tab_id);
        self.pending_reloads
            .retain(|_, reload| reload.tab_id != tab_id);
        self.pending_renders.retain(|_, id| *id != tab_id);
        self.pending_thumbnails.retain(|_, id| *id != tab_id);
        self.pending_inserts
            .retain(|_, pending| pending.tab_id != tab_id);
        self.insert_batches.retain(|batch| batch.tab_id != tab_id);
        // OCR subset and conversion job writes target temp files owned by the
        // job/action, not the closed tab; keep them so their events still route.
        self.pending_writes.retain(|_, pending| {
            pending.tab_id != tab_id
                || matches!(
                    &pending.kind,
                    WriteKind::OcrSubset | WriteKind::JobSubset { .. }
                )
        });
        if self
            .ocr_action
            .as_ref()
            .is_some_and(|action| action.tab_id == tab_id)
        {
            if let Some(action) = &self.ocr_action {
                action.cancel.store(true, Ordering::SeqCst);
            }
        }
        self.pending_text
            .retain(|_, pending| pending.tab_id != tab_id);
        self.pending_text_exports
            .retain(|pending| pending.tab_id != tab_id);
        if self
            .text_drag
            .as_ref()
            .is_some_and(|drag| drag.tab_id == tab_id)
        {
            self.text_drag = None;
        }
        self.close_after_save.remove(&tab_id);
        if matches!(
            &self.close_prompt,
            Some(ClosePrompt {
                target: CloseTarget::Tab(id)
            }) if *id == tab_id
        ) {
            self.close_prompt = None;
        }
        if self.tabs.is_empty() {
            self.active = 0;
            return;
        }
        let switched = index == old_active;
        let new_active = if index < old_active {
            old_active - 1
        } else if index == old_active {
            index.min(self.tabs.len() - 1)
        } else {
            old_active
        };
        self.active = new_active.min(self.tabs.len() - 1);
        if switched {
            if let Some(tab) = self.tabs.get_mut(self.active) {
                tab.invalidate();
            }
        }
    }

    fn close_tab_by_id(&mut self, tab_id: u64) {
        if let Some(index) = self.find_tab_index(tab_id) {
            self.close_tab(index);
        }
    }

    fn close_all_tabs(&mut self) {
        while !self.tabs.is_empty() {
            self.close_tab(self.tabs.len() - 1);
        }
    }

    fn dirty_tab_ids(&self) -> Vec<u64> {
        self.tabs
            .iter()
            .filter(|tab| tab.loading_probe.is_none() && tab.session.dirty())
            .map(|tab| tab.id)
            .collect()
    }

    fn saving_in_flight(&self, tab_id: u64) -> bool {
        self.pending_writes.values().any(|pending| {
            pending.tab_id == tab_id && matches!(pending.kind, WriteKind::Save { .. })
        })
    }

    /// True while the active tab has a save in flight. Page-edit actions are
    /// refused during that window so an in-flight `WritePdf` plan can never be
    /// marked clean after the session moved on without those edits.
    fn reject_edit_while_saving(&mut self) -> bool {
        let saving = self.close_window_after_saves
            || self
                .tabs
                .get(self.active)
                .is_some_and(|tab| self.saving_in_flight(tab.id));
        if saving {
            self.notice = Some("Идёт сохранение PDF — дождитесь завершения".to_string());
        }
        saving
    }

    fn goto_page(&mut self, index: usize) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            let count = tab.session.page_count();
            if count == 0 {
                return;
            }
            let target = index.min(count - 1);
            tab.view.current_page = target;
            tab.page_goto = Some(target);
        }
    }

    fn step_page(&mut self, delta: isize) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let count = tab.session.page_count();
        if count == 0 {
            return;
        }
        let current = tab.view.current_page.min(count - 1) as isize;
        let target = (current + delta).clamp(0, count as isize - 1) as usize;
        self.goto_page(target);
    }

    fn apply_action(&mut self, action: Action, ctx: &Context) {
        match action {
            Action::OpenDialog => self.open_dialog(),
            Action::ActivateTab(index) => self.activate_tab(index),
            Action::CloseTab(index) => self.request_close_tab(index),
            Action::ZoomDelta(delta) => {
                self.clear_region_selection();
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    if tab.session.page_count() > 0 {
                        tab.view.zoom = clamp_zoom(tab.view.zoom + delta);
                        tab.view.fit = FitMode::Manual;
                        tab.invalidate();
                    }
                }
            }
            Action::SetZoom(zoom) => {
                self.clear_region_selection();
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    if tab.session.page_count() > 0 {
                        tab.view.zoom = clamp_zoom(zoom);
                        tab.view.fit = FitMode::Manual;
                        tab.invalidate();
                    }
                }
            }
            Action::SetFit(mode) => {
                self.clear_region_selection();
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    if tab.session.page_count() > 0 {
                        tab.view.fit = mode;
                        tab.invalidate();
                    }
                }
            }
            Action::Rotate(delta) => {
                self.clear_region_selection();
                let mut changed_tab = None;
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    if tab.session.page_count() > 0 {
                        let current = tab.view.current_page;
                        tab.view.view_rotation = (tab.view.view_rotation + delta).rem_euclid(360);
                        tab.page_goto = Some(current);
                        // Selection and search hits are stored in displayed
                        // coordinates of the old rotation.
                        tab.clear_text_interaction(false);
                        changed_tab = Some(tab.id);
                        tab.invalidate();
                    }
                }
                if let Some(tab_id) = changed_tab {
                    self.clear_text_app_state_for_tab(tab_id);
                }
            }
            Action::StepPage(delta) => self.step_page(delta),
            Action::GotoPage(index) => self.goto_page(index),
            Action::ToggleTheme => {
                let dark = matches!(ctx.theme(), egui::Theme::Dark);
                self.theme = if dark {
                    ThemePreference::Light
                } else {
                    ThemePreference::Dark
                };
                ctx.set_theme(self.theme);
            }
            Action::Save => self.save_active(false),
            Action::SaveAs => self.save_active(true),
            Action::Undo => self.history_step(false),
            Action::Redo => self.history_step(true),
            Action::SelectAll => self.select_all_active(),
            Action::DeleteSelected => self.delete_selected(),
            Action::RotatePages(delta) => self.rotate_selected_pages(delta),
            Action::DuplicateSelected => self.duplicate_selected(),
            Action::ExtractSelected => self.extract_selected(),
            Action::InsertFile => self.open_insert_dialog(FileInsertMode::InsertAfterSelection),
            Action::AppendFile => self.open_insert_dialog(FileInsertMode::Append),
            Action::SelectPage { index, ctrl, shift } => {
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    if tab.loading_probe.is_none() && index < tab.session.page_count() {
                        tab.selection.click(index, ctrl, shift);
                    }
                }
            }
            Action::MovePage { from, to } => self.move_selected_page(from, to),
            Action::OpenSearch => self.open_search_active(ctx),
            Action::ExportText => self.export_text(),
            Action::ToggleTextPanel => {
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    if tab.loading_probe.is_none() && tab.session.page_count() > 0 {
                        tab.text_panel_open = !tab.text_panel_open;
                    }
                }
            }
            Action::Recognize => self.trigger_recognize(),
            Action::RecognizeWholeDocument => self.trigger_recognize_whole_document(),
            Action::Convert(format) => self.trigger_convert(format),
            Action::ConvertWholeDocument(format) => self.trigger_convert_whole_document(format),
            Action::ToggleRegionTool => self.toggle_region_tool(),
            Action::CopyRegionImage => self.copy_region_image(),
            Action::SaveRegionImage(format) => self.open_region_save_dialog(format),
            Action::RegionOcr => self.start_region_ocr(),
            Action::ClearRegionSelection => self.clear_region_selection(),
            Action::ExportPageImages => self.trigger_export_pages(),
            Action::Print => self.trigger_print(),
        }
    }

    fn clear_region_selection(&mut self) {
        self.region_tool.clear_selection();
        self.region_save_dialog = None;
    }

    fn toggle_region_tool(&mut self) {
        if self.region_tool.active {
            self.region_tool.deactivate();
            self.region_save_dialog = None;
        } else {
            self.region_tool.activate();
            self.text_drag = None;
        }
    }

    /// Drop app-level text gesture/export state that belongs to `tab_id`.
    fn clear_text_app_state_for_tab(&mut self, tab_id: u64) {
        self.clear_region_selection();
        if self
            .text_drag
            .as_ref()
            .is_some_and(|drag| drag.tab_id == tab_id)
        {
            self.text_drag = None;
        }
        self.pending_text_exports
            .retain(|export| export.tab_id != tab_id);
    }

    fn show_error(&mut self, message: String) {
        self.last_error = Some(message.clone());
        self.notice = None;
        match &mut self.error_dialog {
            Some(existing) => {
                if !existing.split("\n\n").any(|part| part == message) {
                    existing.push_str("\n\n");
                    existing.push_str(&message);
                }
            }
            None => self.error_dialog = Some(message),
        }
    }

    fn select_all_active(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if tab.loading_probe.is_none() {
                let total = tab.session.page_count();
                tab.selection.select_all(total);
            }
        }
    }

    fn clear_selection_active(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.selection.clear();
            tab.text_selection.clear();
            tab.text_selection_key = None;
            tab.search_run = SearchRun::default();
            tab.search.clear();
            tab.ocr_search_hits.clear();
            tab.search_open = false;
            tab.search_focus_requested = false;
            tab.search_edit_at = None;
        }
        self.text_drag = None;
        self.region_tool.deactivate();
        self.region_save_dialog = None;
    }

    fn open_search_active(&mut self, ctx: &Context) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if tab.loading_probe.is_none() && tab.session.page_count() > 0 {
                tab.search_open = true;
                tab.search_focus_requested = true;
                ctx.request_repaint();
            }
        }
    }

    fn close_search_active(&mut self, ctx: &Context) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.search_run = SearchRun::default();
            tab.search.clear();
            tab.ocr_search_hits.clear();
            tab.search_open = false;
            tab.search_focus_requested = false;
            tab.search_edit_at = None;
            tab.text_selection.clear();
            tab.text_selection_key = None;
            tab.selection.clear();
        }
        self.text_drag = None;
        ctx.request_repaint();
    }

    fn cancel_search(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if tab.search_run.active {
                tab.search_run.cancel();
                tab.search.matches.clear();
                tab.search.active = None;
                tab.search_edit_at = None;
            }
        }
    }

    fn selected_text_for_active(&self) -> Option<String> {
        let tab = self.tabs.get(self.active)?;
        active_selection_text(tab)
    }

    fn copy_selection_to_clipboard(&mut self) {
        let Some(text) = self.selected_text_for_active() else {
            return;
        };
        match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text.clone())) {
            Ok(()) => {
                self.notice = Some(format!(
                    "Скопировано в буфер обмена: {}",
                    text.chars().count()
                ))
            }
            Err(err) => self.show_error(format!(
                "Не удалось скопировать текст в буфер обмена:\n{err}"
            )),
        }
    }

    fn apply_search_action(&mut self, action: SearchBarAction, ctx: &Context) {
        match action {
            SearchBarAction::StartSearch(query) => self.start_search(query, ctx),
            SearchBarAction::Next => self.step_search_match(true, ctx),
            SearchBarAction::Prev => self.step_search_match(false, ctx),
            SearchBarAction::Cancel => {
                self.cancel_search();
                ctx.request_repaint();
            }
            SearchBarAction::Close => self.close_search_active(ctx),
            SearchBarAction::ExportText => self.export_text(),
            SearchBarAction::GotoOcrHit(page_index) => self.goto_page(page_index),
        }
    }

    fn start_search(&mut self, query: String, ctx: &Context) {
        let query = query.trim().to_string();
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if tab.loading_probe.is_some() || tab.session.page_count() == 0 {
            return;
        }
        tab.search_edit_at = None;
        tab.search.matches.clear();
        tab.search.active = None;
        tab.ocr_search_hits.clear();
        tab.search.query = query.clone();
        if query.is_empty() {
            tab.search_run = SearchRun::default();
            ctx.request_repaint();
            return;
        }
        self.next_search_generation = self.next_search_generation.wrapping_add(1);
        let generation = self.next_search_generation;
        let total_pages = tab.session.page_count();
        // Overwriting the run cancels the previous search: in-flight responses
        // carry the old generation and are ignored by the scan loop.
        tab.search_run = SearchRun::start(query, generation, total_pages);
        let tab_id = tab.id;
        self.advance_search(tab_id);
        ctx.request_repaint();
    }

    fn apply_search_debounce(&mut self, ctx: &Context) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let Some(changed_at) = tab.search_edit_at else {
            return;
        };
        let elapsed = changed_at.elapsed();
        if elapsed < SEARCH_DEBOUNCE {
            ctx.request_repaint_after(SEARCH_DEBOUNCE - elapsed);
            return;
        }
        let query = tab.search.query.trim().to_string();
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.search_edit_at = None;
        }
        if query.is_empty() {
            if let Some(tab) = self.tabs.get_mut(self.active) {
                tab.search_run = SearchRun::default();
                tab.search.clear();
            }
            ctx.request_repaint();
            return;
        }
        let needs_start = self
            .tabs
            .get(self.active)
            .is_some_and(|tab| tab.search_run.query != query || tab.search_run.cancelled);
        if needs_start {
            self.start_search(query, ctx);
        }
    }

    /// Advance the active search run for `tab_id`: accumulate hits from
    /// already-cached text layers, skip failed pages, request the next missing
    /// layer from the worker, or finalize the run when every page was seen.
    fn advance_search(&mut self, tab_id: u64) {
        loop {
            let Some(index) = self.find_tab_index(tab_id) else {
                return;
            };
            let mut request: Option<(TextCacheKey, WorkerPage, usize, u64, u64)> = None;
            let mut finished = false;
            {
                let tab = &mut self.tabs[index];
                let epoch = tab.text_epoch;
                let run = &mut tab.search_run;
                if !run.active || run.in_flight.is_some() {
                    return;
                }
                let query_edited =
                    tab.search_edit_at.is_some() || tab.search.query.trim() != run.query;
                if query_edited {
                    // The user changed the query while this run was scanning:
                    // drop its results without touching the edited query or
                    // navigating. The debounce starts a fresh run for the new
                    // query.
                    run.active = false;
                    run.cancelled = true;
                    run.in_flight = None;
                    run.collected.clear();
                    return;
                }
                if run.next_page >= run.total_pages {
                    let query = run.query.clone();
                    let matches = std::mem::take(&mut run.collected);
                    run.active = false;
                    run.in_flight = None;
                    tab.search.set_results(query, matches);
                    update_ocr_search_hits(tab);
                    finished = true;
                } else {
                    let page_index = run.next_page;
                    let Some(page_ref) = tab.session.pages().get(page_index).copied() else {
                        run.active = false;
                        return;
                    };
                    let effective = effective_rotation(page_ref.rotation, tab.view.view_rotation);
                    let key = TextCacheKey {
                        page_id: page_ref.id,
                        rotation: effective,
                    };
                    if let Some(layer) = tab.texts.get(&key) {
                        let hits = search_page(&layer.text, &run.query, false);
                        run.collected
                            .extend(hits.into_iter().map(|bbox| SearchHit { page_index, bbox }));
                        run.searched_pages += 1;
                        run.next_page += 1;
                        continue;
                    }
                    if tab.text_failed.contains(&key) {
                        run.searched_pages += 1;
                        run.next_page += 1;
                        continue;
                    }
                    let Some(worker_page) = worker_page_for(&tab.session, &tab.view, page_index)
                    else {
                        run.searched_pages += 1;
                        run.next_page += 1;
                        continue;
                    };
                    run.next_page += 1;
                    request = Some((key, worker_page, page_index, run.generation, epoch));
                }
            }
            if finished {
                let first_ocr_page = self.tabs.get(index).and_then(|tab| {
                    if tab.search.active.is_none() {
                        tab.ocr_search_hits.first().map(|hit| hit.page_index)
                    } else {
                        None
                    }
                });
                if let Some(page_index) = first_ocr_page {
                    if let Some(tab) = self.tabs.get_mut(index) {
                        if page_index < tab.session.page_count() {
                            tab.view.current_page = page_index;
                            tab.page_goto = Some(page_index);
                            tab.scroll_to_y = None;
                        }
                    }
                } else {
                    self.navigate_to_tab_search_hit(tab_id);
                }
                return;
            }
            let Some((key, page, page_index, generation, epoch)) = request else {
                return;
            };
            let request_id = self.alloc_request_id();
            self.worker
                .send(WorkerCommand::ExtractText { page, request_id });
            self.pending_text.insert(
                request_id,
                PendingText {
                    tab_id,
                    page_index,
                    key,
                    purpose: TextRequestPurpose::Search { generation },
                    epoch,
                },
            );
            if let Some(tab) = self.tabs.get_mut(index) {
                tab.search_run.in_flight = Some(request_id);
            }
            return;
        }
    }

    /// Scroll `tab_id` to its active search hit (a search may finish while
    /// another tab is in front).
    fn navigate_to_tab_search_hit(&mut self, tab_id: u64) {
        let Some(index) = self.find_tab_index(tab_id) else {
            return;
        };
        let tab = &mut self.tabs[index];
        let Some(active) = tab.search.active else {
            return;
        };
        let Some(hit) = tab.search.matches.get(active).cloned() else {
            return;
        };
        navigate_to_hit(tab, &hit);
    }

    fn step_search_match(&mut self, forward: bool, ctx: &Context) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if tab.search.matches.is_empty() {
            return;
        }
        let next = if forward {
            tab.search.next()
        } else {
            tab.search.prev()
        };
        if let Some(index) = next {
            if let Some(hit) = tab.search.matches.get(index).cloned() {
                navigate_to_hit(tab, &hit);
            }
        }
        ctx.request_repaint();
    }

    fn on_text_extracted(
        &mut self,
        request_id: u64,
        _page: WorkerPage,
        result: Result<PageText, String>,
    ) {
        let Some(pending) = self.pending_text.remove(&request_id) else {
            return;
        };
        let Some(index) = self.find_tab_index(pending.tab_id) else {
            return;
        };
        if self.tabs[index].text_epoch != pending.epoch {
            return;
        }
        let mut error_message: Option<String> = None;
        let mut have_layer = false;
        match result {
            Ok(text) => {
                let page_ref = self.tabs[index]
                    .session
                    .pages()
                    .iter()
                    .find(|page| page.id == pending.key.page_id)
                    .copied();
                if let Some(page_ref) = page_ref {
                    self.tabs[index]
                        .texts
                        .insert(pending.key, TextLayer::new(page_ref, text));
                    self.tabs[index].text_failed.remove(&pending.key);
                    have_layer = true;
                }
            }
            Err(message) => {
                self.tabs[index].text_failed.insert(pending.key);
                if matches!(
                    pending.purpose,
                    TextRequestPurpose::Visible | TextRequestPurpose::Export
                ) {
                    error_message = Some(format!(
                        "Не удалось извлечь текст страницы {}:\n{}",
                        pending.page_index + 1,
                        message
                    ));
                }
            }
        }
        if let Some(message) = error_message {
            self.show_error(message);
        }

        self.finish_pending_text_exports(pending.tab_id, pending.key);

        if let TextRequestPurpose::Search { generation } = pending.purpose {
            let still_active = self.tabs.get(index).is_some_and(|tab| {
                tab.search_run.active
                    && tab.search_run.generation == generation
                    && tab.search_run.in_flight == Some(request_id)
            });
            if still_active {
                let mut hits = Vec::new();
                if have_layer {
                    if let Some(tab) = self.tabs.get(index) {
                        if let Some(layer) = tab.texts.get(&pending.key) {
                            hits = search_page(&layer.text, &tab.search_run.query, false)
                                .into_iter()
                                .map(|bbox| SearchHit {
                                    page_index: pending.page_index,
                                    bbox,
                                })
                                .collect();
                        }
                    }
                }
                if let Some(tab) = self.tabs.get_mut(index) {
                    tab.search_run.in_flight = None;
                    tab.search_run.searched_pages += 1;
                    tab.search_run.collected.extend(hits);
                }
                self.advance_search(pending.tab_id);
            }
        }
    }

    fn finish_pending_text_exports(&mut self, tab_id: u64, key: TextCacheKey) {
        let Some(position) = self
            .pending_text_exports
            .iter()
            .position(|export| export.tab_id == tab_id && export.key == key)
        else {
            return;
        };
        let export = self.pending_text_exports.remove(position);
        let text = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .and_then(|tab| tab.texts.get(&key))
            .map(|layer| match export.selection {
                Some(selection) => selection_text(layer, &selection),
                None => layer.text.text.clone(),
            });
        let Some(text) = text else {
            self.show_error("Не удалось извлечь текст страницы для экспорта".to_string());
            return;
        };
        if text.is_empty() {
            self.show_error(
                "Не удалось экспортировать текст: страница не содержит текстового слоя".to_string(),
            );
            return;
        }
        match write_text_atomic(&export.path, &text) {
            Ok(()) => self.notice = Some(format!("Текст сохранён: {}", export.path.display())),
            Err(message) => self.show_error(format!(
                "Не удалось сохранить текст {}:\n{message}",
                export.path.display()
            )),
        }
    }

    fn export_text(&mut self) {
        let index = self.active;
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        if tab.loading_probe.is_some() || tab.session.page_count() == 0 {
            return;
        }
        // Selected text wins when a non-empty selection exists.
        if let Some(text) = active_selection_text(tab) {
            let Some(path) = ask_text_save_path(tab, true) else {
                return;
            };
            match write_text_atomic(&path, &text) {
                Ok(()) => self.notice = Some(format!("Текст сохранён: {}", path.display())),
                Err(message) => self.show_error(format!(
                    "Не удалось сохранить текст {}:\n{message}",
                    path.display()
                )),
            }
            return;
        }
        let count = tab.session.page_count();
        let page_index = tab.view.current_page.min(count - 1);
        let Some(page_ref) = tab.session.pages().get(page_index).copied() else {
            return;
        };
        let effective = effective_rotation(page_ref.rotation, tab.view.view_rotation);
        let key = TextCacheKey {
            page_id: page_ref.id,
            rotation: effective,
        };
        if let Some(text) = tab.texts.get(&key).map(|layer| layer.text.text.clone()) {
            if text.is_empty() {
                self.notice = Some("На странице нет текстового слоя".to_string());
                return;
            }
            let Some(path) = ask_text_save_path(tab, false) else {
                return;
            };
            match write_text_atomic(&path, &text) {
                Ok(()) => self.notice = Some(format!("Текст сохранён: {}", path.display())),
                Err(message) => self.show_error(format!(
                    "Не удалось сохранить текст {}:\n{message}",
                    path.display()
                )),
            }
            return;
        }
        if tab.text_failed.contains(&key) {
            self.show_error("Не удалось извлечь текст текущей страницы".to_string());
            return;
        }
        let Some(worker_page) = worker_page_for(&tab.session, &tab.view, page_index) else {
            return;
        };
        let Some(path) = ask_text_save_path(tab, false) else {
            return;
        };
        let tab_id = tab.id;
        let epoch = tab.text_epoch;
        let request_id = self.alloc_request_id();
        self.worker.send(WorkerCommand::ExtractText {
            page: worker_page,
            request_id,
        });
        self.pending_text.insert(
            request_id,
            PendingText {
                tab_id,
                page_index,
                key,
                purpose: TextRequestPurpose::Export,
                epoch,
            },
        );
        self.pending_text_exports.push(PendingTextExport {
            tab_id,
            key,
            path,
            selection: None,
        });
        self.notice = Some("Извлечение текста страницы…".to_string());
    }

    fn child_program() -> PathBuf {
        #[cfg(test)]
        {
            // Unit tests run inside the test harness binary, which must never
            // be spawned as a conversion child; tests override the program.
            if let Some(path) = CHILD_PROGRAM_OVERRIDE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
            {
                return path;
            }
        }
        std::env::current_exe().unwrap_or_else(|_| PathBuf::from("page2bit"))
    }

    /// Spawn the child `parse <input> --engine unidoc --json-out <json>
    /// --progress-json` process (shared by page-set and region OCR).
    fn spawn_parse_child(
        input: PathBuf,
        json_out: PathBuf,
        cancel: Arc<AtomicBool>,
        sender: mpsc::Sender<OcrUpdate>,
    ) -> std::io::Result<thread::JoinHandle<()>> {
        let program = Self::child_program();
        thread::Builder::new()
            .name("page2bit-ocr".to_string())
            .spawn(move || {
                let mut progress = |event: ChildProgress| {
                    let _ = sender.send(OcrUpdate::Running {
                        fraction: event.fraction,
                        stage: event.stage,
                    });
                };
                let args: Vec<OsString> = vec![
                    OsString::from("parse"),
                    input.as_os_str().to_os_string(),
                    OsString::from("--engine"),
                    OsString::from("unidoc"),
                    OsString::from("--json-out"),
                    json_out.as_os_str().to_os_string(),
                    OsString::from("--progress-json"),
                ];
                let update = match run_with_json_progress(&program, &args, &mut progress, &cancel) {
                    Err(message) if message == "cancelled" => OcrUpdate::Cancelled,
                    Err(message) => OcrUpdate::Failed(message),
                    Ok(_) => match std::fs::read(&json_out) {
                        Err(err) => {
                            OcrUpdate::Failed(format!("не удалось прочитать результат OCR: {err}"))
                        }
                        Ok(bytes) => match serde_json::from_slice::<Document>(&bytes) {
                            Ok(document) => OcrUpdate::Completed(document),
                            Err(err) => OcrUpdate::Failed(format!("некорректный JSON OCR: {err}")),
                        },
                    },
                };
                let _ = sender.send(update);
            })
    }

    fn background_modal_open(&self) -> bool {
        self.ocr_action.is_some()
            || self.region_ocr_action.is_some()
            || !self.conversion_jobs.is_empty()
            || self.install_modal.is_some()
            || self.recognize_choice.is_some()
    }

    /// True while any modal (operation dialog, result dialog, error or close
    /// prompt) is visible; used to block hotkeys and canvas interactions.
    fn any_modal_open(&self) -> bool {
        self.error_dialog.is_some()
            || self.close_prompt.is_some()
            || self.background_modal_open()
            || self.region_ocr_result.is_some()
            || self.region_save_dialog.is_some()
            || self.page_export_dialog.is_some()
    }

    fn alloc_job_id(&mut self) -> u64 {
        self.next_job_id = self.next_job_id.wrapping_add(1);
        self.next_job_id
    }

    fn copy_text_to_clipboard(&mut self, text: String) {
        match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text.clone())) {
            Ok(()) => {
                self.notice = Some(format!(
                    "Скопировано в буфер обмена: {}",
                    text.chars().count()
                ))
            }
            Err(err) => self.show_error(format!(
                "Не удалось скопировать текст в буфер обмена:\n{err}"
            )),
        }
    }

    fn apply_text_panel_action(&mut self, action: TextPanelAction) {
        match action {
            TextPanelAction::CopyText(text) => self.copy_text_to_clipboard(text),
            TextPanelAction::Export { indices, format } => {
                self.export_ocr_indices(self.active, &indices, format)
            }
            TextPanelAction::Recognize => self.trigger_recognize(),
            TextPanelAction::GotoPage(index) => self.goto_page(index),
        }
    }

    fn export_ocr_indices(&mut self, tab_index: usize, indices: &[usize], format: TargetFormat) {
        let Some(tab) = self.tabs.get(tab_index) else {
            return;
        };
        if tab.session.ocr_document(indices).is_none() {
            self.show_error("Не удалось экспортировать: для выбранных страниц нет OCR".to_string());
            return;
        }
        let base = text_export_base_name(tab);
        let default_name = format!("{base}.{}", format.extension());
        let Some(path) = ask_convert_save_path(format, &default_name) else {
            return;
        };
        self.start_cached_export(tab_index, indices, format, path);
    }

    /// Start a cached-OCR export job writing to `target`. Returns `false` when
    /// the tab is gone or any selected page has no OCR result.
    fn start_cached_export(
        &mut self,
        tab_index: usize,
        indices: &[usize],
        format: TargetFormat,
        target: PathBuf,
    ) -> bool {
        let Some(tab) = self.tabs.get(tab_index) else {
            return false;
        };
        let Some(document) = tab.session.ocr_document(indices) else {
            self.show_error("Не удалось экспортировать: для выбранных страниц нет OCR".to_string());
            return false;
        };
        let id = self.alloc_job_id();
        let label = if indices.len() == 1 {
            format!("Страница {}", indices[0] + 1)
        } else {
            format!("Страниц: {}", indices.len())
        };
        let job = match spawn_cached_conversion(id, label, format, target, document) {
            Ok(job) => job,
            Err(message) => {
                self.show_error(format!("Не удалось создать задачу конвертации:\n{message}"));
                return false;
            }
        };
        self.conversion_jobs.push(job);
        self.notice = Some(format!("Экспорт в {}…", format.label()));
        true
    }

    fn trigger_recognize(&mut self) {
        if self.background_modal_open() {
            self.notice = Some("Дождитесь завершения текущей операции".to_string());
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.loading_probe.is_some() || tab.session.page_count() == 0 {
            return;
        }
        let count = tab.session.page_count();
        let selected: Vec<usize> = tab
            .selection
            .selected()
            .iter()
            .copied()
            .filter(|&index| index < count)
            .collect();
        let tab_id = tab.id;
        let current = tab.view.current_page.min(count - 1);
        if selected.is_empty() {
            self.request_recognize_indices(tab_id, vec![current]);
        } else {
            self.recognize_choice = Some(RecognizeChoice {
                tab_id,
                selected_indices: selected,
                current_index: current,
            });
        }
    }

    fn trigger_recognize_whole_document(&mut self) {
        if self.background_modal_open() {
            self.notice = Some("Дождитесь завершения текущей операции".to_string());
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.loading_probe.is_some() {
            return;
        }
        let count = tab.session.page_count();
        if count == 0 {
            return;
        }
        let tab_id = tab.id;
        self.request_recognize_indices(tab_id, (0..count).collect());
    }

    fn request_recognize_indices(&mut self, tab_id: u64, indices: Vec<usize>) {
        let status = unidoc_status();
        self.unidoc_status = status.clone();
        let Some(index) = self.find_tab_index(tab_id) else {
            return;
        };
        let count = self.tabs[index].session.page_count();
        let mut indices: Vec<usize> = indices.into_iter().filter(|&i| i < count).collect();
        indices.sort_unstable();
        indices.dedup();
        if indices.is_empty() {
            return;
        }
        let page_ids: Vec<PageId> = indices
            .iter()
            .map(|&i| self.tabs[index].session.pages()[i].id)
            .collect();
        if !status.installed {
            self.open_install_prompt(Some(PendingAfterInstall::Recognize { tab_id, page_ids }));
            return;
        }
        self.begin_recognize(tab_id, page_ids);
    }

    fn open_install_prompt(&mut self, pending: Option<PendingAfterInstall>) {
        self.install_modal = Some(InstallModal {
            phase: InstallPhase::Prompt,
            updates: None,
            pending,
            cancel: None,
            thread: None,
        });
    }

    fn begin_recognize(&mut self, tab_id: u64, page_ids: Vec<PageId>) {
        if self.ocr_action.is_some() {
            self.notice = Some("Распознавание уже выполняется".to_string());
            return;
        }
        let Some(index) = self.find_tab_index(tab_id) else {
            return;
        };
        let prepared = {
            let tab = &self.tabs[index];
            let indices: Vec<usize> = page_ids
                .iter()
                .filter_map(|id| tab.session.pages().iter().position(|page| page.id == *id))
                .collect();
            if indices.is_empty() {
                Err("Не удалось распознать: страницы были изменены".to_string())
            } else {
                let resolved_ids: Vec<PageId> =
                    indices.iter().map(|&i| tab.session.pages()[i].id).collect();
                match save_plan(&tab.session, Some(&indices)) {
                    Ok(plan) => Ok((indices, resolved_ids, plan)),
                    Err(err) => Err(format!(
                        "Не удалось подготовить PDF для распознавания:\n{}",
                        err.message
                    )),
                }
            }
        };
        let (indices, resolved_ids, plan) = match prepared {
            Ok(value) => value,
            Err(message) => {
                self.show_error(message);
                return;
            }
        };
        let temp_dir = match tempfile::Builder::new().prefix("page2bit-ocr-").tempdir() {
            Ok(dir) => dir,
            Err(err) => {
                self.show_error(format!("Не удалось создать временный каталог:\n{err}"));
                return;
            }
        };
        let subset = temp_dir.path().join("subset.pdf");
        let label = if resolved_ids.len() == 1 {
            format!("Страница {}", indices[0] + 1)
        } else {
            format!("Страниц: {}", resolved_ids.len())
        };
        self.ocr_action = Some(OcrAction {
            tab_id,
            page_ids: resolved_ids,
            label,
            temp_dir,
            cancel: Arc::new(AtomicBool::new(false)),
            phase: OcrPhase::Preparing,
            updates: None,
            thread: None,
        });
        let request_id = self.alloc_request_id();
        self.pending_writes.insert(
            request_id,
            PendingWrite {
                tab_id,
                kind: WriteKind::OcrSubset,
            },
        );
        self.worker.send(WorkerCommand::WritePdf {
            plan,
            out: subset,
            request_id,
        });
        self.notice = Some("Подготовка распознавания…".to_string());
    }

    fn start_ocr_child(&mut self) {
        let Some(action) = self.ocr_action.as_mut() else {
            return;
        };
        if action.cancel.load(Ordering::SeqCst) {
            self.ocr_action = None;
            self.notice = Some("Распознавание отменено".to_string());
            return;
        }
        let subset = action.temp_dir.path().join("subset.pdf");
        let json_out = action.temp_dir.path().join("ocr.json");
        let (sender, receiver) = mpsc::channel();
        action.updates = Some(receiver);
        action.phase = OcrPhase::Running {
            fraction: 0.0,
            stage: "Запуск…".to_string(),
        };
        let cancel = Arc::clone(&action.cancel);
        match Self::spawn_parse_child(subset, json_out, cancel, sender) {
            Ok(handle) => {
                if let Some(action) = self.ocr_action.as_mut() {
                    action.thread = Some(handle);
                }
            }
            Err(err) => {
                self.ocr_action = None;
                self.show_error(format!("Не удалось запустить распознавание:\n{err}"));
            }
        }
    }

    fn poll_ocr_action(&mut self) {
        let mut terminal: Option<OcrUpdate> = None;
        if let Some(action) = self.ocr_action.as_mut() {
            if let Some(receiver) = &action.updates {
                while let Ok(update) = receiver.try_recv() {
                    match update {
                        OcrUpdate::Running { fraction, stage } => {
                            action.phase = OcrPhase::Running {
                                fraction: if fraction.is_finite() {
                                    fraction.clamp(0.0, 1.0)
                                } else {
                                    0.0
                                },
                                stage,
                            };
                        }
                        other => {
                            terminal = Some(other);
                            break;
                        }
                    }
                }
            }
        }
        let Some(update) = terminal else {
            return;
        };
        let Some(mut action) = self.ocr_action.take() else {
            return;
        };
        if let Some(handle) = action.thread.take() {
            join_thread_with_timeout(handle, Duration::from_secs(1));
        }
        match update {
            OcrUpdate::Completed(document) => match map_ocr_pages(document, &action.page_ids) {
                Ok(mapped) => {
                    if let Some(index) = self.find_tab_index(action.tab_id) {
                        let tab = &mut self.tabs[index];
                        for (page_id, page) in mapped {
                            tab.session.set_ocr(page_id, page);
                        }
                        self.notice =
                            Some(format!("Распознано страниц: {}", action.page_ids.len()));
                    } else {
                        self.notice =
                            Some("Распознавание завершено, но вкладка закрыта".to_string());
                    }
                }
                Err(message) => self.show_error(format!("Не удалось применить OCR:\n{message}")),
            },
            OcrUpdate::Failed(message) => {
                self.show_error(format!("Не удалось распознать страницы:\n{message}"))
            }
            OcrUpdate::Cancelled => self.notice = Some("Распознавание отменено".to_string()),
            OcrUpdate::Running { .. } => {}
        }
    }

    fn active_region_selection(&self) -> Option<(RegionSelection, WorkerPage)> {
        let selection = self.region_tool.selection.clone()?;
        let tab = self.tabs.get(self.active)?;
        if tab.loading_probe.is_some() {
            return None;
        }
        let page_ref = tab.session.pages().get(selection.page_index).copied()?;
        if page_ref.id != selection.page_id {
            return None;
        }
        let worker_page = worker_page_for(&tab.session, &tab.view, selection.page_index)?;
        Some((selection, worker_page))
    }

    fn send_region_render(
        &mut self,
        worker_page: WorkerPage,
        rect_display_pt: [f64; 4],
        dpi: f32,
        request: RegionRequest,
    ) {
        let request_id = self.alloc_request_id();
        self.pending_regions.insert(request_id, request);
        self.worker.send(WorkerCommand::RenderRegion {
            page: worker_page,
            region_pt: rect_display_pt,
            dpi,
            request_id,
        });
    }

    fn copy_region_image(&mut self) {
        if self.background_modal_open() {
            self.notice = Some("Дождитесь завершения текущей операции".to_string());
            return;
        }
        let Some((selection, worker_page)) = self.active_region_selection() else {
            return;
        };
        self.send_region_render(
            worker_page,
            selection.rect_display_pt,
            DEFAULT_REGION_DPI,
            RegionRequest::CopyImage,
        );
        self.notice = Some("Копирование области в буфер обмена…".to_string());
    }

    fn open_region_save_dialog(&mut self, format: ImageExportFormat) {
        if self.background_modal_open() {
            self.notice = Some("Дождитесь завершения текущей операции".to_string());
            return;
        }
        if self.active_region_selection().is_none() {
            return;
        }
        self.region_save_dialog = Some(RegionSaveDialog {
            format,
            dpi_text: format!("{}", DEFAULT_REGION_DPI as u32),
            error: None,
        });
    }

    fn confirm_region_save_dialog(&mut self) {
        let Some(dialog) = self.region_save_dialog.as_ref() else {
            return;
        };
        let format = dialog.format;
        let dpi = match parse_dpi_input(&dialog.dpi_text) {
            Ok(dpi) => dpi,
            Err(message) => {
                if let Some(dialog) = self.region_save_dialog.as_mut() {
                    dialog.error = Some(message);
                }
                return;
            }
        };
        if self.active_region_selection().is_none() {
            self.region_save_dialog = None;
            return;
        }
        let default_name = self
            .tabs
            .get(self.active)
            .map(|tab| default_region_name(tab, format))
            .unwrap_or_else(|| format!("region.{}", image_extension(format)));
        let Some(path) = ask_image_save_path(format, &default_name) else {
            self.region_save_dialog = None;
            return;
        };
        self.start_region_save(format, dpi, path);
    }

    /// Render and save the current region selection at `dpi` to `path`.
    fn start_region_save(&mut self, format: ImageExportFormat, dpi: f32, path: PathBuf) -> bool {
        let dpi = match validate_dpi_value(dpi) {
            Ok(dpi) => dpi,
            Err(message) => {
                self.show_error(format!("Не удалось сохранить область:\n{message}"));
                return false;
            }
        };
        let Some((mut selection, worker_page)) = self.active_region_selection() else {
            return false;
        };
        selection.dpi = dpi;
        let rect = selection.rect_display_pt;
        self.region_tool.selection = Some(selection);
        self.region_save_dialog = None;
        self.send_region_render(
            worker_page,
            rect,
            dpi,
            RegionRequest::SaveImage { format, path },
        );
        self.notice = Some("Сохранение изображения области…".to_string());
        true
    }

    fn start_region_ocr(&mut self) {
        if self.background_modal_open() {
            self.notice = Some("Дождитесь завершения текущей операции".to_string());
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.loading_probe.is_some() {
            return;
        }
        let tab_id = tab.id;
        let Some(selection) = self.region_tool.selection.clone() else {
            return;
        };
        let Some(page_ref) = tab.session.pages().get(selection.page_index).copied() else {
            return;
        };
        if page_ref.id != selection.page_id {
            return;
        }
        let status = unidoc_status();
        self.unidoc_status = status.clone();
        if !status.installed {
            self.open_install_prompt(Some(PendingAfterInstall::RegionOcr {
                tab_id,
                page_index: selection.page_index,
                page_id: selection.page_id,
                rect_display_pt: selection.rect_display_pt,
                dpi: DEFAULT_REGION_DPI,
            }));
            return;
        }
        self.begin_region_ocr(
            tab_id,
            selection.page_index,
            selection.page_id,
            selection.rect_display_pt,
            DEFAULT_REGION_DPI,
        );
    }

    fn begin_region_ocr(
        &mut self,
        tab_id: u64,
        page_index: usize,
        page_id: PageId,
        rect_display_pt: [f64; 4],
        dpi: f32,
    ) {
        if self.region_ocr_action.is_some() {
            self.notice = Some("Распознавание уже выполняется".to_string());
            return;
        }
        let dpi = match validate_dpi_value(dpi) {
            Ok(dpi) => dpi,
            Err(message) => {
                self.show_error(format!("Не удалось распознать область:\n{message}"));
                return;
            }
        };
        let Some(index) = self.find_tab_index(tab_id) else {
            return;
        };
        let worker_page = {
            let tab = &self.tabs[index];
            let Some(page_ref) = tab.session.pages().get(page_index).copied() else {
                self.show_error(
                    "Не удалось распознать область: страница больше не существует".to_string(),
                );
                return;
            };
            if page_ref.id != page_id {
                self.show_error(
                    "Не удалось распознать область: страница была изменена".to_string(),
                );
                return;
            }
            match worker_page_for(&tab.session, &tab.view, page_index) {
                Some(page) => page,
                None => {
                    self.show_error("Не удалось подготовить область к распознаванию".to_string());
                    return;
                }
            }
        };
        let temp_dir = match tempfile::Builder::new()
            .prefix("page2bit-region-ocr-")
            .tempdir()
        {
            Ok(dir) => dir,
            Err(err) => {
                self.show_error(format!("Не удалось создать временный каталог:\n{err}"));
                return;
            }
        };
        self.region_ocr_action = Some(RegionOcrAction {
            temp_dir,
            cancel: Arc::new(AtomicBool::new(false)),
            phase: OcrPhase::Preparing,
            updates: None,
            thread: None,
        });
        self.send_region_render(worker_page, rect_display_pt, dpi, RegionRequest::Ocr);
        self.notice = Some("Подготовка распознавания области…".to_string());
    }

    fn on_region_rendered(&mut self, request_id: u64, result: Result<RenderedPage, String>) {
        let Some(request) = self.pending_regions.remove(&request_id) else {
            return;
        };
        match request {
            RegionRequest::CopyImage => match result {
                Ok(rendered) => match copy_rendered_to_clipboard(&rendered) {
                    Ok(()) => {
                        self.notice = Some(format!(
                            "Изображение скопировано в буфер обмена ({}×{} px)",
                            rendered.width, rendered.height
                        ))
                    }
                    Err(message) => self.show_error(format!(
                        "Не удалось скопировать изображение в буфер обмена:\n{message}"
                    )),
                },
                Err(message) => self.show_error(format!(
                    "Не удалось отрисовать выделенную область:\n{message}"
                )),
            },
            RegionRequest::SaveImage { format, path } => match result {
                Ok(rendered) => {
                    match encode_rendered_image(&rendered, format)
                        .and_then(|bytes| write_bytes_atomic(&path, &bytes))
                    {
                        Ok(()) => {
                            self.notice = Some(format!("Изображение сохранено: {}", path.display()))
                        }
                        Err(message) => self.show_error(format!(
                            "Не удалось сохранить изображение {}:\n{message}",
                            path.display()
                        )),
                    }
                }
                Err(message) => self.show_error(format!(
                    "Не удалось отрисовать выделенную область:\n{message}"
                )),
            },
            RegionRequest::Ocr => self.on_region_render_for_ocr(result),
        }
    }

    fn on_region_render_for_ocr(&mut self, result: Result<RenderedPage, String>) {
        let cancelled = self
            .region_ocr_action
            .as_ref()
            .is_some_and(|action| action.cancel.load(Ordering::SeqCst));
        if cancelled {
            self.region_ocr_action = None;
            self.notice = Some("Распознавание отменено".to_string());
            return;
        }
        let rendered = match result {
            Ok(rendered) => rendered,
            Err(message) => {
                self.region_ocr_action = None;
                self.show_error(format!(
                    "Не удалось подготовить изображение области для распознавания:\n{message}"
                ));
                return;
            }
        };
        let png = match encode_rendered_png(&rendered) {
            Ok(bytes) => bytes,
            Err(message) => {
                self.region_ocr_action = None;
                self.show_error(format!(
                    "Не удалось подготовить изображение области для распознавания:\n{message}"
                ));
                return;
            }
        };
        let prepared = {
            let Some(action) = self.region_ocr_action.as_mut() else {
                return;
            };
            let input = action.temp_dir.path().join("region.png");
            let json_out = action.temp_dir.path().join("region-ocr.json");
            match std::fs::write(&input, &png) {
                Ok(()) => {
                    let (sender, receiver) = mpsc::channel();
                    action.updates = Some(receiver);
                    action.phase = OcrPhase::Running {
                        fraction: 0.0,
                        stage: "Запуск…".to_string(),
                    };
                    Ok((input, json_out, Arc::clone(&action.cancel), sender))
                }
                Err(err) => Err(err.to_string()),
            }
        };
        match prepared {
            Ok((input, json_out, cancel, sender)) => {
                match Self::spawn_parse_child(input, json_out, cancel, sender) {
                    Ok(handle) => {
                        if let Some(action) = self.region_ocr_action.as_mut() {
                            action.thread = Some(handle);
                        }
                    }
                    Err(err) => {
                        self.region_ocr_action = None;
                        self.show_error(format!(
                            "Не удалось запустить распознавание области:\n{err}"
                        ));
                    }
                }
            }
            Err(message) => {
                self.region_ocr_action = None;
                self.show_error(format!(
                    "Не удалось сохранить изображение области для распознавания:\n{message}"
                ));
            }
        }
    }

    fn poll_region_ocr_action(&mut self) {
        let mut terminal: Option<OcrUpdate> = None;
        if let Some(action) = self.region_ocr_action.as_mut() {
            if let Some(receiver) = &action.updates {
                while let Ok(update) = receiver.try_recv() {
                    match update {
                        OcrUpdate::Running { fraction, stage } => {
                            action.phase = OcrPhase::Running {
                                fraction: if fraction.is_finite() {
                                    fraction.clamp(0.0, 1.0)
                                } else {
                                    0.0
                                },
                                stage,
                            };
                        }
                        other => {
                            terminal = Some(other);
                            break;
                        }
                    }
                }
            }
        }
        let Some(update) = terminal else {
            return;
        };
        let Some(mut action) = self.region_ocr_action.take() else {
            return;
        };
        if let Some(handle) = action.thread.take() {
            join_thread_with_timeout(handle, Duration::from_secs(1));
        }
        drop(action);
        match update {
            OcrUpdate::Completed(document) => {
                let text = region_document_text(&document);
                self.region_ocr_result = Some(RegionOcrResult { document, text });
            }
            OcrUpdate::Failed(message) => {
                self.show_error(format!("Не удалось распознать область:\n{message}"))
            }
            OcrUpdate::Cancelled => self.notice = Some("Распознавание отменено".to_string()),
            OcrUpdate::Running { .. } => {}
        }
    }

    fn save_region_ocr_result(&mut self, format: TargetFormat, target: &Path) {
        let bytes = match self
            .region_ocr_result
            .as_ref()
            .map(|result| render_document_bytes(&result.document, format))
        {
            Some(Ok(bytes)) => bytes,
            Some(Err(message)) => {
                self.show_error(format!(
                    "Не удалось сохранить результат OCR ({}) в {}:\n{message}",
                    format.label(),
                    target.display()
                ));
                return;
            }
            None => return,
        };
        match write_bytes_atomic(target, &bytes) {
            Ok(()) => {
                self.notice = Some(format!("Результат OCR сохранён: {}", target.display()));
            }
            Err(message) => self.show_error(format!(
                "Не удалось сохранить {}:\n{message}",
                target.display()
            )),
        }
    }

    fn trigger_export_pages(&mut self) {
        if self.background_modal_open() {
            self.notice = Some("Дождитесь завершения текущей операции".to_string());
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.loading_probe.is_some() || tab.session.page_count() == 0 {
            return;
        }
        let (indices, scope_label) = page_export_scope(tab);
        self.page_export_dialog = Some(PageExportDialog {
            tab_id: tab.id,
            indices,
            scope_label,
            format: ImageExportFormat::Png,
            use_original: false,
            dpi_text: format!("{}", DEFAULT_REGION_DPI as u32),
            out_dir: None,
            pattern: "{name}-page-{n}".to_string(),
            error: None,
        });
    }

    fn confirm_page_export_dialog(&mut self) {
        let Some(dialog) = self.page_export_dialog.take() else {
            return;
        };
        let settings = match validate_page_export_dialog(&dialog) {
            Ok(settings) => settings,
            Err(message) => {
                let mut dialog = dialog;
                dialog.error = Some(message);
                self.page_export_dialog = Some(dialog);
                return;
            }
        };
        let Some(index) = self.find_tab_index(dialog.tab_id) else {
            self.show_error("Не удалось экспортировать: вкладка закрыта".to_string());
            return;
        };
        let count = self.tabs[index].session.page_count();
        if self.tabs[index].loading_probe.is_some() || count == 0 {
            return;
        }
        let mut indices: Vec<usize> = dialog
            .indices
            .into_iter()
            .filter(|&index| index < count)
            .collect();
        indices.sort_unstable();
        indices.dedup();
        if indices.is_empty() {
            self.show_error("Не удалось экспортировать: нет страниц".to_string());
            return;
        }
        let set = self.tabs[index].session.clone();
        let request_id = self.alloc_request_id();
        let out_dir = settings.out_dir;
        self.pending_page_exports.insert(
            request_id,
            PendingPageExport {
                out_dir: out_dir.clone(),
            },
        );
        self.worker.send(WorkerCommand::ExportPageImages {
            set,
            indices: indices.clone(),
            scale: settings.scale,
            format: dialog.format,
            out_dir,
            pattern: settings.pattern,
            request_id,
        });
        self.notice = Some(format!("Экспорт страниц в изображения: {}…", indices.len()));
    }

    fn on_images_exported(&mut self, request_id: u64, result: Result<Vec<PathBuf>, String>) {
        let Some(pending) = self.pending_page_exports.remove(&request_id) else {
            return;
        };
        match result {
            Ok(paths) => {
                self.notice = Some(format!(
                    "Экспортировано страниц: {} → {}",
                    paths.len(),
                    pending.out_dir.display()
                ));
            }
            Err(message) => self.show_error(format!(
                "Не удалось экспортировать страницы в изображения:\n{message}"
            )),
        }
    }

    fn trigger_print(&mut self) {
        if self.background_modal_open() {
            self.notice = Some("Дождитесь завершения текущей операции".to_string());
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.loading_probe.is_some() || tab.session.page_count() == 0 {
            return;
        }
        let plan = match save_plan(&tab.session, None) {
            Ok(plan) => plan,
            Err(err) => {
                self.show_error(format!(
                    "Не удалось подготовить PDF для печати:\n{}",
                    err.message
                ));
                return;
            }
        };
        let temp_dir = match tempfile::Builder::new().prefix("page2bit-print-").tempdir() {
            Ok(dir) => dir,
            Err(err) => {
                self.show_error(format!(
                    "Не удалось создать временный каталог для печати:\n{err}"
                ));
                return;
            }
        };
        let out = temp_dir.path().join("print.pdf");
        let request_id = self.alloc_request_id();
        self.pending_prints
            .insert(request_id, PrintRequest { temp_dir });
        self.worker.send(WorkerCommand::WritePdf {
            plan,
            out,
            request_id,
        });
        self.notice = Some("Подготовка печати…".to_string());
    }

    fn handle_print_written(
        &mut self,
        out: &Path,
        result: Result<(), String>,
        temp_dir: tempfile::TempDir,
    ) {
        match result {
            Ok(()) => match page2bit_platform::print::print_pdf(out) {
                Ok(()) => self.notice = Some("Документ отправлен на печать".to_string()),
                Err(message) => {
                    self.show_error(format!("Не удалось напечатать документ:\n{message}"))
                }
            },
            Err(message) => {
                self.show_error(format!("Не удалось подготовить PDF для печати:\n{message}"))
            }
        }
        // The temporary PDF must stay alive until the print call returned.
        drop(temp_dir);
    }

    fn trigger_convert(&mut self, format: TargetFormat) {
        self.trigger_convert_scope(format, false);
    }

    fn trigger_convert_whole_document(&mut self, format: TargetFormat) {
        self.trigger_convert_scope(format, true);
    }

    fn trigger_convert_scope(&mut self, format: TargetFormat, whole_document: bool) {
        if self.background_modal_open() {
            self.notice = Some("Дождитесь завершения текущей операции".to_string());
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.loading_probe.is_some() || tab.session.page_count() == 0 {
            return;
        }
        let count = tab.session.page_count();
        let indices = if whole_document {
            (0..count).collect()
        } else {
            tab.selection.selected_or_all(count)
        };
        let base = text_export_base_name(tab);
        let default_name = format!("{base}.{}", format.extension());
        let Some(path) = ask_convert_save_path(format, &default_name) else {
            return;
        };
        if whole_document {
            self.start_whole_document_conversion(format, path);
        } else {
            let tab_id = tab.id;
            self.start_conversion_indices(tab_id, indices, format, path, false);
        }
    }

    /// Start converting every page of the active tab (all `0..page_count`
    /// indices), independent of the current page selection.
    fn start_whole_document_conversion(&mut self, format: TargetFormat, target: PathBuf) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.loading_probe.is_some() || tab.session.page_count() == 0 {
            return;
        }
        let tab_id = tab.id;
        let count = tab.session.page_count();
        self.start_conversion_indices(tab_id, (0..count).collect(), format, target, false);
    }

    fn start_conversion_indices(
        &mut self,
        tab_id: u64,
        indices: Vec<usize>,
        format: TargetFormat,
        target: PathBuf,
        assume_installed: bool,
    ) {
        let Some(index) = self.find_tab_index(tab_id) else {
            return;
        };
        let count = self.tabs[index].session.page_count();
        let mut indices: Vec<usize> = indices.into_iter().filter(|&i| i < count).collect();
        indices.sort_unstable();
        indices.dedup();
        if indices.is_empty() {
            return;
        }
        let all_have_ocr = indices
            .iter()
            .all(|&i| self.tabs[index].session.ocr_for_page_index(i).is_some());
        if choose_conversion_source(all_have_ocr) == ConversionSource::CachedOcr {
            let Some(document) = self.tabs[index].session.ocr_document(&indices) else {
                self.show_error("Не удалось собрать документ из OCR".to_string());
                return;
            };
            let id = self.alloc_job_id();
            let label = conversion_job_label(&indices, self.tabs[index].session.page_count());
            let job = match spawn_cached_conversion(id, label, format, target, document) {
                Ok(job) => job,
                Err(message) => {
                    self.show_error(format!("Не удалось создать задачу конвертации:\n{message}"));
                    return;
                }
            };
            self.conversion_jobs.push(job);
            self.notice = Some(format!("Конвертация в {}…", format.label()));
            return;
        }
        if !assume_installed {
            let status = unidoc_status();
            self.unidoc_status = status.clone();
            if !status.installed {
                let page_ids: Vec<PageId> = indices
                    .iter()
                    .map(|&i| self.tabs[index].session.pages()[i].id)
                    .collect();
                self.open_install_prompt(Some(PendingAfterInstall::Convert {
                    tab_id,
                    page_ids,
                    format,
                    target,
                }));
                return;
            }
        }
        let page_ids: Vec<PageId> = indices
            .iter()
            .map(|&i| self.tabs[index].session.pages()[i].id)
            .collect();
        self.begin_child_conversion(tab_id, page_ids, format, target);
    }

    fn begin_child_conversion(
        &mut self,
        tab_id: u64,
        page_ids: Vec<PageId>,
        format: TargetFormat,
        target: PathBuf,
    ) {
        let Some(index) = self.find_tab_index(tab_id) else {
            return;
        };
        let prepared = {
            let tab = &self.tabs[index];
            let indices: Vec<usize> = page_ids
                .iter()
                .filter_map(|id| tab.session.pages().iter().position(|page| page.id == *id))
                .collect();
            if indices.is_empty() {
                Err("Не удалось конвертировать: страницы были изменены".to_string())
            } else {
                match save_plan(&tab.session, Some(&indices)) {
                    Ok(plan) => Ok((indices, plan, tab.session.page_count())),
                    Err(err) => Err(format!(
                        "Не удалось подготовить PDF для конвертации:\n{}",
                        err.message
                    )),
                }
            }
        };
        let (indices, plan, total_pages) = match prepared {
            Ok(value) => value,
            Err(message) => {
                self.show_error(message);
                return;
            }
        };
        let id = self.alloc_job_id();
        let label = conversion_job_label(&indices, total_pages);
        let cancel = Arc::new(AtomicBool::new(false));
        let job = match ConversionJob::new_preparing(id, label, format, target, cancel) {
            Ok(job) => job,
            Err(message) => {
                self.show_error(format!("Не удалось создать задачу конвертации:\n{message}"));
                return;
            }
        };
        let subset = job.temp_dir.path().join("subset.pdf");
        self.conversion_jobs.push(job);
        let request_id = self.alloc_request_id();
        self.pending_writes.insert(
            request_id,
            PendingWrite {
                tab_id,
                kind: WriteKind::JobSubset { job_id: id },
            },
        );
        self.worker.send(WorkerCommand::WritePdf {
            plan,
            out: subset,
            request_id,
        });
        self.notice = Some(format!("Подготовка конвертации в {}…", format.label()));
    }

    /// Whether an output path is already reserved by an active conversion job
    /// or a pending post-install request (so concurrent ConvertTo requests get
    /// distinct targets).
    fn target_reserved(&self, path: &Path) -> bool {
        if self
            .conversion_jobs
            .iter()
            .any(|job| job.is_active() && same_file_path(&job.target, path))
        {
            return true;
        }
        self.install_modal
            .as_ref()
            .and_then(|modal| modal.pending.as_ref())
            .is_some_and(|pending| match pending {
                PendingAfterInstall::Convert { target, .. }
                | PendingAfterInstall::ConvertFile { target, .. } => same_file_path(target, path),
                _ => false,
            })
    }

    /// Start a whole-file conversion requested by `--convert-to`, the context
    /// menu or another instance. Output goes next to the source via
    /// [`unique_output_path`]; a missing UniDoc pack opens the explicit install
    /// prompt and resumes only after the user clicks «Продолжить».
    fn start_convert_request(&mut self, request: ConvertRequest) {
        if self.install_modal.is_some() {
            self.notice = Some("Дождитесь завершения текущей операции".to_string());
            return;
        }
        let ConvertRequest { format, path } = request;
        if !path.is_file() {
            self.show_error(format!(
                "Не удалось конвертировать: файл не найден или не является обычным файлом:\n{}",
                path.display()
            ));
            return;
        }
        let target =
            unique_output_path_avoiding(&path, format, |candidate| self.target_reserved(candidate));
        let status = unidoc_status();
        self.unidoc_status = status.clone();
        if !status.installed {
            self.open_install_prompt(Some(PendingAfterInstall::ConvertFile {
                format,
                path,
                target,
            }));
            return;
        }
        self.begin_external_conversion(format, path, target);
    }

    /// Enqueue a child-process conversion of an external source file (not a
    /// tab subset) into `target`, shown in the shared conversion modal.
    fn begin_external_conversion(&mut self, format: TargetFormat, path: PathBuf, target: PathBuf) {
        if !path.is_file() {
            self.show_error(format!(
                "Не удалось конвертировать: файл не найден или не является обычным файлом:\n{}",
                path.display()
            ));
            return;
        }
        let id = self.alloc_job_id();
        let label = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| path.display().to_string());
        let cancel = Arc::new(AtomicBool::new(false));
        let job = match ConversionJob::new_preparing(id, label, format, target, cancel) {
            Ok(job) => job,
            Err(message) => {
                self.show_error(format!("Не удалось создать задачу конвертации:\n{message}"));
                return;
            }
        };
        let job = job.start_child_process(Self::child_program(), path);
        self.conversion_jobs.push(job);
        self.notice = Some(format!("Конвертация в {}…", format.label()));
    }

    /// Apply requests delivered by the single-instance server thread.
    fn poll_instance_requests(&mut self, ctx: &Context) {
        let Some(receiver) = &self.instance_requests else {
            return;
        };
        let mut requests = Vec::new();
        while let Ok(request) = receiver.try_recv() {
            requests.push(request);
        }
        for request in requests {
            match request {
                InstanceRequest::Open { files } => {
                    for path in files {
                        self.open_path(path);
                    }
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                InstanceRequest::ConvertTo { format, path } => {
                    match convert_request_from_instance(&format, path) {
                        Ok(request) => self.start_convert_request(request),
                        Err(message) => {
                            self.show_error(format!("Не удалось начать конвертацию:\n{message}"))
                        }
                    }
                }
                InstanceRequest::Activate => {
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
            }
        }
    }

    fn poll_jobs(&mut self) {
        for job in &mut self.conversion_jobs {
            job.poll();
        }
    }

    fn start_install(&mut self) {
        let pending = self
            .install_modal
            .as_ref()
            .and_then(|modal| modal.pending.clone());
        let (sender, receiver) = mpsc::channel();
        let progress_sender = sender.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_cancel = Arc::clone(&cancel);
        let spawned = thread::Builder::new()
            .name("page2bit-unidoc-install".to_string())
            .spawn(move || {
                let mut progress = |value: &serde_json::Value| {
                    let (fraction, stage) = map_install_progress(value);
                    let _ = progress_sender.send(InstallUpdate::Progress { fraction, stage });
                };
                let result = install_unidoc_pack_cancellable(Some(&mut progress), &thread_cancel)
                    .map_err(|err| err.message);
                let _ = sender.send(InstallUpdate::Finished(result));
            });
        match spawned {
            Ok(handle) => {
                self.install_modal = Some(InstallModal {
                    phase: InstallPhase::Installing {
                        fraction: 0.0,
                        stage: "Подготовка…".to_string(),
                    },
                    updates: Some(receiver),
                    pending,
                    cancel: Some(cancel),
                    thread: Some(handle),
                });
            }
            Err(err) => {
                if let Some(modal) = self.install_modal.as_mut() {
                    modal.phase =
                        InstallPhase::Failed(format!("не удалось запустить установку: {err}"));
                }
            }
        }
    }

    fn poll_install_modal(&mut self) {
        let mut finished: Option<Result<UnidocStatus, String>> = None;
        if let Some(modal) = self.install_modal.as_mut() {
            if let Some(receiver) = &modal.updates {
                while let Ok(update) = receiver.try_recv() {
                    match update {
                        InstallUpdate::Progress { fraction, stage } => {
                            modal.phase = InstallPhase::Installing {
                                fraction: if fraction.is_finite() {
                                    fraction.clamp(0.0, 1.0)
                                } else {
                                    0.0
                                },
                                stage,
                            };
                        }
                        InstallUpdate::Finished(result) => finished = Some(result),
                    }
                }
            }
        }
        let Some(result) = finished else {
            return;
        };
        if let Some(modal) = self.install_modal.as_mut() {
            modal.updates = None;
            modal.cancel = None;
            if let Some(handle) = modal.thread.take() {
                join_thread_with_timeout(handle, Duration::from_secs(1));
            }
            match result {
                Ok(status) => {
                    self.unidoc_status = status;
                    modal.phase = InstallPhase::Installed;
                }
                Err(message) => {
                    modal.phase = InstallPhase::Failed(message);
                }
            }
        }
    }

    fn resume_pending_after_install(&mut self, pending: PendingAfterInstall) {
        match pending {
            PendingAfterInstall::Recognize { tab_id, page_ids } => {
                self.begin_recognize(tab_id, page_ids)
            }
            PendingAfterInstall::Convert {
                tab_id,
                page_ids,
                format,
                target,
            } => self.begin_child_conversion(tab_id, page_ids, format, target),
            PendingAfterInstall::ConvertFile {
                format,
                path,
                target,
            } => self.begin_external_conversion(format, path, target),
            PendingAfterInstall::RegionOcr {
                tab_id,
                page_index,
                page_id,
                rect_display_pt,
                dpi,
            } => self.begin_region_ocr(tab_id, page_index, page_id, rect_display_pt, dpi),
        }
    }

    fn poll_background(&mut self) {
        self.poll_jobs();
        self.poll_ocr_action();
        self.poll_region_ocr_action();
        self.poll_install_modal();
    }

    fn delete_selected(&mut self) {
        if self.reject_edit_while_saving() {
            return;
        }
        let outcome: Result<Option<usize>, String> = (|| {
            let Some(tab) = self.tabs.get_mut(self.active) else {
                return Ok(None);
            };
            if tab.loading_probe.is_some() {
                return Ok(None);
            }
            let count = tab.session.page_count();
            let indices: Vec<usize> = tab
                .selection
                .selected()
                .iter()
                .copied()
                .filter(|&index| index < count)
                .collect();
            if indices.is_empty() {
                return Ok(None);
            }
            let removed_ids: Vec<PageId> = indices
                .iter()
                .filter_map(|&index| tab.session.pages().get(index).map(|page| page.id))
                .collect();
            let old_current = tab.view.current_page;
            let removed = tab.session.delete(&indices).map_err(|err| err.message)?;
            if removed == 0 {
                return Ok(None);
            }
            tab.clear_page_cache(&removed_ids);
            tab.clear_text_interaction(true);
            let new_count = tab.session.page_count();
            tab.selection.after_delete(new_count);
            let removed_before = indices.iter().filter(|&&index| index < old_current).count();
            let adjusted = old_current.saturating_sub(removed_before);
            tab.view.current_page = if new_count == 0 {
                0
            } else {
                adjusted.min(new_count - 1)
            };
            tab.page_goto = if new_count == 0 {
                None
            } else {
                Some(tab.view.current_page)
            };
            tab.invalidate();
            Ok(Some(removed))
        })();
        match outcome {
            Ok(Some(removed)) => {
                let tab_id = self.tabs.get(self.active).map(|tab| tab.id);
                if let Some(tab_id) = tab_id {
                    self.clear_text_app_state_for_tab(tab_id);
                }
                self.notice = Some(format!("Удалено страниц: {removed}"))
            }
            Ok(None) => {}
            Err(message) => self.show_error(format!("Не удалось удалить страницы:\n{message}")),
        }
    }

    fn rotate_selected_pages(&mut self, delta: i32) {
        if self.reject_edit_while_saving() {
            return;
        }
        let outcome: Result<Option<usize>, String> = (|| {
            let Some(tab) = self.tabs.get_mut(self.active) else {
                return Ok(None);
            };
            if tab.loading_probe.is_some() {
                return Ok(None);
            }
            let count = tab.session.page_count();
            let indices: Vec<usize> = tab
                .selection
                .selected()
                .iter()
                .copied()
                .filter(|&index| index < count)
                .collect();
            if indices.is_empty() {
                return Ok(None);
            }
            let rotated_ids: Vec<PageId> = indices
                .iter()
                .filter_map(|&index| tab.session.pages().get(index).map(|page| page.id))
                .collect();
            tab.session
                .rotate(&indices, delta)
                .map_err(|err| err.message)?;
            // Textures and thumbnails are keyed by page id + rotation: drop the
            // old rotation's entries so they do not linger until LRU eviction.
            tab.clear_page_cache(&rotated_ids);
            tab.clear_text_interaction(true);
            tab.invalidate();
            Ok(Some(indices.len()))
        })();
        match outcome {
            Ok(Some(rotated)) => {
                let tab_id = self.tabs.get(self.active).map(|tab| tab.id);
                if let Some(tab_id) = tab_id {
                    self.clear_text_app_state_for_tab(tab_id);
                }
                self.notice = Some(format!("Повёрнуто страниц: {rotated}"))
            }
            Ok(None) => {}
            Err(message) => self.show_error(format!("Не удалось повернуть страницы:\n{message}")),
        }
    }

    fn duplicate_selected(&mut self) {
        if self.reject_edit_while_saving() {
            return;
        }
        let outcome: Result<Option<usize>, String> = (|| {
            let Some(tab) = self.tabs.get_mut(self.active) else {
                return Ok(None);
            };
            if tab.loading_probe.is_some() {
                return Ok(None);
            }
            let count = tab.session.page_count();
            let indices: Vec<usize> = tab
                .selection
                .selected()
                .iter()
                .copied()
                .filter(|&index| index < count)
                .collect();
            if indices.is_empty() {
                return Ok(None);
            }
            tab.session.duplicate(&indices).map_err(|err| err.message)?;
            let new_count = tab.session.page_count();
            // PageSet::duplicate inserts each copy right after its original;
            // with sorted selected indices s_k the copy of s_k lands at
            // s_k + k + 1. Select the new copies so a repeat duplicates them.
            let duplicates: Vec<usize> = indices
                .iter()
                .enumerate()
                .map(|(offset, &index)| index + 1 + offset)
                .filter(|&index| index < new_count)
                .collect();
            tab.selection.clear();
            if let Some(&first) = duplicates.first() {
                tab.selection.click(first, false, false);
                for &index in &duplicates[1..] {
                    tab.selection.click(index, true, false);
                }
            }
            tab.clear_text_interaction(true);
            tab.invalidate();
            Ok(Some(duplicates.len()))
        })();
        match outcome {
            Ok(Some(duplicated)) => {
                let tab_id = self.tabs.get(self.active).map(|tab| tab.id);
                if let Some(tab_id) = tab_id {
                    self.clear_text_app_state_for_tab(tab_id);
                }
                self.notice = Some(format!("Дублировано страниц: {duplicated}"))
            }
            Ok(None) => {}
            Err(message) => self.show_error(format!("Не удалось дублировать страницы:\n{message}")),
        }
    }

    /// Undo (`redo == false`) or redo (`redo == true`) the active session.
    /// Selection is cleared; page textures whose page disappeared or changed
    /// rotation are invalidated; surviving textures remain cached.
    fn history_step(&mut self, redo: bool) {
        if self.reject_edit_while_saving() {
            return;
        }
        let changed = (|| {
            let Some(tab) = self.tabs.get_mut(self.active) else {
                return false;
            };
            if tab.loading_probe.is_some() {
                return false;
            }
            let before: Vec<(PageId, i32)> = tab
                .session
                .pages()
                .iter()
                .map(|page| (page.id, page.rotation.rem_euclid(360)))
                .collect();
            let changed = if redo {
                tab.session.redo()
            } else {
                tab.session.undo()
            };
            if !changed {
                return false;
            }
            let after: HashMap<PageId, i32> = tab
                .session
                .pages()
                .iter()
                .map(|page| (page.id, page.rotation.rem_euclid(360)))
                .collect();
            let stale: Vec<PageId> = before
                .iter()
                .filter(|(id, rotation)| after.get(id) != Some(rotation))
                .map(|(id, _)| *id)
                .collect();
            tab.clear_page_cache(&stale);
            tab.clear_text_interaction(true);
            tab.selection.clear();
            let count = tab.session.page_count();
            tab.view.current_page = if count == 0 {
                0
            } else {
                tab.view.current_page.min(count - 1)
            };
            tab.page_goto = if count == 0 {
                None
            } else {
                Some(tab.view.current_page)
            };
            tab.invalidate();
            true
        })();
        if changed {
            let tab_id = self.tabs.get(self.active).map(|tab| tab.id);
            if let Some(tab_id) = tab_id {
                self.clear_text_app_state_for_tab(tab_id);
            }
            self.notice = None;
        }
    }

    fn move_selected_page(&mut self, from: usize, to: usize) {
        if self.reject_edit_while_saving() {
            return;
        }
        let outcome: Result<(), String> = (|| {
            let Some(tab) = self.tabs.get_mut(self.active) else {
                return Ok(());
            };
            if tab.loading_probe.is_some() {
                return Ok(());
            }
            let count = tab.session.page_count();
            if count == 0 || from >= count || to >= count || from == to {
                return Ok(());
            }
            tab.session.move_page(from, to).map_err(|err| err.message)?;
            tab.selection.after_move(from, to);
            tab.clear_text_interaction(true);
            let old_current = tab.view.current_page.min(count - 1);
            tab.view.current_page = moved_index(from, to, old_current);
            tab.invalidate();
            Ok(())
        })();
        match outcome {
            Ok(()) => {
                let tab_id = self.tabs.get(self.active).map(|tab| tab.id);
                if let Some(tab_id) = tab_id {
                    self.clear_text_app_state_for_tab(tab_id);
                }
            }
            Err(message) => {
                self.show_error(format!("Не удалось переместить страницу:\n{message}"));
            }
        }
    }

    fn save_active(&mut self, save_as: bool) {
        let index = self.active;
        if index >= self.tabs.len() {
            return;
        }
        if self.tabs[index].loading_probe.is_some() {
            return;
        }
        let tab_id = self.tabs[index].id;
        if self.saving_in_flight(tab_id) {
            return;
        }
        if self.tabs[index].session.page_count() == 0 {
            self.show_error("Нечего сохранять: в документе нет страниц".to_string());
            return;
        }
        // Save over the existing path only when it is a PDF; an opened image
        // tab must never have its original PNG/JPEG overwritten with PDF bytes.
        let existing_pdf_path = if save_as {
            None
        } else {
            self.tabs[index]
                .path
                .clone()
                .filter(|path| is_pdf_path(path))
        };
        let path = match existing_pdf_path {
            Some(path) => path,
            None => {
                let default_name = default_save_name(&self.tabs[index]);
                match ask_save_path("Сохранить PDF", &default_name) {
                    Some(path) => path,
                    None => return,
                }
            }
        };
        self.start_save_to(tab_id, path);
    }

    /// Build a SavePlan and send `WritePdf` for `tab_id` at `path`. Returns
    /// `false` (after showing an error modal where appropriate) when nothing
    /// was sent. Used by Save/Save As and by the close-confirmation flow.
    fn start_save_to(&mut self, tab_id: u64, path: PathBuf) -> bool {
        let Some(index) = self.find_tab_index(tab_id) else {
            return false;
        };
        if self.saving_in_flight(tab_id) {
            return false;
        }
        let tab = &self.tabs[index];
        if tab.loading_probe.is_some() {
            return false;
        }
        if tab.session.page_count() == 0 {
            self.show_error("Нечего сохранять: в документе нет страниц".to_string());
            return false;
        }
        let plan = match save_plan(&tab.session, None) {
            Ok(plan) => plan,
            Err(err) => {
                self.show_error(format!("Не удалось сохранить PDF:\n{}", err.message));
                return false;
            }
        };
        self.send_write(tab_id, WriteKind::Save { path: path.clone() }, plan, path);
        true
    }

    fn send_write(&mut self, tab_id: u64, kind: WriteKind, plan: SavePlan, out: PathBuf) -> u64 {
        let request_id = self.alloc_request_id();
        self.worker.send(WorkerCommand::WritePdf {
            plan,
            out,
            request_id,
        });
        self.pending_writes
            .insert(request_id, PendingWrite { tab_id, kind });
        self.notice = Some("Сохранение PDF…".to_string());
        request_id
    }

    fn extract_selected(&mut self) {
        let index = self.active;
        if index >= self.tabs.len() {
            return;
        }
        if self.tabs[index].loading_probe.is_some() {
            return;
        }
        let tab_id = self.tabs[index].id;
        let count = self.tabs[index].session.page_count();
        let selected: Vec<usize> = self.tabs[index]
            .selection
            .selected()
            .iter()
            .copied()
            .filter(|&page| page < count)
            .collect();
        if selected.is_empty() {
            self.notice = Some("Выделите страницы для извлечения".to_string());
            return;
        }
        let subset = match self.tabs[index].session.extract(&selected) {
            Ok(subset) => subset,
            Err(err) => {
                self.show_error(format!("Не удалось извлечь страницы:\n{}", err.message));
                return;
            }
        };
        let plan = match save_plan(&subset, None) {
            Ok(plan) => plan,
            Err(err) => {
                self.show_error(format!("Не удалось извлечь страницы:\n{}", err.message));
                return;
            }
        };
        let default_name = default_extract_name(&self.tabs[index]);
        let Some(path) = ask_save_path("Извлечь страницы в PDF", &default_name)
        else {
            return;
        };
        self.send_write(tab_id, WriteKind::Extract, plan, path);
    }

    fn open_insert_dialog(&mut self, mode: FileInsertMode) {
        if self.reject_edit_while_saving() {
            return;
        }
        let index = self.active;
        if index >= self.tabs.len() {
            return;
        }
        if self.tabs[index].loading_probe.is_some() {
            return;
        }
        let tab_id = self.tabs[index].id;
        let title = match mode {
            FileInsertMode::InsertAfterSelection => "Вставить PDF или изображения",
            FileInsertMode::Append => "Добавить PDF или изображения",
        };
        let files = rfd::FileDialog::new()
            .set_title(title)
            .add_filter("PDF и изображения", &INPUT_EXTENSIONS)
            .add_filter("PDF", &PDF_EXTENSIONS)
            .add_filter("Изображения", &IMAGE_EXTENSIONS)
            .pick_files();
        if let Some(paths) = files {
            self.queue_insert_files(tab_id, mode, paths);
        }
    }

    /// Queue files to be probed sequentially via the worker and inserted into
    /// `tab_id`. Files are processed in the chosen order.
    fn queue_insert_files(&mut self, tab_id: u64, mode: FileInsertMode, paths: Vec<PathBuf>) {
        let paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| !path.as_os_str().is_empty())
            .collect();
        if paths.is_empty() || self.find_tab_index(tab_id).is_none() {
            return;
        }
        self.insert_batches.push(InsertBatch {
            tab_id,
            mode,
            remaining: paths.into_iter().collect(),
            request_id: None,
        });
        self.pump_insert_batches();
    }

    fn pump_insert_batches(&mut self) {
        let mut index = 0;
        while index < self.insert_batches.len() {
            if self.insert_batches[index].request_id.is_some() {
                index += 1;
                continue;
            }
            let tab_id = self.insert_batches[index].tab_id;
            let Some(tab_index) = self.find_tab_index(tab_id) else {
                self.insert_batches.remove(index);
                continue;
            };
            // Wait while the tab is loading/reloading or saving (or a
            // save-all-and-close is pending): an insert must not race an
            // in-flight save plan, a source reload or the pending close.
            if self.tabs[tab_index].loading_probe.is_some()
                || self.saving_in_flight(tab_id)
                || self.close_window_after_saves
            {
                index += 1;
                continue;
            }
            let Some(path) = self.insert_batches[index].remaining.pop_front() else {
                self.insert_batches.remove(index);
                continue;
            };
            let mode = self.insert_batches[index].mode;
            let request_id = self.alloc_request_id();
            self.insert_batches[index].request_id = Some(request_id);
            self.pending_inserts
                .insert(request_id, PendingInsert { tab_id, mode });
            self.worker
                .send(WorkerCommand::ProbeSource { path, request_id });
            index += 1;
        }
    }

    fn on_insert_probed(
        &mut self,
        request_id: u64,
        pending: PendingInsert,
        path: PathBuf,
        result: Result<SourceInfo, String>,
    ) {
        let Some(batch_index) = self
            .insert_batches
            .iter()
            .position(|batch| batch.request_id == Some(request_id))
        else {
            return;
        };
        self.insert_batches[batch_index].request_id = None;
        match result {
            Err(message) => {
                self.insert_batches[batch_index].remaining.clear();
                self.show_error(format!(
                    "Не удалось открыть файл {}:\n{message}",
                    path.display()
                ));
            }
            Ok(info) => {
                let tab_index = self.find_tab_index(pending.tab_id);
                let tab_busy = tab_index.is_some_and(|index| {
                    self.tabs[index].loading_probe.is_some()
                        || self.saving_in_flight(pending.tab_id)
                        || self.close_window_after_saves
                });
                if tab_index.is_none() {
                    self.insert_batches[batch_index].remaining.clear();
                } else if tab_busy {
                    // The tab is mid-save or mid-reload: retry this file once
                    // the save/reload completes instead of mutating the
                    // session under an in-flight save plan.
                    self.insert_batches[batch_index].remaining.push_front(path);
                } else {
                    let outcome: Result<Option<usize>, String> = (|| {
                        let Some(tab_index) = self.find_tab_index(pending.tab_id) else {
                            return Ok(None);
                        };
                        let tab = &mut self.tabs[tab_index];
                        let count = tab.session.page_count();
                        let at = match pending.mode {
                            FileInsertMode::Append => None,
                            FileInsertMode::InsertAfterSelection => {
                                let last_selected = tab
                                    .selection
                                    .selected()
                                    .iter()
                                    .copied()
                                    .filter(|&index| index < count)
                                    .max();
                                last_selected.map(|last| (last + 1).min(count))
                            }
                        };
                        let source_id = tab.session.add_source(info);
                        let indices = match tab.session.insert_source(source_id, None, at) {
                            Ok(indices) => indices,
                            Err(err) => {
                                return Err(format!(
                                    "Не удалось вставить файл {}:\n{}",
                                    path.display(),
                                    err.message
                                ));
                            }
                        };
                        if indices.is_empty() {
                            return Ok(None);
                        }
                        let first = indices[0];
                        let last = *indices.last().unwrap_or(&first);
                        tab.selection.clear();
                        tab.selection.click(first, false, false);
                        if last > first {
                            tab.selection.click(last, false, true);
                        }
                        tab.page_goto = Some(first);
                        tab.view.current_page = first;
                        tab.clear_text_interaction(true);
                        tab.invalidate();
                        Ok(Some(indices.len()))
                    })();
                    match outcome {
                        Ok(Some(inserted)) => {
                            self.clear_text_app_state_for_tab(pending.tab_id);
                            self.notice = Some(format!("Добавлено страниц: {inserted}"));
                        }
                        Ok(None) => {}
                        Err(message) => {
                            self.insert_batches[batch_index].remaining.clear();
                            self.show_error(message);
                        }
                    }
                }
            }
        }
        self.pump_insert_batches();
    }

    /// Reload referencing tabs after `path` was rewritten. Dirty referencing
    /// tabs are never reloaded silently (that would discard unsaved edits);
    /// their titles are returned so the caller can inform the user.
    fn reload_tabs_referencing(&mut self, path: &Path) -> Vec<String> {
        let mut tab_ids: Vec<u64> = Vec::new();
        let mut skipped_dirty: Vec<String> = Vec::new();
        for tab in &self.tabs {
            if tab
                .source_paths()
                .iter()
                .any(|source| same_file_path(source, path))
            {
                if tab.session.dirty() {
                    skipped_dirty.push(tab.title.clone());
                } else {
                    tab_ids.push(tab.id);
                }
            }
        }
        for tab_id in tab_ids {
            let request_id = self.alloc_request_id();
            if let Some(index) = self.find_tab_index(tab_id) {
                let tab = &mut self.tabs[index];
                tab.loading_probe = Some(request_id);
                tab.invalidate();
            }
            self.pending_reloads.insert(
                request_id,
                ReloadProbe {
                    tab_id,
                    path: path.to_path_buf(),
                },
            );
            self.worker.send(WorkerCommand::ProbeSource {
                path: path.to_path_buf(),
                request_id,
            });
        }
        skipped_dirty
    }

    fn on_reload_probed(
        &mut self,
        reload: ReloadProbe,
        path: PathBuf,
        result: Result<SourceInfo, String>,
    ) {
        let Some(index) = self.find_tab_index(reload.tab_id) else {
            self.pump_insert_batches();
            return;
        };
        match result {
            Ok(info) => {
                let outcome = self.tabs[index].replace_with_saved_source(info, reload.path.clone());
                match outcome {
                    Ok(()) => {
                        self.clear_text_app_state_for_tab(reload.tab_id);
                        self.notice = Some(format!("Сохранено: {}", reload.path.display()));
                    }
                    Err(message) => {
                        self.tabs[index].loading_probe = None;
                        self.show_error(format!(
                            "Не удалось переоткрыть файл {}:\n{message}",
                            path.display()
                        ));
                    }
                }
            }
            Err(message) => {
                self.tabs[index].loading_probe = None;
                self.show_error(format!(
                    "Не удалось переоткрыть файл {} после сохранения:\n{message}",
                    path.display()
                ));
            }
        }
        self.pump_insert_batches();
    }

    fn on_pdf_written(
        &mut self,
        ctx: &Context,
        request_id: u64,
        out: PathBuf,
        result: Result<(), String>,
    ) {
        let Some(pending) = self.pending_writes.remove(&request_id) else {
            return;
        };
        match pending.kind {
            WriteKind::Extract => match result {
                Ok(()) => {
                    self.notice = Some(format!("Страницы сохранены: {}", out.display()));
                    // Extract normally writes a new file; if the user chose a
                    // path that is also a session source, keep clean sessions
                    // consistent by reloading them from the new contents while
                    // never discarding edits in dirty tabs.
                    let skipped = self.reload_tabs_referencing(&out);
                    if !skipped.is_empty() {
                        self.show_error(format!(
                            "Файл записан: {}\nВкладки с несохранёнными изменениями не перезагружены (их правки сохранены относительно старой версии файла):\n{}",
                            out.display(),
                            skipped
                                .iter()
                                .map(|title| format!("• {title}"))
                                .collect::<Vec<_>>()
                                .join("\n")
                        ));
                    }
                }
                Err(message) => {
                    self.show_error(format!(
                        "Не удалось сохранить PDF {}:\n{message}",
                        out.display()
                    ));
                }
            },
            WriteKind::Save { path } => match result {
                Err(message) => {
                    let was_closing = self.close_after_save.remove(&pending.tab_id);
                    if was_closing && self.close_window_after_saves {
                        self.close_window_after_saves = false;
                        self.close_after_save.clear();
                    }
                    self.show_error(format!(
                        "Не удалось сохранить PDF {}:\n{message}",
                        path.display()
                    ));
                }
                Ok(()) => {
                    let closing = self.close_after_save.remove(&pending.tab_id);
                    if let Some(index) = self.find_tab_index(pending.tab_id) {
                        let tab = &mut self.tabs[index];
                        tab.session.mark_clean();
                        tab.path = Some(path.clone());
                        tab.title = file_title(&path);
                    }
                    self.notice = Some(format!("Сохранено: {}", path.display()));
                    if closing {
                        if self.close_window_after_saves {
                            if self.close_after_save.is_empty() {
                                self.close_window_after_saves = false;
                                if self.dirty_tab_ids().is_empty() {
                                    self.shutdown_background_tasks();
                                    self.close_all_tabs();
                                    ctx.send_viewport_cmd(ViewportCommand::Close);
                                } else {
                                    // A tab changed after the save-all started:
                                    // abort the window close instead of dropping
                                    // that edit silently.
                                    self.show_error(
                                        "Закрытие окна отменено: появились новые несохранённые изменения"
                                            .to_string(),
                                    );
                                }
                            }
                        } else {
                            self.close_tab_by_id(pending.tab_id);
                        }
                    } else {
                        // Overwriting a file that this (or another) tab uses
                        // as a source invalidates old page references, so
                        // rebuild clean referencing tabs from the freshly
                        // written PDF. Dirty referencing tabs keep their
                        // unsaved edits and are never reloaded silently.
                        let skipped = self.reload_tabs_referencing(&path);
                        if !skipped.is_empty() {
                            self.show_error(format!(
                                "Файл сохранён: {}\nВкладки с несохранёнными изменениями не перезагружены (их правки сохранены относительно старой версии файла):\n{}\nСохраните их как новый файл (Ctrl+Shift+S).",
                                path.display(),
                                skipped
                                    .iter()
                                    .map(|title| format!("• {title}"))
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            ));
                        }
                    }
                }
            },
            WriteKind::OcrSubset => match result {
                Ok(()) => self.start_ocr_child(),
                Err(message) => {
                    let cancelled = self
                        .ocr_action
                        .as_ref()
                        .is_some_and(|action| action.cancel.load(Ordering::SeqCst));
                    self.ocr_action = None;
                    if cancelled {
                        self.notice = Some("Распознавание отменено".to_string());
                    } else {
                        self.show_error(format!(
                            "Не удалось подготовить PDF для распознавания:\n{message}"
                        ));
                    }
                }
            },
            WriteKind::JobSubset { job_id } => match result {
                Ok(()) => {
                    let position = self.conversion_jobs.iter().position(|job| job.id == job_id);
                    if let Some(position) = position {
                        if self.conversion_jobs[position].cancel.load(Ordering::SeqCst) {
                            self.conversion_jobs[position].state = JobState::Cancelled;
                        } else {
                            let program = Self::child_program();
                            let job = self.conversion_jobs.remove(position);
                            let subset = job.temp_dir.path().join("subset.pdf");
                            let job = job.start_child_process(program, subset);
                            self.conversion_jobs.insert(position, job);
                        }
                    }
                }
                Err(message) => {
                    if let Some(job) = self.conversion_jobs.iter_mut().find(|job| job.id == job_id)
                    {
                        job.state = JobState::Failed(format!(
                            "Не удалось подготовить PDF для конвертации:\n{message}"
                        ));
                    }
                }
            },
        }
        // Resume Insert/Append batches that were queued while this save was
        // in flight (or during the reload that follows a save-over-source).
        self.pump_insert_batches();
    }

    /// Cancel every background OCR/conversion/install worker, wait bounded for
    /// their threads to kill child process trees, then drop owned temporary
    /// directories. Idempotent; called from every window-close path and from
    /// `on_exit`/`Drop` as a safety net.
    fn shutdown_background_tasks(&mut self) {
        if let Some(action) = self.ocr_action.as_ref() {
            action.cancel.store(true, Ordering::SeqCst);
        }
        if let Some(action) = self.region_ocr_action.as_ref() {
            action.cancel.store(true, Ordering::SeqCst);
        }
        for job in &self.conversion_jobs {
            job.request_cancel();
        }
        if let Some(modal) = self.install_modal.as_ref() {
            if let Some(cancel) = &modal.cancel {
                cancel.store(true, Ordering::SeqCst);
            }
        }
        if let Some(mut action) = self.ocr_action.take() {
            if let Some(handle) = action.thread.take() {
                join_thread_with_timeout(handle, BACKGROUND_SHUTDOWN_TIMEOUT);
            }
            drop(action);
        }
        if let Some(mut action) = self.region_ocr_action.take() {
            if let Some(handle) = action.thread.take() {
                join_thread_with_timeout(handle, BACKGROUND_SHUTDOWN_TIMEOUT);
            }
            drop(action);
        }
        for mut job in self.conversion_jobs.drain(..) {
            job.cancel_and_wait(BACKGROUND_SHUTDOWN_TIMEOUT);
            drop(job);
        }
        if let Some(mut modal) = self.install_modal.take() {
            if let Some(handle) = modal.thread.take() {
                join_thread_with_timeout(handle, BACKGROUND_SHUTDOWN_TIMEOUT);
            }
            drop(modal);
        }
        // Drop any temporary materialized print PDFs.
        self.pending_prints.clear();
    }

    fn request_close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || self.close_prompt.is_some() {
            return;
        }
        let tab = &self.tabs[index];
        if tab.loading_probe.is_none() && tab.session.dirty() {
            self.close_prompt = Some(ClosePrompt {
                target: CloseTarget::Tab(tab.id),
            });
        } else {
            self.close_tab(index);
        }
    }

    fn handle_window_close_request(&mut self, ctx: &Context, close_requested: bool) {
        if !close_requested {
            return;
        }
        if self.dirty_tab_ids().is_empty() {
            // Nothing unsaved: cancel/wait for background children, drop their
            // temporary directories, then let the window close.
            self.shutdown_background_tasks();
            return;
        }
        ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        let already_window = matches!(
            &self.close_prompt,
            Some(ClosePrompt {
                target: CloseTarget::Window
            })
        );
        if !already_window {
            self.close_prompt = Some(ClosePrompt {
                target: CloseTarget::Window,
            });
        }
    }

    fn confirm_close_prompt_save(&mut self) {
        let Some(prompt) = self.close_prompt.clone() else {
            return;
        };
        match prompt.target {
            CloseTarget::Tab(tab_id) => {
                let Some(index) = self.find_tab_index(tab_id) else {
                    self.close_prompt = None;
                    return;
                };
                self.close_prompt = None;
                if self.saving_in_flight(tab_id) {
                    // An explicit Ctrl+S is already running for this tab:
                    // close it as soon as that save succeeds.
                    self.close_after_save.insert(tab_id);
                    return;
                }
                let existing_pdf_path = self.tabs[index]
                    .path
                    .clone()
                    .filter(|path| is_pdf_path(path));
                let path = match existing_pdf_path {
                    Some(path) => path,
                    None => {
                        let default_name = default_save_name(&self.tabs[index]);
                        match ask_save_path("Сохранить PDF", &default_name) {
                            Some(path) => path,
                            None => {
                                // Cancelling Save As aborts the close.
                                return;
                            }
                        }
                    }
                };
                if self.start_save_to(tab_id, path) {
                    self.close_after_save.insert(tab_id);
                }
            }
            CloseTarget::Window => {
                let dirty_ids = self.dirty_tab_ids();
                if dirty_ids.is_empty() {
                    self.close_prompt = None;
                    return;
                }
                let mut targets: Vec<(u64, PathBuf)> = Vec::new();
                let mut waiting_existing: Vec<u64> = Vec::new();
                for tab_id in &dirty_ids {
                    if self.saving_in_flight(*tab_id) {
                        waiting_existing.push(*tab_id);
                        continue;
                    }
                    let Some(index) = self.find_tab_index(*tab_id) else {
                        continue;
                    };
                    let tab = &self.tabs[index];
                    if tab.loading_probe.is_some() || !tab.session.dirty() {
                        continue;
                    }
                    let existing_pdf_path = tab.path.clone().filter(|path| is_pdf_path(path));
                    let path = match existing_pdf_path {
                        Some(path) => path,
                        None => {
                            let default_name = default_save_name(tab);
                            match ask_save_path("Сохранить PDF", &default_name) {
                                Some(path) => path,
                                None => {
                                    // Cancelling any Save As aborts the whole close.
                                    self.close_prompt = None;
                                    return;
                                }
                            }
                        }
                    };
                    targets.push((*tab_id, path));
                }
                let mut writes: Vec<(u64, PathBuf, SavePlan)> = Vec::new();
                for (tab_id, path) in targets {
                    let Some(index) = self.find_tab_index(tab_id) else {
                        continue;
                    };
                    match save_plan(&self.tabs[index].session, None) {
                        Ok(plan) => writes.push((tab_id, path, plan)),
                        Err(err) => {
                            self.close_prompt = None;
                            self.show_error(format!(
                                "Не удалось сохранить PDF {}:\n{}",
                                path.display(),
                                err.message
                            ));
                            return;
                        }
                    }
                }
                self.close_prompt = None;
                self.close_window_after_saves = true;
                for tab_id in waiting_existing {
                    self.close_after_save.insert(tab_id);
                }
                for (tab_id, path, plan) in writes {
                    self.send_write(tab_id, WriteKind::Save { path: path.clone() }, plan, path);
                    self.close_after_save.insert(tab_id);
                }
                if self.close_after_save.is_empty() {
                    self.close_window_after_saves = false;
                }
            }
        }
    }

    fn confirm_close_prompt_discard(&mut self, ctx: &Context) {
        let Some(prompt) = self.close_prompt.take() else {
            return;
        };
        match prompt.target {
            CloseTarget::Tab(tab_id) => {
                self.close_tab_by_id(tab_id);
            }
            CloseTarget::Window => {
                self.close_window_after_saves = false;
                self.close_after_save.clear();
                self.shutdown_background_tasks();
                self.close_all_tabs();
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn confirm_close_prompt_cancel(&mut self) {
        self.close_prompt = None;
    }

    fn handle_events(&mut self, ctx: &Context) {
        let events = self.worker.poll();
        for event in events {
            match event {
                WorkerEvent::SourceProbed {
                    request_id,
                    path,
                    result,
                } => self.on_source_probed(request_id, path, result),
                WorkerEvent::PageRendered {
                    request_id,
                    generation,
                    page,
                    result,
                } => self.on_page_rendered(ctx, request_id, generation, page, result),
                WorkerEvent::ThumbnailRendered {
                    request_id,
                    page: _,
                    result,
                } => self.on_thumbnail_rendered(ctx, request_id, result),
                WorkerEvent::PdfWritten {
                    request_id,
                    out,
                    result,
                } => {
                    if let Some(request) = self.pending_prints.remove(&request_id) {
                        self.handle_print_written(&out, result, request.temp_dir);
                    } else {
                        self.on_pdf_written(ctx, request_id, out, result);
                    }
                }
                WorkerEvent::TextExtracted {
                    request_id,
                    page,
                    result,
                } => self.on_text_extracted(request_id, page, result),
                WorkerEvent::RegionRendered {
                    request_id, result, ..
                } => self.on_region_rendered(request_id, result),
                WorkerEvent::ImagesExported { request_id, result } => {
                    self.on_images_exported(request_id, result)
                }
            }
        }
    }

    fn on_source_probed(
        &mut self,
        request_id: u64,
        path: PathBuf,
        result: Result<SourceInfo, String>,
    ) {
        if let Some(reload) = self.pending_reloads.remove(&request_id) {
            self.on_reload_probed(reload, path, result);
            return;
        }
        if let Some(pending) = self.pending_inserts.remove(&request_id) {
            self.on_insert_probed(request_id, pending, path, result);
            return;
        }
        let Some(tab_id) = self.pending_probes.remove(&request_id) else {
            return;
        };
        let Some(index) = self.find_tab_index(tab_id) else {
            return;
        };
        // Only keep focus on the opened tab if it is still the active tab; a
        // late probe completion must not steal focus from a tab the user
        // switched to while the open was loading.
        let is_active_tab = self
            .tabs
            .get(self.active)
            .is_some_and(|tab| tab.id == tab_id);
        match result {
            Ok(info) => {
                let outcome = self.tabs[index].complete_probe(info);
                match outcome {
                    Ok(()) => {
                        if let Some(tab) = self.tabs.get_mut(index) {
                            tab.path = Some(path);
                        }
                        if is_active_tab {
                            self.active = index;
                        }
                        self.pump_insert_batches();
                    }
                    Err(message) => {
                        self.close_tab(index);
                        self.show_error(format!(
                            "Не удалось открыть файл {}:\n{message}",
                            path.display()
                        ));
                    }
                }
            }
            Err(message) => {
                self.close_tab(index);
                self.show_error(format!(
                    "Не удалось открыть файл {}:\n{message}",
                    path.display()
                ));
            }
        }
    }

    fn on_page_rendered(
        &mut self,
        ctx: &Context,
        request_id: u64,
        generation: u64,
        page: WorkerPage,
        result: Result<RenderedPage, String>,
    ) {
        let Some(tab_id) = self.pending_renders.remove(&request_id) else {
            return;
        };
        let Some(index) = self.find_tab_index(tab_id) else {
            return;
        };
        let mut error_message: Option<String> = None;
        {
            let Some(tab) = self.tabs.get_mut(index) else {
                return;
            };
            let Some((key, page_index)) = tab.pending.remove(&request_id) else {
                return;
            };
            if tab.loading_probe.is_some()
                || !rerender_allowed(generation, tab.generation)
                || page_index >= tab.session.page_count()
            {
                return;
            }
            match result {
                Ok(rendered) => match rgba_to_color_image(&rendered) {
                    Some(image) => {
                        let max_side = ctx.input(|i| i.max_texture_side);
                        if rendered.width > max_side || rendered.height > max_side {
                            tab.failed.insert(key);
                            error_message = Some(format!(
                                "Страница {} слишком большая для отображения при текущем масштабе ({}×{} px)",
                                page_index + 1,
                                rendered.width,
                                rendered.height
                            ));
                        } else {
                            let bytes = rendered.rgba.len();
                            let name = format!(
                                "page-{}-{}-{}-{}",
                                tab.id, request_id, page.page_index, page.rotation
                            );
                            let texture =
                                ctx.load_texture(name, image, egui::TextureOptions::LINEAR);
                            tab.textures.insert(key.clone(), texture, bytes);
                            if tab.textures.get(&key).is_some() {
                                tab.failed.remove(&key);
                                crate::trace::trace_first_page_once();
                            } else {
                                // A single texture larger than the cache budget
                                // would otherwise be re-requested every frame.
                                tab.failed.insert(key);
                                error_message = Some(format!(
                                    "Страница {} не помещается в кэш текстур ({} байт)",
                                    page_index + 1,
                                    bytes
                                ));
                            }
                        }
                    }
                    None => {
                        tab.failed.insert(key);
                        error_message = Some(format!(
                            "Не удалось отрисовать страницу {}: некорректный размер изображения",
                            page_index + 1
                        ));
                    }
                },
                Err(message) => {
                    tab.failed.insert(key);
                    error_message = Some(format!(
                        "Не удалось отрисовать страницу {} ({}):\n{message}",
                        page_index + 1,
                        tab.title
                    ));
                }
            }
        }
        if let Some(message) = error_message {
            self.show_error(message);
        }
    }

    fn on_thumbnail_rendered(
        &mut self,
        ctx: &Context,
        request_id: u64,
        result: Result<RenderedPage, String>,
    ) {
        let Some(tab_id) = self.pending_thumbnails.remove(&request_id) else {
            return;
        };
        let Some(index) = self.find_tab_index(tab_id) else {
            return;
        };
        let mut error_message: Option<String> = None;
        {
            let Some(tab) = self.tabs.get_mut(index) else {
                return;
            };
            let Some(key) = tab.thumb_pending.remove(&request_id) else {
                return;
            };
            let CacheKey::Thumbnail { page_id, rotation } = key else {
                return;
            };
            // Stale results (deleted page, changed page rotation, replaced
            // session) are dropped.
            let Some(page_ref) = tab
                .session
                .pages()
                .iter()
                .find(|page| page.id == page_id)
                .copied()
            else {
                return;
            };
            if page_ref.rotation.rem_euclid(360) != rotation.rem_euclid(360) {
                return;
            }
            match result {
                Ok(rendered) => match rgba_to_color_image(&rendered) {
                    Some(image) => {
                        let max_side = ctx.input(|i| i.max_texture_side);
                        if rendered.width > max_side || rendered.height > max_side {
                            tab.thumb_failed.insert(key);
                        } else {
                            let bytes = rendered.rgba.len();
                            let name = format!("thumb-{}-{}-{}", tab.id, request_id, page_id.0);
                            let texture =
                                ctx.load_texture(name, image, egui::TextureOptions::LINEAR);
                            tab.thumbnails.insert(key.clone(), texture, bytes);
                            if tab.thumbnails.get(&key).is_some() {
                                tab.thumb_failed.remove(&key);
                            } else {
                                tab.thumb_failed.insert(key);
                            }
                        }
                    }
                    None => {
                        tab.thumb_failed.insert(key);
                        error_message = Some(
                            "Не удалось отрисовать миниатюру страницы: некорректный размер изображения"
                                .to_string(),
                        );
                    }
                },
                Err(message) => {
                    tab.thumb_failed.insert(key);
                    error_message = Some(format!(
                        "Не удалось отрисовать миниатюру страницы:\n{message}"
                    ));
                }
            }
        }
        if let Some(message) = error_message {
            self.show_error(message);
        }
    }

    fn handle_hotkeys(&mut self, ctx: &Context) {
        // egui-winit turns Ctrl+C into `Event::Copy` and does not emit a
        // `Key::C` press for it, so handle both forms here.
        if self.any_modal_open() || ctx.egui_wants_keyboard_input() {
            return;
        }
        let (keys, copy_event) = ctx.input(|i| {
            let command = i.modifiers.command;
            let plain = !command && !i.modifiers.alt;
            let keys = KeyPresses {
                open: command && i.key_pressed(Key::O),
                close: command && i.key_pressed(Key::W),
                next_tab: command && i.key_pressed(Key::Tab) && !i.modifiers.shift,
                prev_tab: command && i.key_pressed(Key::Tab) && i.modifiers.shift,
                zoom_in: plain && (i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals)),
                zoom_out: plain && i.key_pressed(Key::Minus),
                zoom_100: plain && i.key_pressed(Key::Num0),
                fit_page: command && i.key_pressed(Key::Num0),
                prev_page: plain && i.key_pressed(Key::PageUp),
                next_page: plain && i.key_pressed(Key::PageDown),
                save: command && i.key_pressed(Key::S) && !i.modifiers.shift,
                save_as: command && i.key_pressed(Key::S) && i.modifiers.shift,
                undo: command && i.key_pressed(Key::Z) && !i.modifiers.shift,
                redo: command
                    && (i.key_pressed(Key::Y) || (i.key_pressed(Key::Z) && i.modifiers.shift)),
                select_all: command && i.key_pressed(Key::A) && !i.modifiers.alt,
                delete_selected: plain && i.key_pressed(Key::Delete),
                clear_selection: plain && i.key_pressed(Key::Escape),
                find: command && i.key_pressed(Key::F),
                copy: command && i.key_pressed(Key::C),
                enter: plain && i.key_pressed(Key::Enter),
                shift: i.modifiers.shift,
            };
            (keys, copy_requested(false, &i.events))
        });
        if keys.open {
            self.open_dialog();
        }
        if keys.close && !self.tabs.is_empty() {
            self.request_close_tab(self.active);
        }
        if !self.tabs.is_empty() && (keys.next_tab || keys.prev_tab) {
            let len = self.tabs.len();
            if len > 1 {
                let target = if keys.next_tab {
                    (self.active + 1) % len
                } else {
                    (self.active + len - 1) % len
                };
                self.activate_tab(target);
            }
        }
        if keys.zoom_in {
            self.apply_action(Action::ZoomDelta(0.1), ctx);
        }
        if keys.zoom_out {
            self.apply_action(Action::ZoomDelta(-0.1), ctx);
        }
        if keys.zoom_100 {
            self.apply_action(Action::SetZoom(1.0), ctx);
        }
        if keys.fit_page {
            self.apply_action(Action::SetFit(FitMode::Page), ctx);
        }
        if keys.prev_page {
            self.step_page(-1);
        }
        if keys.next_page {
            self.step_page(1);
        }
        if keys.save {
            self.save_active(false);
        }
        if keys.save_as {
            self.save_active(true);
        }
        if keys.undo {
            self.history_step(false);
        }
        if keys.redo {
            self.history_step(true);
        }
        if keys.select_all {
            self.select_all_active();
        }
        if keys.delete_selected {
            self.delete_selected();
        }
        if keys.clear_selection && !egui::DragAndDrop::has_any_payload(ctx) {
            self.clear_selection_active();
        }
        if keys.find {
            self.open_search_active(ctx);
        }
        if keys.copy || copy_event {
            self.copy_selection_to_clipboard();
        }
        if keys.enter
            && self
                .tabs
                .get(self.active)
                .is_some_and(|tab| tab.search_open && !tab.search.matches.is_empty())
        {
            self.step_search_match(!keys.shift, ctx);
        }
    }

    fn toolbar_info(&self) -> Option<ToolbarInfo> {
        let tab = self.tabs.get(self.active)?;
        let count = tab.session.page_count();
        let selected_count = tab
            .selection
            .selected()
            .iter()
            .filter(|&&index| index < count)
            .count();
        Some(ToolbarInfo {
            zoom: tab.view.zoom,
            fit: tab.view.fit,
            current_page: tab.view.current_page,
            page_count: count,
            loaded: tab.loading_probe.is_none(),
            has_selection: selected_count > 0,
            saving: self.saving_in_flight(tab.id),
            text_panel_open: tab.text_panel_open,
            region_active: self.region_tool.active,
        })
    }

    fn tab_headers(&self) -> Vec<TabHeader> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| TabHeader {
                index,
                title: tab.title.clone(),
                dirty: tab.loading_probe.is_none() && tab.session.dirty(),
                active: index == self.active,
            })
            .collect()
    }

    fn busy(&self) -> bool {
        !self.pending_probes.is_empty()
            || !self.pending_reloads.is_empty()
            || !self.pending_renders.is_empty()
            || !self.pending_thumbnails.is_empty()
            || !self.pending_writes.is_empty()
            || !self.pending_inserts.is_empty()
            || !self.insert_batches.is_empty()
            || !self.pending_text.is_empty()
            || !self.pending_regions.is_empty()
            || !self.pending_page_exports.is_empty()
            || !self.pending_prints.is_empty()
            || self.ocr_action.is_some()
            || self.region_ocr_action.is_some()
            || self.conversion_jobs.iter().any(|job| job.is_active())
            || self
                .install_modal
                .as_ref()
                .is_some_and(|modal| matches!(modal.phase, InstallPhase::Installing { .. }))
            || self.tabs.iter().any(|tab| {
                tab.loading_probe.is_some()
                    || !tab.pending.is_empty()
                    || tab.search_run.active
                    || tab.search_edit_at.is_some()
            })
    }

    fn show_error_dialog(&mut self, ctx: &Context) {
        let Some(message) = self.error_dialog.clone() else {
            return;
        };
        let modal = Modal::new(Id::unique("page2bit-error-modal")).show(ctx, |ui| {
            ui.set_max_width(560.0);
            ui.heading("Ошибка");
            ui.add_space(6.0);
            ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                ui.add(Label::new(message).wrap());
            });
            ui.add_space(10.0);
            let mut close = false;
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Закрыть").clicked() {
                    close = true;
                }
            });
            close
        });
        if modal.inner || modal.should_close() {
            self.error_dialog = None;
            self.last_error = None;
        }
    }

    fn show_close_prompt(&mut self, ctx: &Context) {
        if self.error_dialog.is_some() {
            return;
        }
        let Some(prompt) = self.close_prompt.clone() else {
            return;
        };
        let (heading, body) = match &prompt.target {
            CloseTarget::Tab(tab_id) => {
                let title = self
                    .tabs
                    .iter()
                    .find(|tab| tab.id == *tab_id)
                    .map(|tab| tab.title.clone())
                    .unwrap_or_default();
                (
                    "Закрыть вкладку?".to_string(),
                    format!(
                        "Вкладка «{title}» содержит несохранённые изменения.\nСохранить изменения перед закрытием?"
                    ),
                )
            }
            CloseTarget::Window => {
                let names: Vec<String> = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.loading_probe.is_none() && tab.session.dirty())
                    .map(|tab| format!("• {}", tab.title))
                    .collect();
                (
                    "Закрыть окно?".to_string(),
                    format!(
                        "Есть несохранённые изменения:\n{}\nСохранить изменения перед закрытием?",
                        names.join("\n")
                    ),
                )
            }
        };
        let mut save = false;
        let mut discard = false;
        let mut cancel = false;
        let modal = Modal::new(Id::unique("page2bit-close-prompt")).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.heading(heading);
            ui.add_space(6.0);
            ui.add(Label::new(body).wrap());
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Отмена").clicked() {
                    cancel = true;
                }
                if ui.button("Не сохранять").clicked() {
                    discard = true;
                }
                if ui.button("Сохранить").clicked() {
                    save = true;
                }
            });
        });
        if modal.should_close() && !save && !discard && !cancel {
            cancel = true;
        }
        if save {
            self.confirm_close_prompt_save();
        } else if discard {
            self.confirm_close_prompt_discard(ctx);
        } else if cancel {
            self.confirm_close_prompt_cancel();
        }
    }

    fn show_recognize_choice(&mut self, ctx: &Context) {
        if self.install_modal.is_some() || self.ocr_action.is_some() {
            return;
        }
        let Some(choice) = self.recognize_choice.clone() else {
            return;
        };
        let mut selected_action = false;
        let mut current_action = false;
        let mut cancel = false;
        let modal = Modal::new(Id::unique("page2bit-recognize-choice")).show(ctx, |ui| {
            ui.set_max_width(480.0);
            ui.heading("Что распознать?");
            ui.add_space(6.0);
            ui.label(format!(
                "Выбрано страниц: {}. Текущая страница: {}.",
                choice.selected_indices.len(),
                choice.current_index + 1
            ));
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Отмена").clicked() {
                    cancel = true;
                }
                if ui.button("Вся страница (текущая)").clicked() {
                    current_action = true;
                }
                if ui.button("Выбранные страницы").clicked() {
                    selected_action = true;
                }
            });
        });
        if modal.should_close() {
            cancel = true;
        }
        if selected_action || current_action || cancel {
            self.recognize_choice = None;
        }
        if selected_action {
            self.request_recognize_indices(choice.tab_id, choice.selected_indices);
        } else if current_action {
            self.request_recognize_indices(choice.tab_id, vec![choice.current_index]);
        }
    }

    fn show_ocr_modal(&mut self, ctx: &Context) {
        if self.install_modal.is_some() {
            return;
        }
        let Some(action) = self.ocr_action.as_ref() else {
            return;
        };
        let label = action.label.clone();
        let progress = match &action.phase {
            OcrPhase::Preparing => None,
            OcrPhase::Running { fraction, stage } => Some((
                if fraction.is_finite() {
                    fraction.clamp(0.0, 1.0) as f32
                } else {
                    0.0
                },
                stage.clone(),
            )),
        };
        let cancelling = action.cancel.load(Ordering::SeqCst);
        let mut cancel = false;
        let _modal = Modal::new(Id::unique("page2bit-ocr-modal")).show(ctx, |ui| {
            ui.set_max_width(480.0);
            ui.heading("Распознавание (UniDoc)");
            ui.label(label.as_str());
            ui.add_space(6.0);
            match &progress {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Подготовка PDF…");
                    });
                }
                Some((fraction, stage)) => {
                    ui.add(ProgressBar::new(*fraction).show_percentage());
                    ui.label(stage.as_str());
                }
            }
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        !cancelling,
                        Button::new(if cancelling {
                            "Отмена…"
                        } else {
                            "Отмена"
                        }),
                    )
                    .clicked()
                {
                    cancel = true;
                }
            });
        });
        if cancel {
            if let Some(action) = self.ocr_action.as_ref() {
                action.cancel.store(true, Ordering::SeqCst);
            }
        }
    }

    fn show_conversion_modal(&mut self, ctx: &Context) {
        if self.install_modal.is_some() {
            return;
        }
        let Some(job) = self.conversion_jobs.first() else {
            return;
        };
        let format = job.format;
        let label = job.label.clone();
        let state = job.state.clone();
        let terminal = job.state.is_terminal();
        let mut cancel = false;
        let mut close = false;
        let mut open_file: Option<PathBuf> = None;
        let mut open_folder: Option<PathBuf> = None;
        let modal = Modal::new(Id::unique("page2bit-convert-modal")).show(ctx, |ui| {
            ui.set_max_width(480.0);
            ui.heading(format!("Конвертация в {}", format.label()));
            ui.label(label.as_str());
            ui.add_space(6.0);
            match &state {
                JobState::Preparing => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Подготовка PDF…");
                    });
                }
                JobState::Running { fraction, stage } => {
                    ui.add(
                        ProgressBar::new(if fraction.is_finite() {
                            fraction.clamp(0.0, 1.0) as f32
                        } else {
                            0.0
                        })
                        .show_percentage(),
                    );
                    ui.label(stage.as_str());
                }
                JobState::Done { target } => {
                    ui.label(format!("Готово: {}", target.display()));
                }
                JobState::Failed(message) => {
                    ui.colored_label(Color32::from_rgb(215, 75, 75), message.as_str());
                }
                JobState::Cancelled => {
                    ui.label("Отменено.");
                }
            }
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if terminal {
                    if ui.button("Закрыть").clicked() {
                        close = true;
                    }
                    if let JobState::Done { target } = &state {
                        if ui
                            .button("Показать в папке")
                            .on_hover_text("Открыть папку с результатом")
                            .clicked()
                        {
                            open_folder = Some(target.clone());
                        }
                        if ui
                            .button("Открыть файл")
                            .on_hover_text("Открыть результат в приложении по умолчанию")
                            .clicked()
                        {
                            open_file = Some(target.clone());
                        }
                    }
                } else if ui.button("Отмена").clicked() {
                    cancel = true;
                }
            });
        });
        if modal.should_close() && terminal {
            close = true;
        }
        if cancel {
            if let Some(job) = self.conversion_jobs.first() {
                job.request_cancel();
            }
        }
        if let Some(target) = open_file {
            if let Err(message) = page2bit_platform::open_path(&target) {
                self.show_error(format!("Не удалось открыть файл:\n{message}"));
            }
        } else if let Some(target) = open_folder {
            if let Err(message) = page2bit_platform::open_in_folder(&target) {
                self.show_error(format!("Не удалось открыть папку:\n{message}"));
            }
        }
        if close {
            let job = self.conversion_jobs.remove(0);
            if let JobState::Done { target } = &job.state {
                self.notice = Some(format!("Сохранено: {}", target.display()));
            }
        }
    }

    fn show_install_modal(&mut self, ctx: &Context) {
        let Some(modal_state) = self.install_modal.as_ref() else {
            return;
        };
        let phase = modal_state.phase.clone();
        let has_pending = modal_state.pending.is_some();
        let mut install = false;
        let mut cancel_prompt = false;
        let mut close = false;
        let mut continue_action = false;
        let mut retry = false;
        let modal = Modal::new(Id::unique("page2bit-install-modal")).show(ctx, |ui| {
            ui.set_max_width(480.0);
            ui.heading("UniDoc");
            ui.add_space(6.0);
            match &phase {
                InstallPhase::Prompt => {
                    ui.add(
                        Label::new(format!(
                            "Для конвертации/распознавания нужен UniDoc {} (~43 МБ).",
                            UNIDOC_PACK_VERSION
                        ))
                        .wrap(),
                    );
                    ui.add_space(4.0);
                    ui.label("Пакет будет скачан с GitHub Releases и проверен по SHA-256.");
                    ui.add_space(10.0);
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Отмена").clicked() {
                            cancel_prompt = true;
                        }
                        if ui.button("Установить").clicked() {
                            install = true;
                        }
                    });
                }
                InstallPhase::Installing { fraction, stage } => {
                    ui.add(
                        ProgressBar::new(if fraction.is_finite() {
                            fraction.clamp(0.0, 1.0) as f32
                        } else {
                            0.0
                        })
                        .show_percentage(),
                    );
                    ui.label(stage.as_str());
                    ui.add_space(4.0);
                    ui.label("Не закрывайте приложение до завершения установки.");
                }
                InstallPhase::Installed => {
                    ui.label("Установлено.");
                    if has_pending {
                        ui.add_space(4.0);
                        ui.label("Действие можно продолжить.");
                    }
                    ui.add_space(10.0);
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Закрыть").clicked() {
                            close = true;
                        }
                        if has_pending && ui.button("Продолжить").clicked() {
                            continue_action = true;
                        }
                    });
                }
                InstallPhase::Failed(message) => {
                    ui.colored_label(
                        Color32::from_rgb(215, 75, 75),
                        "Не удалось установить UniDoc",
                    );
                    ui.add(Label::new(message.as_str()).wrap());
                    ui.add_space(10.0);
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Закрыть").clicked() {
                            close = true;
                        }
                        if ui.button("Повторить").clicked() {
                            retry = true;
                        }
                    });
                }
            }
        });
        let dialog_closed =
            modal.should_close() && !matches!(phase, InstallPhase::Installing { .. });
        if install {
            self.start_install();
        } else if cancel_prompt || close || dialog_closed {
            self.install_modal = None;
        } else if retry {
            if let Some(modal) = self.install_modal.as_mut() {
                modal.phase = InstallPhase::Prompt;
            }
        } else if continue_action {
            if let Some(modal) = self.install_modal.take() {
                if let Some(pending) = modal.pending {
                    self.resume_pending_after_install(pending);
                }
            }
        }
    }

    fn show_region_ocr_modal(&mut self, ctx: &Context) {
        if self.install_modal.is_some() {
            return;
        }
        let Some(action) = self.region_ocr_action.as_ref() else {
            return;
        };
        let progress = match &action.phase {
            OcrPhase::Preparing => None,
            OcrPhase::Running { fraction, stage } => Some((
                if fraction.is_finite() {
                    fraction.clamp(0.0, 1.0) as f32
                } else {
                    0.0
                },
                stage.clone(),
            )),
        };
        let cancelling = action.cancel.load(Ordering::SeqCst);
        let mut cancel = false;
        let _modal = Modal::new(Id::unique("page2bit-region-ocr-modal")).show(ctx, |ui| {
            ui.set_max_width(480.0);
            ui.heading("Распознавание области (UniDoc)");
            ui.label("Выделенная область");
            ui.add_space(6.0);
            match &progress {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Подготовка изображения…");
                    });
                }
                Some((fraction, stage)) => {
                    ui.add(ProgressBar::new(*fraction).show_percentage());
                    ui.label(stage.as_str());
                }
            }
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        !cancelling,
                        Button::new(if cancelling {
                            "Отмена…"
                        } else {
                            "Отмена"
                        }),
                    )
                    .clicked()
                {
                    cancel = true;
                }
            });
        });
        if cancel {
            if let Some(action) = self.region_ocr_action.as_ref() {
                action.cancel.store(true, Ordering::SeqCst);
            }
        }
    }

    fn show_region_ocr_result_modal(&mut self, ctx: &Context) {
        if self.region_ocr_result.is_none() || self.install_modal.is_some() {
            return;
        }
        let text = self
            .region_ocr_result
            .as_ref()
            .map(|result| result.text.clone())
            .unwrap_or_default();
        let has_text = !text.trim().is_empty();
        let mut close = false;
        let mut copy = false;
        let mut save_format: Option<TargetFormat> = None;
        let modal = Modal::new(Id::unique("page2bit-region-ocr-result")).show(ctx, |ui| {
            ui.set_max_width(620.0);
            ui.heading("Результат OCR области");
            ui.add_space(6.0);
            if has_text {
                let mut shown = text.clone();
                ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut shown)
                            .desired_width(f32::INFINITY)
                            .desired_rows(12),
                    );
                });
            } else {
                ui.label("Текст не распознан.");
            }
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Закрыть").clicked() {
                    close = true;
                }
                if ui
                    .add_enabled(has_text, Button::new("Сохранить DOCX…"))
                    .clicked()
                {
                    save_format = Some(TargetFormat::Docx);
                }
                if ui
                    .add_enabled(has_text, Button::new("Сохранить MD…"))
                    .clicked()
                {
                    save_format = Some(TargetFormat::Md);
                }
                if ui
                    .add_enabled(has_text, Button::new("Копировать"))
                    .clicked()
                {
                    copy = true;
                }
            });
        });
        if modal.should_close() {
            close = true;
        }
        if copy {
            self.copy_text_to_clipboard(text);
        }
        if let Some(format) = save_format {
            let base = self
                .tabs
                .get(self.active)
                .map(text_export_base_name)
                .unwrap_or_else(|| "region".to_string());
            let default_name = format!("{base}-region.{}", format.extension());
            if let Some(path) = ask_convert_save_path(format, &default_name) {
                self.save_region_ocr_result(format, &path);
            }
        }
        if close {
            self.region_ocr_result = None;
        }
    }

    fn show_region_save_dialog(&mut self, ctx: &Context) {
        if self.install_modal.is_some() || self.region_save_dialog.is_none() {
            return;
        }
        let Some(mut dialog) = self.region_save_dialog.take() else {
            return;
        };
        let format = dialog.format;
        let mut cancel = false;
        let mut confirm = false;
        let modal = Modal::new(Id::unique("page2bit-region-save-modal")).show(ctx, |ui| {
            ui.set_max_width(440.0);
            ui.heading("Сохранить область");
            ui.label(format!("Формат: {}", image_format_label(format)));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("DPI (72–600):");
                if ui
                    .add(TextEdit::singleline(&mut dialog.dpi_text).desired_width(80.0))
                    .changed()
                {
                    dialog.error = None;
                }
            });
            let validation = parse_dpi_input(&dialog.dpi_text);
            if let Some(error) = dialog
                .error
                .as_deref()
                .or(validation.as_ref().err().map(String::as_str))
            {
                ui.colored_label(Color32::from_rgb(215, 75, 75), error);
            } else {
                ui.label("По умолчанию 144 DPI.");
            }
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Отмена").clicked() {
                    cancel = true;
                }
                if ui
                    .add_enabled(validation.is_ok(), Button::new("Сохранить…"))
                    .clicked()
                {
                    confirm = true;
                }
            });
        });
        if modal.should_close() {
            cancel = true;
        }
        if confirm {
            self.region_save_dialog = Some(dialog);
            self.confirm_region_save_dialog();
        } else if !cancel {
            self.region_save_dialog = Some(dialog);
        }
    }

    fn show_page_export_dialog(&mut self, ctx: &Context) {
        if self.install_modal.is_some() || self.page_export_dialog.is_none() {
            return;
        }
        let Some(mut dialog) = self.page_export_dialog.take() else {
            return;
        };
        let mut cancel = false;
        let mut confirm = false;
        let modal = Modal::new(Id::unique("page2bit-page-export-modal")).show(ctx, |ui| {
            ui.set_max_width(560.0);
            ui.heading("Экспортировать страницы в изображения");
            ui.label(dialog.scope_label.as_str());
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Формат:");
                if ui
                    .radio_value(&mut dialog.format, ImageExportFormat::Png, "PNG")
                    .changed()
                {
                    dialog.error = None;
                }
                if ui
                    .radio_value(&mut dialog.format, ImageExportFormat::Jpeg, "JPEG")
                    .changed()
                {
                    dialog.error = None;
                }
            });
            if ui
                .checkbox(
                    &mut dialog.use_original,
                    "Как оригинал (без масштабирования)",
                )
                .changed()
            {
                dialog.error = None;
            }
            ui.add_enabled_ui(!dialog.use_original, |ui| {
                ui.horizontal(|ui| {
                    ui.label("DPI (72–600):");
                    if ui
                        .add(TextEdit::singleline(&mut dialog.dpi_text).desired_width(80.0))
                        .changed()
                    {
                        dialog.error = None;
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.label("Папка:");
                let label = dialog
                    .out_dir
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| "не выбрана".to_string());
                ui.label(label);
                if ui.button("Выбрать папку…").clicked() {
                    if let Some(directory) = rfd::FileDialog::new()
                        .set_title("Выбрать папку для экспорта")
                        .pick_folder()
                    {
                        dialog.out_dir = Some(directory);
                        dialog.error = None;
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("Шаблон имени:");
                if ui
                    .add(TextEdit::singleline(&mut dialog.pattern).desired_width(240.0))
                    .changed()
                {
                    dialog.error = None;
                }
            });
            ui.label("{name} — имя файла-источника, {n} — номер страницы");
            let validation = validate_page_export_dialog(&dialog);
            if let Some(error) = dialog
                .error
                .as_deref()
                .or(validation.as_ref().err().map(String::as_str))
            {
                ui.colored_label(Color32::from_rgb(215, 75, 75), error);
            }
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Отмена").clicked() {
                    cancel = true;
                }
                if ui
                    .add_enabled(validation.is_ok(), Button::new("Экспортировать"))
                    .clicked()
                {
                    confirm = true;
                }
            });
        });
        if modal.should_close() {
            cancel = true;
        }
        if confirm {
            self.page_export_dialog = Some(dialog);
            self.confirm_page_export_dialog();
        } else if !cancel {
            self.page_export_dialog = Some(dialog);
        }
    }
}

impl eframe::App for Page2BitApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.update_ui(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shutdown_background_tasks();
    }
}

impl Drop for Page2BitApp {
    fn drop(&mut self) {
        self.shutdown_background_tasks();
    }
}

impl Page2BitApp {
    fn update_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        self.handle_window_close_request(&ctx, close_requested);
        self.handle_events(&ctx);
        self.poll_background();
        self.poll_instance_requests(&ctx);
        self.handle_hotkeys(&ctx);

        let dropped_files: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .filter(|path| !path.as_os_str().is_empty())
                .collect()
        });

        let mut actions: Vec<Action> = Vec::new();

        let toolbar_info = self.toolbar_info();
        egui::Panel::top("page2bit-toolbar").show(ui, |ui| {
            render_toolbar(ui, toolbar_info.as_ref(), &mut actions);
        });

        let headers = self.tab_headers();
        if !headers.is_empty() {
            egui::Panel::top("page2bit-tabs").show(ui, |ui| {
                render_tab_strip(ui, &headers, &mut actions);
            });
        }

        let region_selection = self.tabs.get(self.active).and_then(|tab| {
            let selection = self.region_tool.selection.clone()?;
            let page = tab.session.pages().get(selection.page_index)?;
            (page.id == selection.page_id).then_some(selection)
        });
        if let Some(selection) = region_selection {
            egui::Panel::top("page2bit-region-actions").show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("Область: стр. {}", selection.page_index + 1));
                    if ui
                        .button("Копировать изображение")
                        .on_hover_text("Скопировать выделенную область в буфер обмена (144 DPI)")
                        .clicked()
                    {
                        actions.push(Action::CopyRegionImage);
                    }
                    if ui.button("Сохранить PNG…").clicked() {
                        actions.push(Action::SaveRegionImage(ImageExportFormat::Png));
                    }
                    if ui.button("Сохранить JPEG…").clicked() {
                        actions.push(Action::SaveRegionImage(ImageExportFormat::Jpeg));
                    }
                    if ui
                        .button("Распознать (OCR)…")
                        .on_hover_text("Распознать текст выделенной области (UniDoc)")
                        .clicked()
                    {
                        actions.push(Action::RegionOcr);
                    }
                    if ui.button("Снять выделение").clicked() {
                        actions.push(Action::ClearRegionSelection);
                    }
                });
            });
        }

        for action in actions.drain(..) {
            self.apply_action(action, &ctx);
        }

        let mut open_install_prompt = false;
        if !self.unidoc_status.installed {
            egui::Panel::top("page2bit-unidoc-banner").show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "UniDoc {} не установлен — распознавание и конвертация требуют установки.",
                        UNIDOC_PACK_VERSION
                    ));
                    if ui
                        .button("Установить UniDoc…")
                        .on_hover_text("Скачать и установить UniDoc (≈43 МБ)")
                        .clicked()
                    {
                        open_install_prompt = true;
                    }
                });
            });
        }
        if open_install_prompt && !self.background_modal_open() {
            self.open_install_prompt(None);
        }

        // Search bar panel above the canvas while open for the active tab.
        let mut search_actions: Vec<SearchBarAction> = Vec::new();
        if self
            .tabs
            .get(self.active)
            .is_some_and(|tab| tab.search_open)
        {
            let tab = &mut self.tabs[self.active];
            egui::Panel::top("page2bit-search").show(ui, |ui| {
                render_search_bar(ui, tab, &mut search_actions);
            });
        }
        for action in search_actions {
            self.apply_search_action(action, &ctx);
        }
        self.apply_search_debounce(&ctx);

        // Left thumbnail sidebar for the active tab.
        let mut dropped_consumed = false;
        let sidebar_actions = {
            let active = self.active;
            let tabs = &mut self.tabs;
            let worker = &self.worker;
            let pending_thumbnails = &mut self.pending_thumbnails;
            let next_request_id = &mut self.next_request_id;
            if let Some(tab) = tabs.get_mut(active) {
                let mut env = SidebarEnv {
                    worker,
                    pending_thumbnails,
                    next_request_id,
                };
                let mut out_actions = Vec::new();
                egui::Panel::left("page2bit-thumbnails")
                    .resizable(true)
                    .default_size(200.0)
                    .min_size(150.0)
                    .max_size(420.0)
                    .show(ui, |ui| {
                        dropped_consumed = render_thumbnail_sidebar(
                            ui,
                            tab,
                            &mut env,
                            &dropped_files,
                            &mut out_actions,
                        );
                    });
                out_actions
            } else {
                Vec::new()
            }
        };
        for action in sidebar_actions {
            self.apply_action(action, &ctx);
        }

        if dropped_consumed {
            if let Some(tab_id) = self.tabs.get(self.active).map(|tab| tab.id) {
                self.queue_insert_files(tab_id, FileInsertMode::Append, dropped_files);
            }
        } else {
            for path in dropped_files {
                self.open_path(path);
            }
        }

        // Right collapsible «Текст» OCR panel for the active tab.
        if self.tabs.get(self.active).is_some_and(|tab| {
            tab.loading_probe.is_none() && tab.session.page_count() > 0 && tab.text_panel_open
        }) {
            let mut panel_actions = Vec::new();
            {
                let tab = &mut self.tabs[self.active];
                egui::Panel::right("page2bit-text-panel")
                    .resizable(true)
                    .default_size(300.0)
                    .min_size(220.0)
                    .max_size(520.0)
                    .show(ui, |ui| {
                        render_text_panel(ui, tab, &mut panel_actions);
                    });
            }
            for action in panel_actions {
                self.apply_text_panel_action(action);
            }
        }

        let active = self.active;
        let any_modal = self.any_modal_open();
        let tabs = &mut self.tabs;
        let worker = &self.worker;
        let pending_renders = &mut self.pending_renders;
        let pending_text = &mut self.pending_text;
        let text_drag = &mut self.text_drag;
        let region_tool = &mut self.region_tool;
        let next_request_id = &mut self.next_request_id;
        let text_interaction_enabled = !any_modal;
        let last_error = self.last_error.clone();
        let notice = self.notice.clone();

        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ui, |ui| {
                let full = ui.available_rect_before_wrap();
                let canvas_rect = Rect::from_min_max(
                    full.min,
                    egui::pos2(full.max.x, (full.max.y - STATUS_BAR_HEIGHT).max(full.min.y)),
                );
                let status_rect =
                    Rect::from_min_max(egui::pos2(full.min.x, canvas_rect.max.y), full.max);
                let mut canvas_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(canvas_rect)
                        .layout(Layout::top_down(egui::Align::Min)),
                );
                let mut status = StatusInfo {
                    zoom: 1.0,
                    notice,
                    last_error,
                    ..StatusInfo::default()
                };
                match tabs.get_mut(active) {
                    Some(tab) if tab.loading_probe.is_some() => {
                        render_loading(&mut canvas_ui, canvas_rect.size());
                        status.title = tab.title.clone();
                        status.loading = true;
                    }
                    Some(tab) if tab.session.page_count() > 0 => {
                        {
                            let mut env = CanvasEnv {
                                worker,
                                pending_renders: &mut *pending_renders,
                                pending_text: &mut *pending_text,
                                text_drag: &mut *text_drag,
                                region_tool: &mut *region_tool,
                                next_request_id: &mut *next_request_id,
                                text_interaction_enabled,
                            };
                            show_tab_canvas(&mut canvas_ui, tab, canvas_rect.size(), &mut env);
                        }
                        status.page = (tab.view.current_page + 1).min(tab.session.page_count());
                        status.page_count = tab.session.page_count();
                        status.zoom = tab.view.zoom;
                        status.view_rotation = tab.view.view_rotation;
                        status.title = tab.title.clone();
                        status.pending = !tab.pending.is_empty() || !pending_renders.is_empty();
                    }
                    _ => {
                        render_empty_state(&mut canvas_ui);
                    }
                }

                ui.painter()
                    .rect_filled(status_rect, 0.0, ui.visuals().panel_fill);
                ui.painter().hline(
                    status_rect.x_range(),
                    status_rect.top(),
                    Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
                );
                let inner_status = status_rect.shrink2(egui::vec2(8.0, 4.0));
                let mut status_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(inner_status)
                        .layout(Layout::left_to_right(egui::Align::Center)),
                );
                render_status_bar(&mut status_ui, &status);
            });

        self.show_close_prompt(&ctx);
        self.show_recognize_choice(&ctx);
        self.show_ocr_modal(&ctx);
        self.show_conversion_modal(&ctx);
        self.show_install_modal(&ctx);
        self.show_region_ocr_modal(&ctx);
        self.show_region_ocr_result_modal(&ctx);
        self.show_region_save_dialog(&ctx);
        self.show_page_export_dialog(&ctx);
        // Draw the error modal last so errors raised from result/save/export
        // dialogs are never hidden behind them.
        self.show_error_dialog(&ctx);

        if self.busy() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        if self.instance_requests.is_some() {
            // The single-instance server thread delivers into a channel; poll
            // it regularly so handoffs are picked up without user input.
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        crate::trace::trace_window_once();
    }
}

fn render_toolbar(ui: &mut Ui, info: Option<&ToolbarInfo>, actions: &mut Vec<Action>) {
    ui.horizontal_wrapped(|ui| {
        if ui
            .button("Открыть")
            .on_hover_text("Открыть PDF или изображения (Ctrl+O)")
            .clicked()
        {
            actions.push(Action::OpenDialog);
        }
        let loaded = info.map(|i| i.loaded).unwrap_or(false);
        let has_doc = info.map(|i| i.loaded && i.page_count > 0).unwrap_or(false);
        let has_selection = info.map(|i| i.has_selection).unwrap_or(false);
        let saving = info.map(|i| i.saving).unwrap_or(false);

        let save = ui
            .add_enabled(has_doc && !saving, Button::new("Сохранить"))
            .on_hover_text("Сохранить PDF (Ctrl+S)");
        let save = if saving {
            save.on_disabled_hover_text("Сохранение…")
        } else {
            save.on_disabled_hover_text("Нет страниц для сохранения")
        };
        if save.clicked() {
            actions.push(Action::Save);
        }
        let save_as = ui
            .add_enabled(has_doc && !saving, Button::new("Сохранить как…"))
            .on_hover_text("Сохранить PDF в новый файл (Ctrl+Shift+S)");
        let save_as = if saving {
            save_as.on_disabled_hover_text("Сохранение…")
        } else {
            save_as.on_disabled_hover_text("Нет страниц для сохранения")
        };
        if save_as.clicked() {
            actions.push(Action::SaveAs);
        }
        ui.separator();

        if ui
            .add_enabled(loaded, Button::new("Отменить"))
            .on_hover_text("Отменить действие (Ctrl+Z)")
            .clicked()
        {
            actions.push(Action::Undo);
        }
        if ui
            .add_enabled(loaded, Button::new("Повторить"))
            .on_hover_text("Повторить действие (Ctrl+Y)")
            .clicked()
        {
            actions.push(Action::Redo);
        }
        ui.separator();

        if ui
            .add_enabled(has_doc, Button::new("-"))
            .on_hover_text("Уменьшить масштаб (-)")
            .clicked()
        {
            actions.push(Action::ZoomDelta(-0.1));
        }
        if ui
            .add_enabled(has_doc, Button::new("+"))
            .on_hover_text("Увеличить масштаб (+)")
            .clicked()
        {
            actions.push(Action::ZoomDelta(0.1));
        }
        if let Some(info) = info {
            if info.page_count > 0 {
                ui.label(format!("{:.0}%", info.zoom * 100.0));
            }
        }
        let fit = info.map(|i| i.fit);
        if ui
            .add_enabled(
                has_doc,
                Button::new("По ширине").selected(fit == Some(FitMode::Width)),
            )
            .on_hover_text("Вписать по ширине")
            .clicked()
        {
            actions.push(Action::SetFit(FitMode::Width));
        }
        if ui
            .add_enabled(
                has_doc,
                Button::new("Вся страница").selected(fit == Some(FitMode::Page)),
            )
            .on_hover_text("Вписать страницу целиком (Ctrl+0)")
            .clicked()
        {
            actions.push(Action::SetFit(FitMode::Page));
        }
        if ui
            .add_enabled(
                has_doc,
                Button::new("100%").selected(
                    fit == Some(FitMode::Manual)
                        && info.map(|i| (i.zoom - 1.0).abs() < 1e-3).unwrap_or(false),
                ),
            )
            .on_hover_text("Масштаб 100% (0)")
            .clicked()
        {
            actions.push(Action::SetZoom(1.0));
        }
        ui.separator();

        if ui
            .add_enabled(has_doc, Button::new("Повернуть влево"))
            .on_hover_text("Повернуть вид влево (только просмотр)")
            .clicked()
        {
            actions.push(Action::Rotate(-90));
        }
        if ui
            .add_enabled(has_doc, Button::new("Повернуть вправо"))
            .on_hover_text("Повернуть вид вправо (только просмотр)")
            .clicked()
        {
            actions.push(Action::Rotate(90));
        }
        let region_active = info.map(|i| i.region_active).unwrap_or(false);
        if ui
            .add_enabled(has_doc, Button::new("Рамка").selected(region_active))
            .on_hover_text("Выделить прямоугольную область на странице (Esc — отмена)")
            .clicked()
        {
            actions.push(Action::ToggleRegionTool);
        }
        ui.separator();

        if ui
            .add_enabled(has_selection, Button::new("Удалить"))
            .on_hover_text("Удалить выбранные страницы (Delete)")
            .on_disabled_hover_text("Выделите страницы в списке слева")
            .clicked()
        {
            actions.push(Action::DeleteSelected);
        }
        if ui
            .add_enabled(has_selection, Button::new("Повернуть страницы влево"))
            .on_hover_text("Повернуть выбранные страницы на 90° против часовой стрелки")
            .on_disabled_hover_text("Выделите страницы в списке слева")
            .clicked()
        {
            actions.push(Action::RotatePages(-90));
        }
        if ui
            .add_enabled(has_selection, Button::new("Повернуть страницы вправо"))
            .on_hover_text("Повернуть выбранные страницы на 90° по часовой стрелке")
            .on_disabled_hover_text("Выделите страницы в списке слева")
            .clicked()
        {
            actions.push(Action::RotatePages(90));
        }
        if ui
            .add_enabled(has_selection, Button::new("Дублировать"))
            .on_hover_text("Дублировать выбранные страницы")
            .on_disabled_hover_text("Выделите страницы в списке слева")
            .clicked()
        {
            actions.push(Action::DuplicateSelected);
        }
        if ui
            .add_enabled(has_doc, Button::new("Выделить все"))
            .on_hover_text("Выделить все страницы (Ctrl+A)")
            .clicked()
        {
            actions.push(Action::SelectAll);
        }
        if ui
            .add_enabled(has_doc, Button::new("Извлечь в PDF…"))
            .on_hover_text("Сохранить выбранные страницы в отдельный PDF")
            .clicked()
        {
            actions.push(Action::ExtractSelected);
        }
        if ui
            .add_enabled(loaded, Button::new("Вставить файл…"))
            .on_hover_text("Вставить PDF или изображения после выбранной страницы")
            .clicked()
        {
            actions.push(Action::InsertFile);
        }
        if ui
            .add_enabled(loaded, Button::new("Добавить файл…"))
            .on_hover_text("Добавить PDF или изображения в конец документа")
            .clicked()
        {
            actions.push(Action::AppendFile);
        }
        ui.separator();

        if let Some(info) = info {
            if info.page_count > 0 {
                ui.label("Страница");
                let page_count = info.page_count;
                let current = (info.current_page + 1).clamp(1, page_count);
                if ui
                    .add_enabled(current > 1, Button::new("<"))
                    .on_hover_text("Предыдущая страница (PageUp)")
                    .clicked()
                {
                    actions.push(Action::StepPage(-1));
                }
                let mut page_number = current as u32;
                let response = ui.add(
                    DragValue::new(&mut page_number)
                        .range(1..=page_count as u32)
                        .speed(0.5),
                );
                if response.changed() {
                    let target = (page_number.max(1) as usize)
                        .saturating_sub(1)
                        .min(page_count - 1);
                    actions.push(Action::GotoPage(target));
                }
                if ui
                    .add_enabled(current < page_count, Button::new(">"))
                    .on_hover_text("Следующая страница (PageDown)")
                    .clicked()
                {
                    actions.push(Action::StepPage(1));
                }
                ui.label(format!("из {page_count}"));
                ui.separator();
            }
        }

        if ui
            .add_enabled(has_doc, Button::new("Найти"))
            .on_hover_text("Поиск по тексту документа (Ctrl+F)")
            .on_disabled_hover_text("Нет страниц для поиска")
            .clicked()
        {
            actions.push(Action::OpenSearch);
        }
        if ui
            .add_enabled(has_doc, Button::new("Экспортировать текст…"))
            .on_hover_text("Сохранить выделенный или весь текст страницы в .txt/.md")
            .on_disabled_hover_text("Нет страниц для экспорта текста")
            .clicked()
        {
            actions.push(Action::ExportText);
        }
        let text_panel_open = info.map(|i| i.text_panel_open).unwrap_or(false);
        if ui
            .add_enabled(has_doc, Button::new("Текст").selected(text_panel_open))
            .on_hover_text("Панель распознанного текста (OCR)")
            .on_disabled_hover_text("Нет страниц")
            .clicked()
        {
            actions.push(Action::ToggleTextPanel);
        }
        if ui
            .add_enabled(has_doc, Button::new("Распознать"))
            .on_hover_text("Распознать выбранные страницы или текущую страницу (UniDoc)")
            .on_disabled_hover_text("Нет страниц для распознавания")
            .clicked()
        {
            actions.push(Action::Recognize);
        }
        ui.menu_button("▾", |ui| {
            if ui
                .add_enabled(has_doc, Button::new("Распознать весь документ"))
                .clicked()
            {
                actions.push(Action::RecognizeWholeDocument);
                ui.close();
            }
            if ui
                .add_enabled(
                    has_doc,
                    Button::new("Экспортировать страницы в изображения…"),
                )
                .clicked()
            {
                actions.push(Action::ExportPageImages);
                ui.close();
            }
            if ui
                .add_enabled(has_doc, Button::new("Печать…"))
                .on_hover_text("Подготовить PDF и открыть системную печать")
                .clicked()
            {
                actions.push(Action::Print);
                ui.close();
            }
        });
        ui.add_enabled_ui(has_doc, |ui| {
            ui.menu_button("Конвертировать", |ui| {
                for format in TargetFormat::ALL {
                    if ui.button(format!("В {}", format.label())).clicked() {
                        actions.push(Action::Convert(format));
                        ui.close();
                    }
                }
            });
            ui.menu_button(
                "Конвертировать весь документ…",
                |ui| {
                    for format in TargetFormat::ALL {
                        if ui.button(format!("В {}", format.label())).clicked() {
                            actions.push(Action::ConvertWholeDocument(format));
                            ui.close();
                        }
                    }
                },
            );
        });
        ui.separator();

        if ui
            .button("Тема")
            .on_hover_text("Переключить тёмную/светлую тему")
            .clicked()
        {
            actions.push(Action::ToggleTheme);
        }
    });
}

fn render_tab_strip(ui: &mut Ui, headers: &[TabHeader], actions: &mut Vec<Action>) {
    ScrollArea::horizontal()
        .id_salt("page2bit-tab-strip")
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for header in headers {
                    let mut title = header.title.clone();
                    if header.dirty {
                        title.push_str(" *");
                    }
                    if ui.selectable_label(header.active, title).clicked() {
                        actions.push(Action::ActivateTab(header.index));
                    }
                    if ui
                        .small_button("×")
                        .on_hover_text("Закрыть вкладку (Ctrl+W)")
                        .clicked()
                    {
                        actions.push(Action::CloseTab(header.index));
                    }
                    ui.separator();
                }
            });
        });
}

fn render_thumbnail_sidebar(
    ui: &mut Ui,
    tab: &mut DocumentTab,
    env: &mut SidebarEnv<'_>,
    dropped_files: &[PathBuf],
    actions: &mut Vec<Action>,
) -> bool {
    let page_count = tab.session.page_count();
    let loaded = tab.loading_probe.is_none();
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.strong("Страницы");
        if loaded {
            let selected = tab
                .selection
                .selected()
                .iter()
                .filter(|&&index| index < page_count)
                .count();
            if selected > 0 {
                ui.label(format!("выбрано: {selected}"));
            } else {
                ui.label(format!("{page_count}"));
            }
        }
    });
    ui.separator();

    if page_count == 0 {
        ui.add_space(8.0);
        if !loaded {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Загрузка…");
            });
        } else {
            ui.label("Нет страниц");
            ui.add_space(4.0);
            ui.label("Вставьте файл через панель инструментов или перетащите его сюда.");
        }
    } else {
        let cell_height = THUMBNAIL_CELL_HEIGHT;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ScrollArea::vertical()
                .id_salt(("page2bit-thumbnails", tab.id))
                .auto_shrink([false, false])
                .show_rows(ui, cell_height, page_count, |ui, range| {
                    for index in range {
                        if index >= page_count {
                            break;
                        }
                        let Some(page_ref) = tab.session.pages().get(index).copied() else {
                            continue;
                        };
                        let (rect, response) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), cell_height),
                            Sense::click_and_drag(),
                        );
                        let selected = tab.selection.selected().contains(&index);
                        let accent = ui.visuals().selection.bg_fill;
                        let painter = ui.painter_at(rect);
                        if selected {
                            painter.rect_filled(rect.shrink(2.0), 4.0, accent.gamma_multiply(0.25));
                            painter.rect_stroke(
                                rect.shrink(2.0),
                                4.0,
                                Stroke::new(1.5, accent),
                                StrokeKind::Inside,
                            );
                        } else if response.hovered() {
                            painter.rect_filled(
                                rect.shrink(2.0),
                                4.0,
                                ui.visuals().widgets.hovered.bg_fill.gamma_multiply(0.35),
                            );
                        }

                        let base = tab
                            .session
                            .sources()
                            .iter()
                            .find(|source| source.id == page_ref.source)
                            .and_then(|source| {
                                source.info.page_sizes_pt.get(page_ref.index).copied()
                            })
                            .unwrap_or([595.28, 841.89]);
                        let max_w = (rect.width() - 20.0).max(1.0);
                        let max_h = THUMBNAIL_IMAGE_BOX_HEIGHT - 8.0;
                        let [thumb_w, thumb_h] =
                            fit_thumbnail_size(base, page_ref.rotation, max_w, max_h);
                        let image_area = Rect::from_min_size(
                            pos2(
                                rect.center().x - thumb_w / 2.0,
                                rect.top() + 4.0 + (max_h - thumb_h) / 2.0,
                            ),
                            egui::vec2(thumb_w, thumb_h),
                        );
                        let key = thumbnail_cache_key(page_ref.id, page_ref.rotation);
                        let cached_id = tab.thumbnails.get(&key).map(|texture| texture.id());
                        if thumb_w > 0.0 && thumb_h > 0.0 {
                            painter.rect_filled(
                                image_area.expand(1.0),
                                0.0,
                                Color32::from_gray(120),
                            );
                            painter.rect_filled(image_area, 0.0, Color32::WHITE);
                            if let Some(texture_id) = cached_id {
                                painter.image(
                                    texture_id,
                                    image_area,
                                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            } else {
                                let failed = tab.thumb_failed.contains(&key);
                                if loaded && !failed {
                                    let already_pending =
                                        tab.thumb_pending.values().any(|pending| pending == &key);
                                    if !already_pending {
                                        if let Some(worker_page) =
                                            thumbnail_worker_page(&tab.session, index)
                                        {
                                            *env.next_request_id =
                                                env.next_request_id.wrapping_add(1);
                                            let request_id = *env.next_request_id;
                                            tab.thumb_pending.insert(request_id, key.clone());
                                            env.pending_thumbnails.insert(request_id, tab.id);
                                            env.worker.send(WorkerCommand::RenderThumbnail {
                                                page: worker_page,
                                                height_px: THUMBNAIL_HEIGHT_PX,
                                                request_id,
                                            });
                                        }
                                    }
                                }
                                let placeholder = if failed { "!" } else { "…" };
                                painter.text(
                                    image_area.center(),
                                    Align2::CENTER_CENTER,
                                    placeholder,
                                    FontId::proportional(14.0),
                                    Color32::from_gray(120),
                                );
                            }
                        }
                        let label_color = if selected {
                            accent
                        } else {
                            ui.visuals().text_color()
                        };
                        painter.text(
                            pos2(
                                rect.center().x,
                                rect.top()
                                    + THUMBNAIL_IMAGE_BOX_HEIGHT
                                    + THUMBNAIL_LABEL_HEIGHT / 2.0,
                            ),
                            Align2::CENTER_CENTER,
                            format!("{}", index + 1),
                            FontId::proportional(13.0),
                            label_color,
                        );

                        if response.clicked() {
                            let (ctrl, shift) = ui.input(|i| {
                                (i.modifiers.ctrl || i.modifiers.command, i.modifiers.shift)
                            });
                            actions.push(Action::SelectPage { index, ctrl, shift });
                        }
                        response.dnd_set_drag_payload(ThumbnailDrag {
                            tab_id: tab.id,
                            from: index,
                        });
                        if response.dragged() {
                            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                        }
                        if let Some(drag) = response.dnd_hover_payload::<ThumbnailDrag>() {
                            if drag.tab_id == tab.id {
                                let pointer_y = ui
                                    .ctx()
                                    .pointer_latest_pos()
                                    .map(|p| p.y)
                                    .unwrap_or(rect.center().y);
                                let gap = if pointer_y < rect.center().y {
                                    index
                                } else {
                                    index + 1
                                };
                                let y = if gap == index {
                                    rect.top()
                                } else {
                                    rect.bottom()
                                };
                                let line_color = ui.visuals().selection.stroke.color;
                                painter.line_segment(
                                    [pos2(rect.left() + 6.0, y), pos2(rect.right() - 6.0, y)],
                                    Stroke::new(3.0, line_color),
                                );
                            }
                        }
                        if let Some(drag) = response.dnd_release_payload::<ThumbnailDrag>() {
                            if drag.tab_id == tab.id {
                                let pointer_y = ui
                                    .ctx()
                                    .pointer_latest_pos()
                                    .map(|p| p.y)
                                    .unwrap_or(rect.center().y);
                                let gap = if pointer_y < rect.center().y {
                                    index
                                } else {
                                    index + 1
                                };
                                if let Some(to) = reorder_destination(drag.from, gap, page_count) {
                                    actions.push(Action::MovePage {
                                        from: drag.from,
                                        to,
                                    });
                                }
                            }
                        }
                    }
                });
        });
        ui.add_space(4.0);
        ui.separator();
        ui.label(
            RichText::new("Перетащите файлы сюда, чтобы добавить их в конец документа").small(),
        );
    }

    if !dropped_files.is_empty() && loaded {
        let pointer = ui.ctx().pointer_latest_pos();
        let panel_rect = ui.max_rect();
        if pointer.is_some_and(|position| panel_rect.contains(position)) {
            return true;
        }
    }
    false
}

fn render_empty_state(ui: &mut Ui) {
    ui.vertical_centered(|ui| {
        ui.add_space(110.0);
        ui.heading(RichText::new("Page2Bit").size(28.0));
        ui.add_space(10.0);
        ui.label(RichText::new("Откройте PDF или изображение").size(EMPTY_STATE_ICON_SIZE));
        ui.add_space(4.0);
        ui.label("Перетащите файл в окно, нажмите «Открыть» или используйте Ctrl+O");
    });
}

fn render_loading(ui: &mut Ui, _size: Vec2) {
    ui.vertical_centered(|ui| {
        ui.add_space(130.0);
        ui.spinner();
        ui.add_space(8.0);
        ui.label("Открытие файла…");
    });
}

fn render_status_bar(ui: &mut Ui, info: &StatusInfo) {
    if info.loading {
        ui.label("Открытие файла…");
        if !info.title.is_empty() {
            ui.separator();
            ui.label(&info.title);
        }
        return;
    }
    if info.page_count > 0 {
        ui.label(format!("Страница {} / {}", info.page, info.page_count));
        ui.separator();
    } else {
        ui.label("Страница 0 / 0");
        ui.separator();
    }
    ui.label(format!("Масштаб: {:.0}%", info.zoom * 100.0));
    if info.view_rotation != 0 {
        ui.separator();
        ui.label(format!("Поворот вида: {}", info.view_rotation));
    }
    if info.pending {
        ui.separator();
        ui.label("Загрузка…");
    }
    if let Some(notice) = &info.notice {
        ui.separator();
        let first_line = notice.lines().next().unwrap_or(notice);
        let short: String = first_line.chars().take(120).collect();
        ui.colored_label(Color32::from_rgb(60, 150, 110), short);
    }
    if let Some(error) = &info.last_error {
        ui.separator();
        let first_line = error.lines().next().unwrap_or(error);
        let short: String = first_line.chars().take(100).collect();
        ui.colored_label(Color32::from_rgb(215, 75, 75), format!("Ошибка: {short}"));
    }
}

fn rgba_to_color_image(rendered: &RenderedPage) -> Option<ColorImage> {
    if rendered.width == 0 || rendered.height == 0 {
        return None;
    }
    let expected = rendered
        .width
        .checked_mul(rendered.height)?
        .checked_mul(4)?;
    if rendered.rgba.len() != expected {
        return None;
    }
    Some(ColorImage::from_rgba_unmultiplied(
        [rendered.width, rendered.height],
        &rendered.rgba,
    ))
}

fn show_tab_canvas(ui: &mut Ui, tab: &mut DocumentTab, available: Vec2, env: &mut CanvasEnv<'_>) {
    let DocumentTab {
        id: tab_id,
        session,
        view,
        generation,
        textures,
        pending,
        failed,
        page_goto,
        scroll_to_y,
        layout: stored_layout,
        viewport_height,
        texts,
        text_failed,
        text_epoch,
        text_selection,
        text_selection_key,
        search,
        ..
    } = tab;
    let page_count = session.page_count();
    if page_count == 0 {
        return;
    }
    let available_w = available.x.max(1.0);
    let available_h = available.y.max(1.0);
    let scrollbar = {
        let scroll = &ui.spacing().scroll;
        if scroll.floating {
            0.0
        } else {
            scroll.bar_width + scroll.bar_inner_margin + scroll.bar_outer_margin
        }
    };
    let content_width = (available_w - scrollbar).max(1.0);

    let (bases, rotations) = base_sizes_and_rotations(session, view);
    let current = view.current_page.min(page_count - 1);
    if view.fit == FitMode::Manual {
        view.zoom = clamp_zoom(view.zoom);
    } else {
        view.zoom = fit_zoom(
            bases[current],
            [content_width, available_h],
            rotations[current],
            view.fit,
            view.zoom,
        );
    }
    let zoom = view.zoom;
    let layout = page_layout(&bases, &rotations, zoom, content_width);
    *viewport_height = available_h;
    let mut scroll_to: Option<f32> = None;
    let mut goto_target: Option<usize> = None;
    if let Some(y) = scroll_to_y.take() {
        scroll_to = Some(y.max(0.0));
        goto_target = Some(view.current_page.min(page_count - 1));
    } else if let Some(target) = page_goto.take() {
        if target < layout.origins.len() {
            scroll_to = Some((layout.origins[target].y - 8.0).max(0.0));
            goto_target = Some(target);
            view.current_page = target;
        }
    }
    let scale_q = page_scale_q(zoom);
    let scale = zoom * PIXELS_PER_POINT;

    let mut scroll_area = ScrollArea::vertical()
        .id_salt(("page2bit-canvas", *tab_id))
        .auto_shrink([false, false])
        .max_height(available_h);
    if let Some(y) = scroll_to {
        scroll_area = scroll_area.vertical_scroll_offset(y);
    }
    let output = scroll_area.show_viewport(ui, |ui, viewport| {
        let scroll_y = viewport.min.y;
        let viewport_height_px = viewport.height().max(1.0);
        let range = visible_page_range(&layout, scroll_y, viewport_height_px);
        view.scroll_y = scroll_y;
        view.current_page = current_page_at(&layout, scroll_y, viewport_height_px);
        let canvas_height = layout.total_height.max(viewport_height_px);
        let (response, painter) =
            ui.allocate_painter(egui::vec2(content_width, canvas_height), Sense::hover());
        let origin = response.rect.min;
        let dark = ui.visuals().dark_mode;
        let canvas_bg = if dark {
            Color32::from_rgb(36, 37, 41)
        } else {
            Color32::from_rgb(188, 191, 196)
        };
        let page_border = if dark {
            Color32::from_rgb(18, 18, 20)
        } else {
            Color32::from_rgb(148, 150, 156)
        };
        let hint_color = if dark {
            Color32::from_rgb(170, 172, 178)
        } else {
            Color32::from_rgb(90, 92, 98)
        };
        painter.rect_filled(response.rect, 0.0, canvas_bg);
        for index in range.clone() {
            let Some(page_ref) = session.pages().get(index).copied() else {
                continue;
            };
            let rect = Rect::from_min_size(
                origin + egui::vec2(layout.origins[index].x, layout.origins[index].y),
                egui::vec2(layout.sizes_px[index][0], layout.sizes_px[index][1]),
            );
            painter.rect_filled(rect.expand(2.0), 0.0, page_border);
            painter.rect_filled(rect, 0.0, Color32::WHITE);
            let effective = effective_rotation(page_ref.rotation, view.view_rotation);
            let key = CacheKey::Page {
                page_id: page_ref.id,
                rotation: effective,
                scale_q,
            };
            if let Some(texture) = textures.get(&key) {
                painter.image(
                    texture.id(),
                    rect,
                    Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            } else if failed.contains(&key) {
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "Не удалось отобразить страницу",
                    FontId::proportional(16.0),
                    Color32::from_rgb(190, 70, 70),
                );
            } else {
                let already_pending = pending.values().any(|(pending_key, _)| pending_key == &key);
                if !already_pending {
                    if let Some(worker_page) = worker_page_for(session, view, index) {
                        *env.next_request_id = env.next_request_id.wrapping_add(1);
                        let request_id = *env.next_request_id;
                        pending.insert(request_id, (key, index));
                        env.pending_renders.insert(request_id, *tab_id);
                        env.worker.send(WorkerCommand::RenderPage {
                            page: worker_page,
                            scale,
                            generation: *generation,
                            request_id,
                        });
                    }
                }
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "Загрузка…",
                    FontId::proportional(16.0),
                    hint_color,
                );
            }

            // Lazily extract the text layer of every visible page once per
            // page id + effective rotation.
            let text_key = TextCacheKey {
                page_id: page_ref.id,
                rotation: effective,
            };
            if !texts.contains(&text_key) && !text_failed.contains(&text_key) {
                let already_pending = env.pending_text.values().any(|pending_text| {
                    pending_text.tab_id == *tab_id && pending_text.key == text_key
                });
                if !already_pending {
                    if let Some(worker_page) = worker_page_for(session, view, index) {
                        *env.next_request_id = env.next_request_id.wrapping_add(1);
                        let request_id = *env.next_request_id;
                        env.pending_text.insert(
                            request_id,
                            PendingText {
                                tab_id: *tab_id,
                                page_index: index,
                                key: text_key,
                                purpose: TextRequestPurpose::Visible,
                                epoch: *text_epoch,
                            },
                        );
                        env.worker.send(WorkerCommand::ExtractText {
                            page: worker_page,
                            request_id,
                        });
                    }
                }
            }
        }

        let pointer_opt = ui.input(|i| i.pointer.latest_pos());
        let primary_pressed = ui.input(|i| i.pointer.primary_pressed());
        let primary_down = ui.input(|i| i.pointer.primary_down());
        let primary_released = ui.input(|i| i.pointer.primary_released());
        let page_at = |position: Pos2| -> Option<usize> {
            (0..page_count).find(|&index| {
                if layout.origins.len() <= index || layout.sizes_px.len() <= index {
                    return false;
                }
                let rect = Rect::from_min_size(
                    origin + egui::vec2(layout.origins[index].x, layout.origins[index].y),
                    egui::vec2(layout.sizes_px[index][0], layout.sizes_px[index][1]),
                );
                rect.contains(position)
            })
        };
        let page_screen_origin = |index: usize| -> Pos2 {
            origin + egui::vec2(layout.origins[index].x, layout.origins[index].y)
        };
        let layer_key_for = |index: usize| -> Option<TextCacheKey> {
            let page_ref = session.pages().get(index).copied()?;
            Some(TextCacheKey {
                page_id: page_ref.id,
                rotation: effective_rotation(page_ref.rotation, view.view_rotation),
            })
        };

        // Text selection interaction: a left press arms a drag; moving past
        // the threshold turns it into a glyph-range selection on that page.
        let allow_text_interaction = env.text_interaction_enabled && !env.region_tool.active;
        if let Some(pointer) = pointer_opt.filter(|_| allow_text_interaction) {
            let contains_pointer = response.rect.contains(pointer);

            if primary_pressed && contains_pointer {
                // A new press always clears the previous selection; a plain
                // click re-selects the glyph under the pointer on release.
                text_selection.clear();
                *text_selection_key = None;
                if let Some(page_index) = page_at(pointer) {
                    *env.text_drag = Some(TextDrag {
                        tab_id: *tab_id,
                        page_index,
                        start_screen: pointer,
                        anchor: None,
                        dragging: false,
                    });
                } else {
                    *env.text_drag = None;
                }
            }

            let is_our_drag = env
                .text_drag
                .as_ref()
                .is_some_and(|drag| drag.tab_id == *tab_id);
            if is_our_drag && primary_down {
                if let Some(drag) = env.text_drag.as_mut() {
                    let page_index = drag.page_index;
                    let moved = (pointer - drag.start_screen).length() > TEXT_DRAG_THRESHOLD_PX;
                    if page_index < page_count && (drag.dragging || moved) {
                        if let Some(text_key) = layer_key_for(page_index) {
                            if let Some(layer) = texts.get(&text_key) {
                                let page_origin_screen = page_screen_origin(page_index);
                                if drag.anchor.is_none() {
                                    if let Some(anchor) = glyph_at(
                                        layer,
                                        screen_to_display(
                                            page_origin_screen,
                                            zoom,
                                            drag.start_screen,
                                        ),
                                    ) {
                                        drag.anchor = Some(anchor);
                                        drag.dragging = true;
                                        *text_selection_key = Some(text_key);
                                        text_selection.anchor = Some(anchor);
                                        text_selection.focus = Some(anchor);
                                    }
                                }
                                if drag.dragging && text_selection.anchor.is_some() {
                                    if let Some(focus) = glyph_at(
                                        layer,
                                        screen_to_display(page_origin_screen, zoom, pointer),
                                    ) {
                                        text_selection.focus = Some(focus);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if is_our_drag && (primary_released || !primary_down) {
                if let Some(drag) = env.text_drag.take() {
                    if !drag.dragging && drag.tab_id == *tab_id {
                        // Plain click: select the glyph containing the click,
                        // otherwise the selection stays cleared.
                        let page_index = drag.page_index;
                        if page_index < page_count {
                            if let Some(text_key) = layer_key_for(page_index) {
                                let hit = texts.get(&text_key).and_then(|layer| {
                                    let point = screen_to_display(
                                        page_screen_origin(page_index),
                                        zoom,
                                        pointer,
                                    );
                                    glyph_containing(layer, point)
                                });
                                if let Some(point) = hit {
                                    *text_selection_key = Some(text_key);
                                    text_selection.anchor = Some(point);
                                    text_selection.focus = Some(point);
                                }
                            }
                        }
                    }
                }
            }
        }

        // Region tool: crosshair drag creates a clamped marquee selection.
        let mut region_preview: Option<Rect> = None;
        let allow_region_interaction = env.text_interaction_enabled && env.region_tool.active;
        if allow_region_interaction {
            if let Some(pointer) = pointer_opt {
                let contains_pointer = response.rect.contains(pointer);
                if contains_pointer {
                    ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
                }
                if primary_pressed && contains_pointer {
                    if let Some(page_index) = page_at(pointer) {
                        if let Some(page_ref) = session.pages().get(page_index).copied() {
                            env.region_tool.drag = Some(RegionDrag {
                                page_index,
                                page_id: page_ref.id,
                                start_screen: pointer,
                            });
                            env.region_tool.selection = None;
                        }
                    }
                }
                if primary_down {
                    if let Some(drag) = env.region_tool.drag.as_ref() {
                        let index = drag.page_index;
                        if index < page_count {
                            let page_origin_screen = page_screen_origin(index);
                            let displayed = displayed_size_pt(bases[index], rotations[index]);
                            if let Some(rect_pt) = region_to_display_rect(
                                page_origin_screen,
                                zoom,
                                displayed,
                                drag.start_screen,
                                pointer,
                            ) {
                                region_preview =
                                    Some(region_screen_rect(page_origin_screen, zoom, rect_pt));
                            }
                        }
                    }
                }
                if primary_released || !primary_down {
                    if let Some(drag) = env.region_tool.drag.take() {
                        let index = drag.page_index;
                        let valid_page = index < page_count
                            && session
                                .pages()
                                .get(index)
                                .is_some_and(|page_ref| page_ref.id == drag.page_id);
                        if valid_page {
                            let page_origin_screen = page_screen_origin(index);
                            let displayed = displayed_size_pt(bases[index], rotations[index]);
                            if let Some(rect_pt) = region_to_display_rect(
                                page_origin_screen,
                                zoom,
                                displayed,
                                drag.start_screen,
                                pointer,
                            ) {
                                env.region_tool.selection = Some(RegionSelection {
                                    page_index: index,
                                    page_id: drag.page_id,
                                    rect_display_pt: rect_pt,
                                    dpi: DEFAULT_REGION_DPI,
                                });
                            }
                        }
                    }
                }
            } else if primary_released || !primary_down {
                // Pointer left the window while dragging: drop the drag
                // cleanly instead of keeping it stuck.
                env.region_tool.drag = None;
            }
        }

        // Highlights above the page textures: search matches first, then the
        // active selection so it stays visible over a match.
        for index in range {
            let Some(page_ref) = session.pages().get(index).copied() else {
                continue;
            };
            let page_rect = Rect::from_min_size(
                origin + egui::vec2(layout.origins[index].x, layout.origins[index].y),
                egui::vec2(layout.sizes_px[index][0], layout.sizes_px[index][1]),
            );
            let page_origin_screen = page_rect.min;
            let effective = effective_rotation(page_ref.rotation, view.view_rotation);
            let text_key = TextCacheKey {
                page_id: page_ref.id,
                rotation: effective,
            };

            for (hit_index, hit) in search.matches.iter().enumerate() {
                if hit.page_index != index {
                    continue;
                }
                let hit_rect = glyph_rect_screen(page_origin_screen, zoom, hit.bbox);
                if !hit_rect.is_positive() {
                    continue;
                }
                let active = search.active == Some(hit_index);
                let color = if active {
                    Color32::from_rgba_unmultiplied(255, 132, 32, 135)
                } else {
                    Color32::from_rgba_unmultiplied(255, 212, 64, 115)
                };
                painter.rect_filled(hit_rect.expand(1.0), 1.0, color);
                if active {
                    painter.rect_stroke(
                        hit_rect.expand(1.0),
                        1.0,
                        Stroke::new(1.5, Color32::from_rgb(220, 90, 10)),
                        StrokeKind::Outside,
                    );
                }
            }

            if *text_selection_key == Some(text_key) && text_selection.is_active() {
                if let Some(layer) = texts.get(&text_key) {
                    for bbox in selection_rects(layer, text_selection) {
                        let rect = glyph_rect_screen(page_origin_screen, zoom, bbox);
                        if rect.is_positive() {
                            painter.rect_filled(
                                rect,
                                1.0,
                                Color32::from_rgba_unmultiplied(70, 130, 235, 95),
                            );
                        }
                    }
                }
            }
        }

        // Region selection overlay and live drag preview.
        if let Some(selection) = env.region_tool.selection.as_ref() {
            if let Some(page_ref) = session.pages().get(selection.page_index) {
                if page_ref.id == selection.page_id
                    && selection.page_index < layout.origins.len()
                    && selection.page_index < layout.sizes_px.len()
                {
                    let page_origin_screen = origin
                        + egui::vec2(
                            layout.origins[selection.page_index].x,
                            layout.origins[selection.page_index].y,
                        );
                    let page_rect = Rect::from_min_size(
                        page_origin_screen,
                        egui::vec2(
                            layout.sizes_px[selection.page_index][0],
                            layout.sizes_px[selection.page_index][1],
                        ),
                    );
                    let screen =
                        region_screen_rect(page_origin_screen, zoom, selection.rect_display_pt)
                            .intersect(page_rect);
                    if screen.is_positive() {
                        painter.rect_filled(
                            screen,
                            0.0,
                            Color32::from_rgba_unmultiplied(60, 140, 255, 45),
                        );
                        painter.rect_stroke(
                            screen,
                            0.0,
                            Stroke::new(1.5, Color32::from_rgb(60, 140, 255)),
                            StrokeKind::Inside,
                        );
                    }
                }
            }
        }
        if let Some(preview) = region_preview {
            painter.rect_filled(
                preview,
                0.0,
                Color32::from_rgba_unmultiplied(60, 140, 255, 50),
            );
            painter.rect_stroke(
                preview,
                0.0,
                Stroke::new(1.5, Color32::from_rgb(60, 140, 255)),
                StrokeKind::Inside,
            );
        }
    });
    let actual_offset = output.state.clamped_offset().y;
    view.scroll_y = actual_offset;
    view.current_page =
        goto_target.unwrap_or_else(|| current_page_at(&layout, actual_offset, available_h));
    *stored_layout = layout;
}

fn render_search_bar(ui: &mut Ui, tab: &mut DocumentTab, actions: &mut Vec<SearchBarAction>) {
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.label("Поиск:");
        let focus_requested = std::mem::take(&mut tab.search_focus_requested);
        let response = ui.add(
            TextEdit::singleline(&mut tab.search.query)
                .id_salt(("page2bit-search-input", tab.id))
                .hint_text("Текст для поиска…")
                .desired_width(260.0),
        );
        if focus_requested {
            response.request_focus();
        }
        if response.changed() {
            search_query_changed(tab);
        }
        let (enter, escape, shift) = ui.input(|i| {
            (
                i.key_pressed(Key::Enter),
                i.key_pressed(Key::Escape),
                i.modifiers.shift,
            )
        });
        if escape && response.has_focus() {
            actions.push(SearchBarAction::Close);
        } else if enter && response.has_focus() {
            let query = tab.search.query.trim().to_string();
            if !query.is_empty() && !tab.search_run.active {
                if tab.search_run.query != query || tab.search_run.cancelled {
                    actions.push(SearchBarAction::StartSearch(query));
                } else if shift {
                    actions.push(SearchBarAction::Prev);
                } else {
                    actions.push(SearchBarAction::Next);
                }
                response.request_focus();
            }
        }
        if tab.search_run.active {
            ui.spinner();
            ui.label(format!(
                "Поиск… {}/{}",
                tab.search_run.searched_pages, tab.search_run.total_pages
            ));
            if ui
                .button("Отмена")
                .on_hover_text("Остановить поиск (Esc)")
                .clicked()
            {
                actions.push(SearchBarAction::Cancel);
            }
        } else {
            let query = tab.search.query.trim();
            if tab.search_run.cancelled && tab.search_run.query == query {
                ui.label("поиск отменён");
            } else if !query.is_empty() && tab.search_run.query == query {
                let matches = tab.search.matches.len();
                if matches == 0 {
                    ui.label("нет совпадений");
                } else {
                    let current = tab
                        .search
                        .active
                        .map(|index| index.min(matches - 1) + 1)
                        .unwrap_or(1);
                    ui.label(format!("{current}/{matches}"));
                }
            }
        }
        let can_navigate = !tab.search_run.active && !tab.search.matches.is_empty();
        if ui
            .add_enabled(can_navigate, Button::new("<"))
            .on_hover_text("Предыдущее совпадение (Shift+Enter)")
            .clicked()
        {
            actions.push(SearchBarAction::Prev);
        }
        if ui
            .add_enabled(can_navigate, Button::new(">"))
            .on_hover_text("Следующее совпадение (Enter)")
            .clicked()
        {
            actions.push(SearchBarAction::Next);
        }
        if ui
            .button("Экспортировать текст…")
            .on_hover_text("Сохранить выделенный или весь текст страницы в .txt/.md")
            .clicked()
        {
            actions.push(SearchBarAction::ExportText);
        }
        if ui
            .button("Закрыть")
            .on_hover_text("Закрыть поиск и снять выделение (Esc)")
            .clicked()
        {
            actions.push(SearchBarAction::Close);
        }
    });
    if !tab.search_run.active && !tab.ocr_search_hits.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label("OCR:");
            for hit in &tab.ocr_search_hits {
                let label = format!("стр. {} — {}", hit.page_index + 1, hit.snippet);
                if ui.link(label).on_hover_text("Перейти к странице").clicked() {
                    actions.push(SearchBarAction::GotoOcrHit(hit.page_index));
                }
            }
        });
    }
    ui.add_space(2.0);
}

/// Apply a user edit of the search query: cancel any in-flight scan, drop
/// stale hits for the previous query and schedule the debounced search. The
/// query text in `tab.search.query` belongs to the input and is left intact.
fn search_query_changed(tab: &mut DocumentTab) {
    if tab.search_run.active {
        tab.search_run.cancel();
    }
    tab.search.matches.clear();
    tab.search.active = None;
    tab.ocr_search_hits.clear();
    tab.search_edit_at = Some(Instant::now());
}

/// Recompute OCR search hits for the active search query, keeping only
/// recognized pages that have no PDFium text layer.
fn update_ocr_search_hits(tab: &mut DocumentTab) {
    let query = tab.search.query.trim().to_string();
    if query.is_empty() {
        tab.ocr_search_hits.clear();
        return;
    }
    let hits = search_ocr_text(&tab.session, &query);
    let view_rotation = tab.view.view_rotation;
    let mut kept = Vec::new();
    for hit in hits {
        let has_pdf_text = tab
            .session
            .pages()
            .get(hit.page_index)
            .map(|page_ref| {
                let key = TextCacheKey {
                    page_id: page_ref.id,
                    rotation: effective_rotation(page_ref.rotation, view_rotation),
                };
                tab.texts
                    .get(&key)
                    .is_some_and(|layer| !layer.text.text.trim().is_empty())
            })
            .unwrap_or(false);
        if !has_pdf_text {
            kept.push(hit);
        }
    }
    tab.ocr_search_hits = kept;
}

/// Selected text of `tab` using the cached layer it refers to, if non-empty.
fn active_selection_text(tab: &DocumentTab) -> Option<String> {
    let key = tab.text_selection_key?;
    if !tab.text_selection.is_active() {
        return None;
    }
    let layer = tab.texts.get(&key)?;
    let text = selection_text(layer, &tab.text_selection);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// Scroll `tab` so the search match is visible (or fall back to page-level
/// scrolling when no layout is available yet).
fn navigate_to_hit(tab: &mut DocumentTab, hit: &SearchHit) {
    let count = tab.session.page_count();
    if hit.page_index >= count {
        return;
    }
    tab.view.current_page = hit.page_index;
    let zoom = tab.view.zoom;
    let layout = &tab.layout;
    let have_layout = zoom.is_finite()
        && zoom > 0.0
        && layout.origins.len() == count
        && layout.sizes_px.len() == count;
    if !have_layout {
        tab.page_goto = Some(hit.page_index);
        tab.scroll_to_y = None;
        return;
    }
    let page_origin = layout.origins[hit.page_index];
    let rect = glyph_rect_screen(page_origin, zoom, hit.bbox);
    if !rect.is_positive() {
        tab.page_goto = Some(hit.page_index);
        tab.scroll_to_y = None;
        return;
    }
    let view_h = tab.viewport_height.max(1.0);
    let margin = SCROLL_MATCH_MARGIN_PX.min(view_h * 0.25);
    let visible_top = tab.view.scroll_y + margin;
    let visible_bottom = tab.view.scroll_y + view_h - margin;
    if rect.min.y < visible_top || rect.max.y > visible_bottom {
        let max_scroll = (layout.total_height - view_h).max(0.0);
        let target = (rect.center().y - view_h * 0.5).clamp(0.0, max_scroll);
        tab.scroll_to_y = Some(target);
        tab.page_goto = None;
    } else {
        tab.scroll_to_y = None;
        tab.page_goto = None;
    }
}

fn text_export_base_name(tab: &DocumentTab) -> String {
    tab.path
        .as_ref()
        .and_then(|path| path.file_stem())
        .map(|stem| stem.to_string_lossy().into_owned())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| {
            if tab.title.is_empty() {
                "документ".to_string()
            } else {
                tab.title.clone()
            }
        })
}

fn default_text_name(tab: &DocumentTab, selection: bool) -> String {
    let base = text_export_base_name(tab);
    if selection {
        format!("{base}-выделение.txt")
    } else {
        format!("{base}-стр{}.txt", tab.view.current_page + 1)
    }
}

fn conversion_job_label(indices: &[usize], total_pages: usize) -> String {
    if indices.len() == 1 {
        format!("Страница {}", indices[0] + 1)
    } else if indices.len() == total_pages && total_pages > 1 {
        "Весь документ".to_string()
    } else {
        format!("Страниц: {}", indices.len())
    }
}

fn region_document_text(document: &Document) -> String {
    document
        .pages
        .iter()
        .map(page_plain_text)
        .filter(|text| !text.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn encode_rendered_png(rendered: &RenderedPage) -> Result<Vec<u8>, String> {
    let width = u32::try_from(rendered.width)
        .map_err(|_| "некорректный размер изображения области".to_string())?;
    let height = u32::try_from(rendered.height)
        .map_err(|_| "некорректный размер изображения области".to_string())?;
    let expected = rendered
        .width
        .checked_mul(rendered.height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "некорректный размер изображения области".to_string())?;
    if width == 0 || height == 0 || rendered.rgba.len() != expected {
        return Err("некорректный размер изображения области".to_string());
    }
    let image = image::RgbaImage::from_raw(width, height, rendered.rgba.clone())
        .ok_or_else(|| "некорректный размер изображения области".to_string())?;
    let mut cursor = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|err| format!("не удалось закодировать PNG: {err}"))?;
    Ok(cursor.into_inner())
}

fn encode_rendered_jpeg(rendered: &RenderedPage) -> Result<Vec<u8>, String> {
    let width = u32::try_from(rendered.width)
        .map_err(|_| "некорректный размер изображения области".to_string())?;
    let height = u32::try_from(rendered.height)
        .map_err(|_| "некорректный размер изображения области".to_string())?;
    let expected = rendered
        .width
        .checked_mul(rendered.height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "некорректный размер изображения области".to_string())?;
    if width == 0 || height == 0 || rendered.rgba.len() != expected {
        return Err("некорректный размер изображения области".to_string());
    }
    let mut rgb = Vec::with_capacity(rendered.width * rendered.height * 3);
    for pixel in rendered.rgba.as_chunks::<4>().0 {
        let alpha = u32::from(pixel[3]);
        let blend = |channel: u8| -> u8 {
            ((u32::from(channel) * alpha + 255 * (255 - alpha)) / 255) as u8
        };
        rgb.push(blend(pixel[0]));
        rgb.push(blend(pixel[1]));
        rgb.push(blend(pixel[2]));
    }
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
    encoder
        .encode(&rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|err| format!("не удалось закодировать JPEG: {err}"))?;
    Ok(out)
}

fn encode_rendered_image(
    rendered: &RenderedPage,
    format: ImageExportFormat,
) -> Result<Vec<u8>, String> {
    match format {
        ImageExportFormat::Png => encode_rendered_png(rendered),
        ImageExportFormat::Jpeg => encode_rendered_jpeg(rendered),
    }
}

/// Build arboard image data from a rendered page: arboard expects raw RGBA8
/// row-major pixels (`width * height * 4` bytes), not encoded image files.
fn clipboard_image_data(rendered: &RenderedPage) -> Result<arboard::ImageData<'_>, String> {
    let expected = rendered
        .width
        .checked_mul(rendered.height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "некорректный размер изображения области".to_string())?;
    if rendered.width == 0 || rendered.height == 0 || rendered.rgba.len() != expected {
        return Err("некорректный размер изображения области".to_string());
    }
    Ok(arboard::ImageData {
        width: rendered.width,
        height: rendered.height,
        bytes: std::borrow::Cow::Borrowed(rendered.rgba.as_slice()),
    })
}

fn copy_rendered_to_clipboard(rendered: &RenderedPage) -> Result<(), String> {
    let image = clipboard_image_data(rendered)?;
    let mut clipboard =
        arboard::Clipboard::new().map_err(|err| format!("буфер обмена недоступен: {err}"))?;
    clipboard.set_image(image).map_err(|err| err.to_string())
}

fn image_extension(format: ImageExportFormat) -> &'static str {
    match format {
        ImageExportFormat::Png => "png",
        ImageExportFormat::Jpeg => "jpg",
    }
}

fn image_format_label(format: ImageExportFormat) -> &'static str {
    match format {
        ImageExportFormat::Png => "PNG",
        ImageExportFormat::Jpeg => "JPEG",
    }
}

fn default_region_name(tab: &DocumentTab, format: ImageExportFormat) -> String {
    format!(
        "{}-region.{}",
        text_export_base_name(tab),
        image_extension(format)
    )
}

fn ask_image_save_path(format: ImageExportFormat, default_name: &str) -> Option<PathBuf> {
    let extension = image_extension(format);
    let label = image_format_label(format);
    let mut path = rfd::FileDialog::new()
        .set_title(format!("Сохранить область ({label})"))
        .add_filter(label, &[extension])
        .set_file_name(default_name)
        .save_file()?;
    if path.extension().is_none() {
        path.set_extension(extension);
    }
    Some(path)
}

fn validate_dpi_value(value: f32) -> Result<f32, String> {
    if !value.is_finite() || !(MIN_EXPORT_DPI..=MAX_EXPORT_DPI).contains(&value) {
        Err(format!(
            "DPI должен быть в диапазоне от {:.0} до {:.0}",
            MIN_EXPORT_DPI, MAX_EXPORT_DPI
        ))
    } else {
        Ok(value)
    }
}

fn parse_dpi_input(text: &str) -> Result<f32, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(format!(
            "Укажите DPI (от {:.0} до {:.0})",
            MIN_EXPORT_DPI, MAX_EXPORT_DPI
        ));
    }
    let value: f32 = trimmed.parse().map_err(|_| {
        format!("DPI должен быть числом от {MIN_EXPORT_DPI:.0} до {MAX_EXPORT_DPI:.0}")
    })?;
    validate_dpi_value(value)
}

fn page_export_scope(tab: &DocumentTab) -> (Vec<usize>, String) {
    let count = tab.session.page_count();
    let selected: Vec<usize> = tab
        .selection
        .selected()
        .iter()
        .copied()
        .filter(|&index| index < count)
        .collect();
    if selected.is_empty() {
        ((0..count).collect(), "Все страницы".to_string())
    } else {
        let label = format!("Выбранные страницы ({})", selected.len());
        (selected, label)
    }
}

fn validate_page_export_dialog(dialog: &PageExportDialog) -> Result<PageExportSettings, String> {
    let pattern = dialog.pattern.trim();
    if pattern.is_empty() {
        return Err("Укажите шаблон имени файла".to_string());
    }
    if pattern.contains('/') || pattern.contains('\\') {
        return Err("Шаблон имени не должен содержать / или \\".to_string());
    }
    let out_dir = dialog
        .out_dir
        .clone()
        .ok_or_else(|| "Выберите папку для сохранения".to_string())?;
    if !out_dir.is_dir() {
        return Err("Выбранная папка не существует".to_string());
    }
    let scale = if dialog.use_original {
        ExportScale::Original
    } else {
        ExportScale::Dpi(parse_dpi_input(&dialog.dpi_text)?)
    };
    Ok(PageExportSettings {
        scale,
        out_dir,
        pattern: pattern.to_string(),
    })
}

fn ask_convert_save_path(format: TargetFormat, default_name: &str) -> Option<PathBuf> {
    let extension = format.extension();
    let mut path = rfd::FileDialog::new()
        .set_title(format!("Сохранить как {}", format.label()))
        .add_filter(format.label(), &[extension])
        .set_file_name(default_name)
        .save_file()?;
    if path.extension().is_none() {
        path.set_extension(extension);
    }
    Some(path)
}

fn ask_text_save_path(tab: &DocumentTab, selection: bool) -> Option<PathBuf> {
    let mut path = rfd::FileDialog::new()
        .set_title("Экспортировать текст")
        .add_filter("Текст", &["txt"])
        .add_filter("Markdown", &["md"])
        .set_file_name(default_text_name(tab, selection))
        .save_file()?;
    if path.extension().is_none() {
        path.set_extension("txt");
    }
    Some(path)
}

/// Write `text` to `path` via a temporary file in the same directory and a
/// rename, so a failed write never truncates an existing target.
fn write_text_atomic(path: &Path, text: &str) -> Result<(), String> {
    let file_name = path
        .file_name()
        .ok_or_else(|| format!("некорректный путь: {}", path.display()))?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temp_path = parent.join(format!(
        ".{}.{}.tmp",
        file_name.to_string_lossy(),
        std::process::id()
    ));
    let result = std::fs::write(&temp_path, text.as_bytes())
        .and_then(|()| std::fs::rename(&temp_path, path));
    match result {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = std::fs::remove_file(&temp_path);
            Err(err.to_string())
        }
    }
}

fn ask_save_path(title: &str, default_name: &str) -> Option<PathBuf> {
    let mut path = rfd::FileDialog::new()
        .set_title(title)
        .add_filter("PDF", &PDF_EXTENSIONS)
        .set_file_name(default_name)
        .save_file()?;
    ensure_pdf_extension(&mut path);
    Some(path)
}

fn ensure_pdf_extension(path: &mut PathBuf) {
    if path.extension().is_none() {
        path.set_extension("pdf");
    }
}

fn is_pdf_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
}

fn default_save_name(tab: &DocumentTab) -> String {
    if let Some(path) = &tab.path {
        let stem = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .filter(|stem| !stem.is_empty())
            .unwrap_or_else(|| "document".to_string());
        format!("{stem}.pdf")
    } else {
        let title = if tab.title.is_empty() {
            "Без имени"
        } else {
            tab.title.as_str()
        };
        format!("{title}.pdf")
    }
}

fn default_extract_name(tab: &DocumentTab) -> String {
    let base = tab
        .path
        .as_ref()
        .and_then(|path| path.file_stem())
        .map(|stem| stem.to_string_lossy().into_owned())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| "Страницы".to_string());
    format!("{base}-страницы.pdf")
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use egui::{
        Context, Pos2, RawInput, Rect, Vec2, ViewportEvent, ViewportId, ViewportInfo,
        ViewportOutput,
    };

    use super::*;

    /// PDFium is process-wide; app tests that touch it must not run two workers
    /// concurrently.
    static APP_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn copy_shortcut_accepts_egui_copy_event_and_key() {
        // egui-winit converts Ctrl+C into Event::Copy and withholds Key::C.
        assert!(copy_requested(false, &[egui::Event::Copy]));
        assert!(copy_requested(true, &[]));
        assert!(!copy_requested(false, &[]));
        assert!(!copy_requested(
            false,
            &[egui::Event::Key {
                key: Key::F,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }]
        ));
    }

    fn frame_output(
        app: &mut Page2BitApp,
        ctx: &Context,
        viewports: egui::ViewportIdMap<ViewportInfo>,
    ) -> egui::FullOutput {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
            max_texture_side: Some(8192),
            ..Default::default()
        };
        if !viewports.is_empty() {
            input.viewports = viewports;
        }
        let mut output = ctx.run_ui(input, |ui| app.update_ui(ui));
        // Headless frames have no renderer to consume texture uploads.
        output.textures_delta.clear();
        output
    }

    fn frame(app: &mut Page2BitApp, ctx: &Context) {
        let _ = frame_output(app, ctx, Default::default());
    }

    fn key_frame(
        app: &mut Page2BitApp,
        ctx: &Context,
        key: Key,
        modifiers: egui::Modifiers,
    ) -> egui::FullOutput {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
            max_texture_side: Some(8192),
            ..Default::default()
        };
        input.events.push(egui::Event::ModifiersChanged(modifiers));
        input.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
        let mut output = ctx.run_ui(input, |ui| app.update_ui(ui));
        output.textures_delta.clear();
        output
    }

    fn pump_until(
        app: &mut Page2BitApp,
        ctx: &Context,
        timeout: Duration,
        mut done: impl FnMut(&Page2BitApp) -> bool,
    ) -> bool {
        let start = Instant::now();
        loop {
            frame(app, ctx);
            if done(app) {
                return true;
            }
            if start.elapsed() >= timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn png(path: &Path, width: u32, height: u32, color: [u8; 4]) {
        image::RgbaImage::from_pixel(width, height, image::Rgba(color))
            .save(path)
            .unwrap();
    }

    fn viewport_commands(output: &egui::FullOutput) -> Vec<ViewportCommand> {
        output
            .viewport_output
            .get(&ViewportId::ROOT)
            .map(|viewport: &ViewportOutput| viewport.commands.clone())
            .unwrap_or_default()
    }

    fn close_event_viewports() -> egui::ViewportIdMap<ViewportInfo> {
        let mut viewports = egui::ViewportIdMap::default();
        viewports.insert(
            ViewportId::ROOT,
            ViewportInfo {
                events: vec![ViewportEvent::Close],
                ..Default::default()
            },
        );
        viewports
    }

    #[test]
    fn opens_image_renders_visible_page_and_recovers_from_corrupt_file() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let png_path = temp.path().join("page.png");
        png(&png_path, 64, 48, [30, 90, 200, 255]);
        let corrupt_path = temp.path().join("corrupt.pdf");
        std::fs::write(&corrupt_path, b"this is not a pdf").unwrap();

        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(vec![png_path.clone()]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .first()
                    .is_some_and(|tab| tab.session.page_count() == 1 && !tab.textures.is_empty())
            }),
            "image tab did not render: error={:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none());
        {
            let tab = &app.tabs[0];
            assert_eq!(tab.session.page_count(), 1);
            assert_eq!(tab.view.fit, FitMode::Width);
            assert!(tab.view.zoom > 0.0);
            assert!(tab.pending.is_empty());
        }
        assert!(app.pending_renders.is_empty());

        // A corrupt PDF shows the modal error dialog and removes its
        // placeholder tab, but the app keeps running.
        app.open_path(corrupt_path);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs.len() == 1 && app.error_dialog.is_some()
            }),
            "corrupt file did not produce an error dialog"
        );
        let message = app.error_dialog.clone().unwrap();
        assert!(message.contains("corrupt.pdf"), "message: {message}");
        assert_eq!(app.tabs.len(), 1);

        // Closing the dialog and opening another file still works.
        app.error_dialog = None;
        app.last_error = None;
        app.open_path(png_path);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs.len() == 2 && app.tabs.iter().all(|tab| !tab.textures.is_empty())
            }),
            "app did not recover after error: {:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none());

        // Tabs can be closed down to the empty state.
        app.close_tab(1);
        app.close_tab(0);
        assert!(app.tabs.is_empty());
        frame(&mut app, &ctx);
    }

    #[test]
    fn thumbnails_selection_page_ops_undo_redo_and_move() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let a_png = temp.path().join("a.png");
        let b_png = temp.path().join("b.png");
        png(&a_png, 64, 48, [200, 40, 40, 255]);
        png(&b_png, 80, 60, [40, 200, 80, 255]);

        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(vec![a_png.clone()]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs.first().is_some_and(|tab| {
                    tab.session.page_count() == 1
                        && !tab.textures.is_empty()
                        && !tab.thumbnails.is_empty()
                        && tab.thumb_pending.is_empty()
                })
            }),
            "initial tab/thumbnail did not render: error={:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none());
        let tab_id = app.tabs[0].id;
        let first_id = app.tabs[0].session.pages()[0].id;
        assert!(!app.tabs[0].session.dirty());

        // Operations without a selection are no-ops (Extract shows a hint).
        app.delete_selected();
        app.rotate_selected_pages(90);
        app.duplicate_selected();
        assert_eq!(app.tabs[0].session.page_count(), 1);
        assert!(!app.tabs[0].session.dirty());
        app.extract_selected();
        assert!(app
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("Выделите страницы")));
        app.notice = None;

        // Append b.png via queue (no dialog) -> page 2 inserted and selected.
        app.queue_insert_files(tab_id, FileInsertMode::Append, vec![b_png.clone()]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs[0].session.page_count() == 2
                    && app.tabs[0].thumb_pending.is_empty()
                    && app.tabs[0].thumbnails.len() >= 2
                    && app.pending_inserts.is_empty()
                    && app.insert_batches.is_empty()
            }),
            "append did not finish: error={:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none());
        {
            let tab = &mut app.tabs[0];
            assert!(tab.session.dirty());
            assert_eq!(
                tab.selection.selected().iter().copied().collect::<Vec<_>>(),
                vec![1]
            );
            assert_eq!(tab.path, Some(a_png.clone()));
            let second_id = tab.session.pages()[1].id;
            assert_ne!(first_id, second_id);
            assert!(tab
                .thumbnails
                .get(&thumbnail_cache_key(first_id, 0))
                .is_some());
            assert!(tab
                .thumbnails
                .get(&thumbnail_cache_key(second_id, 0))
                .is_some());
        }
        let second_id = app.tabs[0].session.pages()[1].id;

        // Select page 0 and delete it: page removed from caches, selection cleared.
        app.tabs[0].selection.click(0, false, false);
        app.delete_selected();
        assert_eq!(app.tabs[0].session.page_count(), 1);
        assert_eq!(app.tabs[0].session.pages()[0].id, second_id);
        assert!(app.tabs[0].selection.selected().is_empty());
        assert!(app.tabs[0]
            .thumbnails
            .get(&thumbnail_cache_key(first_id, 0))
            .is_none());
        assert!(app.tabs[0]
            .thumbnails
            .get(&thumbnail_cache_key(second_id, 0))
            .is_some());
        assert!(app.tabs[0].session.dirty());

        // Undo restores the page and clears selection; redo removes it again.
        app.history_step(false);
        assert_eq!(app.tabs[0].session.page_count(), 2);
        assert_eq!(app.tabs[0].session.pages()[0].id, first_id);
        assert!(app.tabs[0].selection.selected().is_empty());
        assert!(app.tabs[0].session.dirty());
        app.history_step(true);
        assert_eq!(app.tabs[0].session.page_count(), 1);
        assert!(app.tabs[0].selection.selected().is_empty());
        app.history_step(false);
        assert_eq!(app.tabs[0].session.page_count(), 2);

        // Rotate both pages: rotations change, old-rotation thumbnails are
        // dropped and new-rotation thumbnails are rendered lazily.
        app.tabs[0].selection.click(0, false, false);
        app.tabs[0].selection.click(1, false, true);
        app.rotate_selected_pages(90);
        assert_eq!(app.tabs[0].session.pages()[0].rotation, 90);
        assert_eq!(app.tabs[0].session.pages()[1].rotation, 90);
        assert!(app.tabs[0]
            .thumbnails
            .get(&thumbnail_cache_key(first_id, 0))
            .is_none());
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                let tab = &app.tabs[0];
                tab.thumb_pending.is_empty() && tab.thumbnails.len() >= 2
            }),
            "rotated thumbnails did not render: error={:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none());
        assert!(app.tabs[0]
            .thumbnails
            .get(&thumbnail_cache_key(first_id, 90))
            .is_some());
        assert!(app.tabs[0]
            .thumbnails
            .get(&thumbnail_cache_key(second_id, 90))
            .is_some());

        // Undo rotation: back to 0, fresh 0-degree thumbnails are requested.
        app.history_step(false);
        assert_eq!(app.tabs[0].session.pages()[0].rotation, 0);
        assert!(app.tabs[0].selection.selected().is_empty());
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                let tab = &app.tabs[0];
                tab.thumb_pending.is_empty() && tab.thumbnails.len() >= 2
            }),
            "undo-rotation thumbnails did not render: error={:?}",
            app.error_dialog
        );
        assert!(app.tabs[0]
            .thumbnails
            .get(&thumbnail_cache_key(first_id, 0))
            .is_some());
        assert!(app.tabs[0]
            .thumbnails
            .get(&thumbnail_cache_key(second_id, 0))
            .is_some());

        // Duplicate page 0: copy is inserted after it and selected.
        app.tabs[0].selection.click(0, false, false);
        app.duplicate_selected();
        assert_eq!(app.tabs[0].session.page_count(), 3);
        let ids: Vec<PageId> = app.tabs[0].session.pages().iter().map(|p| p.id).collect();
        assert_eq!(ids[0], first_id);
        assert_ne!(ids[1], first_id);
        assert_eq!(ids[2], second_id);
        assert_eq!(
            app.tabs[0]
                .selection
                .selected()
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![1]
        );
        app.history_step(false);
        assert_eq!(app.tabs[0].session.page_count(), 2);

        // Drag reorder: move page 0 to 1; selection {0} follows to {1}.
        app.tabs[0].selection.click(0, false, false);
        app.move_selected_page(0, 1);
        assert_eq!(app.tabs[0].session.pages()[0].id, second_id);
        assert_eq!(app.tabs[0].session.pages()[1].id, first_id);
        assert_eq!(
            app.tabs[0]
                .selection
                .selected()
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![1]
        );
        assert!(app.error_dialog.is_none());
    }

    #[test]
    fn save_as_extract_failure_and_save_over_source_reload() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !page2bit_core::pdfium::pdfium_available() {
            eprintln!("skipping app save test: PDFium library not available");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let a_png = temp.path().join("a.png");
        let b_png = temp.path().join("b.png");
        png(&a_png, 64, 48, [200, 40, 40, 255]);
        png(&b_png, 80, 60, [40, 200, 80, 255]);

        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(vec![a_png.clone()]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .first()
                    .is_some_and(|tab| tab.session.page_count() == 1 && !tab.textures.is_empty())
            }),
            "initial tab did not render: error={:?}",
            app.error_dialog
        );
        let tab_id = app.tabs[0].id;
        app.queue_insert_files(tab_id, FileInsertMode::Append, vec![b_png.clone()]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs[0].session.page_count() == 2
                    && app.pending_inserts.is_empty()
                    && app.insert_batches.is_empty()
            }),
            "append did not finish: error={:?}",
            app.error_dialog
        );
        // Rotate page 0 so the saved PDF differs from the plain image order.
        app.tabs[0].selection.click(0, false, false);
        app.rotate_selected_pages(90);
        assert!(app.tabs[0].session.dirty());

        // Save As to a new path: dirty cleared, path/title updated, no reload.
        let out = temp.path().join("saved.pdf");
        assert!(app.start_save_to(tab_id, out.clone()));
        assert!(app.saving_in_flight(tab_id));
        // A second save while one is in flight is ignored.
        let other = temp.path().join("other.pdf");
        assert!(!app.start_save_to(tab_id, other.clone()));
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.pending_writes.is_empty()
                    && app.pending_reloads.is_empty()
                    && !app.tabs[0].session.dirty()
                    && app.tabs[0].loading_probe.is_none()
            }),
            "save did not finish: error={:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none(), "error: {:?}", app.error_dialog);
        assert!(out.is_file());
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.starts_with(b"%PDF"));
        assert!(!other.exists());
        {
            let tab = &app.tabs[0];
            assert_eq!(tab.path, Some(out.clone()));
            assert_eq!(tab.title, "saved.pdf");
            assert!(!tab.session.dirty());
            assert_eq!(tab.session.page_count(), 2);
            assert_eq!(tab.session.pages()[0].rotation, 90);
            assert_eq!(tab.session.pages()[1].rotation, 0);
        }
        assert!(app
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("Сохранено")));

        // A failed save (missing directory) shows an error modal and keeps dirty.
        app.tabs[0].selection.click(1, false, false);
        app.rotate_selected_pages(90);
        assert!(app.tabs[0].session.dirty());
        let missing = temp.path().join("missing-dir").join("fail.pdf");
        assert!(app.start_save_to(tab_id, missing.clone()));
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.pending_writes.is_empty() && app.error_dialog.is_some()
            }),
            "failed save did not produce an error dialog"
        );
        assert!(app
            .error_dialog
            .as_deref()
            .is_some_and(|message| message.contains("Не удалось сохранить PDF")));
        assert!(app.tabs[0].session.dirty());
        assert_eq!(app.tabs[0].path, Some(out.clone()));
        assert!(!missing.exists());
        app.error_dialog = None;
        app.last_error = None;

        // Extract selected pages: does not modify the session or dirty state.
        app.tabs[0].selection.click(0, false, false);
        let extract_plan = save_plan(
            &app.tabs[0]
                .session
                .extract(&[0])
                .expect("extract page subset"),
            None,
        )
        .unwrap();
        let extract_out = temp.path().join("extract.pdf");
        let request_id = app.send_write(
            tab_id,
            WriteKind::Extract,
            extract_plan,
            extract_out.clone(),
        );
        assert!(request_id > 0);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.pending_writes.is_empty()
                    && app
                        .notice
                        .as_deref()
                        .is_some_and(|n| n.contains("Страницы сохранены"))
            }),
            "extract did not finish: error={:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none());
        assert!(extract_out.is_file());
        assert!(app.tabs[0].session.dirty());
        assert_eq!(app.tabs[0].session.page_count(), 2);

        // Open the saved PDF in a new tab and verify its page count/rotation.
        app.open_path(out.clone());
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.tabs
                    .get(1)
                    .is_some_and(|tab| tab.loading_probe.is_none() && tab.session.page_count() == 2)
            }),
            "saved PDF did not reopen: error={:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none());
        {
            let reopened = &app.tabs[1];
            assert_eq!(reopened.path, Some(out.clone()));
            assert_eq!(reopened.title, "saved.pdf");
            assert!(!reopened.session.dirty());
            assert_eq!(reopened.session.pages()[0].rotation, 90);
            assert_eq!(reopened.session.pages()[1].rotation, 0);
        }

        // Save over the opened source (`saved.pdf`) from the reopened tab:
        // worker handle is released, the tab reloads from the written file,
        // stays clean and keeps the page count/order.
        let reopened_id = app.tabs[1].id;
        app.tabs[1].selection.click(1, false, false);
        app.rotate_selected_pages(90);
        assert!(app.tabs[1].session.dirty());
        assert!(app.start_save_to(reopened_id, out.clone()));
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.pending_writes.is_empty()
                    && app.pending_reloads.is_empty()
                    && app.tabs[1].loading_probe.is_none()
                    && !app.tabs[1].session.dirty()
            }),
            "save-over-source reload did not finish: error={:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none(), "error: {:?}", app.error_dialog);
        {
            let tab = &app.tabs[1];
            assert_eq!(tab.path, Some(out.clone()));
            assert_eq!(tab.session.page_count(), 2);
            assert!(!tab.session.dirty());
            // Page 2 (index 1) got rotated +90 on top of its 0 rotation; the
            // reloaded file reports that as the page's intrinsic rotation.
            assert_eq!(tab.session.pages()[0].rotation, 90);
            assert_eq!(tab.session.pages()[1].rotation, 90);
            assert!(tab.selection.selected().is_empty());
        }
        assert!(app.tabs[0].session.dirty());
    }

    #[test]
    fn dirty_close_prompts_confirm_cancel_and_window_cancel_close() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let png_path = temp.path().join("page.png");
        png(&png_path, 64, 48, [30, 90, 200, 255]);

        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(vec![png_path.clone()]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .first()
                    .is_some_and(|tab| tab.session.page_count() == 1 && !tab.textures.is_empty())
            }),
            "initial tab did not render: error={:?}",
            app.error_dialog
        );
        // Clean tab closes immediately without a prompt.
        app.request_close_tab(0);
        assert!(app.tabs.is_empty());
        assert!(app.close_prompt.is_none());

        // Dirty tab: close request opens the prompt; Cancel keeps the tab.
        app.open_path(png_path.clone());
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .first()
                    .is_some_and(|tab| tab.loading_probe.is_none())
            }),
            "reopened tab did not load: error={:?}",
            app.error_dialog
        );
        app.tabs[0].selection.click(0, false, false);
        app.rotate_selected_pages(90);
        assert!(app.tabs[0].session.dirty());
        app.request_close_tab(0);
        assert_eq!(
            app.close_prompt,
            Some(ClosePrompt {
                target: CloseTarget::Tab(app.tabs[0].id)
            })
        );
        assert_eq!(app.tabs.len(), 1);
        frame(&mut app, &ctx);
        app.confirm_close_prompt_cancel();
        assert!(app.close_prompt.is_none());
        assert_eq!(app.tabs.len(), 1);

        // Discard closes the dirty tab.
        app.request_close_tab(0);
        assert!(app.close_prompt.is_some());
        app.confirm_close_prompt_discard(&ctx);
        assert!(app.close_prompt.is_none());
        assert!(app.tabs.is_empty());

        // Window close with a dirty tab: CancelClose is sent and a Window
        // prompt is shown; Cancel keeps the tab open.
        app.open_path(png_path);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .first()
                    .is_some_and(|tab| tab.loading_probe.is_none())
            }),
            "tab did not load: error={:?}",
            app.error_dialog
        );
        app.tabs[0].selection.click(0, false, false);
        app.rotate_selected_pages(90);
        assert!(app.tabs[0].session.dirty());
        let output = frame_output(&mut app, &ctx, close_event_viewports());
        assert!(
            viewport_commands(&output).contains(&ViewportCommand::CancelClose),
            "expected CancelClose, got {:?}",
            viewport_commands(&output)
        );
        assert_eq!(
            app.close_prompt,
            Some(ClosePrompt {
                target: CloseTarget::Window
            })
        );
        app.confirm_close_prompt_cancel();
        assert!(app.close_prompt.is_none());
        assert_eq!(app.tabs.len(), 1);

        // Window close with a clean tab is allowed (no CancelClose, no prompt).
        app.history_step(false); // undo rotation -> clean again
        assert!(!app.tabs[0].session.dirty());
        let output = frame_output(&mut app, &ctx, close_event_viewports());
        assert!(!viewport_commands(&output).contains(&ViewportCommand::CancelClose));
        assert!(app.close_prompt.is_none());

        // Window close + Discard closes every tab and asks the viewport to close.
        app.tabs[0].selection.click(0, false, false);
        app.rotate_selected_pages(90);
        assert!(app.tabs[0].session.dirty());
        let _output = frame_output(&mut app, &ctx, close_event_viewports());
        assert!(matches!(
            app.close_prompt,
            Some(ClosePrompt {
                target: CloseTarget::Window
            })
        ));
        app.confirm_close_prompt_discard(&ctx);
        assert!(app.tabs.is_empty());
        assert!(app.close_prompt.is_none());
        let output = frame_output(&mut app, &ctx, Default::default());
        assert!(viewport_commands(&output).contains(&ViewportCommand::Close));
    }

    #[test]
    fn insert_after_selection_orders_files_and_errors_leave_session_unchanged() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let a_png = temp.path().join("a.png");
        let b_png = temp.path().join("b.png");
        let c_png = temp.path().join("c.png");
        let corrupt_png = temp.path().join("corrupt.png");
        png(&a_png, 64, 48, [200, 40, 40, 255]);
        png(&b_png, 80, 60, [40, 200, 80, 255]);
        png(&c_png, 32, 24, [40, 80, 200, 255]);
        std::fs::write(&corrupt_png, b"not an image").unwrap();

        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(vec![a_png.clone()]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .first()
                    .is_some_and(|tab| tab.loading_probe.is_none() && !tab.textures.is_empty())
            }),
            "initial tab did not load: error={:?}",
            app.error_dialog
        );
        let tab_id = app.tabs[0].id;
        app.tabs[0].selection.click(0, false, false);
        app.queue_insert_files(
            tab_id,
            FileInsertMode::InsertAfterSelection,
            vec![b_png.clone(), c_png.clone()],
        );
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs[0].session.page_count() == 3
                    && app.insert_batches.is_empty()
                    && app.pending_inserts.is_empty()
            }),
            "insert batch did not finish: error={:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none());
        {
            let tab = &app.tabs[0];
            let paths: Vec<PathBuf> = (0..3)
                .map(|index| {
                    thumbnail_worker_page(&tab.session, index)
                        .unwrap()
                        .source_path
                })
                .collect();
            assert_eq!(paths, vec![a_png, b_png.clone(), c_png.clone()]);
            // The pages inserted by the last file (index 2) are selected.
            assert_eq!(
                tab.selection.selected().iter().copied().collect::<Vec<_>>(),
                vec![2]
            );
            assert!(tab.session.dirty());
        }

        // A failed probe shows an error, aborts the rest of its batch and
        // leaves the session and selection untouched.
        app.tabs[0].selection.click(0, false, false);
        app.queue_insert_files(
            tab_id,
            FileInsertMode::InsertAfterSelection,
            vec![corrupt_png.clone(), b_png.clone()],
        );
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.error_dialog.is_some()
                    && app.insert_batches.is_empty()
                    && app.pending_inserts.is_empty()
            }),
            "corrupt insert did not fail"
        );
        let message = app.error_dialog.clone().unwrap();
        assert!(message.contains("corrupt.png"), "message: {message}");
        assert_eq!(app.tabs[0].session.page_count(), 3);
        assert_eq!(
            app.tabs[0]
                .selection
                .selected()
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![0]
        );
    }

    #[test]
    fn close_save_flow_window_save_all_and_save_failure_keeps_tab() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !page2bit_core::pdfium::pdfium_available() {
            eprintln!("skipping close-save test: PDFium library not available");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let a_png = temp.path().join("a.png");
        let b_png = temp.path().join("b.png");
        png(&a_png, 64, 48, [200, 40, 40, 255]);
        png(&b_png, 80, 60, [40, 200, 80, 255]);

        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(vec![a_png.clone()]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .first()
                    .is_some_and(|tab| tab.loading_probe.is_none() && !tab.textures.is_empty())
            }),
            "initial tab did not load: error={:?}",
            app.error_dialog
        );

        // Dirty tab with a PDF path: Save in the close prompt writes the file
        // and closes the tab once `PdfWritten` succeeds.
        app.tabs[0].selection.click(0, false, false);
        app.rotate_selected_pages(90);
        let close_pdf = temp.path().join("close-save.pdf");
        app.tabs[0].path = Some(close_pdf.clone());
        app.request_close_tab(0);
        assert!(matches!(
            app.close_prompt,
            Some(ClosePrompt {
                target: CloseTarget::Tab(_)
            })
        ));
        app.confirm_close_prompt_save();
        assert!(app.close_prompt.is_none());
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.tabs.is_empty() && app.pending_writes.is_empty()
            }),
            "close-save did not finish: error={:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none());
        assert!(close_pdf.is_file());
        assert!(std::fs::read(&close_pdf).unwrap().starts_with(b"%PDF"));

        // Failure while closing: error modal, tab remains open and dirty.
        app.open_path(a_png.clone());
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .first()
                    .is_some_and(|tab| tab.loading_probe.is_none())
            }),
            "tab did not load: error={:?}",
            app.error_dialog
        );
        app.tabs[0].selection.click(0, false, false);
        app.rotate_selected_pages(90);
        let missing = temp.path().join("missing-dir").join("fail.pdf");
        app.tabs[0].path = Some(missing);
        app.request_close_tab(0);
        app.confirm_close_prompt_save();
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.pending_writes.is_empty() && app.error_dialog.is_some()
            }),
            "failing close-save did not surface an error"
        );
        assert!(app
            .error_dialog
            .as_deref()
            .is_some_and(|message| message.contains("Не удалось сохранить PDF")));
        assert_eq!(app.tabs.len(), 1);
        assert!(app.tabs[0].session.dirty());
        assert!(app.close_prompt.is_none());
        app.error_dialog = None;
        app.last_error = None;

        // Second dirty tab, both with PDF paths: window close -> Save writes
        // both files, closes all tabs and requests the viewport to close.
        app.open_path(b_png);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs.len() == 2
                    && app.tabs[1].loading_probe.is_none()
                    && !app.tabs[1].textures.is_empty()
            }),
            "second tab did not load: error={:?}",
            app.error_dialog
        );
        app.tabs[1].selection.click(0, false, false);
        app.rotate_selected_pages(90);
        let win1 = temp.path().join("win1.pdf");
        let win2 = temp.path().join("win2.pdf");
        app.tabs[0].path = Some(win1.clone());
        app.tabs[1].path = Some(win2.clone());
        assert!(app.tabs[0].session.dirty());
        assert!(app.tabs[1].session.dirty());
        let output = frame_output(&mut app, &ctx, close_event_viewports());
        assert!(viewport_commands(&output).contains(&ViewportCommand::CancelClose));
        assert!(matches!(
            app.close_prompt,
            Some(ClosePrompt {
                target: CloseTarget::Window
            })
        ));
        app.confirm_close_prompt_save();
        assert!(app.close_prompt.is_none());
        assert!(app.close_window_after_saves);
        let start = Instant::now();
        let mut saw_close = false;
        loop {
            let output = frame_output(&mut app, &ctx, Default::default());
            if viewport_commands(&output).contains(&ViewportCommand::Close) {
                saw_close = true;
            }
            if app.tabs.is_empty() && app.pending_writes.is_empty() {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "window save-all did not finish: error={:?}",
                app.error_dialog
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(saw_close, "expected ViewportCommand::Close after save-all");
        assert!(app.error_dialog.is_none(), "error: {:?}", app.error_dialog);
        assert!(!app.close_window_after_saves);
        assert!(win1.is_file() && std::fs::read(&win1).unwrap().starts_with(b"%PDF"));
        assert!(win2.is_file() && std::fs::read(&win2).unwrap().starts_with(b"%PDF"));
    }

    #[test]
    fn hotkeys_select_all_delete_undo_redo_and_escape() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let a_png = temp.path().join("a.png");
        let b_png = temp.path().join("b.png");
        png(&a_png, 64, 48, [200, 40, 40, 255]);
        png(&b_png, 80, 60, [40, 200, 80, 255]);

        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(vec![a_png]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .first()
                    .is_some_and(|tab| tab.loading_probe.is_none() && !tab.textures.is_empty())
            }),
            "initial tab did not load: error={:?}",
            app.error_dialog
        );
        let tab_id = app.tabs[0].id;
        app.queue_insert_files(tab_id, FileInsertMode::Append, vec![b_png]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs[0].session.page_count() == 2
                    && app.pending_inserts.is_empty()
                    && app.insert_batches.is_empty()
            }),
            "append did not finish: error={:?}",
            app.error_dialog
        );
        let command = egui::Modifiers {
            command: true,
            ctrl: true,
            ..Default::default()
        };
        let shift_command = egui::Modifiers {
            shift: true,
            ..command
        };

        key_frame(&mut app, &ctx, Key::A, command);
        assert_eq!(
            app.tabs[0]
                .selection
                .selected()
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![0, 1]
        );
        key_frame(&mut app, &ctx, Key::Escape, egui::Modifiers::NONE);
        assert!(app.tabs[0].selection.selected().is_empty());

        key_frame(&mut app, &ctx, Key::A, command);
        key_frame(&mut app, &ctx, Key::Delete, egui::Modifiers::NONE);
        assert_eq!(app.tabs[0].session.page_count(), 0);
        assert!(app.tabs[0].selection.selected().is_empty());
        assert!(app.tabs[0].session.dirty());
        key_frame(&mut app, &ctx, Key::Z, command);
        assert_eq!(app.tabs[0].session.page_count(), 2);
        assert!(app.tabs[0].selection.selected().is_empty());
        key_frame(&mut app, &ctx, Key::Y, command);
        assert_eq!(app.tabs[0].session.page_count(), 0);
        key_frame(&mut app, &ctx, Key::Z, command);
        assert_eq!(app.tabs[0].session.page_count(), 2);
        key_frame(&mut app, &ctx, Key::Z, shift_command);
        assert_eq!(app.tabs[0].session.page_count(), 0);
        assert!(app.error_dialog.is_none());
    }

    #[test]
    fn in_flight_save_blocks_page_edits_and_queues_inserts() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !page2bit_core::pdfium::pdfium_available() {
            eprintln!("skipping in-flight save test: PDFium library not available");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let a_png = temp.path().join("a.png");
        let b_png = temp.path().join("b.png");
        let c_png = temp.path().join("c.png");
        png(&a_png, 64, 48, [200, 40, 40, 255]);
        png(&b_png, 80, 60, [40, 200, 80, 255]);
        png(&c_png, 32, 24, [40, 80, 200, 255]);

        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(vec![a_png]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .first()
                    .is_some_and(|tab| tab.loading_probe.is_none() && !tab.textures.is_empty())
            }),
            "initial tab did not load: error={:?}",
            app.error_dialog
        );
        let tab_id = app.tabs[0].id;
        app.queue_insert_files(tab_id, FileInsertMode::Append, vec![b_png]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs[0].session.page_count() == 2
                    && app.insert_batches.is_empty()
                    && app.pending_inserts.is_empty()
            }),
            "append did not finish: error={:?}",
            app.error_dialog
        );
        // Establish a clean saved base document.
        let base_pdf = temp.path().join("base.pdf");
        assert!(app.start_save_to(tab_id, base_pdf.clone()));
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.pending_writes.is_empty()
                    && app.pending_reloads.is_empty()
                    && app.tabs[0].loading_probe.is_none()
                    && !app.tabs[0].session.dirty()
            }),
            "base save did not finish: error={:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none());
        let base_ids: Vec<PageId> = app.tabs[0].session.pages().iter().map(|p| p.id).collect();

        // Make one real edit before starting the save under test.
        app.tabs[0].selection.click(0, false, false);
        app.rotate_selected_pages(90);
        assert!(app.tabs[0].session.dirty());
        assert_eq!(app.tabs[0].session.pages()[0].rotation, 90);

        let out = temp.path().join("locked.pdf");
        assert!(app.start_save_to(tab_id, out.clone()));
        assert!(app.saving_in_flight(tab_id));
        assert!(app.tabs[0].session.dirty());

        // No frame has run yet, so the save is deterministically in flight:
        // every page edit must be refused instead of mutating the session
        // under the already-captured save plan.
        app.delete_selected();
        assert_eq!(app.tabs[0].session.page_count(), 2);
        assert_eq!(
            app.tabs[0]
                .selection
                .selected()
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![0]
        );
        assert!(app
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("Идёт сохранение")));
        app.duplicate_selected();
        assert_eq!(app.tabs[0].session.page_count(), 2);
        app.move_selected_page(0, 1);
        let ids_after_blocked_move: Vec<PageId> =
            app.tabs[0].session.pages().iter().map(|p| p.id).collect();
        assert_eq!(ids_after_blocked_move, base_ids);
        app.history_step(false);
        assert_eq!(app.tabs[0].session.page_count(), 2);
        assert_eq!(app.tabs[0].session.pages()[0].rotation, 90);
        app.rotate_selected_pages(90);
        assert_eq!(app.tabs[0].session.pages()[0].rotation, 90);
        assert!(app.tabs[0].session.dirty());

        // An insert queued during the save waits for the save/reload to end
        // and is then applied as a post-save edit (session becomes dirty again).
        app.queue_insert_files(tab_id, FileInsertMode::Append, vec![c_png]);
        assert!(app.pending_inserts.is_empty());
        assert_eq!(app.insert_batches.len(), 1);
        assert_eq!(app.tabs[0].session.page_count(), 2);

        let start = Instant::now();
        let mut saw_clean_two_page_state = false;
        loop {
            frame(&mut app, &ctx);
            let tab = &app.tabs[0];
            if !tab.session.dirty()
                && app.pending_writes.is_empty()
                && app.pending_reloads.is_empty()
                && tab.loading_probe.is_none()
                && tab.session.page_count() == 2
            {
                saw_clean_two_page_state = true;
            }
            if app.pending_writes.is_empty()
                && app.pending_reloads.is_empty()
                && app.insert_batches.is_empty()
                && app.pending_inserts.is_empty()
                && app.tabs[0].session.page_count() == 3
                && app.tabs[0].thumb_pending.is_empty()
            {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "in-flight save/queued insert did not finish: error={:?}",
                app.error_dialog
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            saw_clean_two_page_state,
            "expected the save to complete on its captured 2-page plan"
        );
        assert!(app.error_dialog.is_none());
        {
            let tab = &app.tabs[0];
            assert!(
                tab.session.dirty(),
                "queued post-save insert must stay dirty"
            );
            assert_eq!(tab.session.page_count(), 3);
            let rotations: Vec<i32> = tab.session.pages().iter().map(|p| p.rotation).collect();
            assert_eq!(rotations, vec![90, 0, 0]);
            assert_eq!(
                tab.selection.selected().iter().copied().collect::<Vec<_>>(),
                vec![2]
            );
        }
        // The file written by the in-flight save has exactly the pre-insert
        // session (2 pages, page 0 rotated 90); the queued insert came after it.
        assert!(out.is_file());
        app.open_path(out.clone());
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.tabs
                    .get(1)
                    .is_some_and(|tab| tab.loading_probe.is_none() && tab.session.page_count() == 2)
            }),
            "saved PDF did not reopen: error={:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none());
        let reopened = &app.tabs[1];
        assert_eq!(reopened.session.page_count(), 2);
        let reopened_rotations: Vec<i32> = reopened
            .session
            .pages()
            .iter()
            .map(|p| p.rotation)
            .collect();
        assert_eq!(reopened_rotations, vec![90, 0]);
    }

    #[test]
    fn helper_name_and_extension_rules() {
        let mut path = PathBuf::from("report");
        ensure_pdf_extension(&mut path);
        assert_eq!(path, PathBuf::from("report.pdf"));
        let mut with_ext = PathBuf::from("report.txt");
        ensure_pdf_extension(&mut with_ext);
        assert_eq!(with_ext, PathBuf::from("report.txt"));
        assert_eq!(file_title(Path::new("")), "Без имени");
        assert!(is_pdf_path(Path::new("a.PDF")));
        assert!(!is_pdf_path(Path::new("a.png")));
        assert!(!is_pdf_path(Path::new("a")));
    }

    #[test]
    fn text_layer_loads_search_navigates_exports_and_rotation_clears_overlay() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !page2bit_core::pdfium::pdfium_available() {
            eprintln!("skipping text layer app test: PDFium library not available");
            return;
        }
        let sample =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples/quarterly-review.pdf");
        assert!(sample.is_file(), "sample PDF missing: {}", sample.display());
        let temp = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(vec![sample]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.tabs.first().is_some_and(|tab| {
                    tab.loading_probe.is_none()
                        && !tab.textures.is_empty()
                        && !tab.texts.is_empty()
                        && app.pending_text.is_empty()
                })
            }),
            "text layer did not load: error={:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none());

        let tab_id = app.tabs[0].id;
        let page_ref = app.tabs[0].session.pages()[0];
        let key = TextCacheKey {
            page_id: page_ref.id,
            rotation: page_ref.rotation.rem_euclid(360),
        };
        let layer = app.tabs[0]
            .texts
            .get(&key)
            .expect("page 0 text layer")
            .clone();
        assert!(!layer.text.glyphs.is_empty());
        assert!(!layer.text.text.is_empty());
        assert_eq!(layer.page_ref.id, page_ref.id);

        // Pick a real word from page 0 for the search query.
        let word = layer
            .text
            .text
            .split(|c: char| !c.is_alphanumeric())
            .find(|word| word.chars().count() >= 4)
            .expect("sample page should contain a word")
            .to_string();

        // Selection text: glyphs 0..=2 of the first line.
        let first_line = layer.text.glyphs[0].line;
        let line_len = layer
            .text
            .glyphs
            .iter()
            .filter(|glyph| glyph.line == first_line)
            .count();
        let last_glyph = (line_len - 1).min(2);
        let selection = TextSelection {
            anchor: Some(SelectionPoint {
                line: first_line,
                glyph: 0,
            }),
            focus: Some(SelectionPoint {
                line: first_line,
                glyph: last_glyph,
            }),
        };
        let expected = selection_text(&layer, &selection);
        assert!(!expected.is_empty());
        app.tabs[0].text_selection = selection;
        app.tabs[0].text_selection_key = Some(key);
        assert_eq!(app.selected_text_for_active(), Some(expected.clone()));

        // Empty selection has no copyable text.
        app.tabs[0].text_selection.clear();
        assert_eq!(app.selected_text_for_active(), None);

        // Full-page export from a cached layer writes the layer text.
        let full_out = temp.path().join("full.txt");
        app.pending_text_exports.push(PendingTextExport {
            tab_id,
            key,
            path: full_out.clone(),
            selection: None,
        });
        app.finish_pending_text_exports(tab_id, key);
        assert_eq!(std::fs::read_to_string(&full_out).unwrap(), layer.text.text);

        // Selection export writes only the selected glyphs.
        let sel_out = temp.path().join("selection.txt");
        app.pending_text_exports.push(PendingTextExport {
            tab_id,
            key,
            path: sel_out.clone(),
            selection: Some(selection),
        });
        app.finish_pending_text_exports(tab_id, key);
        assert_eq!(std::fs::read_to_string(&sel_out).unwrap(), expected);

        // Search runs through the worker across all pages and navigates to
        // the first hit.
        app.open_search_active(&ctx);
        assert!(app.tabs[0].search_open);
        app.start_search(word.clone(), &ctx);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.tabs.first().is_some_and(|tab| {
                    !tab.search_run.active
                        && tab.search_run.query == word
                        && !tab.search.matches.is_empty()
                })
            }),
            "search did not finish: run={:?} error={:?}",
            app.tabs[0].search_run,
            app.error_dialog
        );
        assert!(app.error_dialog.is_none());
        {
            let tab = &app.tabs[0];
            assert_eq!(tab.search.query, word);
            assert_eq!(tab.search.active, Some(0));
            assert!(tab
                .search
                .matches
                .iter()
                .all(|hit| hit.page_index < 3 && hit.bbox.iter().all(|v| v.is_finite())));
            assert!(tab.search.matches.iter().any(|hit| hit.page_index == 0));
            assert_eq!(tab.view.current_page, tab.search.matches[0].page_index);
        }
        let total = app.tabs[0].search.matches.len();
        app.step_search_match(true, &ctx);
        assert_eq!(app.tabs[0].search.active, Some(1 % total));
        assert_eq!(
            app.tabs[0].view.current_page,
            app.tabs[0].search.matches[1 % total].page_index
        );
        app.step_search_match(false, &ctx);
        assert_eq!(app.tabs[0].search.active, Some(0));
        frame(&mut app, &ctx);

        // Rotating the view drops overlays whose coordinates belong to the
        // old rotation and lazily extracts the layer for the new rotation.
        app.apply_action(Action::Rotate(90), &ctx);
        assert_eq!(app.tabs[0].view.view_rotation, 90);
        assert!(app.tabs[0].search.matches.is_empty());
        assert!(!app.tabs[0].text_selection.is_active());
        assert!(app.tabs[0].text_selection_key.is_none());
        let rotated_key = TextCacheKey {
            page_id: page_ref.id,
            rotation: (page_ref.rotation + 90).rem_euclid(360),
        };
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.tabs.first().is_some_and(|tab| {
                    tab.texts.get(&rotated_key).is_some() && app.pending_text.is_empty()
                })
            }),
            "rotated text layer did not load: error={:?}",
            app.error_dialog
        );
        {
            let rotated_layer = app.tabs[0].texts.get(&rotated_key).unwrap();
            assert!(!rotated_layer.text.glyphs.is_empty());
            let base = app.tabs[0].session.sources()[0].info.page_sizes_pt[0];
            let displayed = page2bit_viewer::view::displayed_size_pt(base, rotated_key.rotation);
            for glyph in &rotated_layer.text.glyphs {
                assert!(glyph.bbox.iter().all(|v| v.is_finite()));
                assert!(
                    glyph.bbox[0] >= -2.0
                        && glyph.bbox[1] >= -2.0
                        && glyph.bbox[2] <= displayed[0] + 2.0
                        && glyph.bbox[3] <= displayed[1] + 2.0,
                    "rotated glyph {:?} outside displayed page {displayed:?}",
                    glyph
                );
            }
        }
        app.start_search(word.clone(), &ctx);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.tabs.first().is_some_and(|tab| {
                    !tab.search_run.active
                        && tab.search_run.query == word
                        && !tab.search.matches.is_empty()
                })
            }),
            "rotated search did not finish: error={:?}",
            app.error_dialog
        );
        app.apply_action(Action::Rotate(-90), &ctx);
        assert_eq!(app.tabs[0].view.view_rotation, 0);
        assert!(app.tabs[0].search.matches.is_empty());

        // Deleting a page clears text overlays and search for the session.
        app.start_search(word, &ctx);
        assert!(pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
            app.tabs.first().is_some_and(|tab| !tab.search_run.active)
        }));
        app.tabs[0].selection.click(0, false, false);
        app.delete_selected();
        assert!(app.tabs[0].search.matches.is_empty());
        assert_eq!(app.tabs[0].search.query, "");
        assert!(!app.tabs[0].search_open);
        assert!(app.pending_text_exports.is_empty());
    }

    /// Synthetic page text with one "alpha" and one "beta" run on a single
    /// line; their hit bboxes are distinct so stale hits are recognizable.
    fn search_fixture_text() -> PageText {
        use page2bit_core::pdf_view::PdfGlyph;
        let mut glyphs = Vec::new();
        for (index, ch) in "alpha".chars().enumerate() {
            let x = 10.0 + index as f64 * 5.0;
            glyphs.push(PdfGlyph {
                text: ch.to_string(),
                bbox: [x, 10.0, x + 5.0, 20.0],
                line: 0,
            });
        }
        for (index, ch) in "beta".chars().enumerate() {
            let x = 50.0 + index as f64 * 5.0;
            glyphs.push(PdfGlyph {
                text: ch.to_string(),
                bbox: [x, 10.0, x + 5.0, 20.0],
                line: 0,
            });
        }
        PageText {
            text: "alpha beta".to_string(),
            glyphs,
        }
    }

    fn open_image_tab_for_search(ctx: &Context, temp: &tempfile::TempDir) -> Page2BitApp {
        let png_path = temp.path().join("scan.png");
        png(&png_path, 64, 48, [30, 90, 200, 255]);
        let mut app = Page2BitApp::with_paths(vec![png_path]);
        assert!(
            pump_until(&mut app, ctx, Duration::from_secs(20), |app| {
                app.tabs.first().is_some_and(|tab| {
                    tab.loading_probe.is_none()
                        && !tab.texts.is_empty()
                        && app.pending_text.is_empty()
                })
            }),
            "tab did not load: error={:?}",
            app.error_dialog
        );
        app.open_search_active(ctx);
        app
    }

    #[test]
    fn stale_search_completion_does_not_overwrite_query_edited_in_debounce_window() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = open_image_tab_for_search(&ctx, &temp);
        let old_query = "alpha".to_string();
        let page_ref = app.tabs[0].session.pages()[0];
        // Drop the automatically cached (empty) image layer so the search has
        // to go to the worker and leaves a request in flight.
        assert!(app.tabs[0].texts.remove_page(page_ref.id) >= 1);
        app.start_search(old_query.clone(), &ctx);
        let (request_id, request_page) = {
            let tab = &app.tabs[0];
            assert!(tab.search_run.active);
            assert_eq!(tab.search_run.query, old_query);
            assert_eq!(tab.search_run.next_page, 1);
            assert_eq!(tab.search_run.total_pages, 1);
            let request_id = tab
                .search_run
                .in_flight
                .expect("search request should be in flight");
            let page = worker_page_for(&tab.session, &tab.view, 0).unwrap();
            (request_id, page)
        };

        // The user types a new query inside the 300 ms debounce window,
        // before the in-flight extraction response has been handled.
        app.tabs[0].search.query = "beta".to_string();
        search_query_changed(&mut app.tabs[0]);
        assert_eq!(app.tabs[0].search.query, "beta");
        assert!(!app.tabs[0].search_run.active);
        assert!(app.tabs[0].search_run.cancelled);
        assert!(app.tabs[0].search.matches.is_empty());
        assert_eq!(app.tabs[0].search.active, None);
        assert!(app.tabs[0].search_edit_at.is_some());

        // The stale extraction result for the old query arrives.
        app.tabs[0].page_goto = None;
        app.tabs[0].scroll_to_y = None;
        app.on_text_extracted(request_id, request_page, Ok(search_fixture_text()));

        // The edited query survives, stale hits are neither applied nor
        // navigated to, and the debounce timer is still pending.
        assert_eq!(app.tabs[0].search.query, "beta");
        assert_eq!(app.tabs[0].search_run.query, "alpha");
        assert!(!app.tabs[0].search_run.active);
        assert!(app.tabs[0].search.matches.is_empty());
        assert_eq!(app.tabs[0].search.active, None);
        assert_eq!(app.tabs[0].page_goto, None);
        assert_eq!(app.tabs[0].scroll_to_y, None);
        assert!(app.tabs[0].search_edit_at.is_some());
        assert!(app.error_dialog.is_none());

        // The worker's real response for the same request id is dropped
        // because the pending entry is already gone.
        frame(&mut app, &ctx);
        assert_eq!(app.tabs[0].search.query, "beta");
        assert!(app.tabs[0].search.matches.is_empty());

        // Once the debounce window elapses, the new query is searched and its
        // own "beta" hit is applied (not the stale "alpha" hit).
        app.tabs[0].search_edit_at = Some(Instant::now() - Duration::from_secs(1));
        app.apply_search_debounce(&ctx);
        assert_eq!(app.tabs[0].search.query, "beta");
        assert_eq!(app.tabs[0].search_run.query, "beta");
        assert!(!app.tabs[0].search_run.active);
        assert!(!app.tabs[0].search_run.cancelled);
        assert_eq!(app.tabs[0].search.matches.len(), 1);
        assert_eq!(app.tabs[0].search.matches[0].page_index, 0);
        assert_eq!(app.tabs[0].search.matches[0].bbox, [50.0, 10.0, 70.0, 20.0]);
        assert_eq!(app.tabs[0].search.active, Some(0));
        assert!(app.error_dialog.is_none());
    }

    #[test]
    fn stale_search_completion_is_discarded_even_if_edit_left_run_active() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = open_image_tab_for_search(&ctx, &temp);
        let old_query = "alpha".to_string();
        let page_ref = app.tabs[0].session.pages()[0];
        assert!(app.tabs[0].texts.remove_page(page_ref.id) >= 1);
        app.start_search(old_query, &ctx);
        let (request_id, request_page) = {
            let tab = &app.tabs[0];
            assert!(tab.search_run.active);
            let request_id = tab.search_run.in_flight.expect("in-flight search request");
            let page = worker_page_for(&tab.session, &tab.view, 0).unwrap();
            (request_id, page)
        };

        // Simulate an edited query whose edit marker is set while the run was
        // not cancelled by the change handler; the completion guard in
        // `advance_search` must still discard the stale run.
        app.tabs[0].search.query = "beta".to_string();
        app.tabs[0].search_edit_at = Some(Instant::now());
        assert!(app.tabs[0].search_run.active);
        app.tabs[0].page_goto = None;
        app.tabs[0].scroll_to_y = None;
        app.on_text_extracted(request_id, request_page, Ok(search_fixture_text()));

        assert_eq!(app.tabs[0].search.query, "beta");
        assert_eq!(app.tabs[0].search_run.query, "alpha");
        assert!(!app.tabs[0].search_run.active);
        assert!(app.tabs[0].search_run.cancelled);
        assert!(app.tabs[0].search_run.collected.is_empty());
        assert_eq!(app.tabs[0].search_run.in_flight, None);
        assert!(app.tabs[0].search.matches.is_empty());
        assert_eq!(app.tabs[0].search.active, None);
        assert_eq!(app.tabs[0].page_goto, None);
        assert_eq!(app.tabs[0].scroll_to_y, None);
        assert!(app.tabs[0].search_edit_at.is_some());
        assert!(app.error_dialog.is_none());

        // The debounce still starts the new query's search afterwards.
        app.tabs[0].search_edit_at = Some(Instant::now() - Duration::from_secs(1));
        app.apply_search_debounce(&ctx);
        assert_eq!(app.tabs[0].search_run.query, "beta");
        assert_eq!(app.tabs[0].search.query, "beta");
        assert!(!app.tabs[0].search_run.active);
        assert!(!app.tabs[0].search_run.cancelled);
        assert_eq!(app.tabs[0].search.matches.len(), 1);
        assert_eq!(app.tabs[0].search.matches[0].bbox, [50.0, 10.0, 70.0, 20.0]);
        assert_eq!(app.tabs[0].search.active, Some(0));
    }

    #[test]
    fn image_page_text_layer_search_hotkeys_debounce_and_atomic_write() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let png_path = temp.path().join("scan.png");
        png(&png_path, 64, 48, [30, 90, 200, 255]);
        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(vec![png_path]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs.first().is_some_and(|tab| {
                    tab.loading_probe.is_none()
                        && !tab.textures.is_empty()
                        && !tab.texts.is_empty()
                        && app.pending_text.is_empty()
                })
            }),
            "image text layer did not load: error={:?}",
            app.error_dialog
        );
        let page_ref = app.tabs[0].session.pages()[0];
        let key = TextCacheKey {
            page_id: page_ref.id,
            rotation: 0,
        };
        {
            let layer = app.tabs[0].texts.get(&key).unwrap();
            assert!(layer.text.glyphs.is_empty());
            assert_eq!(layer.text.text, "");
        }
        assert_eq!(app.selected_text_for_active(), None);

        // Ctrl+F opens and focuses the search bar; a text-less page completes
        // the search with zero matches and no error.
        let command = egui::Modifiers {
            command: true,
            ctrl: true,
            ..Default::default()
        };
        key_frame(&mut app, &ctx, Key::F, command);
        assert!(app.tabs[0].search_open);
        // The focus request is consumed by the search input in the same frame.
        assert!(!app.tabs[0].search_focus_requested);
        assert!(ctx.memory(|memory| memory.focused().is_some()));

        // Esc while the search input is focused closes the bar too.
        key_frame(&mut app, &ctx, Key::Escape, egui::Modifiers::NONE);
        assert!(!app.tabs[0].search_open);
        // Reopen for the remaining checks.
        key_frame(&mut app, &ctx, Key::F, command);
        assert!(app.tabs[0].search_open);
        app.start_search("hello".to_string(), &ctx);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .first()
                    .is_some_and(|tab| !tab.search_run.active && tab.search_run.query == "hello")
            }),
            "image search did not finish"
        );
        assert!(app.tabs[0].search.matches.is_empty());
        assert_eq!(app.tabs[0].search.active, None);
        assert_eq!(app.tabs[0].search.query, "hello");
        assert!(!app.tabs[0].search_run.cancelled);
        assert!(app.error_dialog.is_none());
        frame(&mut app, &ctx);

        // A superseded query cancels the old results and ignores stale hits.
        app.tabs[0].search.query = "no such text".to_string();
        app.tabs[0].search_edit_at = Some(Instant::now() - Duration::from_secs(1));
        app.apply_search_debounce(&ctx);
        assert_eq!(app.tabs[0].search_run.query, "no such text");
        assert!(pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
            !app.tabs[0].search_run.active
        }));
        assert!(app.tabs[0].search.matches.is_empty());

        // Esc closes the search bar and clears selection/search.
        app.tabs[0].text_selection = TextSelection {
            anchor: Some(SelectionPoint { line: 0, glyph: 0 }),
            focus: Some(SelectionPoint { line: 0, glyph: 0 }),
        };
        app.tabs[0].text_selection_key = Some(key);
        ctx.memory_mut(|memory| memory.stop_text_input());
        key_frame(&mut app, &ctx, Key::Escape, egui::Modifiers::NONE);
        assert!(!app.tabs[0].search_open);
        assert_eq!(app.tabs[0].search.query, "");
        assert!(app.tabs[0].search.matches.is_empty());
        assert!(!app.tabs[0].text_selection.is_active());
        assert!(app.tabs[0].text_selection_key.is_none());

        // Atomic text file writing replaces existing content and leaves a
        // failing target untouched without temp leftovers.
        let out = temp.path().join("export.md");
        write_text_atomic(&out, "first\n").unwrap();
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "first\n");
        write_text_atomic(&out, "second ✓").unwrap();
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "second ✓");
        let dir_target = temp.path().join("target-dir");
        std::fs::create_dir(&dir_target).unwrap();
        let before: Vec<_> = std::fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert!(write_text_atomic(&dir_target, "nope").is_err());
        let after: Vec<_> = std::fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(before.len(), after.len());
        assert!(dir_target.is_dir());
    }

    struct EnvGuard {
        key: &'static str,
        value: Option<std::ffi::OsString>,
    }

    impl EnvGuard {
        fn set(key: &'static str, value: &str) -> Self {
            let old = std::env::var_os(key);
            std::env::set_var(key, value);
            Self { key, value: old }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.value {
                Some(value) => std::env::set_var(self.key, value),
                None => std::env::remove_var(self.key),
            }
        }
    }

    fn synthetic_app_with_tab(page_count: usize) -> (Page2BitApp, u64) {
        use page2bit_core::page_set::SourceKind;
        let mut app = Page2BitApp::with_paths(Vec::new());
        let mut tab = DocumentTab::new_loading(1, PathBuf::from("synthetic.pdf"), 1);
        let info = SourceInfo {
            kind: SourceKind::Pdf(PathBuf::from("synthetic.pdf")),
            page_count,
            page_sizes_pt: vec![[200.0, 300.0]; page_count],
            page_rotations: vec![0; page_count],
        };
        tab.complete_probe(info).unwrap();
        let tab_id = tab.id;
        app.tabs.push(tab);
        app.active = 0;
        (app, tab_id)
    }

    fn ocr_test_page(text: &str) -> Arc<page2bit_render::model::Page> {
        Arc::new(page2bit_render::model::Page {
            number: 1,
            width: 200.0,
            height: 300.0,
            blocks: vec![page2bit_render::model::Block {
                kind: "text".to_string(),
                text: text.to_string(),
                ..Default::default()
            }],
            ..Default::default()
        })
    }

    fn running_ocr_action(
        tab_id: u64,
        page_ids: Vec<PageId>,
    ) -> (OcrAction, mpsc::Sender<OcrUpdate>) {
        let (tx, rx) = mpsc::channel();
        let action = OcrAction {
            tab_id,
            page_ids,
            label: "Тест".to_string(),
            temp_dir: tempfile::tempdir().unwrap(),
            cancel: Arc::new(AtomicBool::new(false)),
            phase: OcrPhase::Running {
                fraction: 0.1,
                stage: "parse".to_string(),
            },
            updates: Some(rx),
            thread: None,
        };
        (action, tx)
    }

    fn fake_installed_status() -> UnidocStatus {
        UnidocStatus {
            installed: true,
            version: Some("0.2.8".to_string()),
            expected_version: "0.2.8".to_string(),
            update_available: false,
            path: "fake-unidoc".to_string(),
            engine_path: Some("fake-unidoc/unidoc-engine.exe".to_string()),
            error: None,
            supported: true,
            install_available: true,
        }
    }

    #[test]
    fn ocr_action_updates_state_applies_pages_and_reports_errors() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let ctx = Context::default();
        let (mut app, tab_id) = synthetic_app_with_tab(2);
        let page_ids: Vec<PageId> = app.tabs[0]
            .session
            .pages()
            .iter()
            .map(|page| page.id)
            .collect();
        assert!(!app.tabs[0].session.dirty());

        let (action, tx) = running_ocr_action(tab_id, vec![page_ids[0]]);
        app.ocr_action = Some(action);
        tx.send(OcrUpdate::Running {
            fraction: 0.5,
            stage: "ocr".to_string(),
        })
        .unwrap();
        app.poll_ocr_action();
        match app.ocr_action.as_ref().map(|action| &action.phase) {
            Some(OcrPhase::Running { fraction, stage }) => {
                assert!((fraction - 0.5).abs() < 1e-9);
                assert_eq!(stage, "ocr");
            }
            _ => panic!("running progress was not applied"),
        }
        let document = Document {
            pages: vec![(*ocr_test_page("recognized one")).clone()],
            ..Document::default()
        };
        tx.send(OcrUpdate::Completed(document)).unwrap();
        frame(&mut app, &ctx);
        assert!(app.ocr_action.is_none());
        assert!(app.error_dialog.is_none());
        assert!(!app.tabs[0].session.dirty());
        let stored = app.tabs[0].session.ocr_page(page_ids[0]).unwrap();
        assert!(page2bit_core::page_set::page_plain_text(stored).contains("recognized one"));
        assert!(app
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("Распознано")));

        // Page count mismatch: error shown, action removed, existing OCR kept.
        let (action, tx) = running_ocr_action(tab_id, vec![page_ids[1]]);
        app.ocr_action = Some(action);
        let mismatch = Document {
            pages: vec![(*ocr_test_page("a")).clone(), (*ocr_test_page("b")).clone()],
            ..Document::default()
        };
        tx.send(OcrUpdate::Completed(mismatch)).unwrap();
        frame(&mut app, &ctx);
        assert!(app.ocr_action.is_none());
        let message = app.error_dialog.clone().expect("mismatch error shown");
        assert!(
            message.contains("OCR returned 2 pages, expected 1"),
            "unexpected message: {message}"
        );
        assert!(app.tabs[0].session.ocr_page(page_ids[1]).is_none());
        assert!(page2bit_core::page_set::page_plain_text(
            app.tabs[0].session.ocr_page(page_ids[0]).unwrap()
        )
        .contains("recognized one"));
        app.error_dialog = None;
        app.last_error = None;

        // Failure keeps existing OCR untouched.
        let (action, tx) = running_ocr_action(tab_id, vec![page_ids[1]]);
        app.ocr_action = Some(action);
        tx.send(OcrUpdate::Failed("parse failed".to_string()))
            .unwrap();
        frame(&mut app, &ctx);
        assert!(app.ocr_action.is_none());
        assert!(app
            .error_dialog
            .clone()
            .unwrap_or_default()
            .contains("parse failed"));
        assert!(app.tabs[0].session.ocr_page(page_ids[1]).is_none());
        app.error_dialog = None;
        app.last_error = None;

        // Cancellation is reported as a notice and stores nothing.
        let (action, tx) = running_ocr_action(tab_id, vec![page_ids[1]]);
        app.ocr_action = Some(action);
        tx.send(OcrUpdate::Cancelled).unwrap();
        frame(&mut app, &ctx);
        assert!(app.ocr_action.is_none());
        assert!(app.tabs[0].session.ocr_page(page_ids[1]).is_none());
        assert!(app
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("отменено")));
    }

    #[test]
    fn missing_unidoc_shows_explicit_install_prompt_and_continue_reruns_action() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let missing_dir = temp.path().join("missing-unidoc");
        let _env = EnvGuard::set("PDFTOALL_UNIDOC_DIR", missing_dir.to_str().unwrap());
        let ctx = Context::default();

        // Startup reports the missing pack without downloading or prompting.
        let (mut app, tab_id) = synthetic_app_with_tab(2);
        assert!(!app.unidoc_status.installed);
        assert!(app.install_modal.is_none());
        assert!(!missing_dir.exists());

        let page_ids: Vec<PageId> = app.tabs[0]
            .session
            .pages()
            .iter()
            .map(|page| page.id)
            .collect();
        app.tabs[0]
            .session
            .set_ocr(page_ids[0], ocr_test_page("existing"));
        app.request_recognize_indices(tab_id, vec![0]);
        assert!(app.ocr_action.is_none());
        assert!(!missing_dir.exists());
        let modal = app.install_modal.as_ref().expect("install prompt");
        assert!(matches!(modal.phase, InstallPhase::Prompt));
        let pending = modal.pending.clone().expect("pending recognition");
        match &pending {
            PendingAfterInstall::Recognize {
                tab_id: id,
                page_ids: ids,
            } => {
                assert_eq!(*id, tab_id);
                assert_eq!(ids, &vec![page_ids[0]]);
            }
            _ => panic!("expected pending recognition"),
        }

        // Install progress/finish updates the modal; finishing does not start
        // the pending action automatically.
        let (tx, rx) = mpsc::channel();
        app.install_modal = Some(InstallModal {
            phase: InstallPhase::Installing {
                fraction: 0.0,
                stage: "…".to_string(),
            },
            updates: Some(rx),
            pending: Some(pending),
            cancel: None,
            thread: None,
        });
        tx.send(InstallUpdate::Progress {
            fraction: 0.4,
            stage: "Скачивание…".to_string(),
        })
        .unwrap();
        frame(&mut app, &ctx);
        match app.install_modal.as_ref().unwrap().phase {
            InstallPhase::Installing { fraction, .. } => {
                assert!((fraction - 0.4).abs() < 1e-9);
            }
            _ => panic!("expected install progress"),
        }
        tx.send(InstallUpdate::Finished(Ok(fake_installed_status())))
            .unwrap();
        frame(&mut app, &ctx);
        assert!(app.unidoc_status.installed);
        let modal = app.install_modal.as_ref().unwrap();
        assert!(matches!(modal.phase, InstallPhase::Installed));
        assert!(modal.pending.is_some());
        assert!(app.ocr_action.is_none(), "recognition must not auto-start");

        // «Продолжить» re-runs the pending recognition.
        let pending = app.install_modal.take().unwrap().pending.unwrap();
        app.resume_pending_after_install(pending);
        assert!(app.ocr_action.is_some());
        assert_eq!(app.ocr_action.as_ref().unwrap().page_ids, vec![page_ids[0]]);
        assert!(page2bit_core::page_set::page_plain_text(
            app.tabs[0].session.ocr_page(page_ids[0]).unwrap()
        )
        .contains("existing"));
        drop(app);

        // Conversion of pages without OCR requires UniDoc: explicit prompt
        // with a pending conversion that is re-enqueued only after «Продолжить».
        let (mut app, tab_id) = synthetic_app_with_tab(2);
        let target = temp.path().join("out.docx");
        app.start_conversion_indices(
            tab_id,
            vec![0, 1],
            TargetFormat::Docx,
            target.clone(),
            false,
        );
        assert!(app.conversion_jobs.is_empty());
        assert!(!target.exists());
        let modal = app.install_modal.as_ref().expect("install prompt");
        assert!(matches!(modal.phase, InstallPhase::Prompt));
        let pending = modal.pending.clone().expect("pending conversion");
        match &pending {
            PendingAfterInstall::Convert {
                format,
                target: pending_target,
                ..
            } => {
                assert_eq!(*format, TargetFormat::Docx);
                assert_eq!(pending_target, &target);
            }
            _ => panic!("expected pending conversion"),
        }
        let pending = app.install_modal.take().unwrap().pending.unwrap();
        app.resume_pending_after_install(pending.clone());
        assert_eq!(app.conversion_jobs.len(), 1);
        assert_eq!(app.conversion_jobs[0].format, TargetFormat::Docx);
        assert_eq!(app.conversion_jobs[0].target, target);
        assert!(app.conversion_jobs[0].is_active());

        // Failed install keeps the pending action for retry and shows the error.
        let (tx, rx) = mpsc::channel();
        app.install_modal = Some(InstallModal {
            phase: InstallPhase::Installing {
                fraction: 0.0,
                stage: "…".to_string(),
            },
            updates: Some(rx),
            pending: Some(pending),
            cancel: None,
            thread: None,
        });
        tx.send(InstallUpdate::Finished(Err("SHA-256 mismatch".to_string())))
            .unwrap();
        frame(&mut app, &ctx);
        let modal = app.install_modal.as_ref().unwrap();
        match &modal.phase {
            InstallPhase::Failed(message) => assert!(message.contains("SHA-256")),
            _ => panic!("expected failed install state"),
        }
        assert!(modal.pending.is_some());

        let empty = Page2BitApp::with_paths(Vec::new());
        assert!(empty.install_modal.is_none());
        assert!(!empty.unidoc_status.installed);
        drop(empty);
        assert!(!missing_dir.exists(), "no pack was downloaded by the UI");
    }

    #[test]
    fn cached_ocr_export_writes_rendered_files_and_subset_failures_are_reported() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let (mut app, _tab_id) = synthetic_app_with_tab(2);
        let page_ids: Vec<PageId> = app.tabs[0]
            .session
            .pages()
            .iter()
            .map(|page| page.id)
            .collect();
        app.tabs[0]
            .session
            .set_ocr(page_ids[0], ocr_test_page("Cached export alpha"));
        app.tabs[0]
            .session
            .set_ocr(page_ids[1], ocr_test_page("Second page beta"));
        assert!(!app.tabs[0].session.dirty());

        // The text panel renders OCR text and search hits without errors.
        app.tabs[0].text_panel_open = true;
        app.tabs[0].ocr_query = "beta".to_string();
        app.tabs[0].view.current_page = 1;
        frame(&mut app, &ctx);
        assert!(app.error_dialog.is_none());

        // Selected OCR pages export through the cached Markdown renderer.
        let md_target = temp.path().join("export.md");
        assert!(app.start_cached_export(0, &[0, 1], TargetFormat::Md, md_target.clone()));
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.conversion_jobs
                    .first()
                    .is_some_and(|job| job.is_terminal())
            }),
            "markdown export stuck: {:?}",
            app.conversion_jobs.first().map(|job| job.state.clone())
        );
        assert_eq!(
            app.conversion_jobs[0].state,
            JobState::Done {
                target: md_target.clone()
            }
        );
        let markdown = std::fs::read_to_string(&md_target).unwrap();
        assert!(markdown.contains("Cached export alpha"));
        assert!(markdown.contains("Second page beta"));
        let md_temp = app.conversion_jobs[0].temp_dir.path().to_path_buf();
        app.conversion_jobs.remove(0);
        assert!(!md_temp.exists(), "temp dir must be removed on job close");

        // DOCX export is a valid zip containing the OCR text.
        let docx_target = temp.path().join("export.docx");
        assert!(app.start_cached_export(0, &[0], TargetFormat::Docx, docx_target.clone()));
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.conversion_jobs
                    .first()
                    .is_some_and(|job| job.is_terminal())
            }),
            "docx export stuck: {:?}",
            app.conversion_jobs.first().map(|job| job.state.clone())
        );
        assert_eq!(
            app.conversion_jobs[0].state,
            JobState::Done {
                target: docx_target.clone()
            }
        );
        let bytes = std::fs::read(&docx_target).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut xml = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("word/document.xml").unwrap(), &mut xml)
            .unwrap();
        assert!(xml.contains("Cached export alpha"));
        app.conversion_jobs.remove(0);

        // Export without OCR is refused and leaves the target untouched.
        let (mut app2, tab_id2) = synthetic_app_with_tab(1);
        let refused = temp.path().join("refused.md");
        assert!(!app2.start_cached_export(0, &[0], TargetFormat::Md, refused.clone()));
        assert!(!refused.exists());
        assert!(app2.error_dialog.is_some());
        app2.error_dialog = None;

        // Subset write errors are reported and clean up the action/job state.
        let (action, _tx) = running_ocr_action(tab_id2, vec![page_ids[0]]);
        app2.ocr_action = Some(action);
        let req = app2.alloc_request_id();
        app2.pending_writes.insert(
            req,
            PendingWrite {
                tab_id: tab_id2,
                kind: WriteKind::OcrSubset,
            },
        );
        app2.on_pdf_written(
            &ctx,
            req,
            temp.path().join("subset.pdf"),
            Err("disk full".to_string()),
        );
        assert!(app2.ocr_action.is_none());
        assert!(app2
            .error_dialog
            .clone()
            .unwrap_or_default()
            .contains("disk full"));
        app2.error_dialog = None;

        let cancel = Arc::new(AtomicBool::new(false));
        let job = ConversionJob::new_preparing(
            99,
            "test".to_string(),
            TargetFormat::Docx,
            temp.path().join("job.docx"),
            cancel,
        )
        .unwrap();
        let job_id = job.id;
        app2.conversion_jobs.push(job);
        let req = app2.alloc_request_id();
        app2.pending_writes.insert(
            req,
            PendingWrite {
                tab_id: tab_id2,
                kind: WriteKind::JobSubset { job_id },
            },
        );
        app2.on_pdf_written(
            &ctx,
            req,
            temp.path().join("subset.pdf"),
            Err("write failed".to_string()),
        );
        match &app2.conversion_jobs[0].state {
            JobState::Failed(message) => assert!(message.contains("write failed")),
            other => panic!("expected Failed, got {other:?}"),
        }

        let cancel = Arc::new(AtomicBool::new(true));
        let job = ConversionJob::new_preparing(
            100,
            "cancel".to_string(),
            TargetFormat::Docx,
            temp.path().join("cancel.docx"),
            cancel,
        )
        .unwrap();
        let job_id = job.id;
        app2.conversion_jobs.push(job);
        let req = app2.alloc_request_id();
        app2.pending_writes.insert(
            req,
            PendingWrite {
                tab_id: tab_id2,
                kind: WriteKind::JobSubset { job_id },
            },
        );
        app2.on_pdf_written(&ctx, req, temp.path().join("subset.pdf"), Ok(()));
        assert_eq!(app2.conversion_jobs[1].state, JobState::Cancelled);
        assert!(app2.error_dialog.is_none());
        assert!(app.tabs[0].session.ocr_for_page_index(1).is_some());
    }

    #[test]
    fn clipboard_image_data_uses_raw_rgba_pixels() {
        let rendered = RenderedPage {
            width: 2,
            height: 2,
            rgba: vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
        };
        let image = clipboard_image_data(&rendered).expect("valid RGBA image");
        assert_eq!(image.width, 2);
        assert_eq!(image.height, 2);
        assert_eq!(image.bytes.len(), 2 * 2 * 4);
        assert_eq!(image.bytes.as_ref(), rendered.rgba.as_slice());

        let short = RenderedPage {
            width: 2,
            height: 1,
            rgba: vec![0; 3],
        };
        assert!(clipboard_image_data(&short).is_err());
        let empty = RenderedPage {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        };
        assert!(clipboard_image_data(&empty).is_err());
    }

    #[test]
    fn region_dpi_parsing_export_validation_and_image_encoders() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(parse_dpi_input("144").unwrap(), 144.0);
        assert_eq!(parse_dpi_input(" 72 ").unwrap(), 72.0);
        assert_eq!(parse_dpi_input("600").unwrap(), 600.0);
        assert_eq!(parse_dpi_input("144.5").unwrap(), 144.5);
        for invalid in ["", "  ", "71", "600.5", "601", "abc", "NaN", "inf", "1e9"] {
            assert!(
                parse_dpi_input(invalid).is_err(),
                "expected invalid DPI for {invalid:?}"
            );
        }

        // PNG/JPEG encoders produce decodable images; JPEG flattens alpha on white.
        let rendered = RenderedPage {
            width: 2,
            height: 1,
            rgba: vec![255, 0, 0, 0, 0, 0, 255, 255],
        };
        let png = encode_rendered_png(&rendered).unwrap();
        let decoded_png = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(decoded_png.dimensions(), (2, 1));
        assert_eq!(decoded_png.get_pixel(0, 0).0, [255, 0, 0, 0]);
        let jpeg = encode_rendered_jpeg(&rendered).unwrap();
        let decoded_jpeg = image::load_from_memory(&jpeg).unwrap().to_rgb8();
        assert_eq!(decoded_jpeg.dimensions(), (2, 1));
        let white = decoded_jpeg.get_pixel(0, 0).0;
        assert!(
            white.iter().all(|&channel| channel >= 245),
            "transparent pixel must flatten to white: {white:?}"
        );
        let blue = decoded_jpeg.get_pixel(1, 0).0;
        assert!(blue[2] > 200 && blue[0] < 40, "blue pixel: {blue:?}");

        // Page export dialog validation.
        let temp = tempfile::tempdir().unwrap();
        let mut dialog = PageExportDialog {
            tab_id: 1,
            indices: vec![0],
            scope_label: "Все страницы".to_string(),
            format: ImageExportFormat::Png,
            use_original: false,
            dpi_text: "144".to_string(),
            out_dir: Some(temp.path().to_path_buf()),
            pattern: "{name}-page-{n}".to_string(),
            error: None,
        };
        let settings = validate_page_export_dialog(&dialog).unwrap();
        assert_eq!(settings.scale, ExportScale::Dpi(144.0));
        assert_eq!(settings.pattern, "{name}-page-{n}");

        dialog.use_original = true;
        dialog.dpi_text = "not-a-dpi".to_string();
        assert_eq!(
            validate_page_export_dialog(&dialog).unwrap().scale,
            ExportScale::Original
        );
        dialog.use_original = false;
        assert!(validate_page_export_dialog(&dialog).is_err());
        dialog.dpi_text = "144".to_string();
        dialog.pattern = "  ".to_string();
        assert!(validate_page_export_dialog(&dialog).is_err());
        dialog.pattern = "sub/dir-{n}".to_string();
        assert!(validate_page_export_dialog(&dialog).is_err());
        dialog.pattern = "{name}-{n}".to_string();
        dialog.out_dir = None;
        assert!(validate_page_export_dialog(&dialog).is_err());
        dialog.out_dir = Some(temp.path().join("missing-dir"));
        assert!(validate_page_export_dialog(&dialog).is_err());
        dialog.out_dir = Some(temp.path().to_path_buf());

        // Scope selection: no selected pages -> all; selected -> only selected.
        let (mut app, _tab_id) = synthetic_app_with_tab(3);
        let (indices, label) = page_export_scope(&app.tabs[0]);
        assert_eq!(indices, vec![0, 1, 2]);
        assert_eq!(label, "Все страницы");
        app.tabs[0].selection.click(1, false, false);
        let (indices, label) = page_export_scope(&app.tabs[0]);
        assert_eq!(indices, vec![1]);
        assert_eq!(label, "Выбранные страницы (1)");
    }

    #[test]
    fn region_selection_clears_on_zoom_rotate_toggle_and_escape() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let ctx = Context::default();
        let (mut app, _tab_id) = synthetic_app_with_tab(2);
        let page_id = app.tabs[0].session.pages()[0].id;
        let selection = RegionSelection {
            page_index: 0,
            page_id,
            rect_display_pt: [10.0, 10.0, 100.0, 80.0],
            dpi: DEFAULT_REGION_DPI,
        };

        app.apply_action(Action::ToggleRegionTool, &ctx);
        assert!(app.region_tool.active);
        app.region_tool.selection = Some(selection.clone());
        app.apply_action(Action::ZoomDelta(0.1), &ctx);
        assert!(app.region_tool.selection.is_none());
        assert!(app.region_tool.active);

        app.region_tool.selection = Some(selection.clone());
        app.apply_action(Action::Rotate(90), &ctx);
        assert!(app.region_tool.selection.is_none());
        assert_eq!(app.tabs[0].view.view_rotation, 90);

        app.region_tool.selection = Some(selection.clone());
        app.apply_action(Action::ToggleRegionTool, &ctx);
        assert!(!app.region_tool.active);
        assert!(app.region_tool.selection.is_none());

        app.apply_action(Action::ToggleRegionTool, &ctx);
        app.region_tool.selection = Some(selection.clone());
        key_frame(&mut app, &ctx, Key::Escape, egui::Modifiers::NONE);
        assert!(!app.region_tool.active);
        assert!(app.region_tool.selection.is_none());
        assert!(app.region_tool.drag.is_none());
    }

    #[test]
    fn region_save_renders_png_and_jpeg_and_validates_dpi() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let png_path = temp.path().join("photo.png");
        png(&png_path, 160, 120, [20, 80, 200, 255]);
        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(vec![png_path]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .first()
                    .is_some_and(|tab| tab.loading_probe.is_none() && tab.session.page_count() == 1)
            }),
            "image tab did not load: {:?}",
            app.error_dialog
        );
        let page_id = app.tabs[0].session.pages()[0].id;
        app.region_tool.active = true;
        app.region_tool.selection = Some(RegionSelection {
            page_index: 0,
            page_id,
            rect_display_pt: [0.0, 0.0, 60.0, 45.0],
            dpi: DEFAULT_REGION_DPI,
        });

        // Copy dispatch goes through the worker; remove the pending entry
        // before polling so the harness never touches the system clipboard.
        app.copy_region_image();
        assert_eq!(app.pending_regions.len(), 1);
        let (copy_request, request) = app
            .pending_regions
            .iter()
            .next()
            .map(|(id, request)| (*id, format!("{request:?}")))
            .unwrap();
        assert!(request.contains("CopyImage"), "request: {request}");
        app.pending_regions.remove(&copy_request);
        assert!(app
            .notice
            .as_deref()
            .unwrap_or_default()
            .contains("Копирование"));

        // PNG at 72 dpi: 60x45 pt -> 60x45 px.
        let out_png = temp.path().join("region.png");
        assert!(app.start_region_save(ImageExportFormat::Png, 72.0, out_png.clone()));
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.pending_regions.is_empty()
                    && app
                        .notice
                        .as_deref()
                        .is_some_and(|notice| notice.contains("Изображение сохранено"))
            }),
            "PNG region save did not finish: {:?}",
            app.error_dialog
        );
        assert!(out_png.is_file());
        assert_eq!(image::image_dimensions(&out_png).unwrap(), (60, 45));

        // JPEG at 144 dpi: 60x45 pt -> 120x90 px.
        let out_jpg = temp.path().join("region.jpg");
        assert!(app.start_region_save(ImageExportFormat::Jpeg, 144.0, out_jpg.clone()));
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.pending_regions.is_empty()
                    && app
                        .notice
                        .as_deref()
                        .is_some_and(|notice| notice.contains("Изображение сохранено"))
            }),
            "JPEG region save did not finish: {:?}",
            app.error_dialog
        );
        assert!(out_jpg.is_file());
        assert_eq!(image::image_dimensions(&out_jpg).unwrap(), (120, 90));
        let decoded = image::open(&out_jpg).unwrap().to_rgb8();
        let pixel = decoded.get_pixel(10, 10).0;
        assert!(
            pixel[2] > 180 && pixel[0] < 60,
            "saved crop should keep the page color: {pixel:?}"
        );

        // Invalid DPI is rejected before rendering.
        let out_bad = temp.path().join("bad.png");
        assert!(!app.start_region_save(ImageExportFormat::Png, 10.0, out_bad.clone()));
        assert!(!out_bad.exists());
        assert!(app
            .error_dialog
            .as_deref()
            .is_some_and(|message| message.contains("72") && message.contains("600")));
        app.error_dialog = None;
        app.last_error = None;

        // Save dialog validates DPI text and keeps the modal open on error.
        app.region_save_dialog = Some(RegionSaveDialog {
            format: ImageExportFormat::Png,
            dpi_text: "10".to_string(),
            error: None,
        });
        app.confirm_region_save_dialog();
        assert!(app.region_save_dialog.is_some());
        assert!(app
            .region_save_dialog
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .is_some_and(|message| message.contains("72")));
    }

    fn region_ocr_action_helper() -> (RegionOcrAction, mpsc::Sender<OcrUpdate>) {
        let (tx, rx) = mpsc::channel();
        (
            RegionOcrAction {
                temp_dir: tempfile::tempdir().unwrap(),
                cancel: Arc::new(AtomicBool::new(false)),
                phase: OcrPhase::Preparing,
                updates: Some(rx),
                thread: None,
            },
            tx,
        )
    }

    #[test]
    fn region_ocr_result_states_save_md_docx_and_show_empty_or_errors() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let (mut app, _tab_id) = synthetic_app_with_tab(1);

        let (action, tx) = region_ocr_action_helper();
        app.region_ocr_action = Some(action);
        tx.send(OcrUpdate::Running {
            fraction: 0.4,
            stage: "ocr".to_string(),
        })
        .unwrap();
        app.poll_region_ocr_action();
        match app.region_ocr_action.as_ref().map(|action| &action.phase) {
            Some(OcrPhase::Running { fraction, stage }) => {
                assert!((fraction - 0.4).abs() < 1e-9);
                assert_eq!(stage, "ocr");
            }
            _ => panic!("running progress was not applied"),
        }
        let document = Document {
            pages: vec![
                (*ocr_test_page("Region alpha")).clone(),
                (*ocr_test_page("Region beta")).clone(),
            ],
            ..Document::default()
        };
        tx.send(OcrUpdate::Completed(document)).unwrap();
        app.poll_region_ocr_action();
        assert!(app.region_ocr_action.is_none());
        let result = app.region_ocr_result.as_ref().expect("result modal state");
        assert_eq!(result.text, "Region alpha\n\nRegion beta");
        assert!(app.error_dialog.is_none());

        let md_path = temp.path().join("region.md");
        app.save_region_ocr_result(TargetFormat::Md, &md_path);
        let markdown = std::fs::read_to_string(&md_path).unwrap();
        assert!(markdown.contains("Region alpha") && markdown.contains("Region beta"));
        assert!(app
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("Результат OCR сохранён")));

        let docx_path = temp.path().join("region.docx");
        app.save_region_ocr_result(TargetFormat::Docx, &docx_path);
        let bytes = std::fs::read(&docx_path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut xml = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("word/document.xml").unwrap(), &mut xml)
            .unwrap();
        assert!(xml.contains("Region alpha") && xml.contains("Region beta"));

        // Empty OCR is shown as an empty result (result modal state keeps it).
        let (action, tx) = region_ocr_action_helper();
        app.region_ocr_result = None;
        app.region_ocr_action = Some(action);
        let empty = Document {
            pages: vec![(*ocr_test_page("   ")).clone()],
            ..Document::default()
        };
        tx.send(OcrUpdate::Completed(empty)).unwrap();
        app.poll_region_ocr_action();
        assert!(app
            .region_ocr_result
            .as_ref()
            .is_some_and(|result| result.text.trim().is_empty()));
        assert!(app.error_dialog.is_none());

        // Failed OCR clears the result and shows the error modal.
        let (action, tx) = region_ocr_action_helper();
        app.region_ocr_result = None;
        app.region_ocr_action = Some(action);
        tx.send(OcrUpdate::Failed("parse failed".to_string()))
            .unwrap();
        app.poll_region_ocr_action();
        assert!(app.region_ocr_result.is_none());
        assert!(app
            .error_dialog
            .as_deref()
            .is_some_and(|message| message.contains("parse failed")));
        app.error_dialog = None;
        app.last_error = None;

        // Cancelled OCR is a notice.
        let (action, tx) = region_ocr_action_helper();
        app.region_ocr_action = Some(action);
        tx.send(OcrUpdate::Cancelled).unwrap();
        app.poll_region_ocr_action();
        assert!(app.region_ocr_action.is_none());
        assert!(app
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("отменено")));
    }

    #[test]
    fn region_ocr_missing_unidoc_shows_explicit_prompt_and_resume_starts_render() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let missing_dir = temp.path().join("missing-unidoc");
        let _env = EnvGuard::set("PDFTOALL_UNIDOC_DIR", missing_dir.to_str().unwrap());
        let (mut app, tab_id) = synthetic_app_with_tab(1);
        assert!(!app.unidoc_status.installed);
        let page_id = app.tabs[0].session.pages()[0].id;
        app.region_tool.active = true;
        app.region_tool.selection = Some(RegionSelection {
            page_index: 0,
            page_id,
            rect_display_pt: [5.0, 6.0, 50.0, 40.0],
            dpi: DEFAULT_REGION_DPI,
        });
        app.start_region_ocr();
        assert!(app.region_ocr_action.is_none());
        assert!(!missing_dir.exists());
        let modal = app.install_modal.as_ref().expect("install prompt");
        assert!(matches!(modal.phase, InstallPhase::Prompt));
        let pending = modal.pending.clone().expect("pending region OCR");
        match &pending {
            PendingAfterInstall::RegionOcr {
                tab_id: id,
                page_index,
                page_id: id_page,
                rect_display_pt,
                dpi,
            } => {
                assert_eq!(*id, tab_id);
                assert_eq!(*page_index, 0);
                assert_eq!(*id_page, page_id);
                assert_eq!(*rect_display_pt, [5.0, 6.0, 50.0, 40.0]);
                assert_eq!(*dpi, DEFAULT_REGION_DPI);
            }
            _ => panic!("expected pending region OCR"),
        }
        app.install_modal = None;
        app.resume_pending_after_install(pending);
        assert!(matches!(
            app.region_ocr_action.as_ref().map(|action| &action.phase),
            Some(OcrPhase::Preparing)
        ));
        assert_eq!(app.pending_regions.len(), 1);
        assert!(app
            .pending_regions
            .values()
            .next()
            .is_some_and(|request| matches!(request, RegionRequest::Ocr)));
        assert!(!missing_dir.exists());
    }

    #[test]
    fn page_export_dialog_exports_image_pages_and_reports_result() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let png_path = temp.path().join("photo.png");
        png(&png_path, 80, 60, [40, 180, 90, 255]);
        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(vec![png_path]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .first()
                    .is_some_and(|tab| tab.loading_probe.is_none() && tab.session.page_count() == 1)
            }),
            "image tab did not load: {:?}",
            app.error_dialog
        );
        let tab_id = app.tabs[0].id;

        // DPI 72, PNG: 80x60 px at 96 dpi -> 60x45 pt -> 60x45 px.
        app.page_export_dialog = Some(PageExportDialog {
            tab_id,
            indices: vec![0],
            scope_label: "Все страницы".to_string(),
            format: ImageExportFormat::Png,
            use_original: false,
            dpi_text: "72".to_string(),
            out_dir: Some(temp.path().to_path_buf()),
            pattern: "{name}-page-{n}".to_string(),
            error: None,
        });
        app.confirm_page_export_dialog();
        assert!(app.page_export_dialog.is_none());
        assert_eq!(app.pending_page_exports.len(), 1);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.pending_page_exports.is_empty()
                    && app
                        .notice
                        .as_deref()
                        .is_some_and(|notice| notice.contains("Экспортировано страниц: 1"))
            }),
            "page export did not finish: {:?}",
            app.error_dialog
        );
        let exported_png = temp.path().join("photo-page-1.png");
        assert!(exported_png.is_file());
        assert_eq!(image::image_dimensions(&exported_png).unwrap(), (60, 45));

        // «Как оригинал»: JPEG at natural 96 dpi pixels (80x60); DPI text is ignored.
        app.page_export_dialog = Some(PageExportDialog {
            tab_id,
            indices: vec![0],
            scope_label: "Все страницы".to_string(),
            format: ImageExportFormat::Jpeg,
            use_original: true,
            dpi_text: "invalid".to_string(),
            out_dir: Some(temp.path().to_path_buf()),
            pattern: "orig-{n}".to_string(),
            error: None,
        });
        app.confirm_page_export_dialog();
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.pending_page_exports.is_empty()
                    && app
                        .notice
                        .as_deref()
                        .is_some_and(|notice| notice.contains("Экспортировано страниц: 1"))
            }),
            "original export did not finish: {:?}",
            app.error_dialog
        );
        let exported_jpg = temp.path().join("orig-1.jpg");
        assert!(exported_jpg.is_file());
        assert_eq!(image::image_dimensions(&exported_jpg).unwrap(), (80, 60));

        // Validation errors keep the dialog open with a message and send nothing.
        app.page_export_dialog = Some(PageExportDialog {
            tab_id,
            indices: vec![0],
            scope_label: "Все страницы".to_string(),
            format: ImageExportFormat::Png,
            use_original: false,
            dpi_text: "144".to_string(),
            out_dir: None,
            pattern: "{name}-page-{n}".to_string(),
            error: None,
        });
        app.confirm_page_export_dialog();
        assert!(app.pending_page_exports.is_empty());
        assert!(app.page_export_dialog.is_some());
        assert!(app
            .page_export_dialog
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .is_some_and(|message| message.contains("папку")));
        app.page_export_dialog = None;

        // Worker result errors surface in the error modal.
        let request = app.alloc_request_id();
        app.pending_page_exports.insert(
            request,
            PendingPageExport {
                out_dir: temp.path().to_path_buf(),
            },
        );
        app.on_images_exported(request, Err("disk full".to_string()));
        assert!(app.pending_page_exports.is_empty());
        assert!(app
            .error_dialog
            .as_deref()
            .is_some_and(|message| message.contains("disk full")));
    }

    #[test]
    fn whole_document_convert_uses_all_pages_and_missing_unidoc_prompt() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let (mut app, _tab_id) = synthetic_app_with_tab(3);
        let page_ids: Vec<PageId> = app.tabs[0]
            .session
            .pages()
            .iter()
            .map(|page| page.id)
            .collect();
        for (index, text) in ["First page", "Second page", "Third page"]
            .iter()
            .enumerate()
        {
            app.tabs[0]
                .session
                .set_ocr(page_ids[index], ocr_test_page(text));
        }
        // Only page 0 is selected, yet whole-document conversion must export all.
        app.tabs[0].selection.click(0, false, false);
        let target = temp.path().join("whole.md");
        app.start_whole_document_conversion(TargetFormat::Md, target.clone());
        assert_eq!(app.conversion_jobs.len(), 1);
        assert_eq!(app.conversion_jobs[0].label, "Весь документ");
        let start = Instant::now();
        loop {
            for job in &mut app.conversion_jobs {
                job.poll();
            }
            if app
                .conversion_jobs
                .first()
                .is_some_and(|job| job.is_terminal())
            {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "whole-document conversion stuck: {:?}",
                app.conversion_jobs.first().map(|job| job.state.clone())
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            app.conversion_jobs[0].state,
            JobState::Done {
                target: target.clone()
            }
        );
        let markdown = std::fs::read_to_string(&target).unwrap();
        for text in ["First page", "Second page", "Third page"] {
            assert!(markdown.contains(text), "missing {text:?}: {markdown}");
        }
        drop(app);

        // Without cached OCR on all pages, UniDoc is required for every page.
        let (_guard, missing_dir) = {
            let missing = temp.path().join("missing-unidoc");
            (
                EnvGuard::set("PDFTOALL_UNIDOC_DIR", missing.to_str().unwrap()),
                missing,
            )
        };
        let (mut app, _tab_id) = synthetic_app_with_tab(2);
        let page_ids: Vec<PageId> = app.tabs[0]
            .session
            .pages()
            .iter()
            .map(|page| page.id)
            .collect();
        app.tabs[0].selection.click(0, false, false);
        let target = temp.path().join("whole.docx");
        app.start_whole_document_conversion(TargetFormat::Docx, target.clone());
        assert!(app.conversion_jobs.is_empty());
        assert!(!target.exists());
        assert!(!missing_dir.exists());
        let modal = app.install_modal.as_ref().expect("install prompt");
        assert!(matches!(modal.phase, InstallPhase::Prompt));
        match modal.pending.clone().expect("pending conversion") {
            PendingAfterInstall::Convert {
                format,
                target: pending_target,
                page_ids: pending_pages,
                ..
            } => {
                assert_eq!(format, TargetFormat::Docx);
                assert_eq!(pending_target, target);
                assert_eq!(pending_pages, page_ids);
            }
            other => panic!("unexpected pending: {other:?}"),
        }
    }

    #[test]
    fn print_materialization_route_temp_cleanup_and_errors() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (mut app, _tab_id) = synthetic_app_with_tab(1);
        app.trigger_print();
        assert_eq!(app.pending_prints.len(), 1);
        assert!(app
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("Подготовка печати")));
        let request_id = *app.pending_prints.keys().next().unwrap();
        let request = app.pending_prints.remove(&request_id).unwrap();
        let pdf_path = request.temp_dir.path().join("print.pdf");
        let temp_dir_path = request.temp_dir.path().to_path_buf();
        assert!(temp_dir_path.is_dir());
        drop(request);
        assert!(!temp_dir_path.exists());
        assert!(!pdf_path.exists());

        // Write failure is surfaced and the temporary PDF is cleaned up.
        let dir = tempfile::tempdir().unwrap();
        let dir_path = dir.path().to_path_buf();
        let out = dir.path().join("print.pdf");
        std::fs::write(&out, b"%PDF-1.4").unwrap();
        app.handle_print_written(&out, Err("disk full".to_string()), dir);
        assert!(!dir_path.exists());
        assert!(app
            .error_dialog
            .as_deref()
            .is_some_and(|message| message.contains("disk full")));
        app.error_dialog = None;
        app.last_error = None;

        // Success handler calls the platform print helper; a missing PDF path
        // makes the helper fail before touching the OS print dialog.
        let dir = tempfile::tempdir().unwrap();
        let dir_path = dir.path().to_path_buf();
        let missing_pdf = dir.path().join("missing.pdf");
        app.handle_print_written(&missing_pdf, Ok(()), dir);
        assert!(!dir_path.exists());
        assert!(app
            .error_dialog
            .as_deref()
            .is_some_and(|message| message.contains("напечатать")));
    }

    #[test]
    fn region_overlay_action_bar_and_modals_render_headlessly() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let png_path = temp.path().join("render.png");
        png(&png_path, 64, 48, [80, 120, 160, 255]);
        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(vec![png_path]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs.first().is_some_and(|tab| {
                    tab.loading_probe.is_none()
                        && tab.session.page_count() == 1
                        && !tab.textures.is_empty()
                })
            }),
            "image tab did not render: {:?}",
            app.error_dialog
        );
        let tab_id = app.tabs[0].id;
        let page_id = app.tabs[0].session.pages()[0].id;
        app.region_tool.active = true;
        app.region_tool.selection = Some(RegionSelection {
            page_index: 0,
            page_id,
            rect_display_pt: [2.0, 2.0, 30.0, 24.0],
            dpi: DEFAULT_REGION_DPI,
        });
        frame(&mut app, &ctx);
        assert!(app.error_dialog.is_none());

        app.region_save_dialog = Some(RegionSaveDialog {
            format: ImageExportFormat::Png,
            dpi_text: "144".to_string(),
            error: None,
        });
        frame(&mut app, &ctx);
        assert!(app.region_save_dialog.is_some());
        app.region_save_dialog = None;

        app.page_export_dialog = Some(PageExportDialog {
            tab_id,
            indices: vec![0],
            scope_label: "Все страницы".to_string(),
            format: ImageExportFormat::Jpeg,
            use_original: false,
            dpi_text: "144".to_string(),
            out_dir: Some(temp.path().to_path_buf()),
            pattern: "{name}-page-{n}".to_string(),
            error: None,
        });
        frame(&mut app, &ctx);
        assert!(app.page_export_dialog.is_some());
        app.page_export_dialog = None;

        app.region_ocr_result = Some(RegionOcrResult {
            document: Document::default(),
            text: "Распознанный текст".to_string(),
        });
        frame(&mut app, &ctx);
        assert!(app.region_ocr_result.is_some());
        app.region_ocr_result = Some(RegionOcrResult {
            document: Document::default(),
            text: "   ".to_string(),
        });
        frame(&mut app, &ctx);
        assert!(app.region_ocr_result.is_some());
        app.region_ocr_result = None;

        let (action, _tx) = region_ocr_action_helper();
        app.region_ocr_action = Some(action);
        frame(&mut app, &ctx);
        assert!(app.region_ocr_action.is_some());
        app.region_ocr_action = None;
        assert!(app.error_dialog.is_none());
    }

    struct ChildProgramGuard;

    impl ChildProgramGuard {
        fn set(path: &Path) -> Self {
            *CHILD_PROGRAM_OVERRIDE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(path.to_path_buf());
            Self
        }
    }

    impl Drop for ChildProgramGuard {
        fn drop(&mut self) {
            *CHILD_PROGRAM_OVERRIDE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        }
    }

    #[test]
    fn startup_convert_prompts_for_unidoc_and_resumes_external_job() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("plan.png");
        png(&source, 32, 24, [10, 20, 30, 255]);
        let missing = temp.path().join("missing-unidoc");
        let _env = EnvGuard::set("PDFTOALL_UNIDOC_DIR", missing.to_str().unwrap());
        let _child = ChildProgramGuard::set(Path::new("does-not-exist-page2bit-child"));

        let ctx = Context::default();
        let mut app = Page2BitApp::with_session(AppSession {
            paths: Vec::new(),
            convert: Some(ConvertRequest {
                format: TargetFormat::Md,
                path: source.clone(),
            }),
            instance_requests: None,
            instance_server: None,
        });
        assert!(app.tabs.is_empty());
        assert!(app.conversion_jobs.is_empty());
        assert!(!missing.exists(), "no pack was downloaded by the UI");
        let target = temp.path().join("plan.md");
        assert!(!target.exists());
        let modal = app.install_modal.as_ref().expect("install prompt");
        assert!(matches!(modal.phase, InstallPhase::Prompt));
        match modal.pending.clone().expect("pending conversion") {
            PendingAfterInstall::ConvertFile {
                format,
                path,
                target: pending_target,
            } => {
                assert_eq!(format, TargetFormat::Md);
                assert_eq!(path, source);
                assert_eq!(pending_target, target);
            }
            other => panic!("unexpected pending: {other:?}"),
        }
        frame(&mut app, &ctx);
        assert!(app.install_modal.is_some());

        // A conversion request while the install prompt is open must not
        // replace the pending action.
        app.start_convert_request(ConvertRequest {
            format: TargetFormat::Docx,
            path: temp.path().join("other.png"),
        });
        assert!(matches!(
            app.install_modal.as_ref().unwrap().pending,
            Some(PendingAfterInstall::ConvertFile {
                format: TargetFormat::Md,
                ..
            })
        ));

        // «Продолжить» resumes the pending conversion as a child job.
        let pending = app.install_modal.take().unwrap().pending.unwrap();
        app.resume_pending_after_install(pending);
        assert_eq!(app.conversion_jobs.len(), 1);
        assert_eq!(app.conversion_jobs[0].format, TargetFormat::Md);
        assert_eq!(app.conversion_jobs[0].target, target);
        assert_eq!(app.conversion_jobs[0].label, "plan.png");
        assert!(app.conversion_jobs[0].is_active());
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(15), |app| {
                app.conversion_jobs
                    .first()
                    .is_some_and(|job| job.is_terminal())
            }),
            "external conversion job did not finish"
        );
        assert!(matches!(app.conversion_jobs[0].state, JobState::Failed(_)));
        assert!(!target.exists());
        let temp_dir = app.conversion_jobs[0].temp_dir.path().to_path_buf();
        app.conversion_jobs.remove(0);
        assert!(!temp_dir.exists(), "temp dir must be removed on job close");
        drop(app);

        // Missing source files are rejected with an error dialog, no job/prompt.
        let mut app = Page2BitApp::with_paths(Vec::new());
        app.start_convert_request(ConvertRequest {
            format: TargetFormat::Docx,
            path: temp.path().join("gone.pdf"),
        });
        assert!(app.conversion_jobs.is_empty());
        assert!(app.install_modal.is_none());
        assert!(app
            .error_dialog
            .as_deref()
            .is_some_and(|message| message.contains("gone.pdf")));
    }

    #[test]
    fn instance_requests_open_files_convert_and_activate() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("photo.png");
        png(&source, 64, 48, [30, 90, 200, 255]);
        let missing = temp.path().join("missing-unidoc");
        let _env = EnvGuard::set("PDFTOALL_UNIDOC_DIR", missing.to_str().unwrap());
        let _child = ChildProgramGuard::set(Path::new("does-not-exist-page2bit-child"));

        let ctx = Context::default();
        let (tx, rx) = mpsc::channel();
        let mut app = Page2BitApp::with_session(AppSession {
            paths: Vec::new(),
            convert: None,
            instance_requests: Some(rx),
            instance_server: None,
        });
        frame(&mut app, &ctx);
        assert!(app.tabs.is_empty());

        // Incoming Open opens files in tabs.
        tx.send(InstanceRequest::Open {
            files: vec![source.clone()],
        })
        .unwrap();
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs.len() == 1 && app.tabs[0].session.page_count() == 1
            }),
            "incoming Open did not open the file: error={:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none());
        assert_eq!(app.tabs[0].path.as_deref(), Some(source.as_path()));

        // Incoming ConvertTo shows the explicit UniDoc install prompt.
        tx.send(InstanceRequest::ConvertTo {
            format: "md".to_string(),
            path: source.clone(),
        })
        .unwrap();
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(5), |app| {
                app.install_modal.is_some()
            }),
            "incoming ConvertTo did not open the install prompt"
        );
        let modal = app.install_modal.as_ref().unwrap();
        assert!(matches!(modal.phase, InstallPhase::Prompt));
        match modal.pending.clone().expect("pending conversion") {
            PendingAfterInstall::ConvertFile {
                format,
                path,
                target,
            } => {
                assert_eq!(format, TargetFormat::Md);
                assert_eq!(path, source);
                assert_eq!(target, temp.path().join("photo.md"));
            }
            other => panic!("unexpected pending: {other:?}"),
        }
        // A second ConvertTo while the prompt is open is ignored.
        tx.send(InstanceRequest::ConvertTo {
            format: "docx".to_string(),
            path: source.clone(),
        })
        .unwrap();
        frame(&mut app, &ctx);
        assert!(matches!(
            app.install_modal.as_ref().unwrap().pending,
            Some(PendingAfterInstall::ConvertFile {
                format: TargetFormat::Md,
                ..
            })
        ));

        // Resuming the pending conversion spawns the child job (fake child
        // fails cleanly, target stays untouched and temp is cleaned up).
        let pending = app.install_modal.take().unwrap().pending.unwrap();
        app.resume_pending_after_install(pending);
        assert_eq!(app.conversion_jobs.len(), 1);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(15), |app| {
                app.conversion_jobs
                    .first()
                    .is_some_and(|job| job.is_terminal())
            }),
            "external conversion job did not finish"
        );
        assert!(matches!(app.conversion_jobs[0].state, JobState::Failed(_)));
        assert!(!temp.path().join("photo.md").exists());
        let temp_dir = app.conversion_jobs[0].temp_dir.path().to_path_buf();
        app.conversion_jobs.remove(0);
        assert!(!temp_dir.exists());

        // Invalid format and missing path produce readable errors.
        tx.send(InstanceRequest::ConvertTo {
            format: "pdf".to_string(),
            path: source.clone(),
        })
        .unwrap();
        frame(&mut app, &ctx);
        assert!(app
            .error_dialog
            .as_deref()
            .is_some_and(|message| message.contains("unsupported format 'pdf'")));
        app.error_dialog = None;
        app.last_error = None;

        tx.send(InstanceRequest::ConvertTo {
            format: "md".to_string(),
            path: temp.path().join("gone.png"),
        })
        .unwrap();
        frame(&mut app, &ctx);
        assert!(app
            .error_dialog
            .as_deref()
            .is_some_and(|message| message.contains("file not found")));
        app.error_dialog = None;
        app.last_error = None;

        // Activate asks the viewport to take focus.
        tx.send(InstanceRequest::Activate).unwrap();
        let output = frame_output(&mut app, &ctx, Default::default());
        assert!(
            viewport_commands(&output).contains(&ViewportCommand::Focus),
            "Activate did not request window focus: {:?}",
            viewport_commands(&output)
        );
        drop(app);
    }

    /// Create a saved PDF next to a fresh PNG using the normal Save As flow.
    fn create_base_pdf(app: &mut Page2BitApp, ctx: &Context, dir: &Path) -> PathBuf {
        let png_path = dir.join("source.png");
        png(&png_path, 64, 48, [60, 120, 180, 255]);
        app.open_path(png_path);
        assert!(
            pump_until(app, ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .last()
                    .is_some_and(|tab| tab.loading_probe.is_none() && tab.session.page_count() == 1)
            }),
            "source image did not load: error={:?}",
            app.error_dialog
        );
        let tab_id = app.tabs.last().unwrap().id;
        let base = dir.join("base.pdf");
        assert!(app.start_save_to(tab_id, base.clone()));
        assert!(
            pump_until(app, ctx, Duration::from_secs(30), |app| {
                app.pending_writes.is_empty()
                    && app.pending_reloads.is_empty()
                    && app.error_dialog.is_none()
                    && app
                        .tabs
                        .last()
                        .is_some_and(|tab| tab.loading_probe.is_none() && !tab.session.dirty())
            }),
            "base PDF save did not finish: error={:?}",
            app.error_dialog
        );
        let index = app.find_tab_index(tab_id).expect("source tab");
        app.close_tab(index);
        base
    }

    #[test]
    fn save_over_source_preserves_cached_ocr_and_resets_history() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !page2bit_core::pdfium::pdfium_available() {
            eprintln!("skipping save-over-source OCR test: PDFium library not available");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(Vec::new());
        let base = create_base_pdf(&mut app, &ctx, temp.path());

        app.open_path(base.clone());
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .first()
                    .is_some_and(|tab| tab.loading_probe.is_none() && tab.session.page_count() == 1)
            }),
            "base PDF did not load: error={:?}",
            app.error_dialog
        );
        let tab_id = app.tabs[0].id;
        let page_id = app.tabs[0].session.pages()[0].id;
        app.tabs[0]
            .session
            .set_ocr(page_id, ocr_test_page("OCR survives save over source"));
        app.tabs[0].selection.click(0, false, false);
        app.rotate_selected_pages(90);
        assert!(app.tabs[0].session.dirty());
        let epoch_before = app.tabs[0].text_epoch;

        assert!(app.start_save_to(tab_id, base.clone()));
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.pending_writes.is_empty()
                    && app.pending_reloads.is_empty()
                    && app.tabs.first().is_some_and(|tab| {
                        tab.loading_probe.is_none()
                            && !tab.session.dirty()
                            && tab.text_epoch > epoch_before
                    })
            }),
            "save-over-source reload did not finish: error={:?}",
            app.error_dialog
        );
        assert!(app.error_dialog.is_none(), "error: {:?}", app.error_dialog);
        {
            let tab = &app.tabs[0];
            assert_eq!(tab.session.page_count(), 1);
            assert_eq!(tab.session.pages()[0].rotation, 90);
            assert!(tab.selection.selected().is_empty());
            let page = tab
                .session
                .ocr_for_page_index(0)
                .expect("OCR must survive save-over-source reload");
            assert!(page_plain_text(page).contains("OCR survives save over source"));
        }
        // Reload starts a fresh undo history.
        assert!(!app.tabs[0].session.undo());

        // Cached OCR can still be converted directly without re-recognizing.
        let cached_out = temp.path().join("from-cache.md");
        app.start_conversion_indices(tab_id, vec![0], TargetFormat::Md, cached_out.clone(), true);
        assert_eq!(app.conversion_jobs.len(), 1);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.conversion_jobs
                    .first()
                    .is_some_and(|job| job.is_terminal())
            }),
            "cached OCR conversion stuck: {:?}",
            app.conversion_jobs.first().map(|job| job.state.clone())
        );
        assert_eq!(
            app.conversion_jobs[0].state,
            JobState::Done {
                target: cached_out.clone()
            }
        );
        let markdown = std::fs::read_to_string(&cached_out).unwrap();
        assert!(
            markdown.contains("OCR survives save over source"),
            "cached OCR text missing from conversion: {markdown}"
        );
    }

    #[test]
    fn save_over_source_skips_dirty_referencing_tabs_and_reloads_clean_ones() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !page2bit_core::pdfium::pdfium_available() {
            eprintln!("skipping dirty-tab reload test: PDFium library not available");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(Vec::new());
        let base = create_base_pdf(&mut app, &ctx, temp.path());

        for _ in 0..3 {
            app.open_path(base.clone());
        }
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.tabs.len() == 3
                    && app
                        .tabs
                        .iter()
                        .all(|tab| tab.loading_probe.is_none() && tab.session.page_count() == 1)
            }),
            "three referencing tabs did not load: error={:?}",
            app.error_dialog
        );
        let tab0_id = app.tabs[0].id;
        // Make the middle referencing tab dirty with a distinct edit.
        app.activate_tab(1);
        app.tabs[1].selection.click(0, false, false);
        app.rotate_selected_pages(90);
        assert!(app.tabs[1].session.dirty());
        assert_eq!(app.tabs[1].session.pages()[0].rotation, 90);
        app.activate_tab(0);
        let dirty_generation = app.tabs[1].generation;
        let clean_generation = app.tabs[2].generation;

        assert!(app.start_save_to(tab0_id, base.clone()));
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(30), |app| {
                app.pending_writes.is_empty()
                    && app.pending_reloads.is_empty()
                    && app
                        .tabs
                        .first()
                        .is_some_and(|tab| tab.loading_probe.is_none())
                    && app.tabs.get(2).is_some_and(|tab| {
                        tab.loading_probe.is_none() && tab.generation > clean_generation
                    })
            }),
            "save-over-source reload did not finish: error={:?}",
            app.error_dialog
        );
        let message = app
            .error_dialog
            .clone()
            .expect("user must be told that dirty tabs were not reloaded");
        assert!(
            message.contains("несохранёнными") && message.contains("base.pdf"),
            "unexpected warning: {message}"
        );
        // Dirty tab kept its unsaved edit and was not reloaded.
        assert!(app.tabs[1].session.dirty());
        assert_eq!(app.tabs[1].session.pages()[0].rotation, 90);
        assert_eq!(app.tabs[1].generation, dirty_generation);
        // Clean referencing tabs were reloaded from the written file.
        assert!(!app.tabs[0].session.dirty());
        assert!(!app.tabs[2].session.dirty());
        assert!(app.tabs[2].generation > clean_generation);
    }

    #[test]
    fn late_probe_completion_does_not_steal_active_tab() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let first_png = temp.path().join("first.png");
        let late_png = temp.path().join("late.png");
        png(&first_png, 64, 48, [200, 40, 40, 255]);
        png(&late_png, 80, 60, [40, 200, 80, 255]);
        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(vec![first_png]);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .first()
                    .is_some_and(|tab| tab.loading_probe.is_none() && tab.session.page_count() == 1)
            }),
            "initial tab did not load: error={:?}",
            app.error_dialog
        );
        app.open_path(late_png);
        assert_eq!(app.tabs.len(), 2);
        assert!(app.tabs[1].loading_probe.is_some());
        assert_eq!(app.active, 1);
        // The user switches back to the first tab before the probe completes.
        app.activate_tab(0);
        assert_eq!(app.active, 0);
        assert!(
            pump_until(&mut app, &ctx, Duration::from_secs(20), |app| {
                app.tabs
                    .get(1)
                    .is_some_and(|tab| tab.loading_probe.is_none() && tab.session.page_count() == 1)
            }),
            "late tab did not finish loading: error={:?}",
            app.error_dialog
        );
        assert_eq!(app.active, 0, "late probe completion stole focus");
        assert!(app.error_dialog.is_none());
    }

    #[cfg(windows)]
    fn write_fake_installed_unidoc(dir: &Path) {
        std::fs::create_dir_all(dir.join("models")).unwrap();
        for name in [
            "unidoc-engine.exe",
            "onnxruntime.dll",
            "onnxruntime_providers_shared.dll",
            "pdfium.dll",
        ] {
            std::fs::write(dir.join(name), b"fake").unwrap();
        }
        std::fs::write(
            dir.join("models/manifest.json"),
            br#"{"version": 1, "models": []}"#,
        )
        .unwrap();
        std::fs::write(dir.join("VERSION"), b"0.2.8\n").unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn queued_convert_requests_reserve_distinct_target_paths() {
        // UniDoc packs are Windows-only, so unidoc_status() reports unsupported
        // on other platforms and queuing an external conversion takes the
        // install-prompt branch instead.
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let pack = temp.path().join("unidoc-pack");
        write_fake_installed_unidoc(&pack);
        let _env = EnvGuard::set("PDFTOALL_UNIDOC_DIR", pack.to_str().unwrap());
        let _child = ChildProgramGuard::set(Path::new("does-not-exist-page2bit-child"));
        let source = temp.path().join("photo.png");
        png(&source, 64, 48, [30, 90, 200, 255]);
        let mut app = Page2BitApp::with_paths(Vec::new());
        app.start_convert_request(ConvertRequest {
            format: TargetFormat::Md,
            path: source.clone(),
        });
        app.start_convert_request(ConvertRequest {
            format: TargetFormat::Md,
            path: source.clone(),
        });
        assert_eq!(app.conversion_jobs.len(), 2);
        let first = app.conversion_jobs[0].target.clone();
        let second = app.conversion_jobs[1].target.clone();
        assert_eq!(first, temp.path().join("photo.md"));
        assert_eq!(second, temp.path().join("photo (2).md"));
        assert_ne!(first, second);
    }

    fn long_running_child_script(dir: &Path) -> PathBuf {
        #[cfg(windows)]
        {
            let path = dir.join("fake-child.cmd");
            let script = "@echo off\r\nset KIND=%~1\r\npowershell -NoProfile -Command \"$PID | Out-File -Encoding ascii '%~dp0%KIND%.pid'; Start-Sleep -Seconds 30\"\r\n";
            std::fs::write(&path, script).unwrap();
            path
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join("fake-child.sh");
            let script =
                "#!/bin/sh\nkind=\"$1\"\necho $$ > \"$(dirname \"$0\")/$kind.pid\"\nsleep 30\n";
            std::fs::write(&path, script).unwrap();
            let mut permissions = std::fs::metadata(&path).unwrap().permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&path, permissions).unwrap();
            path
        }
    }

    fn wait_for_pid_file(path: &Path, timeout: Duration) -> u32 {
        let start = Instant::now();
        loop {
            if let Ok(text) = std::fs::read_to_string(path) {
                if let Ok(pid) = text.trim().parse::<u32>() {
                    return pid;
                }
            }
            assert!(
                start.elapsed() < timeout,
                "fake child pid file was not written: {}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(windows)]
    fn process_alive(pid: u32) -> bool {
        let output = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output();
        match output {
            Ok(output) => {
                let text = String::from_utf8_lossy(&output.stdout);
                text.lines()
                    .any(|line| line.contains(&format!("\"{pid}\"")))
            }
            Err(_) => false,
        }
    }

    #[cfg(not(windows))]
    fn process_alive(pid: u32) -> bool {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    fn wait_process_dead(pid: u32, timeout: Duration) -> bool {
        let start = Instant::now();
        loop {
            if !process_alive(pid) {
                return true;
            }
            if start.elapsed() >= timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn window_close_cancels_background_tasks_and_cleans_temp_dirs() {
        let _guard = APP_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let script = long_running_child_script(temp.path());
        let _child = ChildProgramGuard::set(&script);
        let ctx = Context::default();
        let mut app = Page2BitApp::with_paths(Vec::new());
        assert!(app.tabs.is_empty());

        // Running OCR action backed by a long-running fake child.
        let ocr_dir = tempfile::Builder::new()
            .prefix("page2bit-ocr-")
            .tempdir()
            .unwrap();
        let ocr_temp = ocr_dir.path().to_path_buf();
        let (tx, rx) = mpsc::channel();
        let ocr_cancel = Arc::new(AtomicBool::new(false));
        let handle = Page2BitApp::spawn_parse_child(
            ocr_dir.path().join("subset.pdf"),
            ocr_dir.path().join("ocr.json"),
            Arc::clone(&ocr_cancel),
            tx,
        )
        .expect("spawn fake OCR child");
        app.ocr_action = Some(OcrAction {
            tab_id: 1,
            page_ids: Vec::new(),
            label: "long".to_string(),
            temp_dir: ocr_dir,
            cancel: Arc::clone(&ocr_cancel),
            phase: OcrPhase::Running {
                fraction: 0.0,
                stage: "parse".to_string(),
            },
            updates: Some(rx),
            thread: Some(handle),
        });

        // Running conversion job backed by the same long-running fake child.
        let source = temp.path().join("source.pdf");
        std::fs::write(&source, b"%PDF-1.4\n").unwrap();
        let job_cancel = Arc::new(AtomicBool::new(false));
        let job = ConversionJob::new_preparing(
            1,
            "long".to_string(),
            TargetFormat::Md,
            temp.path().join("out.md"),
            Arc::clone(&job_cancel),
        )
        .unwrap();
        let job_temp = job.temp_dir.path().to_path_buf();
        let job = job.start_child_process(Page2BitApp::child_program(), source);
        app.conversion_jobs.push(job);

        let parse_pid = wait_for_pid_file(&temp.path().join("parse.pid"), Duration::from_secs(20));
        let convert_pid =
            wait_for_pid_file(&temp.path().join("convert.pid"), Duration::from_secs(20));
        assert!(process_alive(parse_pid), "fake OCR child did not start");
        assert!(
            process_alive(convert_pid),
            "fake conversion child did not start"
        );

        let started = Instant::now();
        app.handle_window_close_request(&ctx, true);
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "window close cleanup took too long: {:?}",
            started.elapsed()
        );
        assert!(ocr_cancel.load(Ordering::SeqCst));
        assert!(job_cancel.load(Ordering::SeqCst));
        assert!(app.ocr_action.is_none());
        assert!(app.conversion_jobs.is_empty());
        assert!(!ocr_temp.exists(), "OCR temp dir must be removed");
        assert!(!job_temp.exists(), "conversion temp dir must be removed");
        assert!(
            wait_process_dead(parse_pid, Duration::from_secs(3)),
            "OCR child process survived window close"
        );
        assert!(
            wait_process_dead(convert_pid, Duration::from_secs(3)),
            "conversion child process survived window close"
        );
    }
}
