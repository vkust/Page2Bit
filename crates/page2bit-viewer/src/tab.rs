//! One open document tab: page session, view state, texture cache and
//! pending render bookkeeping.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use page2bit_core::page_set::{PageSet, SourceInfo, SourceKind};
use page2bit_viewer::cache::{CacheKey, LruTextureCache};
use page2bit_viewer::view::{effective_rotation, PageLayout, ViewState, PIXELS_PER_POINT};
use page2bit_viewer::worker::WorkerPage;

/// Quantized pixel scale used in page texture cache keys.
pub fn page_scale_q(zoom: f32) -> u32 {
    (zoom * PIXELS_PER_POINT * 1000.0) as u32
}

fn file_title(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Без названия".to_string())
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

/// Worker request page for a session page, using the current view rotation.
pub fn worker_page_for(
    session: &PageSet,
    view: &ViewState,
    page_index: usize,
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
        rotation: effective_rotation(page.rotation, view.view_rotation),
    })
}

pub struct DocumentTab {
    pub id: u64,
    /// Session save path (initially the opened file path).
    pub path: Option<PathBuf>,
    pub title: String,
    pub session: PageSet,
    pub view: ViewState,
    /// Incremented on zoom/fit/rotation/page-set changes to drop stale renders.
    pub generation: u64,
    pub textures: LruTextureCache,
    /// In-flight page renders: request id -> (cache key, session page index).
    pub pending: HashMap<u64, (CacheKey, usize)>,
    /// Cache keys whose render failed for the current generation.
    pub failed: HashSet<CacheKey>,
    /// Request id of an in-flight `ProbeSource` while the tab is loading.
    pub loading_probe: Option<u64>,
    /// Page index to scroll to on the next canvas pass.
    pub page_goto: Option<usize>,
    /// Layout computed on the last canvas pass.
    pub layout: PageLayout,
}

impl DocumentTab {
    pub fn new_loading(id: u64, path: PathBuf, probe_request_id: u64) -> Self {
        let title = file_title(&path);
        Self {
            id,
            path: Some(path),
            title,
            session: PageSet::new(),
            view: ViewState::default(),
            generation: 0,
            textures: LruTextureCache::default(),
            pending: HashMap::new(),
            failed: HashSet::new(),
            loading_probe: Some(probe_request_id),
            page_goto: None,
            layout: PageLayout::default(),
        }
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
        self.invalidate();
        Ok(())
    }

    /// Bump generation and drop in-flight/failed bookkeeping for the old view.
    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending.clear();
        self.failed.clear();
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
