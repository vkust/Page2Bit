//! One open document tab: page session, selection, view state, page and
//! thumbnail texture caches and pending render bookkeeping.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use page2bit_core::page_set::{PageId, PageSet, SourceInfo, SourceKind};
use page2bit_viewer::cache::{CacheKey, LruTextureCache, TextCacheKey, TextLayerCache};
use page2bit_viewer::ocr::OcrHit;
use page2bit_viewer::selection::PageSelection;
use page2bit_viewer::text_layer::{SearchHit, SearchState, TextSelection};
use page2bit_viewer::thumbnails::THUMBNAIL_CACHE_BUDGET_BYTES;
use page2bit_viewer::view::{effective_rotation, PageLayout, ViewState, PIXELS_PER_POINT};
use page2bit_viewer::worker::WorkerPage;

/// Quantized pixel scale used in page texture cache keys.
pub fn page_scale_q(zoom: f32) -> u32 {
    (zoom * PIXELS_PER_POINT * 1000.0) as u32
}

pub fn file_title(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Без имени".to_string())
}

/// Base (unrotated) page sizes and effective rotations for every page, in
/// session order.
pub fn base_sizes_and_rotations(session: &PageSet, view: &ViewState) -> (Vec<[f64; 2]>, Vec<i32>) {
    let page_count = session.page_count();
    let mut sizes = Vec::with_capacity(page_count);
    let mut rotations = Vec::with_capacity(page_count);
    for page in session.pages() {
        let base = session
            .sources()
            .iter()
            .find(|source| source.id == page.source)
            .and_then(|source| source.info.page_sizes_pt.get(page.index).copied())
            .unwrap_or([595.28, 841.89]);
        sizes.push(base);
        rotations.push(effective_rotation(page.rotation, view.view_rotation));
    }
    (sizes, rotations)
}

/// Worker request page for a session page at an explicit absolute rotation.
pub fn worker_page_for_rotation(
    session: &PageSet,
    page_index: usize,
    rotation: i32,
) -> Option<WorkerPage> {
    let page = session.pages().get(page_index)?;
    let source = session
        .sources()
        .iter()
        .find(|source| source.id == page.source)?;
    let path = match &source.info.kind {
        SourceKind::Pdf(path) | SourceKind::Image(path) => path.clone(),
    };
    Some(WorkerPage {
        source_path: path,
        source_kind: source.info.kind.clone(),
        page_index: page.index,
        rotation: rotation.rem_euclid(360),
    })
}

/// Worker request page for a session page, using the current view rotation.
pub fn worker_page_for(
    session: &PageSet,
    view: &ViewState,
    page_index: usize,
) -> Option<WorkerPage> {
    let page = session.pages().get(page_index)?;
    let rotation = effective_rotation(page.rotation, view.view_rotation);
    worker_page_for_rotation(session, page_index, rotation)
}

/// Worker request page for a thumbnail: thumbnails show the page's own
/// absolute rotation, independent of the temporary view rotation.
pub fn thumbnail_worker_page(session: &PageSet, page_index: usize) -> Option<WorkerPage> {
    let page = session.pages().get(page_index)?;
    let rotation = page.rotation.rem_euclid(360);
    worker_page_for_rotation(session, page_index, rotation)
}

/// In-flight multi-page text search for one tab. Results are collected here
/// until every page has been searched (or the run is cancelled by a newer
/// query, a rotation change or a page operation); only then are they handed
/// to [`SearchState::set_results`].
#[derive(Clone, Debug, Default)]
pub struct SearchRun {
    /// Trimmed query being searched.
    pub query: String,
    /// Generation token matched against worker responses.
    pub generation: u64,
    pub active: bool,
    pub cancelled: bool,
    /// Next session page index to process.
    pub next_page: usize,
    pub total_pages: usize,
    pub searched_pages: usize,
    /// Request id of the page currently being extracted, if any.
    pub in_flight: Option<u64>,
    pub collected: Vec<SearchHit>,
}

impl SearchRun {
    pub fn start(query: String, generation: u64, total_pages: usize) -> Self {
        Self {
            query,
            generation,
            active: true,
            cancelled: false,
            next_page: 0,
            total_pages,
            searched_pages: 0,
            in_flight: None,
            collected: Vec::new(),
        }
    }

    /// Cancel the run while keeping its query for the "cancelled" status.
    pub fn cancel(&mut self) {
        self.active = false;
        self.cancelled = true;
        self.in_flight = None;
        self.collected.clear();
    }
}

pub struct DocumentTab {
    pub id: u64,
    /// Session save path (initially the opened file path; `None` for
    /// unsaved/merged sessions).
    pub path: Option<PathBuf>,
    pub title: String,
    pub session: PageSet,
    pub selection: PageSelection,
    pub view: ViewState,
    /// Incremented on zoom/fit/rotation/page-set changes to drop stale renders.
    pub generation: u64,
    /// Page canvas texture cache (`CacheKey::Page`).
    pub textures: LruTextureCache,
    /// Thumbnail sidebar texture cache (`CacheKey::Thumbnail`).
    pub thumbnails: LruTextureCache,
    /// In-flight page renders: request id -> (cache key, session page index).
    pub pending: HashMap<u64, (CacheKey, usize)>,
    /// Cache keys whose render failed for the current generation.
    pub failed: HashSet<CacheKey>,
    /// In-flight thumbnail renders: request id -> cache key.
    pub thumb_pending: HashMap<u64, CacheKey>,
    /// Thumbnail keys whose render failed for the current generation.
    pub thumb_failed: HashSet<CacheKey>,
    /// Request id of an in-flight `ProbeSource` while the tab is loading.
    pub loading_probe: Option<u64>,
    /// Page index to scroll to on the next canvas pass.
    pub page_goto: Option<usize>,
    /// Exact vertical scroll offset to apply on the next canvas pass (search
    /// match navigation); takes precedence over `page_goto`.
    pub scroll_to_y: Option<f32>,
    /// Layout computed on the last canvas pass.
    pub layout: PageLayout,
    /// Canvas viewport height observed on the last canvas pass.
    pub viewport_height: f32,
    /// Extracted text layers keyed by page id + effective rotation.
    pub texts: TextLayerCache,
    /// Text keys whose extraction failed for the current tab state.
    pub text_failed: HashSet<TextCacheKey>,
    /// Bumped whenever the session is rebuilt (new source/page ids); responses
    /// from requests issued under an older epoch are discarded.
    pub text_epoch: u64,
    /// Text selection within the layer identified by `text_selection_key`.
    pub text_selection: TextSelection,
    /// Page id + rotation of the text layer `text_selection` belongs to.
    pub text_selection_key: Option<TextCacheKey>,
    /// Completed search hits for the document.
    pub search: SearchState,
    /// Whether the search bar is open for this tab.
    pub search_open: bool,
    /// Current (possibly in-flight) search run.
    pub search_run: SearchRun,
    /// Request keyboard focus for the search input on the next frame.
    pub search_focus_requested: bool,
    /// Timestamp of the last search input edit awaiting the debounce delay.
    pub search_edit_at: Option<Instant>,
    /// Whether the right «Текст» OCR panel is open for this tab.
    pub text_panel_open: bool,
    /// Query of the text panel's OCR search field.
    pub ocr_query: String,
    /// OCR hits for the global search on recognized pages without PDFium text.
    pub ocr_search_hits: Vec<OcrHit>,
}

impl DocumentTab {
    pub fn new_loading(id: u64, path: PathBuf, probe_request_id: u64) -> Self {
        let title = file_title(&path);
        Self {
            id,
            path: Some(path),
            title,
            session: PageSet::new(),
            selection: PageSelection::new(),
            view: ViewState::default(),
            generation: 0,
            textures: LruTextureCache::default(),
            thumbnails: LruTextureCache::new(THUMBNAIL_CACHE_BUDGET_BYTES),
            pending: HashMap::new(),
            failed: HashSet::new(),
            thumb_pending: HashMap::new(),
            thumb_failed: HashSet::new(),
            loading_probe: Some(probe_request_id),
            page_goto: None,
            scroll_to_y: None,
            layout: PageLayout::default(),
            viewport_height: 0.0,
            texts: TextLayerCache::new(),
            text_failed: HashSet::new(),
            text_epoch: 0,
            text_selection: TextSelection::default(),
            text_selection_key: None,
            search: SearchState::default(),
            search_open: false,
            search_run: SearchRun::default(),
            search_focus_requested: false,
            search_edit_at: None,
            text_panel_open: false,
            ocr_query: String::new(),
            ocr_search_hits: Vec::new(),
        }
    }

    /// Drop selection and search interaction state whose coordinates or page
    /// indices refer to an old view/session, keeping cached text layers.
    pub fn clear_text_interaction(&mut self, close_search: bool) {
        self.text_selection.clear();
        self.text_selection_key = None;
        self.search_run = SearchRun::default();
        self.search.clear();
        self.search_edit_at = None;
        self.ocr_search_hits.clear();
        if close_search {
            self.search_open = false;
            self.search_focus_requested = false;
        }
    }

    /// Drop every text layer and interaction state (new/replaced source).
    pub fn reset_text_state(&mut self, close_search: bool) {
        self.text_epoch = self.text_epoch.wrapping_add(1);
        self.texts.clear();
        self.text_failed.clear();
        self.clear_text_interaction(close_search);
    }

    /// Fill the tab with the probed source and all of its pages.
    pub fn complete_probe(&mut self, info: SourceInfo) -> Result<(), String> {
        let source_id = self.session.add_source(info);
        self.session
            .insert_source(source_id, None, None)
            .map_err(|err| err.message)?;
        // Opening a document is not a user edit.
        self.session.mark_clean();
        self.loading_probe = None;
        self.view = ViewState::default();
        self.layout = PageLayout::default();
        self.page_goto = Some(0);
        self.scroll_to_y = None;
        self.selection.clear();
        self.reset_text_state(true);
        self.invalidate();
        Ok(())
    }

    /// Replace the session with a freshly probed file after a save overwrote
    /// one of this tab's sources. The old source references would point into
    /// the rewritten file, so the session is rebuilt as a clean document with
    /// a fresh undo history; OCR results are carried over by page position
    /// (the saved PDF page order equals the session order) and zoom/fit/current
    /// page are preserved.
    pub fn replace_with_saved_source(
        &mut self,
        info: SourceInfo,
        path: PathBuf,
    ) -> Result<(), String> {
        let mut session = PageSet::new();
        let source_id = session.add_source(info);
        session
            .insert_source(source_id, None, None)
            .map_err(|err| err.message)?;
        session.mark_clean();
        session.clear_history();
        session.inherit_ocr_by_position(&self.session);
        self.session = session;
        self.selection.clear();
        self.path = Some(path.clone());
        self.title = file_title(&path);
        let count = self.session.page_count();
        self.view.current_page = if count == 0 {
            0
        } else {
            self.view.current_page.min(count - 1)
        };
        self.page_goto = if count == 0 {
            None
        } else {
            Some(self.view.current_page)
        };
        self.textures.clear();
        self.thumbnails.clear();
        self.pending.clear();
        self.failed.clear();
        self.thumb_pending.clear();
        self.thumb_failed.clear();
        self.loading_probe = None;
        self.layout = PageLayout::default();
        self.scroll_to_y = None;
        self.reset_text_state(true);
        self.invalidate();
        Ok(())
    }

    /// Bump generation and drop in-flight/failed page-render bookkeeping for
    /// the old view. In-flight thumbnail requests stay valid because they are
    /// keyed by page id and rotation.
    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending.clear();
        self.failed.clear();
        self.thumb_failed.clear();
    }

    /// Remove cached page/thumbnail textures and pending thumbnail requests
    /// for pages whose content, rotation or existence changed.
    pub fn clear_page_cache(&mut self, page_ids: &[PageId]) {
        if page_ids.is_empty() {
            return;
        }
        for &page_id in page_ids {
            self.textures.remove_page(page_id);
            self.thumbnails.remove_page(page_id);
            self.texts.remove_page(page_id);
        }
        self.text_failed
            .retain(|key| !page_ids.contains(&key.page_id));
        if self
            .text_selection_key
            .is_some_and(|key| page_ids.contains(&key.page_id))
        {
            self.text_selection.clear();
            self.text_selection_key = None;
        }
        self.thumb_pending.retain(|_, key| match key {
            CacheKey::Thumbnail { page_id, .. } => !page_ids.contains(page_id),
            _ => true,
        });
        self.thumb_failed.retain(|key| match key {
            CacheKey::Thumbnail { page_id, .. } => !page_ids.contains(page_id),
            _ => true,
        });
    }

    /// Unique source paths backing this tab (for `CloseSource`).
    pub fn source_paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = Vec::new();
        for source in self.session.sources() {
            let path = match &source.info.kind {
                SourceKind::Pdf(path) | SourceKind::Image(path) => path.clone(),
            };
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        if paths.is_empty() {
            if let Some(path) = &self.path {
                paths.push(path.clone());
            }
        }
        paths
    }
}
