//! eframe application: tabs, toolbar, thumbnail sidebar, continuous page
//! canvas, page operations, undo/redo, save, close prompts, status bar, error
//! dialog and worker event handling.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::CreationContext;
use egui::{
    pos2, Align2, Button, Color32, ColorImage, Context, CursorIcon, DragValue, FontId, Frame, Id,
    Key, Label, Layout, Modal, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind,
    TextEdit, ThemePreference, Ui, Vec2, ViewportCommand,
};
use page2bit_core::page_set::{save_plan, PageId, SavePlan, SourceInfo};
use page2bit_core::pdf_view::{search_page, PageText, RenderedPage};
use page2bit_viewer::cache::{CacheKey, TextCacheKey};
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
    clamp_zoom, current_page_at, effective_rotation, fit_zoom, glyph_rect_screen, page_layout,
    screen_to_display, visible_page_range, FitMode, PIXELS_PER_POINT,
};
use page2bit_viewer::worker::{
    rerender_allowed, same_file_path, PdfWorker, WorkerCommand, WorkerEvent, WorkerPage,
};

use crate::tab::{
    base_sizes_and_rotations, file_title, page_scale_q, thumbnail_worker_page, worker_page_for,
    DocumentTab, SearchRun,
};

const STATUS_BAR_HEIGHT: f32 = 26.0;
/// Delay before an edited search query starts a new document search.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);
/// Left-drag distance (screen points) before a press on a page becomes a text
/// selection instead of a plain click.
const TEXT_DRAG_THRESHOLD_PX: f32 = 4.0;
const SCROLL_MATCH_MARGIN_PX: f32 = 24.0;
const EMPTY_STATE_ICON_SIZE: f32 = 18.0;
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
    notice: Option<String>,
    error_dialog: Option<String>,
    last_error: Option<String>,
    theme: ThemePreference,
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
    Save { path: PathBuf },
    Extract,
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
    next_request_id: &'a mut u64,
    /// False while a modal dialog is open so clicks behind it never change the
    /// text selection.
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

impl Page2BitApp {
    pub fn new(cc: &CreationContext<'_>, initial_paths: Vec<PathBuf>) -> Self {
        cc.egui_ctx.set_theme(ThemePreference::System);
        Self::with_paths(initial_paths)
    }

    fn with_paths(initial_paths: Vec<PathBuf>) -> Self {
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
            notice: None,
            error_dialog: None,
            last_error: None,
            theme: ThemePreference::System,
        };
        for path in initial_paths {
            app.open_path(path);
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
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.invalidate();
        }
    }

    fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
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
        self.pending_writes
            .retain(|_, pending| pending.tab_id != tab_id);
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
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    if tab.session.page_count() > 0 {
                        tab.view.zoom = clamp_zoom(tab.view.zoom + delta);
                        tab.view.fit = FitMode::Manual;
                        tab.invalidate();
                    }
                }
            }
            Action::SetZoom(zoom) => {
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    if tab.session.page_count() > 0 {
                        tab.view.zoom = clamp_zoom(zoom);
                        tab.view.fit = FitMode::Manual;
                        tab.invalidate();
                    }
                }
            }
            Action::SetFit(mode) => {
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    if tab.session.page_count() > 0 {
                        tab.view.fit = mode;
                        tab.invalidate();
                    }
                }
            }
            Action::Rotate(delta) => {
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
        }
    }

    /// Drop app-level text gesture/export state that belongs to `tab_id`.
    fn clear_text_app_state_for_tab(&mut self, tab_id: u64) {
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
            tab.search_open = false;
            tab.search_focus_requested = false;
            tab.search_edit_at = None;
        }
        self.text_drag = None;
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
                self.navigate_to_tab_search_hit(tab_id);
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

    fn reload_tabs_referencing(&mut self, path: &Path) {
        let tab_ids: Vec<u64> = self
            .tabs
            .iter()
            .filter(|tab| {
                tab.source_paths()
                    .iter()
                    .any(|source| same_file_path(source, path))
            })
            .map(|tab| tab.id)
            .collect();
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
                    // path that is also a session source, keep the session
                    // consistent by reloading it from the new contents.
                    self.reload_tabs_referencing(&out);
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
                        // rebuild those tabs from the freshly written PDF.
                        self.reload_tabs_referencing(&path);
                    }
                }
            },
        }
        // Resume Insert/Append batches that were queued while this save was
        // in flight (or during the reload that follows a save-over-source).
        self.pump_insert_batches();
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
            // Nothing unsaved: let the window close.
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
                } => self.on_pdf_written(ctx, request_id, out, result),
                WorkerEvent::TextExtracted {
                    request_id,
                    page,
                    result,
                } => self.on_text_extracted(request_id, page, result),
                WorkerEvent::RegionRendered { .. } => {}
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
        match result {
            Ok(info) => {
                let outcome = self.tabs[index].complete_probe(info);
                match outcome {
                    Ok(()) => {
                        if let Some(tab) = self.tabs.get_mut(index) {
                            tab.path = Some(path);
                        }
                        self.active = index;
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
        if self.error_dialog.is_some()
            || self.close_prompt.is_some()
            || ctx.egui_wants_keyboard_input()
        {
            return;
        }
        let keys = ctx.input(|i| {
            let command = i.modifiers.command;
            let plain = !command && !i.modifiers.alt;
            KeyPresses {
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
            }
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
        if keys.copy {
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
}

impl eframe::App for Page2BitApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.update_ui(ui);
    }
}

impl Page2BitApp {
    fn update_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        self.handle_window_close_request(&ctx, close_requested);
        self.handle_events(&ctx);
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

        for action in actions.drain(..) {
            self.apply_action(action, &ctx);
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

        let active = self.active;
        let tabs = &mut self.tabs;
        let worker = &self.worker;
        let pending_renders = &mut self.pending_renders;
        let pending_text = &mut self.pending_text;
        let text_drag = &mut self.text_drag;
        let next_request_id = &mut self.next_request_id;
        let text_interaction_enabled = self.error_dialog.is_none() && self.close_prompt.is_none();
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

        self.show_error_dialog(&ctx);
        self.show_close_prompt(&ctx);

        if self.busy() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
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

        // Text selection interaction: a left press arms a drag; moving past
        // the threshold turns it into a glyph-range selection on that page.
        let allow_text_interaction = env.text_interaction_enabled;
        if let Some(pointer) = ui
            .input(|i| i.pointer.latest_pos())
            .filter(|_| allow_text_interaction)
        {
            let contains_pointer = response.rect.contains(pointer);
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
    tab.search_edit_at = Some(Instant::now());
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
}
