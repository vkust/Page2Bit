# Page2Bit Native Viewer Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build Page2Bit — native Rust (egui/PDFium) PDF/scan/image viewer with page organization, three-way selection (pages/region/text), UniDoc OCR recognition, fragment/whole-document export, and Windows context-menu conversion.

**Architecture:** Single Cargo workspace with `page2bit-render` (model+Office/MD renderers), `page2bit-core` (conversion, UniDoc adapter/pack, PDFium locator, headless PageSet, image page geometry), `page2bit-api`, `page2bit-cli`, `page2bit-platform` (process/print/registry/single-instance) and `page2bit-viewer` (egui UI, product binary `page2bit`). GUI owns one `PdfWorker` thread for all in-process PDFium calls; OCR/conversion run in a child `page2bit` process. Windows-first v1.

**Tech Stack:** Rust 2021 workspace (rustc 1.100.1); `eframe/egui = "0.38"` (glow, default_fonts, clipboard, wayland, x11); `pdfium-render = "=0.9.4"` with pinned `pdfium.dll` from UniDoc 0.2.8; `image 0.25`, `rfd 0.18`, `arboard 3.7`, `serde/serde_json`, `zip 2`, `sha2 0.10`, `tempfile 3`, `winreg 0.56` (Windows), `uuid 1`.

**Spec:** `docs/superpowers/specs/2026-12-30-page2bit-viewer-design.md`

## Global Constraints

- Product name **Page2Bit**, slug `page2bit`; engine stays `unidoc-engine`; v1 is Windows-first; Linux/macOS builds/packaging/UniDoc packs are after Windows debugging.
- **Полный отказ от WebView2/Tauri:** вся UI продукта — нативный Rust `egui/eframe`; ни установщик, ни релизный workflow, ни (после Task 13) репозиторий не содержат WebView2/Chromium/Tauri/HTML-JS-фронтенда. `desktop/` (старая Tauri-оболочка) и `packaging/build-sidecar.ps1` удаляются в Task 13 после приёмки v1 Page2Bit; релизный workflow переводится с Tauri NSIS/MSI на `packaging/build-page2bit.ps1`. Cyrillic must render (if default fonts miss glyphs, embed a redistributable font with its license).
- `page2bit-core` must not depend on egui; `page2bit-viewer` must not duplicate conversion logic.
- All in-process PDFium calls happen only on the GUI `PdfWorker` thread (or synchronously in headless core tests/CLI). OCR/conversion runs in a child process.
- Three selection types: pages (thumbnails multi-select), rectangular region (marquee on canvas), text (drag selection on PDF text layer).
- UniDoc pack is downloaded only after explicit user action; pinned `UNIDOC_PACK_VERSION = "0.2.8"`, zip SHA-256 `dfd9d8479bbe399b5fbf69e776b27e873cc8cf4ad9c1cc7ed2dd6ca1670f7e00`, Windows x64 only in v1.
- `pdfium.dll` (UniDoc 0.2.8, 7 380 992 bytes, SHA-256 `d42c452a4cf8ca19a87e9c659d4e05035be742c21696ac13431cf73ac1bbf14b`) is bundled next to `page2bit.exe`; lookup order: `PDFIUM_PATH` → next to current exe → next to `unidoc-engine` → UniDoc pack dir.
- Coordinate contract: `SourceInfo.page_sizes_pt` and `page_rotations` describe the source page as-is (base size in pt, intrinsic `/Rotate` 0/90/180/270; images have rotation 0 and natural size). `PageRef.rotation` is the absolute final clockwise rotation (0/90/180/270; initial = intrinsic; rotate adds delta mod 360). Display uses `effective_rotation = (page_ref.rotation + view_rotation) mod 360`. All core text bboxes/search hits/render clip rects are in **final displayed page coordinates** (top-left, pt, page size swapped for 90/270); core `render_pdf_page`/`render_image_page` take `rotation_deg` absolute final and `clip_pt: Option<[f64;4]>` in those same displayed coordinates.
- Image pages in a viewer session use natural geometry: DPI from EXIF/JFIF/pHYs/TIFF resolution else 96 DPI; `pt = px * 72 / dpi`; EXIF orientation applied (pixel dimensions swapped for 5–8); existing converter A4 image document is unchanged.
- OCR results are per-`PageId` `Arc<Page>` data in `PageSet`/undo snapshots; closing a tab drops them; OCR is not embedded into saved PDFs; if all selected pages have OCR, conversion renders the combined `Document` via `page2bit-render`, otherwise conversion runs through UniDoc child process without overwriting cached OCR.
- Single-instance GUI via loopback TCP IPC (`127.0.0.1` ephemeral port + random token in `instance.json` under state dir); CLI subcommands are independent processes; `--version` prints `page2bit 0.1.43` for `page2bit` and preserves `pdftoall 0.1.43` for compatibility bins; HTTP API endpoints/status codes stay compatible.
- State dir: `page2bit_platform::state_dir()` = `PAGE2BIT_STATE_DIR` env if set, else Windows `%LOCALAPPDATA%\Page2Bit`, else `~/.local/share/page2bit`. Page2Bit installer installs into `%LOCALAPPDATA%\Page2Bit` and its uninstaller removes that directory, old `%LOCALAPPDATA%\PdfToAll` is never touched.
- Every task ends with `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, relevant tests green, and a commit. PDFium-dependent tests skip when `page2bit_core::pdfium::pdfium_available()` is false; Windows local run has `pdfium.dll` via the installed pack (`PDFIUM_PATH` or pack dir).

## Review Focus

- Corrupt/encrypted/zero-page PDFs or missing `pdfium.dll`: opening shows a readable error, never panics or crashes. (Tests: Task 3 `probe_source` bad input; Task 4 missing-PDFium skip; Task 6 worker survives corrupt source; Task 12 missing-pack offline manual.)
- Rapid zoom/scroll and 1000-page documents: stale renders never overwrite the current view and caches stay within their byte budget. (Tests: Task 6 `LruTextureCache`, `visible_page_range`/`page_layout` with 1000 pages, `rerender_allowed`; manual Task 12 on 370-page `Mir_Arktici_V-2.pdf`.)
- Rotated pages (`/Rotate` and user/view rotation): region selection/export and text/OCR coordinates map correctly after 90/180/270. (Tests: Task 4 rotated `page_text`/clip render/export; Task 10 region mapping and rotated crop.)
- Cancelled/failed OCR/conversion and missing UniDoc pack: child process tree is terminated, no partial output/temp files remain, originals untouched, UI stays responsive. (Tests: Task 5 cancel kills tree; Task 9 page-count mismatch error + cleanup; manual Task 9/12 cancel/missing pack/install.)
- Unsaved changes/save failure/disk full: prompts are correct, undo/redo is consistent, saving writes atomically and never corrupts the original. (Tests: Task 3 failed `write_pdf` leaves existing target intact/no temp; Task 7 dirty-close + read-only path manual; Task 12 acceptance.)
- Остатки WebView2/Tauri в продукте/релизе/репозитории после перехода: старая оболочка или Tauri-зависимость не должна попасть в установщик, релизный workflow или Cargo-граф. (Tests: Task 13 `tests/test_page2bit_packaging.py`, `cargo tree` check в CI, проверка импортов `page2bit.exe` и отсутствия процессов `msedgewebview2.exe` на чистой установке.)

---

### Task 1: Rename workspace crates to Page2Bit names

**Files:**
- Move: `crates/pdftoall-render/` → `crates/page2bit-render/`, `crates/pdftoall/` → `crates/page2bit-core/`
- Modify: `Cargo.toml`, `Cargo.lock`, `crates/page2bit-*/Cargo.toml`, all `*.rs` imports/tests, `packaging/build-sidecar.ps1`, `packaging/build-windows.ps1`, `packaging/build-linux.sh`, `packaging/version.py`, `.github/workflows/ci.yml`
- Keep binary names unchanged for now: `pdftoall`, `pdftoall-api` (inside `page2bit-core`)

**Interfaces:**
- Produces: package `page2bit-render` / lib `page2bit_render`; package `page2bit-core` / lib `page2bit_core`; `page2bit_core::VERSION`.
- Existing 50 tests must still pass with `pdftoall`/`pdftoall-api` binaries; `packaging/version.py --check` passes.

- [ ] **Step 1: Move directories and update manifests**

```powershell
git mv crates/pdftoall-render crates/page2bit-render
git mv crates/pdftoall crates/page2bit-core
```

Update workspace members `["crates/page2bit-core", "crates/page2bit-render"]` (keep `exclude = ["desktop"]` until Task 13); package names/libs in both `Cargo.toml`; `page2bit-core` dependency `page2bit-render = { path = "../page2bit-render" }`; keep `[[bin]]` names `pdftoall`/`pdftoall-api` in `page2bit-core` for this task. Rename the renderer binary target to `page2bit-render` and update its usage text.

- [ ] **Step 2: Update imports, packaging scripts, version.py**

Replace `pdftoall_render::` → `page2bit_render::`, `pdftoall::` → `page2bit_core::` in all `.rs`; update test `use` lines. In `packaging/build-sidecar.ps1`, `build-windows.ps1`, `build-linux.sh` and `.github/workflows/ci.yml` replace `-p pdftoall` with `-p page2bit-core`. In `packaging/version.py` replace the workspace lock name list `("pdftoall", "pdftoall-render")` with `("page2bit-core", "page2bit-render", "page2bit-api", "page2bit-cli", "page2bit-platform", "page2bit-viewer")` (both in `workspace_lock_versions` and `--write`). Refresh `Cargo.lock` via `cargo metadata --format-version 1 > $null` or `cargo check`.

- [ ] **Step 3: Run checks**

Run: `cargo fmt --all; cargo clippy --workspace --all-targets -- -D warnings; cargo test --workspace; python packaging/version.py --check`
Expected: **50 passed**; `cargo run -q -p page2bit-core --bin pdftoall -- --version` prints `pdftoall 0.1.43`; `pdftoall-api --version` also works; version check ok.

- [ ] **Step 4: Commit**

```bash
git add -A
git commit -m "refactor: rename render/core crates to page2bit"
```

### Task 2: Split `page2bit-api` and `page2bit-cli`

**Files:**
- Create: `crates/page2bit-api/{Cargo.toml,src/lib.rs}`, `crates/page2bit-cli/{Cargo.toml,src/lib.rs}`
- Move: `crates/page2bit-core/src/{api.rs,jobs.rs}` → `crates/page2bit-api/src/`; `crates/page2bit-core/tests/api.rs` → `crates/page2bit-api/tests/api.rs`; `crates/page2bit-core/src/cli.rs` + `src/bin/*` + `tests/cli.rs` → `crates/page2bit-cli/src/` & `tests/`
- Modify: workspace members, `page2bit-core/src/lib.rs`, `page2bit-core/Cargo.toml`, `packaging/build-sidecar.ps1`, `packaging/build-windows.ps1`, `packaging/build-linux.sh`, `.github/workflows/ci.yml`

**Interfaces:**
- `page2bit_core`: `pipeline`, `engines`, `error`, `image_input`, `libreoffice`, `unidoc`, `unidoc_pack`, `word_positions`, `pub const VERSION`; no API/CLI/jobs modules and no `[[bin]]` targets.
- `page2bit_api::{ApiState, bind, serve, serve_listener}`; `jobs` is private to the API crate.
- `page2bit_cli::run(program: &str, args: Vec<String>) -> i32`; `--version` prints `{program} {VERSION}` and usage is `usage: {program} {convert,info,engines,serve,...} ...`; crate exposes `[[bin]]` `pdftoall` and `pdftoall-api`, both calling `page2bit_cli::run("pdftoall", env::args().skip(1).collect())` (preserves existing `pdftoall 0.1.43` output for both compat binaries); `page2bit` (Task 6) calls `run("page2bit", ...)`.
- `page2bit-cli` depends on `page2bit-core`, `page2bit-api`, `serde_json`, `image` (tests), `tempfile` (tests).

- [ ] **Step 1: Create crate manifests and move files**

Create workspace members; move files with `git mv`. Put deps actually used by `api.rs`/`jobs.rs` (`serde_json`, `uuid`, `zip`, `tempfile`, `base64`, `image`, `sha2`, `serde`) in `page2bit-api/Cargo.toml`, and by `cli.rs` in `page2bit-cli/Cargo.toml`; prune `page2bit-core/Cargo.toml` to deps still used by core modules. Keep `[[bin]]` targets in `page2bit-cli/Cargo.toml` with paths `src/bin/pdftoall.rs` and `src/bin/pdftoall-api.rs`.

- [ ] **Step 2: Adjust module/import boundaries and scripts**

API imports core (`page2bit_core::{VERSION, ...}`); CLI imports `page2bit_api::{serve, bind, ApiState}` and core modules. Replace `cli::run(args)` with `run(program, args)`; `tests/cli.rs` keeps expecting `pdftoall 0.1.43` for `pdftoall --version` and stdout starting with `pdftoall ` for `pdftoall-api --version`. Update packaging scripts and CI smoke to `-p page2bit-cli --bin pdftoall` (sidecar: `-p page2bit-cli --bin pdftoall-api`).

- [ ] **Step 3: Verify**

Run: `cargo fmt --all; cargo clippy --workspace --all-targets -- -D warnings; cargo test --workspace; python packaging/version.py --check`
Expected: all 50 existing tests pass from their new crates (`pdftoall --version` and `pdftoall-api --version` both start with `pdftoall `); API tests still exercise `/health`, `/detect`, `/convert`, `/jobs`, `/unidoc-pack`.

- [ ] **Step 4: Commit**

```bash
git add -A
git commit -m "refactor: split page2bit api and cli crates"
```

### Task 3: Core PDFium service, image page geometry, and `PageSet`

**Files:**
- Create: `crates/page2bit-core/src/pdfium.rs`, `src/image_pdf.rs`, `src/page_set.rs`, `tests/image_pdf.rs`, `tests/page_set.rs`
- Modify: `crates/page2bit-core/src/lib.rs`, `src/word_positions.rs` (use shared pdfium locator), `src/image_input.rs` (expose `pub(crate)` frame decoding helpers for reuse)

**Interfaces:**
- `pdfium::{pdfium() -> Option<&'static pdfium_render::prelude::Pdfium>, pdfium_available() -> bool, find_pdfium() -> Option<PathBuf>, find_pdfium_with(exe_dir: Option<&Path>, engine_dir: Option<&Path>, pack_dir: Option<&Path>) -> Option<PathBuf>}` — lookup order per Global Constraints; missing library returns `None` (never panics). `word_positions` switches to `crate::pdfium::pdfium()`.
- `image_pdf::{ImagePageInfo { width_px: u32, height_px: u32, width_pt: f64, height_pt: f64, dpi: f64, orientation: u32 }, resolve_image_geometry(width_px: u32, height_px: u32, orientation: u32, dpi: Option<(f64, f64)>) -> ImagePageInfo, image_page_infos(path: &Path) -> Result<Vec<ImagePageInfo>>, image_page_to_pdf(path: &Path, page_index: usize, out: &Path) -> Result<()>}`. `width_px/height_px` are oriented dimensions; `orientation` is the EXIF tag (1/0 when none); DPI = horizontal DPI (average of X/Y if both present); PNG pHYs (`px/m * 0.0254`), JPEG JFIF/EXIF density, TIFF resolution; invalid/missing DPI → 96.0; non-positive/absurd (<1 or >10000) → 96.0. `image_page_to_pdf` writes a single-page PDF with the natural page size (JPEG bytes preserved verbatim when single-frame JPEG with no EXIF rotation and no alpha; otherwise re-encode flattened RGB to JPEG quality 95 or lossless). Core error kind `Input` for unreadable images/out of range frame.
- `page_set`: `SourceId(u32)`, `PageId(u64)`, `SourceKind::{Pdf(PathBuf), Image(PathBuf)}`, `SourceInfo { kind: SourceKind, page_count: usize, page_sizes_pt: Vec<[f64; 2]>, page_rotations: Vec<i32> }`, `Source { id: SourceId, info: SourceInfo }`, `PageRef { id: PageId, source: SourceId, index: usize, rotation: i32 }`.
  - `probe_source(path: &Path) -> Result<SourceInfo>` — PDF via shared PDFium (page count/sizes/`page.rotation()`), image via `image_page_infos`; corrupt/encrypted PDFs and missing PDFium library return `ErrorKind::Input` (missing library message contains `PDFium library not found`). GUI calls this only inside `PdfWorker`; tests/CLI may call directly.
  - `PageSet::{new() -> Self, add_source(&mut self, info: SourceInfo) -> SourceId, sources(&self) -> &[Source], pages(&self) -> &[PageRef], page_count(&self) -> usize, page_size_pt(&self, page_index: usize) -> Result<[f64; 2]>, insert_source(&mut self, source: SourceId, pages: Option<&[usize]>, at: Option<usize>) -> Result<Vec<usize>>, delete(&mut self, indices: &[usize]) -> Result<usize>, move_page(&mut self, from: usize, to: usize) -> Result<()>, rotate(&mut self, indices: &[usize], delta: i32) -> Result<()>, duplicate(&mut self, indices: &[usize]) -> Result<()>, extract(&self, indices: &[usize]) -> Result<PageSet>, undo(&mut self) -> bool, redo(&mut self) -> bool, dirty(&self) -> bool, mark_clean(&mut self)}`.
  - `PageSet` is pure data (no PDFium): `add_source` appends source (append-only, not undone), `insert_source` inserts selected pages (None = all) at `at` (None = end; out of range = end) creating `PageRef` with `rotation = info.page_rotations[idx]`; `extract` clones only referenced sources into a new `PageSet`; `page_size_pt` returns base size with width/height swapped when `PageRef.rotation % 180 == 90`. Indices in operations are deduplicated/sorted ascending; invalid index → `ErrorKind::Value`. Snapshots for undo/redo: `{ pages: Vec<PageRef>, next_page_id: u64, dirty: bool }`, stack limit 100, mutations clear redo and set dirty; `mark_clean` sets dirty false without clearing undo. Empty `extract` → `ErrorKind::Value`; `delete` of all pages leaves empty set (dirty true).
  - `SavePage { source_path: PathBuf, source_kind: SourceKind, page_index: usize, rotation: i32 }`, `SavePlan { pages: Vec<SavePage> }`, `save_plan(set: &PageSet, indices: Option<&[usize]>) -> Result<SavePlan>` (None = all in session order; Some must be non-empty valid indices in requested order), `write_pdf(plan: &SavePlan, out: &Path) -> Result<()>`, `save_pdf(set: &PageSet, indices: Option<&[usize]>, out: &Path) -> Result<()>`, `materialize_pdf(set: &PageSet, indices: &[usize], out: &Path) -> Result<()>` (= subset `save_pdf`).
  - `write_pdf` uses PDFium: `create_new_pdf`, copy pages from source docs (`copy_page_from_document`), `set_rotation` absolute, image pages via temp `image_page_to_pdf` copied as pages; `save_to_bytes`; write to temp file in destination directory then atomic replace (`std::fs::rename`; on error remove temp and leave existing target untouched); missing/nonexistent destination directory → `ErrorKind::Io`.

- [ ] **Step 1: Write failing `image_pdf` tests**

`crates/page2bit-core/tests/image_pdf.rs`: generated 320×200 RGB PNG and 320×160 JPEG → `image_page_infos` gives `dpi == 96.0`, pt `(240.0, 150.0)` and `(240.0, 120.0)` (±1e-6). Unit tests in `image_pdf.rs` cover `resolve_image_geometry(320, 160, 6, Some((200.0, 200.0)))` → swapped `width_px=160, height_px=320`, pt `(57.6, 115.2)`, plus DPI extraction from a PNG `pHYs` chunk (5669 px/m → 144 dpi), a JPEG JFIF density (300 dpi), a TIFF resolution tag (200 dpi), and fallback 96 for zero/invalid DPI. Reuse the EXIF-orientation-6 JPEG and 3-page/2-frame TIFF generators from `image_input.rs` tests to assert one info per frame and oriented dimensions. With PDFium available: `image_page_to_pdf` output loaded via PDFium has page size within ±0.1 pt of the natural size; out-of-range frame → `ErrorKind::Input`; corrupt image → `ErrorKind::Input`.

- [ ] **Step 2: Write failing `page_set` tests**

`crates/page2bit-core/tests/page_set.rs` (PDFium parts skip if `!pdfium_available()`; sample path `Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/quarterly-review.pdf")`): `probe_source` gives 3 pages; add source + insert all → 3 pages; delete/move/rotate (+90 twice = 180, +180 = 0 mod 360)/duplicate/extract/insert from second source/out-of-range error; undo/redo restores pages, rotations and dirty flags; `page_size_pt` swaps dimensions for 90/270; `save_plan`/`save_pdf` subset and full round-trip via `probe_source` (page count, rotations applied) and PDFium text contains `Quarterly`/`Highlights`; `materialize_pdf` selected pages has selected count; image-only `PageSet` saves PDF with natural 240×150 pt page; `probe_source` on corrupt bytes returns `ErrorKind::Input`; failure test: existing target file containing `KEEP`, plan whose second page points to a missing source path → `write_pdf` errors, target bytes still `KEEP`, no leftover temp files in target dir; save if destination directory missing → error.

- [ ] **Step 3: Implement `pdfium`, `image_pdf`, `page_set`**

Move locator/binding out of `word_positions.rs` into `pdfium.rs` with one `OnceLock`; do not cache failed lookups (pack may be installed later). Implement geometry/DPI/EXIF parsing; implement minimal natural-size image PDF writer (reuse the hand-written PDF writer pattern in `image_input.rs`). Implement pure `PageSet` and PDFium `write_pdf`. Add `pub mod pdfium; pub mod image_pdf; pub mod page_set;` to `lib.rs`.

- [ ] **Step 4: Run tests**

Run: `cargo test -p page2bit-core --test image_pdf --test page_set --lib`
Expected: PASS (or PDFium-dependent tests skipped on machines without the DLL; on this Windows machine with UniDoc pack all run). Also `cargo test -p page2bit-core --test pipeline --test unidoc_mapping` stays green.

- [ ] **Step 5: Commit**

```bash
git add crates/page2bit-core/src/pdfium.rs crates/page2bit-core/src/image_pdf.rs crates/page2bit-core/src/page_set.rs crates/page2bit-core/src/word_positions.rs crates/page2bit-core/src/image_input.rs crates/page2bit-core/src/lib.rs crates/page2bit-core/tests/page_set.rs crates/page2bit-core/tests/image_pdf.rs
git commit -m "feat: add page2bit core pdfium and page set"
```

### Task 4: Core page rendering, text/search, region render and page image export

**Files:**
- Create: `crates/page2bit-core/src/pdf_view.rs`, `tests/pdf_view.rs`
- Modify: `crates/page2bit-core/src/lib.rs`

**Interfaces:**
- `pub struct RenderedPage { pub width: usize, pub height: usize, pub rgba: Vec<u8> }` (RGBA8, top-left origin, row-major; `rgba.len() == width * height * 4`).
- `pub fn render_pdf_page(doc: &PdfDocument, page_index: usize, rotation_deg: i32, scale: f32, clip_pt: Option<[f64; 4]>) -> Result<RenderedPage>` — `rotation_deg` absolute final clockwise rotation (0/90/180/270 normalized, non-multiple-of-90 → `ErrorKind::Value`); `scale` = pixels per pt (72 DPI = 1.0; `!finite || <= 0.0` → Value); output size = `ceil(displayed_size_pt * scale)` for the full page or `ceil(clip_size_pt * scale)` for a clip; `clip_pt = [x0, y0, x1, y1]` in displayed page coords, clamped to page bounds, empty/invalid (`x1 <= x0 || y1 <= y0`) → `ErrorKind::Value`. Implementation: get intrinsic rotation from `page.rotation()`, pass extra rotation `(rotation_deg - intrinsic).rem_euclid(360)` via `PdfRenderConfig::rotate(...)`, render full page at target pixel size, convert to RGBA, crop clip pixels.
- `pub fn render_image_page(path: &Path, page_index: usize, rotation_deg: i32, scale: f32, clip_pt: Option<[f64; 4]>) -> Result<RenderedPage>` — same contract using `ImagePageInfo` natural pt size, decoded frame with EXIF orientation, rotation applied, nearest/bilinear scaling via `image` crate, clip crop.
- `pub struct PdfGlyph { pub text: String, pub bbox: [f64; 4], pub line: usize }`; `pub struct PageText { pub text: String, pub glyphs: Vec<PdfGlyph> }`; `pub fn page_text(doc: &PdfDocument, page_index: usize, rotation_deg: i32) -> Result<PageText>` — glyph bboxes in final displayed page coordinates; lines grouped by baseline tolerance and ordered top→bottom/left→right; `text` = glyph chars joined with `\n` between lines; invalid rotation/page → Value/Input error. Generated spaces are kept as glyphs.
- `pub fn search_page(text: &PageText, query: &str, case_sensitive: bool) -> Vec<[f64; 4]>` — Unicode lowercase case-folding when not case-sensitive; matches do not span line breaks; one bbox per match = union of matched glyph bboxes; empty query → empty vec.
- `pub enum ExportScale { Original, Dpi(f32) }`, `pub enum ImageExportFormat { Png, Jpeg }`, `pub fn export_page_images(set: &PageSet, indices: &[usize], scale: ExportScale, format: ImageExportFormat, out_dir: &Path, pattern: &str) -> Result<Vec<PathBuf>>` — `pattern` supports `{name}` (source file stem) and `{n}` (1-based export order), default in UI `{name}-page-{n}`, extension `.png`/`.jpg`; `Original` = source pixels for image pages, 72 DPI for PDF pages; `Dpi(d)` requires `72.0 <= d <= 600.0` else Value; writes each output atomically (temp+rename), returns written paths in order. PDF pages rendered via `render_pdf_page` with `page_ref.rotation`; image pages via `render_image_page` with `page_ref.rotation`; encode with `image` crate (JPEG quality 90).

- [ ] **Step 1: Write failing tests `tests/pdf_view.rs`**

PDFium tests skip if unavailable; load `samples/quarterly-review.pdf` page 0 with PDFium. Assert:
- `page_text(doc, 0, 0)` text contains `Quarterly Operations Review`; `search_page(text, "quarterly", false)` returns ≥1 bbox inside page bounds; case-sensitive returns empty; `search_page(text, "", false)` empty.
- `render_pdf_page(doc, 0, 0, 1.0, None)` dimensions match displayed page size ±1 px and `rgba.len() == w*h*4`; pixels are not all identical (non-empty render); `render_pdf_page(doc, 0, 90, 1.0, None)` swaps width/height; `render_pdf_page(doc, 0, 90, 1.0, Some([10.0, 20.0, 110.0, 70.0]))` gives `100×50` ±1 px; invalid clip `[100.0, 10.0, 50.0, 20.0]` and rotation 45 → `ErrorKind::Value`.
- `page_text(doc, 0, 90)` glyph bboxes lie within the swapped displayed bounds (`0 <= x <= base_h`, `0 <= y <= base_w`) and still contain the title text.
- `render_image_page` on generated temp PNG 320×200 at scale 1.0 → approx 240×150 ±1 px; clip `[24.0, 15.0, 120.0, 75.0]` at scale 2.0 → 192×120 ±1 px; rotation 90 swaps; corrupt image → Input.
- `export_page_images` set from sample pages [0, 2] at `Dpi(72.0)` PNG default pattern → files `quarterly-review-page-1.png`, `quarterly-review-page-2.png`, each decodes with `image::open` and width/height match rendered page ±1 px; image-only set `Original` PNG 320×200 → 320×200 px; JPEG export produces decodable file; `Dpi(10.0)` → Value.

- [ ] **Step 2: Add stubs so tests compile and fail**

Add signatures/module in `pdf_view.rs` returning `Err(PdftoallError::value("not implemented"))`; run `cargo test -p page2bit-core --test pdf_view` and confirm failures.

- [ ] **Step 3: Implement `pdf_view`**

Implement rendering/cropping/glyph extraction/line grouping/search/export as specified; keep all PDFium calls on the caller thread. Use `page.text().chars().iter()` + `loose_bounds().or_else(tight_bounds)` and `origin()` for baseline like `word_positions.rs`; map intrinsic-space boxes into displayed coordinates by rotating/scaling per `rotation_deg` (rotate clockwise by `extra = rotation_deg - intrinsic` and translate into swapped page rect). Ensure `page.rotation()` errors are treated as 0.

- [ ] **Step 4: Verify and commit**

Run: `cargo test -p page2bit-core --test pdf_view --test page_set`
Expected: PASS (or PDFium tests skipped when library absent).

```bash
git add crates/page2bit-core/src/pdf_view.rs crates/page2bit-core/src/lib.rs crates/page2bit-core/tests/pdf_view.rs
git commit -m "feat: add page rendering, text search, region render and image export"
```

### Task 5: Platform process runner, state dir and hidden child-process protocol

**Files:**
- Create: `crates/page2bit-platform/{Cargo.toml,src/lib.rs,src/process.rs}`, `tests/process.rs`
- Create/modify: `crates/page2bit-cli/src/protocol.rs`, `src/lib.rs`, `tests/internal_protocol.rs`, `src/cli.rs`
- Modify: workspace members

**Interfaces:**
- `page2bit_platform::state_dir() -> PathBuf` — env `PAGE2BIT_STATE_DIR` if non-empty, else Windows `LOCALAPPDATA%\Page2Bit` (fallback home `AppData\Local\Page2Bit`), else `~/.local/share/page2bit`.
- `page2bit_platform::process::{ChildProgress { fraction: f64, stage: String }, ChildOutput { status: i32, stdout: Vec<u8>, stderr_tail: String }, run_with_json_progress(program: &Path, args: &[OsString], progress: &mut dyn FnMut(ChildProgress), cancel: &AtomicBool) -> Result<ChildOutput, String>}` — spawns program with piped stdout/stderr; reads stderr line-by-line on a reader thread; every line that parses as `{"fraction": number, "stage": string}` is delivered to `progress` in order; other lines are appended to `stderr_tail` (keep last 20 lines); returns `Err("cancelled")` promptly if `cancel` becomes true (kill process tree: Windows `taskkill /PID <pid> /T /F`; Unix process group kill; wait for child); non-zero exit → `Err` containing stdout tail and `stderr_tail`; always joins reader threads.
- Hidden CLI (in `page2bit-cli`): `parse <src> --engine <auto|unidoc|native> --json-out <path>` (not listed in `--help`; accepts `--json-out=<path>` too) writes `page2bit_render::model::Document` JSON to `--json-out` using `page2bit_core::parse`; errors exit 2 with `error: ...` on stderr. Emits progress JSON lines on stderr: `{"fraction":0.0,"stage":"parse"}` before parse and `{"fraction":1.0,"stage":"done"}` after successful write when `--progress-json` is passed (for `parse` progress lines are emitted only with `--progress-json`). `convert` gains `--progress-json`: progress lines go to stderr as JSON (`fraction`, `stage`) instead of the human `[i/n]` text; stdout/`--json` result output and exit codes stay unchanged. Version/help behavior unchanged for `pdftoall`/`pdftoall-api`.

- [ ] **Step 1: Write failing platform process test**

`crates/page2bit-platform/tests/process.rs`: spawn `cmd /C "echo {\"fraction\":0.25,\"stage\":\"parse\"} 1>&2 & echo {\"fraction\":0.75,\"stage\":\"render\"} 1>&2"` on Windows (`sh -c '...'` on Unix) → progress events received in order `[0.25 "parse", 0.75 "render"]`, exit 0. Non-zero command (`cmd /C "echo boom 1>&2 & exit /b 3"` / `sh -c 'echo boom >&2; exit 3'`) returns `Err` containing `boom`. Cancel test: spawn long command (`cmd /C "ping -n 30 127.0.0.1 >nul"` / `sleep 30`), set cancel flag from another thread after 200 ms → returns `Err("cancelled")` within 5 s.

- [ ] **Step 2: Implement `process.rs` and `state_dir`, pass test**

Use `std::process::Command`, `std::thread`, polling `try_wait` every 25 ms for cancellation. Run `cargo test -p page2bit-platform`.

- [ ] **Step 3: Write failing CLI protocol tests**

`crates/page2bit-cli/tests/internal_protocol.rs`: create a temp PNG via `image` crate; run `CARGO_BIN_EXE_pdftoall parse <png> --engine native --json-out <json> --progress-json`; assert exit 0, JSON parses into `page2bit_render::model::Document` with 1 page containing an image block, stderr non-empty lines all parse as `{fraction, stage}` JSON including `parse` and `done`. Run `CARGO_BIN_EXE_pdftoall convert <png> -o <dir> -f md -e native --progress-json --json`; assert exit 0, stdout parses as JSON containing `"md"`, every non-empty stderr line parses as progress JSON (fraction 0..=1), output `.md` exists. Also run `parse` without `--json-out` → exit 2, stderr starts `error:`.

- [ ] **Step 4: Implement hidden CLI commands/progress flag**

Add `parse` command parser and `--progress-json` handling in `cli.rs`/`protocol.rs`; reuse `page2bit_core::parse`/`convert` with progress callbacks. Run `cargo test -p page2bit-cli --test internal_protocol` → PASS, existing CLI/API tests still pass.

- [ ] **Step 5: Commit**

```bash
git add crates/page2bit-platform crates/page2bit-cli Cargo.toml Cargo.lock
git commit -m "feat: add child process protocol for OCR and conversion"
```

### Task 6: Viewer skeleton — egui app, PDFium worker, continuous pages, zoom/pan, tabs

**Files:**
- Create: `crates/page2bit-viewer/{Cargo.toml,src/lib.rs,src/main.rs,src/app.rs,src/tab.rs,src/view.rs,src/cache.rs,src/worker.rs}`, `tests/view_math.rs`, `tests/cache.rs`, `tests/worker.rs`, `tests/cli_dispatch.rs`
- Modify: workspace members, `.github/workflows/ci.yml`

**Interfaces:**
- `page2bit-viewer` crate with `[lib] name = "page2bit_viewer" path = "src/lib.rs"` and `[[bin]] name = "page2bit" path = "src/main.rs"`; `lib.rs` exposes `pub mod view; pub mod cache; pub mod worker;` from this task and later modules needed by integration tests (`selection`, `text_layer`, `region`, `ocr`, `jobs`, `convert_action`); `app`/`tab`/`thumbnails`/`ocr_panel` stay binary-internal. Deps: `eframe = { version = "0.38", default-features = false, features = ["glow", "default_fonts", "clipboard", "wayland", "x11"] }`, `egui = "0.38"`, `page2bit-core`, `page2bit-render`, `page2bit-cli`, `page2bit-platform`, `rfd = "0.18"`, `arboard = "3.7"`, `image = "0.25"`, `serde`, `serde_json`, `tempfile`, `uuid`.
- `main.rs` dispatch: args empty → GUI; first arg in `convert|info|engines|serve|integrate|parse|-h|--help|--version` → `page2bit_cli::run("page2bit", args)` and exit with its code; `--convert-to` is added in Task 11; unknown option starting with `-` → stderr `error: unrecognized arguments: <arg>` exit 2; otherwise args are file paths to open in tabs in the GUI. CLI dispatch must happen before any window/GL initialization.
- `view.rs`:
  ```rust
  pub const PIXELS_PER_POINT: f32 = 96.0 / 72.0;
  pub const MIN_ZOOM: f32 = 0.25;
  pub const MAX_ZOOM: f32 = 4.0;
  pub const PAGE_GAP_PX: f32 = 16.0;
  pub enum FitMode { Manual, Width, Page }
  pub struct ViewState { pub zoom: f32, pub fit: FitMode, pub scroll_y: f32, pub view_rotation: i32, pub current_page: usize }
  pub fn clamp_zoom(zoom: f32) -> f32; // 0.25..=4.0, NaN/0 -> 1.0
  pub fn effective_rotation(page_rotation: i32, view_rotation: i32) -> i32; // normalized 0/90/180/270
  pub fn displayed_size_pt(base_size_pt: [f64; 2], rotation_deg: i32) -> [f64; 2]; // swap for 90/270
  pub fn displayed_page_size_px(base_size_pt: [f64; 2], zoom: f32, rotation_deg: i32) -> [f32; 2];
  pub fn fit_zoom(base_size_pt: [f64; 2], viewport_px: [f32; 2], rotation_deg: i32, fit: FitMode, manual_zoom: f32) -> f32; // Width: (viewport_w - PAGE_GAP_PX)/(displayed_w*PPI/72); Page: min(width fit, (viewport_h - PAGE_GAP_PX)/(displayed_h*PPI/72)); Manual: clamp_zoom(manual_zoom); clamped
  pub fn display_to_screen(page_origin: egui::Pos2, zoom: f32, point_display_pt: [f64; 2]) -> egui::Pos2;
  pub fn screen_to_display(page_origin: egui::Pos2, zoom: f32, point_screen: egui::Pos2) -> [f64; 2];
  pub struct PageLayout { pub origins: Vec<egui::Pos2>, pub sizes_px: Vec<[f32; 2]>, pub total_height: f32 }
  pub fn page_layout(base_sizes_pt: &[[f64; 2]], rotations_deg: &[i32], zoom: f32, viewport_width_px: f32) -> PageLayout; // pages horizontally centered, PAGE_GAP_PX vertical gap, starts at y=8.0
  pub fn visible_page_range(layout: &PageLayout, scroll_y: f32, viewport_height: f32) -> std::ops::Range<usize>; // pages intersecting [scroll_y, scroll_y+viewport_height], clamped to valid indices
  ```
- `cache.rs`: `CacheKey::{Page { page_id: PageId, rotation: i32, scale_q: u32 }, Thumbnail { page_id: PageId, rotation: i32 }}` (Hash/Eq/Clone); `LruTextureCache::{new(budget_bytes: usize) -> Self, insert(&mut self, key: CacheKey, texture: egui::TextureHandle, bytes: usize), get(&mut self, key: &CacheKey) -> Option<&egui::TextureHandle>, remove(&mut self, key: &CacheKey), clear(&mut self), set_budget(&mut self, budget_bytes: usize), len(&self) -> usize, total_bytes(&self) -> usize}`; default budget 256 MiB; `Default` = 256 MiB; insertion and `get` refresh recency; evict least-recently-used entries until `total_bytes <= budget` (never evicts the just-inserted entry unless its own bytes > budget, in which case it is dropped). Pure data (texture type accepted from egui).
- `worker.rs`: `PdfWorker::{spawn() -> Self, send(&self, cmd: WorkerCommand), poll(&self) -> Vec<WorkerEvent>}`; `WorkerPage { source_path: PathBuf, source_kind: SourceKind, page_index: usize, rotation: i32 }`.
  ```rust
  pub enum WorkerCommand {
    ProbeSource { path: PathBuf, request_id: u64 },
    RenderPage { page: WorkerPage, scale: f32, generation: u64, request_id: u64 },
    RenderThumbnail { page: WorkerPage, height_px: u32, request_id: u64 },
    ExtractText { page: WorkerPage, request_id: u64 },
    RenderRegion { page: WorkerPage, region_pt: [f64; 4], dpi: f32, request_id: u64 },
    WritePdf { plan: SavePlan, out: PathBuf, request_id: u64 },
    CloseSource { path: PathBuf },
  }
  pub enum WorkerEvent {
    SourceProbed { request_id: u64, path: PathBuf, result: Result<SourceInfo, String> },
    PageRendered { request_id: u64, generation: u64, page: WorkerPage, result: Result<RenderedPage, String> },
    ThumbnailRendered { request_id: u64, page: WorkerPage, result: Result<RenderedPage, String> },
    TextExtracted { request_id: u64, page: WorkerPage, result: Result<PageText, String> },
    RegionRendered { request_id: u64, page: WorkerPage, result: Result<RenderedPage, String> },
    PdfWritten { request_id: u64, out: PathBuf, result: Result<(), String> },
  }
  pub fn rerender_allowed(response_generation: u64, current_generation: u64) -> bool;
  ```
  Worker thread owns PDFium and cached open documents (`HashMap<PathBuf, PdfDocument<'static>>`); `ProbeSource` uses `probe_source` for images and PDFium for PDFs; `RenderPage` for PDF calls `render_pdf_page` and for images calls `render_image_page`; `RenderThumbnail` renders at scale so page height ≈ `height_px`; `RenderRegion` = `render_*_page` with clip `region_pt` at scale `dpi / 72.0`; `ExtractText` only for PDF sources via `page_text(..., page.rotation)`; `WritePdf` = `write_pdf(&plan, &out)`; all errors become `Err(String)` events, worker never panics/exits on bad input; `CloseSource` drops cached doc. Thread exits when all `PdfWorker` handles are dropped.
- App (`app.rs`, `tab.rs`): tabs for opened documents; top bar: Open (rfd dialog, multi-select PDF/images), Save (disabled until Task 7), zoom −/+ (10% steps around candidate? define ±0.1 clamp), Fit width, Fit page, 100%, view rotate left/right (updates `view_rotation`), page prev/next and page number input; central canvas draws only `visible_page_range` pages using textures from worker (request generation counter incremented on zoom/rotation/tab switch; drop events failing `rerender_allowed`), requests thumbnails lazily when sidebar exists later; scroll area vertical; status bar page N/M, zoom %, errors; modal error dialog for failed open; dark/light follows system; dropped files open tabs; hotkeys Ctrl+O, Ctrl+W, Ctrl+Tab/next? keep listed: `+`/`-`/`0` (100%)/Ctrl+0 (fit page), PageUp/PageDown, Esc. Poll worker each frame and `ctx.request_repaint_after(Duration::from_millis(50))` while requests are pending. Russian UI labels; verify Cyrillic rendered (embed font if not).

- [ ] **Step 1: Write failing view/cache/worker/CLI tests**

`tests/view_math.rs`: `displayed_size_pt([600,800],0)=[600,800]`, rotation 90 → `[800,600]`, 180/270; `displayed_page_size_px([600,800],1.0,0)` ≈ `[800,1066.67]`; `fit_zoom` width for portrait page in 800 px viewport = `(800-16)/(600*96/72)` ≈ 0.98 and clamped for tiny viewport; fit page for landscape page; zoom clamp 0.1→0.25, 9→4.0; `display_to_screen`/`screen_to_display` round-trip within 1e-4 for zooms 0.25/1.0/3.0 and origins; `page_layout` for 1000 fake pages `[600,800]` total height > 0, origins centered in 1000px viewport; `visible_page_range` returns only pages intersecting viewport (small range, not all 1000) and indexes valid at end.
`tests/cache.rs`: insert 3 items of 100 bytes with budget 250 → `len()==2`, least-recently-used evicted; `get` on remaining refreshes recency so next insert evicts the other; updating existing key replaces bytes; `set_budget` shrinks and evicts; item larger than budget is dropped and `len()==0`; default budget `256 * 1024 * 1024`.
`tests/worker.rs` (PDFium tests skip if unavailable): `PdfWorker::spawn()`, ProbeSource sample PDF → 3 pages; RenderPage page 0 scale 1.0 → event with non-empty RGBA and expected dimensions; RenderPage on corrupt temp PDF → `Err`, then ProbeSource sample still succeeds (worker alive); RenderThumbnail height 160 → height ≈ 160 ±2; WritePdf plan of sample page 0 → file exists and ProbeSource of it has 1 page; image source PNG RenderPage works without PDFium skip (image path must run even without PDFium).
`tests/cli_dispatch.rs`: run `CARGO_BIN_EXE_page2bit --version` → exit 0, stdout starts `page2bit 0.1.43`; `--help` exit 0 and stdout contains `convert`; unknown `--nope` exit 2; `page2bit info <sample>` prints pages 3 JSON (CLI path).

- [ ] **Step 2: Implement viewer skeleton and worker**

Create crates/manifests (lib + bin), implement `view.rs`, `cache.rs`, `worker.rs`, minimal tabs/canvas/app, main dispatch. Integration tests in `tests/` import the library (`page2bit_viewer::...`); cache tests construct textures with `egui::Context::default().load_texture(...)`. Add Linux build deps for CI (`libxkbcommon-dev libx11-dev libxcursor-dev libxi-dev libxrandr-dev libgl1-mesa-dev libwayland-dev`) to `.github/workflows/ci.yml` rust job. Check Cyrillic glyphs in running app; if missing, bundle a redistributable TTF + license under `crates/page2bit-viewer/assets/` and register via `egui::FontDefinitions`.

- [ ] **Step 3: Run tests and manual smoke**

Run: `cargo fmt --all; cargo clippy --workspace --all-targets -- -D warnings; cargo test -p page2bit-viewer`
Expected: view/cache/worker/dispatch tests PASS.
Manual Windows (with `PDFIUM_PATH` set to installed `pdfium.dll` or after Task 12): `cargo run -p page2bit-viewer -- samples/quarterly-review.pdf` shows 3 pages, zoom/fit/view rotation/scroll work, page field navigates, corrupt PDF shows error dialog without crashing, closing tab/window works, Cyrillic labels visible.

- [ ] **Step 4: Commit**

```bash
git add crates/page2bit-viewer Cargo.toml Cargo.lock .github/workflows/ci.yml
git commit -m "feat: add page2bit native egui viewer skeleton"
```

### Task 7: Page organization — thumbnails, multi-selection, page ops, undo/redo, save

**Files:**
- Create: `crates/page2bit-viewer/src/selection.rs`, `src/thumbnails.rs`, `tests/selection.rs`
- Modify: `src/app.rs`, `src/tab.rs`, `src/worker.rs`

**Interfaces:**
- `PageSelection::{new() -> Self, selected(&self) -> &BTreeSet<usize>, click(&mut self, index: usize, ctrl: bool, shift: bool), select_all(&mut self, total: usize), clear(&mut self), selected_or_all(&self, total: usize) -> Vec<usize>, after_delete(&mut self, total_after: usize), after_move(&mut self, from: usize, to: usize)}`: plain click selects only `index` and sets anchor; Ctrl-click toggles `index` (anchor = index); Shift-click selects inclusive range anchor..=index (anchor unchanged; if no anchor selects only index); `selected_or_all` returns selected indices ascending or `0..total` if selection empty; `after_delete` clears selection and anchor; `after_move` shifts selected indices and anchor like the moved page (`from`→`to`, others adjusted) for a single-page move.
- `DocumentTab { path: Option<PathBuf>, title: String, session: PageSet, selection: PageSelection, ocr? (Task 9), thumbnails: LruTextureCache, view: ViewState, generation: u64 }`; toolbar/actions call `PageSet` methods; send `WritePdf` to worker for save; temp/save result events update dirty/path.
- Insert/append/merge behavior: «Вставить файл…» asks paths (rfd, multi-select PDF/images), probes via worker, `add_source` + `insert_source(info_id, None, Some(insert_at))` where `insert_at = selected.iter().max()+1` if selection non-empty else end; «Добавить файл…» appends all pages at end; multiple files processed in selected order; errors shown in modal and do not modify session. Drop onto thumbnail panel = append; Open multiple files creates one tab per file; merging files into a session is done with Insert/Append.

- [ ] **Step 1: Write failing selection tests**

`tests/selection.rs`: click selects one; Ctrl-click toggles on/off and keeps multiple; Shift-click selects range from anchor; select without anchor selects single; `select_all(4)` selects 0..=3; `selected_or_all(4)` returns `[0,1,2,3]` when none selected; `after_delete` clears; `after_move(1,3)` with selection `{1,2,3}` and anchor 1 shifts appropriately; invalid indices ignored.

- [ ] **Step 2: Implement selection and UI operations**

Thumbnails left panel (virtualized vertical `ScrollArea`), lazy `RenderThumbnail` via worker cached per page_id+rotation (invalidated on page deps/rotation), page numbers, selected highlight, Ctrl/Shift clicks, «Выделить все»; drag thumbnail reorder with drop indicator (`PageSet::move_page`, selection `after_move`, texture cache keyed by PageId unaffected); toolbar buttons Delete (selected), Rotate left/right (`rotate(±90)`), Duplicate, Extract to new PDF (save dialog → temp page subset SavePlan → `WritePdf`; does not modify session), Insert file…, Append file…; `Ctrl+Z`/`Ctrl+Y` (and Ctrl+Shift+Z), `Ctrl+A`, `Delete`; `Ctrl+S`/`Ctrl+Shift+S` native save dialog (Save uses existing path or Save As if `None`), after successful `PdfWritten` mark clean and update tab title/path; dirty `*` in tab title; close tab/window with dirty tab shows modal with «Сохранить»/«Не сохранять»/«Отмена» (Cancel aborts close via `ViewportCommand::CancelClose`); if `PdfWritten` fails show error modal and keep dirty; texture cache invalidation by page_id/generation for changed rotations; pages removed from cache on delete/tab close.

- [ ] **Step 3: Run tests + manual smoke**

Run: `cargo test -p page2bit-viewer`; manual Windows on `samples/quarterly-review.pdf`: delete page, drag reorder, rotate, duplicate, undo/redo (shortcuts + toolbar), extract selected pages to new PDF, insert PNG page, append PDF, save as PDF, reopen saved file and verify page count/order/rotation/text; close dirty tab shows prompt; save to a read-only/missing path shows error and original untouched.

- [ ] **Step 4: Commit**

```bash
git add crates/page2bit-viewer
git commit -m "feat: add page thumbnails, selection, page operations and save"
```

### Task 8: Text layer — selection, copy, search, text export

**Files:**
- Create: `crates/page2bit-viewer/src/text_layer.rs`, `tests/text_selection.rs`
- Modify: `src/app.rs`, `src/worker.rs`, `src/cache.rs`, `src/view.rs` (helper)

**Interfaces:**
- `TextLayer { pub page_ref: PageRef, pub text: PageText }` keyed by `PageId` + rotation in tab; loaded via worker `ExtractText` when page becomes visible.
- `SelectionPoint { pub line: usize, pub glyph: usize }`; `TextSelection { pub anchor: Option<SelectionPoint>, pub focus: Option<SelectionPoint> }`; `selection_text(layer: &TextLayer, sel: &TextSelection) -> String` — `""` when either None; normalizes order (anchor/focus swapped if anchor > focus in `(line, glyph)`); includes glyphs from start through end inclusive; joins glyph text; inserts `\n` between lines and skips glyphs not selected; if a line has zero glyphs ignore; leading/trailing spaces inside selected glyphs preserved; no extra trailing newline.
- `SearchHit { pub page_index: usize, pub bbox: [f64; 4] }`; `SearchState { pub query: String, pub matches: Vec<SearchHit>, pub active: Option<usize> }` with `set_results(query, matches)`, `next(&mut self) -> Option<usize>`, `prev(&mut self) -> Option<usize>` (wrap around; None when empty), `clear()`.
- `glyph_rect_screen(page_origin: egui::Pos2, zoom: f32, bbox_display_pt: [f64; 4]) -> egui::Rect` in `view.rs` (uses `display_to_screen`).
- Copy: `arboard::Clipboard::new().and_then(|mut c| c.set_text(text))`; on failure show error toast. Text export: save dialog `.txt`/`.md`; writes selected text if selection non-empty, otherwise full current page text (extracted). Search: sequential over pages using worker `ExtractText`; cancellable; highlights matches on canvas; active match distinct color; Enter/Shift+Enter navigates and scrolls so match is visible; Esc clears selection/search.

- [ ] **Step 1: Write failing text selection/search tests**

`tests/text_selection.rs`: synthetic `PageText` with 3 lines/glyphs; drag from middle of line 1 to middle of line 2 selects expected substring with `\n` between; reverse drag gives same result; start==end selects one glyph; empty selection returns `""`; selection across full lines; `SearchState` next/prev wraps and updates `active`; `glyph_rect_screen` at zoom 2.0 origin (10,20) maps bbox `[0,0,10,5]` to rect (10,20)-(36.67,33.33) ±0.01.

- [ ] **Step 2: Implement text overlay, selection, copy, search and export**

On visible pages load `PageText` lazily via worker; mouse drag on text layer selects glyph range (anchor at drag start glyph, focus at current hover glyph); highlight selection rects and search matches; `Ctrl+C` copies selected text; `Ctrl+F` opens search bar (query input, match count N/M, prev/next buttons), searches all pages through worker with generation/cancel (new query cancels old), scans until complete, navigates; `Esc` clears; `Ctrl+A` in text mode? (reserved for page select; keep page select); text mode left-drag vs page scroll: drag with left button on text starts selection after small threshold (>4 px) otherwise scroll/pan remains on middle/space drag (define: left drag selects text when page has text; wheel scrolls). Export button in search bar/menu «Экспортировать текст…» (.txt/.md).

- [ ] **Step 3: Verify + manual smoke**

Run: `cargo test -p page2bit-viewer`; manual Windows with `samples/quarterly-review.pdf` and `C:\Users\vkust\Downloads\plan.pdf` (if present): drag/copy/search on digital PDF works, highlight/navigation works; scan reports no matches and does not crash; rotated view (`view_rotation=90`) selection and highlights stay aligned; export selection/page to .txt/.md.

- [ ] **Step 4: Commit**

```bash
git add crates/page2bit-viewer
git commit -m "feat: add pdf text selection, copy, search and export"
```

### Task 9: UniDoc OCR, text panel, cached OCR conversion, explicit pack install

**Files:**
- Modify: `crates/page2bit-core/src/page_set.rs`, `tests/page_set.rs`
- Create: `crates/page2bit-viewer/src/ocr.rs`, `src/jobs.rs` (shared conversion job/controller), `src/ocr_panel.rs`, `tests/ocr_model.rs`
- Modify: `src/app.rs`, `src/tab.rs`, `src/worker.rs`, `Cargo.toml` (if new deps)

**Interfaces:**
- `PageSet` additions: `ocr: HashMap<PageId, Arc<Page>>` included in undo snapshots; `set_ocr(&mut self, page_id: PageId, page: Arc<Page>)` (pushes undo snapshot, updates OCR map, leaves dirty flag unchanged; unknown id no-op), `ocr_page(&self, page_id: PageId) -> Option<&Arc<Page>>`, `ocr_for_page_index(&self, index: usize) -> Option<&Arc<Page>>`, `ocr_document(&self, indices: &[usize]) -> Option<Document>` (returns Document with pages exactly in `indices` order, `engine: "unidoc"`, empty source/title, scanned false; None if indices empty/invalid or any lacks OCR). Existing ops updated: `duplicate` copies the same `Arc<Page>` to duplicate PageIds; `extract` copies OCR entries for extracted pages; `set_ocr` undo/redo restores map; saving/`write_pdf` ignores OCR. `pub fn page_plain_text(page: &Page) -> String` joins block text (lines/runs or block.text) and table cell texts line-by-line with `\n` (blocks separated by `\n`), skips furniture/background.
- `ocr.rs` (viewer, pure model parts testable): `enum ConversionSource { CachedOcr, ChildProcess }`, `fn choose_conversion_source(all_selected_have_ocr: bool) -> ConversionSource`; `fn map_ocr_pages(document: Document, page_ids: &[PageId]) -> Result<Vec<(PageId, Arc<Page>)>, String>` — length mismatch → `Err("OCR returned N pages, expected M")`; preserves order; `struct OcrHit { page_index: usize, page_id: PageId, snippet: String }`; `fn search_ocr_text(set: &PageSet, query: &str) -> Vec<OcrHit>` — case-insensitive substring in `page_plain_text(ocr_page)`; one hit per matching session page in session order; snippet ≤ 80 chars around match; empty query → empty.
- `jobs.rs`: shared conversion job used by selected-pages convert, whole-document convert and Task 11 `--convert-to`:
  - `enum TargetFormat { Docx, Xlsx, Pptx, Md }` with `parse(&str) -> Option<Self>` (`docx|xlsx|pptx|md|markdown`), `extension() -> &'static str`, `cli_name() -> &'static str`;
  - `fn unique_output_path(source: &Path, format: TargetFormat) -> PathBuf` — same dir as source, `<stem>.<ext>`, if exists `<stem> (2).<ext>`, `(3)`… (md for Md; extension for others);
  - `ConversionJob { id: u64, label: String, format: TargetFormat, target: PathBuf, temp_dir: tempfile::TempDir, cancel: Arc<AtomicBool>, state: JobState, ... }`; `JobState::{Preparing, Running { fraction, stage }, Done { target }, Failed(String), Cancelled}`; worker thread / child process; progress messages delivered via channel polled by UI. Cached-OCR path: build `Document` via `ocr_document(selected_indices)`, render bytes by format (`render_docx_mode_bytes(&doc, "flow")`, `render_xlsx_bytes(&doc)`, `render_pptx_bytes(&doc, false)`, `render_markdown(&doc).into_bytes()`), write temp file in target dir then atomic replace; no temp child. Child path: UI/worker materializes selected pages into `job.temp_dir/subset.pdf` via worker `WritePdf`; spawn `current_exe() convert <subset.pdf> -o <job.temp_dir> -f <fmt> -e unidoc --docx-mode flow --progress-json --json` through `page2bit_platform::process::run_with_json_progress`; parse stdout JSON map `{ "<fmt>": "<path>" }`; copy produced file atomically to `job.target` (temp `.tmp` in target dir + rename); temp_dir dropped after (removes subset/output); cancel kills child via flag and sets `Cancelled`; non-zero/missing JSON/copy error → `Failed(message)` and temp cleanup. If UniDoc missing before starting child: job asks UI to show explicit-install prompt (see below); after install user clicks «Продолжить» to enqueue again.
  - Whole-document/selected conversion chooses format via menu + rfd save dialog (default `<stem>.<ext>`); if cached path, no UniDoc needed (cached OCR already exists); if child path and `unidoc_status().installed` false → install prompt modal: «Для конвертации/распознавания нужен UniDoc 0.2.8 (~43 МБ)» with «Установить» / «Отмена».
- `ocr_panel.rs`: right collapsible «Текст» panel: shows OCR plain text of current page (read-only multiline selectable `TextEdit`), search field (uses `search_ocr_text`, lists hits with page numbers; clicking hit selects page and scrolls to it), Copy button, export buttons MD/DOCX/XLSX/PPTX for current page (if current has OCR) or selected pages (if all selected have OCR); export uses rfd save dialog + cached renderer bytes atomically. Global `Ctrl+F` search: PDFium text layer results on pages with text (Task 8) plus OCR hits (`search_ocr_text`) on recognized pages that have no PDFium text; hits list in search bar/panel navigates to page.
- Recognition: toolbar «Распознать» + panel button; if selection non-empty ask modal choice «Выбранные страницы» / «Вся страница (текущая)»; if no selection → current page; add menu item «Распознать весь документ». On trigger: if UniDoc pack missing show install prompt (explicit); else materialize selected pages to temp PDF via worker `WritePdf` (plan in session order selected indices or [current]), spawn child `current_exe() parse <temp.pdf> --engine unidoc --json-out <json> --progress-json`; progress modal with Cancel (sets AtomicBool → run_with_json_progress kills child); on success read JSON into `Document`, `map_ocr_pages(doc, selected_page_ids)`, call `set_ocr` for each, drop temp dir; on error/cancel show message/toast, temp dir dropped, existing OCR untouched. Panel text appears; Copy and export work. Install action: modal progress; runs `page2bit_core::unidoc_pack::install_unidoc_pack(progress)` in a background thread, forwards JSON progress values to UI via channel (map `progress` → fraction/stage; show percent/message), on completion refresh `unidoc_status()`; no automatic download at startup — only banner/status if not installed. After install pending recognition is not auto-started; modal shows «Установлено» + «Продолжить» (re-run pending action) / «Закрыть».

- [ ] **Step 1: Write failing core OCR lifecycle tests**

Extend `tests/page_set.rs`: set OCR on page A → `ocr_page` returns it, dirty stays unchanged, undo removes OCR and redo restores; duplicate page with OCR → both PageIds have same OCR `Arc`; move page → OCR remains attached to same PageId; delete + undo restores OCR; `extract` carries OCR; `ocr_document(&[indices])` returns Some ordered Document only when all selected have OCR (verify page contents order and `engine=="unidoc"`), None if any missing/invalid/empty; save PDF with OCR set still succeeds and reopened PDF has same page count and text; `page_plain_text` on synthetic Page joins blocks/table cells.

- [ ] **Step 2: Write failing viewer OCR model tests**

`tests/ocr_model.rs`: `choose_conversion_source(true) == CachedOcr`, false `ChildProcess`; `map_ocr_pages` maps 2 pages to 2 ids in order, returns Err containing counts on 1 vs 2; JSON round-trip Document fixture parses; `search_ocr_text` case-insensitive hit + snippet + empty query; cached `Document` with OCR text rendered via `render_docx_mode_bytes(&doc,"flow")` and `render_markdown(&doc)` contains expected text (DOCX bytes contain text in `word/document.xml` after unzip or rendered check using zip crate; MD contains directly). `unique_output_path` picks `<stem>.<ext>`, then `(2)` when exists.

- [ ] **Step 3: Implement core OCR cache + viewer OCR/conversion/install**

Implement PageSet OCR fields/snapshots/methods and `page_plain_text`. Implement `ocr.rs`, `jobs.rs`, `ocr_panel.rs`, recognize flow, install modal, text panel, job progress modal/cancel. `tests/ocr_model.rs` unit tests run without UI. Add `pub mod page_set` already exists; update lib exports if needed.

- [ ] **Step 4: Run tests + manual smoke**

Run: `cargo test -p page2bit-core --test page_set; cargo test -p page2bit-viewer`
Manual Windows with UniDoc available: open `C:\Users\vkust\Downloads\plan.pdf` scan (if present) or an image; click Recognize → progress → panel text appears, search/copy/export DOCX/MD works; reorder/duplicate/delete/undo preserves OCR with page; convert selected recognized pages to DOCX uses cache (no second OCR wait, fast); with UniDoc pack temporarily renamed/absent: banner shows, Recognize opens explicit install prompt (no auto download), PDF still opens/renders offline via bundled `pdfium.dll`, Cancel during child run kills process (`taskkill`) and leaves no temp dirs/files, errors visible.

- [ ] **Step 5: Commit**

```bash
git add crates/page2bit-core crates/page2bit-viewer
git commit -m "feat: add UniDoc OCR recognition, text panel and cached conversion"
```

### Task 10: Region selection, region export/OCR, page image export, print, whole-document convert

**Files:**
- Create: `crates/page2bit-viewer/src/region.rs`, `tests/region.rs`
- Create: `crates/page2bit-platform/src/print.rs`
- Modify: `crates/page2bit-viewer/src/app.rs` (toolbar/menus), `src/worker.rs` (already has RenderRegion), `src/jobs.rs` (whole-document), `src/text_layer.rs` (no change)

**Interfaces:**
- `region.rs`: `RegionTool { active: bool, drag: Option<RegionDrag>, selection: Option<RegionSelection> }`; `RegionSelection { page_index: usize, page_id: PageId, rect_display_pt: [f64; 4], dpi: f32 }` (rect in final displayed page coords); `pub fn region_to_display_rect(page_origin: egui::Pos2, zoom: f32, displayed_size_pt: [f64; 2], drag_start: egui::Pos2, drag_end: egui::Pos2) -> Option<[f64; 4]>` — normalize corners, convert via `screen_to_display`, clamp to `[0..w]×[0..h]`; returns None if drag screen width or height < 2 px or clamped rect empty; `pub fn region_screen_rect(page_origin, zoom, rect_display_pt) -> egui::Rect` for overlay.
- `page2bit_platform::print::print_pdf(path: &Path) -> Result<(), String>`: Windows `ShellExecuteW(None, "print", path, None, None, SW_SHOWNORMAL)` via FFI (`shell32`), treat return value > 32 as success; Linux `lp <path>`; macOS `open -a Preview <path>`; errors include OS message. CPU/GPU unaffected; cfg branches compile on Linux CI.
- Region actions: toolbar toggle «Рамка» (Esc/toggle off cancels selection); crosshair cursor and overlay rectangle while dragging; after selection show action buttons (toolbar or floating bar): «Копировать изображение» (worker RenderRegion at 144 DPI default → RGBA→PNG bytes → `arboard::Clipboard::set_image(ImageData::new(bytes,w,h))`), «Сохранить PNG…»/«Сохранить JPEG…» (dpi dialog 72–600 default 144, rfd save dialog, encode via `image` crate, atomic write temp+rename), «Распознать (OCR)…» (worker RenderRegion at 144 DPI → temp PNG → child `current_exe() parse <png> --engine unidoc --json-out <json> --progress-json`; missing UniDoc → install prompt; progress/cancel modal; result modal with selectable text via `page_plain_text` over Document pages, Copy button, Save MD/DOCX buttons via renderer, errors/empty OCR shown). Region OCR result is transient (not attached to page).
- Page export action: menu «Экспортировать страницы в изображения…» for selected pages or all: dialog for format PNG/JPEG, DPI 72–600 (default 144) or «как оригинал» (`ExportScale::Original`), output dir (rfd), pattern default `{name}-page-{n}`; render via core `export_page_images` on the worker thread through new `WorkerCommand::ExportPageImages { plan_pages: Vec<SavePage>, scale: ExportScale, format: ImageExportFormat, out_dir: PathBuf, pattern: String, request_id }` → event `WorkerEvent::ImagesExported { request_id, result: Result<Vec<PathBuf>, String> }` (extends Task 6 enums).
- Whole-document convert: menu «Конвертировать весь документ…» (same format menu as selected conversion, all page indices) uses `jobs.rs` (cached OCR only if all pages have OCR, else child process; missing UniDoc prompt; progress/cancel modal).
- Print: menu «Печать…» → materialize current session all pages to temp PDF via worker WritePdf → `print_pdf(&path)`; keep temp PDF alive until print call returns then drop; error modal on failure. Manual check only.

- [ ] **Step 1: Write failing region mapping tests**

`tests/region.rs`: at zoom 1/2 and origins, drag (100,100)→(200,160) maps to expected display pt `((100-ox)/ (zoom*96/72), ...)`; reverse drag normalizes; drag starting outside page clamps to page bounds; drag with <2 px width or height → None; region screen rect round-trips to drag rect; displayed_size_pt swapped at 90/270 test passes using core `displayed_size_pt`. Also test in `tests/pdf_view.rs` core rotated clip already covers rotated crop. Add `tests/worker.rs` export command test if PDFium available: export sample page 0 PNG 72 dpi to temp dir → event Ok with 1 file existing; invalid DPI → Err event.

- [ ] **Step 2: Implement region tool, region actions, page export, print, whole-document convert**

Implement `region.rs`, UI overlay/drag/actions, clipboard image, save image/modal DPI, region OCR result dialog, worker ExportPageImages, `print.rs`, whole-doc convert menu. Run tests.

- [ ] **Step 3: Run tests + manual smoke**

Run: `cargo test -p page2bit-viewer; cargo test -p page2bit-platform; cargo test -p page2bit-core --test pdf_view`
Manual Windows: select region on sample page → copy image and paste into Paint works; save PNG/JPEG matches crop; OCR region on a scan returns text in dialog and saves MD/DOCX; export selected pages to PNG at 144 dpi creates expected files; print opens system print dialog/queues job; whole-document convert works and cancels cleanly; region selection on a rotated page (`PageRef.rotation=90`) saves the visible crop.

- [ ] **Step 4: Commit**

```bash
git add crates/page2bit-viewer crates/page2bit-platform
git commit -m "feat: add region selection, export, OCR, printing and whole-document convert"
```

### Task 11: Platform integrations — single-instance IPC, Windows context menu, `integrate`, `--convert-to`

**Files:**
- Create: `crates/page2bit-platform/src/instance.rs`, `src/windows_shell.rs`, `tests/instance.rs`, `tests/registry_plan.rs`
- Create: `crates/page2bit-viewer/src/convert_action.rs`, `tests/convert_action.rs`
- Modify: `crates/page2bit-platform/Cargo.toml` (`winreg = "0.56"` under `[target.'cfg(windows)'.dependencies]`), `Cargo.toml` (workspace? no), `src/lib.rs`, `crates/page2bit-cli/src/cli.rs` (`integrate`), `crates/page2bit-viewer/src/main.rs`, `src/app.rs`

**Interfaces:**
- `instance.rs`:
  ```rust
  #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
  pub enum InstanceRequest {
    Open { files: Vec<PathBuf> },
    ConvertTo { format: String, path: PathBuf },
    Activate,
  }
  pub struct InstanceServer { /* listener thread, join handle, instance.json path + token */ }
  pub fn try_start_server(state_dir: &Path, handler: impl Fn(InstanceRequest) + Send + 'static) -> Result<Option<InstanceServer>, String>;
  // Ok(None) when a live instance already answers (existing instance.json valid and accepts connection)
  // Ok(Some(server)) after starting listener on 127.0.0.1:0 and writing <state_dir>/instance.json {"port": u16, "token": String}
  // stale/unreadable/refused instance.json is removed and replaced; Drop closes listener and removes instance.json only if it still has our token
  pub fn send_to_running(state_dir: &Path, request: &InstanceRequest) -> bool;
  // reads instance.json, connects (short timeouts), sends one JSON line {"token": "...", "request": ...}\n
  // returns true iff response line {"ok":true}\n; false on any error (missing file, refused, invalid token, timeout)
  ```
  Server protocol: per connection read one line (max 64 KiB), parse `{token, request}`; wrong token → respond `{"ok":false,"error":"invalid token"}\n` and do not call handler; valid → call handler(request) on server thread, respond `{"ok":true}\n`. Create state dir if missing. Threads daemon-like; Drop joins listener with short timeout/not blocking (set nonblocking or connect-to-self to wake).
- `windows_shell.rs`: `RegistryEntry { key: String, value_name: String, value: String }` (`value_name == ""` = default value); `const CONTEXT_EXTENSIONS: [&str; 9] = ["pdf","png","jpg","jpeg","webp","bmp","tif","tiff","gif"]`; `const CONVERT_FORMATS: [(&str, &str); 4] = [("docx","DOCX"),("xlsx","XLSX"),("pptx","PPTX"),("md","MD")]`; `context_menu_plan(exe: &Path) -> Vec<RegistryEntry>` — for each ext and each of 5 verbs (`Page2Bit.Open` display `Открыть в Page2Bit`, command `"{exe}" "%1"`; `Page2Bit.Convert.<fmt>` display `Конвертировать в <FMT> (Page2Bit)`, command `"{exe}" --convert-to <fmt> "%1"`): entries `key = "Software\\Classes\\SystemFileAssociations\\.<ext>\\shell\\<verb>"`, `value_name=""` → display name; same key `value_name="Icon"` → `"{exe}",0`; same key + `"\\command"`, `value_name=""` → command. Exactly 9 × 5 × 3 = 135 entries; single-selection only (no MultiSelectModel in v1). `install_context_menu(exe: &Path) -> Result<(), String>` writes all entries under HKCU (`winreg::RegKey::predef(HKEY_CURRENT_USER)`) creating keys and setting string values; `uninstall_context_menu() -> Result<(), String>` deletes the 5 verb subtrees (`HKCU\Software\Classes\SystemFileAssociations\.<ext>\shell\Page2Bit.*`) for all 9 extensions, ignoring not-found, idempotent; `context_menu_installed() -> Result<bool, String>` true iff all 45 command values exist (Windows). On non-Windows: plan still available; install/uninstall/status return `Err("context menu is supported on Windows only")`. Quote paths/args as shown even if exe path contains spaces.
- CLI `page2bit integrate install|uninstall|status`: install → `install_context_menu(&current_exe())`, print `context menu installed`; uninstall → `uninstall_context_menu()`, print `context menu uninstalled`; status → print `installed` or `not installed` (exit 0 either way); errors print `error: ...` and exit 2; unknown/extra args exit 2. Works when invoked via `page2bit` (path to running exe) and via `pdftoall` (uses current exe path — acceptable).
- Viewer GUI single instance: in `main.rs` GUI path, collect initial files and optional startup request (`ConvertTo` from `--convert-to <fmt> <file>`); `try_start_server(state_dir, handler)`:
  - If `Ok(None)`: existing GUI running → `send_to_running(state_dir, request)` (Open{files} or ConvertTo or Activate when both empty) and exit 0; if send fails, show error dialog? (rare race) start GUI anyway without IPC.
  - If `Ok(Some(server))`: create app with channel receiver; server handler sends requests into app channel + `egui::Context` is not available in platform; app polls channel each frame/request_repaint via worker thread? Simpler: handler pushes into `std::sync::mpsc::Sender`; app polls channel in `update`; call `ctx.request_repaint_after(50ms)` always or wake via `egui::Context` stored after creation (`Arc<Mutex<Option<egui::Context>>>`)? Polling 100ms is fine; use `request_repaint_after(Duration::from_millis(100))` when server active. On `Open{files}` open files in tabs; `ConvertTo{format,path}` enqueue `ConversionJob` (same modal/progress as Task 9; output target via `unique_output_path(&path, format)`; if UniDoc missing show install prompt); `Activate` send `ViewportCommand::Focus`/bring to front (`ViewportCommand::Focus`).
  - Startup with `--convert-to <fmt> <file>` when no running instance: app starts normally and immediately starts conversion job for the file (modal progress); on Done shows result with buttons «Открыть файл» (open containing folder via `explorer /select,<path>` on Windows / xdg-open on Linux) and «Закрыть», on Failed shows error text. Format invalid/missing file → error dialog/exit 2 before GUI? If format invalid print `error: unsupported format '<f>'` exit 2; missing file → error dialog in app or stderr exit 2 (choose exit 2 from main before GUI).
  - `--convert-to` parsing in main: `--convert-to <fmt> <file>` (also `--convert-to=<fmt> <file>`), exactly 2 values; extra args → error exit 2. Normal file paths with no flag open GUI tabs.
- `convert_action.rs`: `unique_output_path` and conversion target validation; uses `jobs.rs` controller from Task 9.

- [ ] **Step 1: Write failing IPC, registry plan and convert-action tests**

`tests/instance.rs`: temp state dir; `try_start_server(dir, send to mpsc)` → `Some`; second `try_start_server(dir, ...)` → `Ok(None)`; `send_to_running(dir, Open{files})` returns true and handler receives Open; `send_to_running(dir, ConvertTo{...})` delivered; drop server → `instance.json` removed; writing stale `instance.json` with unused port does not block new `try_start_server` (returns Some and overwrites); raw TCP with wrong token gets `{"ok":false...}` and handler not called; one-shot server can handle two sequential requests.
`tests/registry_plan.rs`: plan length 135; contains `Software\Classes\SystemFileAssociations\.pdf\shell\Page2Bit.Open` default `Открыть в Page2Bit`, Icon `"C:\Apps\page2bit.exe",0`, command `"C:\Apps\page2bit.exe" "%1"`; contains `.png\...\Page2Bit.Convert.docx\command` default `"C:\Apps\page2bit.exe" --convert-to docx "%1"`; all 9 extensions present; all 4 convert verbs per extension; no duplicate `(key, value_name)` pairs.
`tests/convert_action.rs` (or unit tests in convert_action.rs): `unique_output_path` returns `doc.docx` when absent, `doc (2).docx` when exists and `(3)` when both exist; `TargetFormat::parse("md"/"markdown")` → Md; invalid → None.

- [ ] **Step 2: Implement platform modules, integrate CLI and viewer integration**

Implement TCP IPC with token; registry plan/writes via winreg (cfg windows); `print`/`open_in_folder` helper in platform (Windows `explorer /select,`, Linux `xdg-open`, macOS `open -R`); `integrate` CLI subcommand; viewer `main` single-instance handoff + startup `--convert-to`; app handling incoming requests and conversion modal/result. Run platform tests.

- [ ] **Step 3: Manual Windows integration check (dev build)**

Run `cargo run -p page2bit-viewer -- integrate status` → `not installed`; `integrate install`; `reg query HKCU\Software\Classes\SystemFileAssociations\.pdf\shell /s | findstr Page2Bit` shows 5 verbs and commands; right-click test `.pdf` and `.png` in Explorer → items present (Win11 under «Показать дополнительные параметры»); `integrate status` → `installed`. `page2bit --convert-to md C:\Users\vkust\Downloads\plan.pdf` with no GUI running → app starts with conversion modal, writes `plan.md` next to source (or `plan (2).md` if exists); with GUI running, second invocation does not open a second window, conversion progress appears in running window and result file is created; right-click conversion on a file launches conversion. `integrate uninstall` removes Page2Bit keys only (other shell verbs untouched); verify registry cleanup after test.

- [ ] **Step 4: Commit**

```bash
git add crates/page2bit-platform crates/page2bit-cli crates/page2bit-viewer
git commit -m "feat: add Windows context menu, single instance and convert-to mode"
```

### Task 12: Packaging, migration, Windows clean-install acceptance, docs and performance report

**Files:**
- Create: `crates/page2bit-core/src/migrate.rs`, `crates/page2bit-core/tests/migrate.rs`
- Create: `packaging/page2bit.nsi`, `packaging/build-page2bit.ps1`, `docs/page2bit.md`
- Modify: `crates/page2bit-core/src/unidoc_pack.rs`, `src/lib.rs`, `crates/page2bit-viewer/src/main.rs` (migration + trace), `src/app.rs` (trace), `README.md`, `README.en.md`, `docs/rust_port.md`

**Interfaces:**
- `unidoc_pack`: default dir Windows `%LOCALAPPDATA%\Page2Bit\unidoc`, non-Windows `~/.local/share/page2bit/unidoc`; dir override precedence `PAGE2BIT_UNIDOC_DIR` then `PDFTOALL_UNIDOC_DIR` then default; URL/SHA overrides keep working (`PDFTOALL_UNIDOC_PACK_URL`/`_SHA256`; optional `PAGE2BIT_` aliases not required). `pub fn unidoc_pack_dir() -> PathBuf`, `pub fn unidoc_status()`, `install_unidoc_pack` unchanged otherwise. Update `unidoc_pack.rs` tests expected default path.
- `migrate`: `legacy_unidoc_dir() -> Option<PathBuf>` (Windows `LOCALAPPDATA%\PdfToAll\unidoc` if existing dir; None otherwise); `migrate_legacy_unidoc(dest: &Path) -> Result<bool>` — returns Ok(false) if dest exists or legacy missing/incomplete (requires `unidoc-engine.exe`, `models/manifest.json`, `VERSION`); else copies legacy tree to `<dest>.tmp-migrate-<pid>` then renames to dest (removing temp on error), returns Ok(true); legacy untouched. `maybe_migrate_on_startup() -> Result<bool>` — only when no dir override env is set and `unidoc_pack_dir()` equals the default `Page2Bit\unidoc` path; called in viewer `main` before app starts (ignore/log errors).
- `PAGE2BIT_TRACE=1`: viewer main/app prints to stderr lines `page2bit-trace: start <unix_ms>` at process start (main), `window <unix_ms>` after first frame created, `first_page <unix_ms>` when first page texture is uploaded; used by acceptance to measure cold start/first page.
- `build-page2bit.ps1 -Version <ver> [-Triple <triple>] [-OutputRoot <dir>] [-Makensis <path>]`: builds `cargo build --release --locked -p page2bit-viewer --bin page2bit` (add `--target $Triple` when given); locates `page2bit.exe` in release dir; locates `pdfium.dll`: `PDFIUM_PATH` env (file or dir) → `%LOCALAPPDATA%\Page2Bit\unidoc\pdfium.dll` → `%LOCALAPPDATA%\PdfToAll\unidoc\pdfium.dll`; if missing downloads pinned UniDoc zip URL `https://github.com/vkust/unidoc-engine/releases/download/v0.2.8/unidoc-engine-0.2.8-windows-x64.zip` to temp via `Invoke-WebRequest`/`curl.exe`, verifies zip SHA-256 `dfd9d8479bbe399b5fbf69e776b27e873cc8cf4ad9c1cc7ed2dd6ca1670f7e00`, extracts `pdfium.dll`; verifies DLL SHA-256 `d42c452a4cf8ca19a87e9c659d4e05035be742c21696ac13431cf73ac1bbf14b` and size 7 380 992 in all cases; collects licenses via `python packaging/collect_rust_licenses.py --output <stage>\THIRD_PARTY_LICENSES.txt` and copies `LICENSE`; stages `page2bit.exe`, `pdfium.dll`, `LICENSE`, `THIRD_PARTY_LICENSES.txt`; creates portable zip `Page2Bit-<ver>-windows-x64.zip`; runs NSIS (`-Makensis` if given, else `makensis` from PATH, else `C:\Program Files (x86)\NSIS\makensis.exe` / `C:\Program Files\NSIS\makensis.exe`, else error with instructions — the script must not hardcode any Tauri path) with `-DVERSION=<ver>` `-DSTAGE=<stage>` → `Page2Bit_<ver>_x64-setup.exe`; outputs both artifacts into `$OutputRoot` (default `dist/page2bit/`); prints paths and sizes. Does not touch Tauri/WebView2.
- `packaging/page2bit.nsi`: Unicode true; `RequestExecutionLevel user`; `InstallDir "$LOCALAPPDATA\Page2Bit"`; MUI2 pages (welcome, directory, install, finish); files from STAGE: `page2bit.exe`, `pdfium.dll`, `LICENSE`, `THIRD_PARTY_LICENSES.txt`; Start Menu shortcut `$SMPROGRAMS\Page2Bit.lnk` → `$INSTDIR\page2bit.exe`; write uninstall key `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Page2Bit` (DisplayName Page2Bit, DisplayVersion, UninstallString, InstallLocation, Publisher); install section `ExecWait '"$INSTDIR\page2bit.exe" integrate install'`; uninstaller: `ExecWait '"$INSTDIR\page2bit.exe" integrate uninstall'`, delete shortcut, delete uninstall reg key, `RMDir /r "$INSTDIR"` (removes settings/cache/UniDoc pack); no admin, no WebView2 check. Include license page? Optional.
- `docs/page2bit.md`: architecture/coordinate contract, build instructions (`build-page2bit.ps1`), context menu install/uninstall, Windows-first scope + limitations (no Office viewing, no annotations, OCR overlay not char-selectable, OCR not embedded in PDFs, MSI not produced, Linux/macOS later), performance table with measured numbers/method, acceptance evidence. Update `README.md`/`README.en.md` with Page2Bit section and `docs/rust_port.md` with progress link.
- Normalize line endings? no.

- [ ] **Step 1: Write failing migration tests**

`crates/page2bit-core/tests/migrate.rs`: temp legacy dir with fake `unidoc-engine.exe`, `models/manifest.json`, `VERSION` + nested `models/data.bin` → `migrate_legacy_unidoc(dest)` returns true, files copied recursively with identical bytes, legacy intact; second call returns false and does not overwrite modified dest; broken legacy missing exe or manifest returns false and dest absent; existing dest returns false untouched; temp migration dir removed. Also update `unidoc_pack.rs` unit tests for new default dir and `PAGE2BIT_UNIDOC_DIR` precedence over `PDFTOALL_UNIDOC_DIR` (guard env tests serial if existing pattern used). Run tests fail.

- [ ] **Step 2: Implement migration/path change, trace and docs updates**

Implement `migrate.rs`, path change/override precedence, call migration in viewer main before app; add `PAGE2BIT_TRACE` prints in main/app; update docs/README/rust_port; update tests. Run `cargo test --workspace`, `python packaging/version.py --check`; add `docs/page2bit.md` skeleton with perf/acceptance placeholders to fill after Step 3.

- [ ] **Step 3: Implement packaging scripts and Windows clean-install acceptance**

Write `page2bit.nsi` and `build-page2bit.ps1`; run `powershell -File packaging\build-page2bit.ps1 -Version 0.1.43 -Makensis "$env:LOCALAPPDATA\tauri\NSIS-3.13\makensis.exe"` (on this machine NSIS is cached there; in CI it comes from PATH; PATH with cargo + MinGW for GNU host toolchain as in AGENTS.md, or use installed MSVC if available). Verify installer and zip exist, `pdfium.dll` SHA matches. On this Windows machine:
  1. Ensure `%LOCALAPPDATA%\Page2Bit` does not exist (back up/remove if left from dev runs). Keep old `%LOCALAPPDATA%\PdfToAll` intact (contains Rust PdfToAll 0.1.43 + UniDoc 0.2.8).
  2. Run `Page2Bit_0.1.43_x64-setup.exe /S`; verify `%LOCALAPPDATA%\Page2Bit\page2bit.exe`, `pdfium.dll`, `LICENSE`, `THIRD_PARTY_LICENSES.txt`, Start Menu shortcut, registry verbs installed (`reg query`), uninstall key exists, and `%LOCALAPPDATA%\Page2Bit\unidoc\VERSION == 0.2.8` (migrated from legacy) with legacy dir unchanged.
  3. Launch `page2bit.exe` with `C:\Users\vkust\Downloads\Mir_Arktici_V-2.pdf` (370 pages) and `samples\quarterly-review.pdf`; verify rendering/scroll/thumbnails/zoom/text search/selection/page ops (delete/move/rotate/duplicate/undo/save new PDF & reopen)/insert image/region copy+save+OCR/whole/selected convert/OCR panel cache/print/unknown-format errors via GUI (use agent-desktop or manual screenshots; record evidence paths in `docs/page2bit.md`).
  4. Offline/no-pack test: temporarily rename `%LOCALAPPDATA%\Page2Bit\unidoc` to `unidoc.bak` (leave legacy dir alone); launch installed app → PDF opens and renders without UniDoc; open `plan.pdf` scan and click Recognize → explicit install prompt (no download yet); confirm Install → UniDoc 0.2.8 downloads from GitHub, SHA verified, `VERSION=0.2.8`; click Continue → OCR completes, text appears in panel; cancel a second OCR mid-run and verify no leftover `page2bit*`/temp child processes. Remove `unidoc.bak` if new install is valid.
  5. Context menu: right-click a test PDF/image → «Открыть в Page2Bit» opens in running instance (single window); «Конвертировать в DOCX/MD» → result next to source (`<stem>.docx`/`<stem> (2).docx` rule); verify `--convert-to` with versioned output.
  6. Disk/save failure checks: save into read-only folder and missing directory → clear error, dirty state retained, original intact; close dirty tab/window prompts and Cancel keeps window open.
  7. Performance: run installed `page2bit.exe` 3 times with `PAGE2BIT_TRACE=1` and `samples\quarterly-review.pdf` (cold start) and with `Mir_Arktici_V-2.pdf` (first page), capture `page2bit-trace:` lines; record medians. Measure RSS with PowerShell `(Get-Process page2bit).WorkingSet64` after idle 5 s with quarterly (20-page use a generated 20-page doc or `Mir` subset) and with Mir open; record target comparison vs spec §2 (<1s cold window, <1s first page on 100+ pages, <120 MB idle, <250 MB 20-page). Also manually check 1000-page synthetic PDF or Mir 370 pages scroll smoothness/virtualization. Put all numbers/evidence in `docs/page2bit.md`.
  8. Uninstall: run `Page2Bit_0.1.43_x64-setup.exe`? Uninstaller `%LOCALAPPDATA%\Page2Bit\uninstall.exe /S`; verify `%LOCALAPPDATA%\Page2Bit` removed (`TEMPLATE`? uninstaller located where? NSIS writes uninstall.exe into `$INSTDIR` which is `%LOCALAPPDATA%\Page2Bit`), Start Menu shortcut removed, uninstall reg key removed, `HKCU\Software\Classes\SystemFileAssociations\.pdf\shell` has no `Page2Bit.*` verbs for all 9 extensions, old `%LOCALAPPDATA%\PdfToAll` untouched. Kill any leftover processes; free ports.
- [ ] **Step 4: Full workspace verification**

Run: `cargo fmt --all -- --check; cargo clippy --workspace --all-targets -- -D warnings; cargo test --workspace; python packaging/version.py --check; python -m ruff check packaging` (if Python files changed). Ensure PDFium-dependent tests pass on this Windows machine (set `PDFIUM_PATH` to installed `pdfium.dll` if needed); confirm docs contain evidence; `git status` clean after commit.

```bash
git add -A
git commit -m "feat: package and verify Page2Bit Windows release"
```

### Task 13: Полный отказ от WebView2/Tauri — удаление старой оболочки и перевод релиза на Page2Bit

**Когда выполняется:** после приёмки Task 12 (Page2Bit v1 собран, установлен и проверен на Windows). До этого `desktop/` остаётся legacy-исходником, который не входит в поставку Page2Bit и не используется его сборкой.

**Files:**
- Delete: `desktop/` целиком (Tauri `src-tauri/` с `Cargo.toml`/`Cargo.lock`/`tauri.conf.json`/`main.rs`/`installer-hooks.nsh`/иконками, JS-фронтенд `desktop/web/` с vendor и pdf.js/docx-preview/JSZip/XLSX/fflate, `package.json`/`package-lock.json`, `desktop/README.md`; всего 56 tracked-файлов), `packaging/build-sidecar.ps1`; Python-тесты старого JS-UI `tests/test_ui_single_engine.py`, `tests/test_preview_modes.py`
- Modify: `.github/workflows/release.yml`, `.github/workflows/ci.yml`, `packaging/version.py`, `Cargo.toml` (`exclude = ["desktop"]`), `.gitignore` (секция Node/Tauri), `crates/page2bit-api/src/api.rs` + `crates/page2bit-api/tests/api.rs` (убрать Tauri CORS-origin и упоминания оболочки), `src/pdftoall/api.py`, `src/pdftoall/jobs.py`, `tests/test_api.py`, `tests/test_unidoc_engine.py`, `tests/test_unidoc_pack.py`, `README.md`, `README.en.md`, `docs/rust_port.md`, `AGENTS.md`, `docs/footprint.md`, `docs/licensing.md`, `packaging/WINDOWS-README.txt`
- Create: `tests/test_page2bit_packaging.py`

**Interfaces / требования:**
- Продуктовая UI не меняется — это по-прежнему единственная нативная `egui/eframe` UI Page2Bit; задача только удаляет Tauri/WebView2-наследие и переводит релиз на неё.
- `.github/workflows/release.yml`: удалить job `desktop` и все шаги Node/npm/Tauri CLI/сборки Tauri NSIS+MSI/`desktop-installers`; добавить job `page2bit` на `windows-latest`: checkout, setup-python 3.12 x64, rust stable, при отсутствии `makensis` в PATH установить NSIS (`choco install nsis -y`), выполнить `pwsh -File packaging/build-page2bit.ps1 -Version "$env:GITHUB_REF_NAME".TrimStart("v")`, загрузить артефакт `page2bit-package` с `dist/page2bit/Page2Bit_*_x64-setup.exe` и `dist/page2bit/Page2Bit-*-windows-x64.zip`. `publish.needs: [linux, windows, page2bit]`; `SHA256SUMS.txt` и GitHub Release включают Page2Bit-ассеты; старых Tauri-установщиков в релизе нет. Jobs `linux` и `windows` (совместимые CLI-пакеты `pdftoall`) остаются.
- `packaging/version.py`: каноническая версия по-прежнему в `src/pdftoall/__init__.py`; убрать `CARGO`/`CARGO_LOCK`/`TAURI_CONF`/`PACKAGE_JSON` (`desktop/...`), функции `cargo_version`/`cargo_lock_version` и Tauri-части `write_cargo`/`check`, неиспользуемый `json`; оставить проверку/синхронизацию `Cargo.toml` (`[workspace.package]`), `Cargo.lock` для `page2bit-*`, `pyproject.toml` dynamic version, manpage; `python packaging/version.py --check --tag 0.1.43` и `--write` работают без `desktop/`.
- CORS: в `page2bit-api` и Python `pdftoall.api` разрешённые Origin — только `http://localhost[:port]` и `http://127.0.0.1[:port]`; `tauri://localhost`/`tauri.localhost` больше не разрешаются; обновить Rust-тест CORS (`crates/page2bit-api/tests/api.rs`: localhost/127.0.0.1 разрешены, `http://tauri.localhost`, `tauri://localhost`, `https://evil.example` — без `access-control-allow-origin`) и Python-тест (`tests/test_api.py::test_cors_allows_tauri_and_localhost_only` → `test_cors_allows_localhost_only`, те же проверки); убрать «Tauri/desktop shell» из doc-комментариев `api`/`jobs`.
- Python-тесты: удалить `tests/test_ui_single_engine.py` и `tests/test_preview_modes.py`; в `tests/test_unidoc_engine.py` удалить `test_ui_humanizes_unidoc_errors` и строки с `desktop/web/index.html` из `test_engine_registry_cli_and_ui_expose_unidoc` (переименовать в `test_engine_registry_cli_exposes_unidoc`, CLI-проверки оставить); в `tests/test_unidoc_pack.py` удалить `test_nsis_uninstall_hook_removes_engine_and_unidoc_packs`.
- `tests/test_page2bit_packaging.py`: статические проверки отсутствия WebView2/Tauri в продукте и релизе: `desktop/` не существует; `packaging/build-sidecar.ps1` не существует; `packaging/page2bit.nsi` существует, содержит `integrate install`, `integrate uninstall`, `RMDir /r "$INSTDIR"` и не содержит (case-insensitive) `webview2`/`tauri`; `packaging/version.py` не содержит `desktop/`/`tauri`; `release.yml` не содержит `tauri`/`desktop-installers`/`Tauri` и содержит `build-page2bit.ps1`; `Cargo.toml` не содержит `exclude = ["desktop"]`; в `Cargo.lock` нет пакетов с именами `tauri*`, `wry`, `webview2*`; `README.md`/`README.en.md` содержат `Page2Bit` и `docs/page2bit.md`, не содержат старых инструкций `npm run build`, `desktop/README`, `tauri build`.
- `.github/workflows/ci.yml`: в job `rust` перед/после тестов добавить проверку `if cargo tree --locked --workspace | grep -Eiq '(^| )(tauri|wry|webview2)'; then echo "unexpected WebView2/Tauri dependency"; exit 1; fi`.
- Документация: `README.md`/`README.en.md` — заменить раздел «Десктоп-оболочка (Tauri 2)» на «Page2Bit — нативный просмотрщик (Rust/egui + PDFium)»: что умеет, установка/сборка (`packaging/build-page2bit.ps1`), ссылка на `docs/page2bit.md`, требования (Windows 10/11 x64, `pdfium.dll` в комплекте, UniDoc-пак по явному действию; Node/Tauri/WebView2 не нужны), удалить Tauri-пункты roadmap/размеров, описание `api.py` — локальный HTTP API для совместимости CLI/API; `docs/rust_port.md` — добавить раздел «Page2Bit и отказ от WebView2/Tauri (Task 12–13)» с фактическими результатами приёмки и пометкой, что старые разделы про Tauri — история удалённой оболочки; `AGENTS.md` — новый раздел в начале с текущим статусом Page2Bit/командами без `desktop/`; `docs/footprint.md` — заменить строку Tauri-тулчейна на нативный Page2Bit (без Node/Tauri, инкремент `pdfium.dll` ~7,4 МБ); `docs/licensing.md` — убрать Tauri/WebView2, отразить лицензию PDFium и Rust-крейтов; `packaging/WINDOWS-README.txt` — убрать «desktop shell» у `serve`, сослаться на установщик/`docs/page2bit.md`.

- [ ] **Step 1: Удалить Tauri/WebView2-оболочку и адаптировать код/тесты**

Выполнить `git rm -r desktop packaging/build-sidecar.ps1 tests/test_ui_single_engine.py tests/test_preview_modes.py` (остатки игнорируемых `desktop/src-tauri/target`, `binaries` при наличии удалить). Убрать `exclude = ["desktop"]` из `Cargo.toml`, секцию Node/Tauri из `.gitignore`; почистить `packaging/version.py`, CORS в обоих API и тестах, `tests/test_unidoc_engine.py`, `tests/test_unidoc_pack.py`; создать `tests/test_page2bit_packaging.py`. Запустить: `cargo fmt --all -- --check; cargo clippy --workspace --all-targets -- -D warnings; cargo test --workspace; python -m pytest -q; python -m ruff check src tests packaging; python packaging/version.py --check`. Проверить `git grep -n -i -E 'tauri|webview2|wry' -- ':!docs' ':!tests' ':!README.md' ':!README.en.md' ':!AGENTS.md' ':!Cargo.lock'` — пусто (совпадения допустимы только в исторических docs/README/AGENTS и в тестах как negative-assertions, например запрещённые Tauri-origin в CORS-тесте). Ожидается: все тесты зелёные (число Python-тестов уменьшилось на удалённые старые UI-тесты).

- [ ] **Step 2: Перевести release workflow и обновить документацию**

В `.github/workflows/release.yml` заменить job `desktop` на `page2bit` и обновить `publish.needs`/артефакты; добавить проверку `cargo tree` в `ci.yml`; обновить README/README.en/AGENTS/rust_port/footprint/licensing/WINDOWS-README по списку выше. Проверить YAML (например `python -c "import yaml"` если PyYAML доступен, иначе визуально + `git diff`) и что `tests/test_page2bit_packaging.py` проходит.

- [ ] **Step 3: Пересобрать и проверить нативный релиз без WebView2**

Запустить `powershell -File packaging\build-page2bit.ps1 -Version 0.1.43 -Makensis "$env:LOCALAPPDATA\tauri\NSIS-3.13\makensis.exe"` → `dist/page2bit/Page2Bit_0.1.43_x64-setup.exe` и `Page2Bit-0.1.43-windows-x64.zip`. Проверить:
  1. `unzip`/`Expand-Archive` portable zip содержит только `page2bit.exe`, `pdfium.dll`, `LICENSE`, `THIRD_PARTY_LICENSES.txt`; `cargo tree --locked --workspace | Select-String -Pattern 'tauri|wry|webview2'` пусто.
  2. Импорты PE: `objdump -p dist/page2bit/page2bit.exe | Select-String 'DLL Name'` (GNU-сборка; для MSVC `dumpbin /dependents`) — нет `WebView2Loader.dll` (ожидаются только системные DLL вроде KERNEL32/USER32/GDI32/SHELL32/ole32/ws2_32 и т.п.).
  3. Установить `Page2Bit_0.1.43_x64-setup.exe /S`; проверить установленные файлы (`page2bit.exe`, `pdfium.dll`, `LICENSE`, `THIRD_PARTY_LICENSES.txt`, `uninstall.exe`), реестр `Page2Bit.*` и ярлык; запустить `page2bit.exe` с `samples\quarterly-review.pdf`; до/после запуска проверить `Get-CimInstance Win32_Process | Where-Object { $_.Name -match 'msedgewebview2|webview2' }` — процессов WebView2 не появилось; `Get-Process page2bit` существует. Краткий smoke: PDF открывается/рендерится, поиск, OCR (UniDoc-пак мигрирован/установлен), конвертация, контекстное меню — как в Task 12. Закрыть приложение.
  4. `%LOCALAPPDATA%\Page2Bit\uninstall.exe /S`; проверить, что `%LOCALAPPDATA%\Page2Bit` и ключи `Page2Bit.*` удалены, `%LOCALAPPDATA%\PdfToAll` не тронут, процессов `page2bit`/`msedgewebview2` от него нет.
  5. Записать результаты/скриншоты/пути в `docs/page2bit.md` и `docs/rust_port.md` (включая факт отсутствия WebView2 в импортах/процессах/установщике).

- [ ] **Step 4: Финальная проверка и коммит**

Run: `cargo fmt --all -- --check; cargo clippy --workspace --all-targets -- -D warnings; cargo test --workspace; python -m pytest -q; python -m ruff check src tests packaging; python packaging/version.py --check`; убедиться, что `git status` не содержит незакоммиченных артефактов/временных файлов и `desktop/` отсутствует.

```bash
git add -A
git commit -m "refactor: remove Tauri/WebView2 shell and switch release to native Page2Bit"
```

---

## Self-review notes

- Spec coverage: viewer/tabs/zoom/fit/view rotation/page jump, thumbnails, page ops (delete/move/rotate/duplicate/insert/append/merge/extract/undo/redo/save), text selection/copy/search/export, three selection types, OCR cache/panel/search/export, explicit UniDoc install/no auto-download, cached vs child conversion, region export/OCR, page image export, print, context menu/registry/integrate, single-instance IPC, `--convert-to`, Windows installer/zip/pdfium/migration/uninstall, CI/docs/perf, **полный отказ от WebView2/Tauri (удаление `desktop/`, перевод release workflow, чистка CORS/тестов/документации, проверка импортов/процессов)** are mapped to Tasks 1–13.
- Calls made in self-review: `SourceInfo` pure metadata + `probe_source` so GUI never calls PDFium on UI thread; worker uses `SavePlan`/`WorkerPage` paths instead of PageSet; `page_text`/render bboxes in final displayed coordinates; image export `ExportScale::{Original, Dpi}`; hidden CLI is `parse --json-out --progress-json`; viewer conversion defaults to `docx_mode="flow"`; context menu single-select (v1) with 9 extensions × 5 verbs × 3 registry values = 135 entries; `--convert-to` without a running GUI opens the main window with a conversion modal; PDFium DLL pinned by SHA-256; installer imports/removes registry via `integrate`; uninstaller removes `%LOCALAPPDATA%\Page2Bit` and leaves `%LOCALAPPDATA%\PdfToAll`; Tauri/WebView2 shell removal is an explicit final task after v1 acceptance (not before, so old release path keeps working until Page2Bit is proven).
- Out of v1: Linux/macOS packaging and UniDoc Unix pack, full Office viewing/editing, annotations/forms/signatures, searchable-PDF OCR embedding, OCR char-level canvas selection/overlay, MSI (NSIS required; optional later), multi-select context-menu conversion.
