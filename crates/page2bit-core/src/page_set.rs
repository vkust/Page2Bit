//! Headless page session: sources, page references, undo/redo, save plans and
//! PDF materialization via PDFium.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use page2bit_render::model::{Block, Document, Page};
use pdfium_render::prelude::{PdfDocument, PdfPageRenderRotation, Pdfium};

use crate::error::{PdftoallError, Result};
use crate::image_input::is_image_file;
use crate::image_pdf::{image_page_infos, image_page_to_pdf};

const MAX_HISTORY: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PageId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Pdf(PathBuf),
    Image(PathBuf),
}

#[derive(Clone, Debug, PartialEq)]
pub struct SourceInfo {
    pub kind: SourceKind,
    pub page_count: usize,
    pub page_sizes_pt: Vec<[f64; 2]>,
    pub page_rotations: Vec<i32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub id: SourceId,
    pub info: SourceInfo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRef {
    pub id: PageId,
    pub source: SourceId,
    pub index: usize,
    pub rotation: i32,
}

#[derive(Clone, Debug, PartialEq)]
struct Snapshot {
    pages: Vec<PageRef>,
    next_page_id: u64,
    dirty: bool,
    ocr: HashMap<PageId, Arc<Page>>,
}

#[derive(Clone, Debug)]
pub struct PageSet {
    sources: Vec<Source>,
    pages: Vec<PageRef>,
    next_source_id: u32,
    next_page_id: u64,
    undo_stack: Vec<Snapshot>,
    redo_stack: Vec<Snapshot>,
    dirty: bool,
    /// Per-`PageId` OCR results. Included in undo snapshots and never written
    /// into saved PDFs.
    ocr: HashMap<PageId, Arc<Page>>,
}

impl Default for PageSet {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            pages: Vec::new(),
            next_source_id: 1,
            next_page_id: 1,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            dirty: false,
            ocr: HashMap::new(),
        }
    }
}

fn normalize_indices(indices: &[usize], len: usize, label: &str) -> Result<Vec<usize>> {
    let mut sorted = indices.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if let Some(&invalid) = sorted.iter().find(|&&index| index >= len) {
        return Err(PdftoallError::value(format!(
            "{label} index {invalid} out of range ({len} pages)"
        )));
    }
    Ok(sorted)
}

fn checked_rotation_delta(delta: i32) -> Result<i32> {
    if delta % 90 != 0 {
        return Err(PdftoallError::value(format!(
            "rotation delta must be a multiple of 90 degrees, got {delta}"
        )));
    }
    Ok(delta.rem_euclid(360))
}

impl PageSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_source(&mut self, info: SourceInfo) -> SourceId {
        let id = SourceId(self.next_source_id);
        self.next_source_id = self.next_source_id.wrapping_add(1);
        self.sources.push(Source { id, info });
        id
    }

    pub fn sources(&self) -> &[Source] {
        &self.sources
    }

    pub fn pages(&self) -> &[PageRef] {
        &self.pages
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Attach OCR output to an existing session page. Undoable but not a PDF
    /// edit, so the dirty flag is left untouched; unknown ids are ignored.
    pub fn set_ocr(&mut self, page_id: PageId, page: Arc<Page>) {
        if !self.pages.iter().any(|page_ref| page_ref.id == page_id) {
            return;
        }
        self.push_undo_snapshot();
        self.ocr.insert(page_id, page);
        self.redo_stack.clear();
    }

    pub fn ocr_page(&self, page_id: PageId) -> Option<&Arc<Page>> {
        self.ocr.get(&page_id)
    }

    pub fn ocr_for_page_index(&self, index: usize) -> Option<&Arc<Page>> {
        let page_ref = self.pages.get(index)?;
        self.ocr.get(&page_ref.id)
    }

    /// Copy OCR results from `old` to this session by page position (used when
    /// a saved PDF is reloaded into a fresh `PageSet` whose page order matches
    /// the session order that was written). Does not create undo entries or
    /// change the dirty flag.
    pub fn inherit_ocr_by_position(&mut self, old: &PageSet) {
        let mut inherited: Vec<(PageId, Arc<Page>)> = Vec::new();
        for (index, page_ref) in self.pages.iter().enumerate() {
            if let Some(page) = old.ocr_for_page_index(index) {
                inherited.push((page_ref.id, Arc::clone(page)));
            }
        }
        for (page_id, page) in inherited {
            self.ocr.insert(page_id, page);
        }
    }

    /// Drop all undo/redo snapshots (fresh document history).
    pub fn clear_history(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
    }

    /// Build a `Document` from cached OCR pages in exactly `indices` order.
    /// Returns `None` when the list is empty, any index is invalid or any
    /// selected page has no OCR result yet.
    pub fn ocr_document(&self, indices: &[usize]) -> Option<Document> {
        if indices.is_empty() {
            return None;
        }
        let mut pages = Vec::with_capacity(indices.len());
        for &index in indices {
            let page_ref = self.pages.get(index)?;
            let page = self.ocr.get(&page_ref.id)?;
            pages.push((**page).clone());
        }
        Some(Document {
            pages,
            source: String::new(),
            engine: "unidoc".to_string(),
            title: String::new(),
            scanned: false,
        })
    }

    pub fn page_size_pt(&self, page_index: usize) -> Result<[f64; 2]> {
        let page = self.pages.get(page_index).ok_or_else(|| {
            PdftoallError::value(format!(
                "page index {page_index} out of range ({} pages)",
                self.pages.len()
            ))
        })?;
        let source = self
            .sources
            .iter()
            .find(|source| source.id == page.source)
            .ok_or_else(|| {
                PdftoallError::value(format!("page references missing source {}", page.source.0))
            })?;
        let size = source
            .info
            .page_sizes_pt
            .get(page.index)
            .copied()
            .ok_or_else(|| {
                PdftoallError::value(format!(
                    "page size {} missing for source {}",
                    page.index, page.source.0
                ))
            })?;
        if page.rotation.rem_euclid(180) == 90 {
            Ok([size[1], size[0]])
        } else {
            Ok(size)
        }
    }

    pub fn insert_source(
        &mut self,
        source: SourceId,
        pages: Option<&[usize]>,
        at: Option<usize>,
    ) -> Result<Vec<usize>> {
        let info = self
            .sources
            .iter()
            .find(|candidate| candidate.id == source)
            .map(|candidate| &candidate.info)
            .ok_or_else(|| PdftoallError::value(format!("unknown source id {}", source.0)))?;
        let selected = match pages {
            Some(indices) => normalize_indices(indices, info.page_count, "source page")?,
            None => (0..info.page_count).collect(),
        };
        let rotations: Vec<i32> = selected
            .iter()
            .map(|&index| {
                info.page_rotations
                    .get(index)
                    .copied()
                    .unwrap_or(0)
                    .rem_euclid(360)
            })
            .collect();
        if selected.is_empty() {
            return Ok(Vec::new());
        }
        let insert_at = at
            .map(|position| position.min(self.pages.len()))
            .unwrap_or(self.pages.len());

        self.push_undo_snapshot();
        let mut next_id = self.next_page_id;
        let mut new_pages = Vec::with_capacity(selected.len());
        for (&index, &rotation) in selected.iter().zip(rotations.iter()) {
            new_pages.push(PageRef {
                id: PageId(next_id),
                source,
                index,
                rotation,
            });
            next_id += 1;
        }
        self.pages.splice(insert_at..insert_at, new_pages);
        self.next_page_id = next_id;
        self.dirty = true;
        self.redo_stack.clear();
        Ok((insert_at..insert_at + selected.len()).collect())
    }

    pub fn delete(&mut self, indices: &[usize]) -> Result<usize> {
        let sorted = normalize_indices(indices, self.pages.len(), "page")?;
        if sorted.is_empty() {
            return Ok(0);
        }
        let removed: HashSet<usize> = sorted.iter().copied().collect();
        let removed_ids: Vec<PageId> = sorted.iter().map(|&index| self.pages[index].id).collect();
        self.push_undo_snapshot();
        self.pages = self
            .pages
            .iter()
            .enumerate()
            .filter(|(index, _)| !removed.contains(index))
            .map(|(_, page)| *page)
            .collect();
        for page_id in removed_ids {
            self.ocr.remove(&page_id);
        }
        self.dirty = true;
        self.redo_stack.clear();
        Ok(sorted.len())
    }

    pub fn move_page(&mut self, from: usize, to: usize) -> Result<()> {
        let len = self.pages.len();
        if from >= len {
            return Err(PdftoallError::value(format!(
                "page index {from} out of range ({len} pages)"
            )));
        }
        if to >= len {
            return Err(PdftoallError::value(format!(
                "destination index {to} out of range ({len} pages)"
            )));
        }
        if from == to {
            return Ok(());
        }
        self.push_undo_snapshot();
        let page = self.pages.remove(from);
        self.pages.insert(to, page);
        self.dirty = true;
        self.redo_stack.clear();
        Ok(())
    }

    pub fn rotate(&mut self, indices: &[usize], delta: i32) -> Result<()> {
        let delta = checked_rotation_delta(delta)?;
        let sorted = normalize_indices(indices, self.pages.len(), "page")?;
        if sorted.is_empty() || delta == 0 {
            return Ok(());
        }
        let updates: Vec<(usize, i32)> = sorted
            .iter()
            .map(|&index| {
                (
                    index,
                    (self.pages[index].rotation.rem_euclid(360) + delta).rem_euclid(360),
                )
            })
            .collect();
        if updates
            .iter()
            .all(|&(index, rotation)| self.pages[index].rotation == rotation)
        {
            return Ok(());
        }
        self.push_undo_snapshot();
        for (index, rotation) in updates {
            self.pages[index].rotation = rotation;
        }
        self.dirty = true;
        self.redo_stack.clear();
        Ok(())
    }

    pub fn duplicate(&mut self, indices: &[usize]) -> Result<()> {
        let sorted = normalize_indices(indices, self.pages.len(), "page")?;
        if sorted.is_empty() {
            return Ok(());
        }
        let selected: HashSet<usize> = sorted.iter().copied().collect();
        self.push_undo_snapshot();
        let mut next_id = self.next_page_id;
        let mut new_pages = Vec::with_capacity(self.pages.len() + sorted.len());
        let mut duplicated_ocr: Vec<(PageId, Arc<Page>)> = Vec::new();
        for (index, page) in self.pages.iter().enumerate() {
            new_pages.push(*page);
            if selected.contains(&index) {
                let duplicate = PageRef {
                    id: PageId(next_id),
                    source: page.source,
                    index: page.index,
                    rotation: page.rotation,
                };
                if let Some(ocr) = self.ocr.get(&page.id) {
                    duplicated_ocr.push((duplicate.id, Arc::clone(ocr)));
                }
                next_id += 1;
                new_pages.push(duplicate);
            }
        }
        for (page_id, ocr) in duplicated_ocr {
            self.ocr.insert(page_id, ocr);
        }
        self.pages = new_pages;
        self.next_page_id = next_id;
        self.dirty = true;
        self.redo_stack.clear();
        Ok(())
    }

    pub fn extract(&self, indices: &[usize]) -> Result<PageSet> {
        let sorted = normalize_indices(indices, self.pages.len(), "page")?;
        if sorted.is_empty() {
            return Err(PdftoallError::value(
                "cannot extract an empty page selection",
            ));
        }
        let pages: Vec<PageRef> = sorted.iter().map(|&index| self.pages[index]).collect();
        let referenced: HashSet<SourceId> = pages.iter().map(|page| page.source).collect();
        let sources: Vec<Source> = self
            .sources
            .iter()
            .filter(|source| referenced.contains(&source.id))
            .cloned()
            .collect();
        let next_source_id = self.next_source_id.max(
            sources
                .iter()
                .map(|source| source.id.0.saturating_add(1))
                .max()
                .unwrap_or(1),
        );
        let next_page_id = self.next_page_id.max(
            pages
                .iter()
                .map(|page| page.id.0.saturating_add(1))
                .max()
                .unwrap_or(1),
        );
        let mut ocr = HashMap::new();
        for page_ref in &pages {
            if let Some(page) = self.ocr.get(&page_ref.id) {
                ocr.insert(page_ref.id, Arc::clone(page));
            }
        }
        Ok(PageSet {
            sources,
            pages,
            next_source_id,
            next_page_id,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            dirty: false,
            ocr,
        })
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo_stack.pop() else {
            return false;
        };
        self.push_redo_snapshot();
        self.pages = previous.pages;
        self.next_page_id = previous.next_page_id;
        self.dirty = previous.dirty;
        self.ocr = previous.ocr;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.push_undo_snapshot();
        self.pages = next.pages;
        self.next_page_id = next.next_page_id;
        self.dirty = next.dirty;
        self.ocr = next.ocr;
        true
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn mark_clean(&mut self) {
        self.dirty = false;
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            pages: self.pages.clone(),
            next_page_id: self.next_page_id,
            dirty: self.dirty,
            ocr: self.ocr.clone(),
        }
    }

    fn push_snapshot(stack: &mut Vec<Snapshot>, snapshot: Snapshot) {
        if stack.len() >= MAX_HISTORY {
            stack.remove(0);
        }
        stack.push(snapshot);
    }

    fn push_undo_snapshot(&mut self) {
        let snapshot = self.snapshot();
        Self::push_snapshot(&mut self.undo_stack, snapshot);
    }

    fn push_redo_snapshot(&mut self) {
        let snapshot = self.snapshot();
        Self::push_snapshot(&mut self.redo_stack, snapshot);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavePage {
    pub source_path: PathBuf,
    pub source_kind: SourceKind,
    pub page_index: usize,
    pub rotation: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavePlan {
    pub pages: Vec<SavePage>,
}

fn pdfium_required() -> Result<&'static Pdfium> {
    crate::pdfium::pdfium().ok_or_else(|| PdftoallError::input("PDFium library not found"))
}

pub(crate) fn pdf_rotation_degrees(rotation: PdfPageRenderRotation) -> i32 {
    match rotation {
        PdfPageRenderRotation::None => 0,
        PdfPageRenderRotation::Degrees90 => 90,
        PdfPageRenderRotation::Degrees180 => 180,
        PdfPageRenderRotation::Degrees270 => 270,
    }
}

pub(crate) fn pdfium_rotation(rotation: i32) -> Result<PdfPageRenderRotation> {
    match rotation.rem_euclid(360) {
        0 => Ok(PdfPageRenderRotation::None),
        90 => Ok(PdfPageRenderRotation::Degrees90),
        180 => Ok(PdfPageRenderRotation::Degrees180),
        270 => Ok(PdfPageRenderRotation::Degrees270),
        _ => Err(PdftoallError::value(format!(
            "page rotation must be a multiple of 90 degrees, got {rotation}"
        ))),
    }
}

pub fn probe_source(path: &Path) -> Result<SourceInfo> {
    let path_string = path.to_string_lossy();
    if is_image_file(&path_string) {
        let infos = image_page_infos(path)?;
        if infos.is_empty() {
            return Err(PdftoallError::input("cannot read image: no frames found"));
        }
        let page_count = infos.len();
        let page_sizes_pt = infos
            .iter()
            .map(|info| [info.width_pt, info.height_pt])
            .collect();
        return Ok(SourceInfo {
            kind: SourceKind::Image(path.to_path_buf()),
            page_count,
            page_sizes_pt,
            page_rotations: vec![0; page_count],
        });
    }

    let pdfium = pdfium_required()?;
    if !path.is_file() {
        return Err(PdftoallError::input(format!(
            "PDF file not found: {}",
            path.display()
        )));
    }
    let document = pdfium
        .load_pdf_from_file(path, None)
        .map_err(|err| PdftoallError::input(format!("cannot open PDF: {err}")))?;
    let page_count = document.pages().len();
    if page_count <= 0 {
        return Err(PdftoallError::input("PDF has no pages"));
    }
    let mut page_sizes_pt = Vec::with_capacity(page_count as usize);
    let mut page_rotations = Vec::with_capacity(page_count as usize);
    for index in 0..page_count {
        let page = document.pages().get(index).map_err(|err| {
            PdftoallError::input(format!("cannot read PDF page {}: {err}", index + 1))
        })?;
        let rotation = page.rotation().map(pdf_rotation_degrees).unwrap_or(0);
        let width = page.width().value as f64;
        let height = page.height().value as f64;
        // PDFium reports displayed (rotated) dimensions; the base size is
        // always unrotated and rotations are stored separately.
        let size = if rotation == 90 || rotation == 270 {
            [height, width]
        } else {
            [width, height]
        };
        page_sizes_pt.push(size);
        page_rotations.push(rotation);
    }
    Ok(SourceInfo {
        kind: SourceKind::Pdf(path.to_path_buf()),
        page_count: page_count as usize,
        page_sizes_pt,
        page_rotations,
    })
}

pub fn save_plan(set: &PageSet, indices: Option<&[usize]>) -> Result<SavePlan> {
    let session_indices: Vec<usize> = match indices {
        Some(indices) => {
            if indices.is_empty() {
                return Err(PdftoallError::value("page selection is empty"));
            }
            if let Some(&invalid) = indices.iter().find(|&&index| index >= set.pages.len()) {
                return Err(PdftoallError::value(format!(
                    "page index {invalid} out of range ({} pages)",
                    set.pages.len()
                )));
            }
            indices.to_vec()
        }
        None => {
            if set.pages.is_empty() {
                return Err(PdftoallError::value("no pages to save"));
            }
            (0..set.pages.len()).collect()
        }
    };
    let mut pages = Vec::with_capacity(session_indices.len());
    for index in session_indices {
        let page = set.pages[index];
        let source = set
            .sources
            .iter()
            .find(|source| source.id == page.source)
            .ok_or_else(|| {
                PdftoallError::value(format!("page references missing source {}", page.source.0))
            })?;
        pages.push(SavePage {
            source_path: match &source.info.kind {
                SourceKind::Pdf(path) | SourceKind::Image(path) => path.clone(),
            },
            source_kind: source.info.kind.clone(),
            page_index: page.index,
            rotation: page.rotation,
        });
    }
    Ok(SavePlan { pages })
}

fn destination_directory(out: &Path) -> &Path {
    match out.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn build_pdf_bytes(
    pdfium: &'static Pdfium,
    plan: &SavePlan,
    rotations: &[PdfPageRenderRotation],
) -> Result<Vec<u8>> {
    let mut destination = pdfium
        .create_new_pdf()
        .map_err(|err| PdftoallError::input(format!("cannot create PDF: {err}")))?;
    // Declared before `documents` so temp PDFs are closed before the temp
    // directory is removed, including on early error returns.
    let mut image_dir: Option<tempfile::TempDir> = None;
    let mut documents: HashMap<PathBuf, PdfDocument<'static>> = HashMap::new();
    let mut image_temps: HashMap<(PathBuf, usize), PathBuf> = HashMap::new();

    for (page_number, (page, rotation)) in plan.pages.iter().zip(rotations.iter()).enumerate() {
        let (load_path, source_index) = match &page.source_kind {
            SourceKind::Pdf(path) => (path.clone(), page.page_index),
            SourceKind::Image(path) => {
                let key = (path.clone(), page.page_index);
                let temp_pdf = if let Some(existing) = image_temps.get(&key) {
                    existing.clone()
                } else {
                    if image_dir.is_none() {
                        image_dir = Some(
                            tempfile::Builder::new()
                                .prefix("page2bit-save-")
                                .tempdir()
                                .map_err(|err| {
                                    PdftoallError::io(format!(
                                        "cannot create temporary directory: {err}"
                                    ))
                                })?,
                        );
                    }
                    let Some(dir) = image_dir.as_ref() else {
                        return Err(PdftoallError::io("cannot create temporary directory"));
                    };
                    let temp_path = dir.path().join(format!("image-{}.pdf", image_temps.len()));
                    image_page_to_pdf(path, page.page_index, &temp_path)?;
                    image_temps.insert(key, temp_path.clone());
                    temp_path
                };
                (temp_pdf, 0usize)
            }
        };

        if !documents.contains_key(&load_path) {
            if !load_path.is_file() {
                return Err(PdftoallError::input(format!(
                    "source file not found: {}",
                    load_path.display()
                )));
            }
            let document = pdfium.load_pdf_from_file(&load_path, None).map_err(|err| {
                PdftoallError::input(format!(
                    "cannot open source PDF {}: {err}",
                    load_path.display()
                ))
            })?;
            documents.insert(load_path.clone(), document);
        }
        let source_document = documents.get(&load_path).ok_or_else(|| {
            PdftoallError::input(format!(
                "source document was not loaded: {}",
                load_path.display()
            ))
        })?;
        let source_count = source_document.pages().len();
        if source_index >= source_count as usize {
            return Err(PdftoallError::value(format!(
                "source page {} out of range ({} pages) in {} (page {})",
                source_index,
                source_count,
                load_path.display(),
                page_number + 1
            )));
        }
        let destination_index = destination.pages().len();
        destination
            .pages_mut()
            .copy_page_from_document(source_document, source_index as i32, destination_index)
            .map_err(|err| {
                PdftoallError::input(format!("cannot copy page {}: {err}", page_number + 1))
            })?;
        {
            let mut copied = destination.pages().get(destination_index).map_err(|err| {
                PdftoallError::input(format!(
                    "cannot open copied page {}: {err}",
                    page_number + 1
                ))
            })?;
            copied.set_rotation(*rotation);
        }
    }

    let bytes = destination
        .save_to_bytes()
        .map_err(|err| PdftoallError::input(format!("cannot serialize PDF: {err}")))?;
    drop(destination);
    drop(documents);
    drop(image_dir);
    Ok(bytes)
}

fn write_atomically(out: &Path, dir: &Path, bytes: &[u8]) -> Result<()> {
    let mut temp = tempfile::Builder::new()
        .prefix(".page2bit-save-")
        .suffix(".tmp")
        .tempfile_in(dir)
        .map_err(|err| {
            PdftoallError::io(format!(
                "cannot create temporary file in {}: {err}",
                dir.display()
            ))
        })?;
    temp.write_all(bytes)
        .map_err(|err| PdftoallError::io(format!("cannot write PDF: {err}")))?;
    temp.flush()
        .map_err(|err| PdftoallError::io(format!("cannot write PDF: {err}")))?;
    temp.as_file()
        .sync_all()
        .map_err(|err| PdftoallError::io(format!("cannot flush PDF: {err}")))?;
    let (file, temp_path) = temp.into_parts();
    drop(file);
    temp_path.persist(out).map_err(|err| {
        PdftoallError::io(format!("cannot replace {}: {}", out.display(), err.error))
    })?;
    Ok(())
}

pub fn write_pdf(plan: &SavePlan, out: &Path) -> Result<()> {
    if plan.pages.is_empty() {
        return Err(PdftoallError::value("save plan has no pages"));
    }
    if out.file_name().is_none() {
        return Err(PdftoallError::io(format!(
            "invalid destination path: {}",
            out.display()
        )));
    }
    let dir = destination_directory(out);
    if !dir.is_dir() {
        return Err(PdftoallError::io(format!(
            "destination directory does not exist: {}",
            dir.display()
        )));
    }
    let rotations: Vec<PdfPageRenderRotation> = plan
        .pages
        .iter()
        .map(|page| pdfium_rotation(page.rotation))
        .collect::<Result<Vec<_>>>()?;
    let pdfium = pdfium_required()?;
    let bytes = build_pdf_bytes(pdfium, plan, &rotations)?;
    write_atomically(out, dir, &bytes)
}

pub fn save_pdf(set: &PageSet, indices: Option<&[usize]>, out: &Path) -> Result<()> {
    let plan = save_plan(set, indices)?;
    write_pdf(&plan, out)
}

pub fn materialize_pdf(set: &PageSet, indices: &[usize], out: &Path) -> Result<()> {
    save_pdf(set, Some(indices), out)
}

fn collapse_cell_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn push_block_plain_lines(block: &Block, out: &mut Vec<String>) {
    if let Some(table) = &block.table {
        let mut added = false;
        if !table.cells.is_empty() {
            for row in &table.cells {
                let cells: Vec<String> = row
                    .iter()
                    .filter_map(|cell| cell.as_ref())
                    .map(|cell| collapse_cell_text(&cell.text))
                    .filter(|text| !text.is_empty())
                    .collect();
                if !cells.is_empty() {
                    out.push(cells.join("\t"));
                    added = true;
                }
            }
        }
        if !added {
            for row in &table.rows {
                let cells: Vec<String> = row
                    .iter()
                    .map(|cell| collapse_cell_text(cell))
                    .filter(|text| !text.is_empty())
                    .collect();
                if !cells.is_empty() {
                    out.push(cells.join("\t"));
                }
            }
        }
        return;
    }
    let mut added = false;
    for line in &block.lines {
        let mut text = if line.runs.is_empty() {
            line.text.clone()
        } else {
            line.runs
                .iter()
                .map(|run| run.text.as_str())
                .collect::<String>()
        };
        if text.trim().is_empty() && !line.text.trim().is_empty() {
            text = line.text.clone();
        }
        let text = text.trim_end();
        if !text.trim().is_empty() {
            out.push(text.to_string());
            added = true;
        }
    }
    if !added {
        for line in block.text.lines() {
            let text = line.trim_end();
            if !text.trim().is_empty() {
                out.push(text.to_string());
            }
        }
    }
}

/// Plain text of one OCR page: text blocks (runs or `text`) and table cells
/// joined line by line. Furniture and background layers are ignored.
pub fn page_plain_text(page: &Page) -> String {
    let mut lines = Vec::new();
    for block in &page.blocks {
        push_block_plain_lines(block, &mut lines);
    }
    lines.join("\n")
}
