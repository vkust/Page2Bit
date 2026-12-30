//! eframe application: tabs, toolbar, continuous page canvas, status bar,
//! error dialog and worker event handling.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use eframe::CreationContext;
use egui::{
    Align2, Button, Color32, ColorImage, Context, DragValue, FontId, Frame, Key, Label, Layout,
    Modal, Rect, RichText, ScrollArea, Sense, Stroke, ThemePreference, Ui, Vec2,
};
use page2bit_core::page_set::SourceInfo;
use page2bit_core::pdf_view::RenderedPage;
use page2bit_viewer::cache::CacheKey;
use page2bit_viewer::view::{
    clamp_zoom, current_page_at, effective_rotation, fit_zoom, page_layout, visible_page_range,
    FitMode, PIXELS_PER_POINT,
};
use page2bit_viewer::worker::{
    rerender_allowed, PdfWorker, WorkerCommand, WorkerEvent, WorkerPage,
};

use crate::tab::{base_sizes_and_rotations, page_scale_q, worker_page_for, DocumentTab};

const STATUS_BAR_HEIGHT: f32 = 26.0;
const EMPTY_STATE_ICON_SIZE: f32 = 18.0;

pub struct Page2BitApp {
    worker: PdfWorker,
    tabs: Vec<DocumentTab>,
    active: usize,
    next_request_id: u64,
    next_tab_id: u64,
    /// In-flight probe requests: request id -> tab id.
    pending_probes: HashMap<u64, u64>,
    /// In-flight page renders: request id -> tab id.
    pending_renders: HashMap<u64, u64>,
    error_dialog: Option<String>,
    last_error: Option<String>,
    theme: ThemePreference,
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
}

#[derive(Clone)]
struct ToolbarInfo {
    zoom: f32,
    fit: FitMode,
    current_page: usize,
    page_count: usize,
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
    last_error: Option<String>,
}

struct CanvasEnv<'a> {
    worker: &'a PdfWorker,
    pending_renders: &'a mut HashMap<u64, u64>,
    next_request_id: &'a mut u64,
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
            pending_renders: HashMap::new(),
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
            .add_filter(
                "PDF и изображения",
                &[
                    "pdf", "png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "gif",
                ],
            )
            .add_filter("PDF", &["pdf"])
            .add_filter(
                "Изображения",
                &["png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "gif"],
            )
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
        self.pending_renders.retain(|_, id| *id != tab_id);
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
            Action::CloseTab(index) => self.close_tab(index),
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
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    if tab.session.page_count() > 0 {
                        let current = tab.view.current_page;
                        tab.view.view_rotation = (tab.view.view_rotation + delta).rem_euclid(360);
                        tab.page_goto = Some(current);
                        tab.invalidate();
                    }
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
        }
    }

    fn show_error(&mut self, message: String) {
        self.last_error = Some(message.clone());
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
                WorkerEvent::ThumbnailRendered { .. }
                | WorkerEvent::TextExtracted { .. }
                | WorkerEvent::RegionRendered { .. }
                | WorkerEvent::PdfWritten { .. } => {}
            }
        }
    }

    fn on_source_probed(
        &mut self,
        request_id: u64,
        path: PathBuf,
        result: Result<SourceInfo, String>,
    ) {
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

    fn handle_dropped_files(&mut self, ctx: &Context) {
        let paths: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .filter(|path| !path.as_os_str().is_empty())
                .collect()
        });
        for path in paths {
            self.open_path(path);
        }
    }

    fn handle_hotkeys(&mut self, ctx: &Context) {
        if self.error_dialog.is_some() || ctx.egui_wants_keyboard_input() {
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
            }
        });
        if keys.open {
            self.open_dialog();
        }
        if keys.close && !self.tabs.is_empty() {
            self.close_tab(self.active);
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
    }

    fn toolbar_info(&self) -> Option<ToolbarInfo> {
        let tab = self.tabs.get(self.active)?;
        Some(ToolbarInfo {
            zoom: tab.view.zoom,
            fit: tab.view.fit,
            current_page: tab.view.current_page,
            page_count: tab.session.page_count(),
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
            || !self.pending_renders.is_empty()
            || self
                .tabs
                .iter()
                .any(|tab| tab.loading_probe.is_some() || !tab.pending.is_empty())
    }

    fn show_error_dialog(&mut self, ctx: &Context) {
        let Some(message) = self.error_dialog.clone() else {
            return;
        };
        let modal = Modal::new(egui::Id::unique("page2bit-error-modal")).show(ctx, |ui| {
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
}

impl eframe::App for Page2BitApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.update_ui(ui);
    }
}

impl Page2BitApp {
    fn update_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.handle_events(&ctx);
        self.handle_dropped_files(&ctx);
        self.handle_hotkeys(&ctx);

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

        let active = self.active;
        let tabs = &mut self.tabs;
        let worker = &self.worker;
        let pending_renders = &mut self.pending_renders;
        let next_request_id = &mut self.next_request_id;
        let last_error = self.last_error.clone();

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
                                next_request_id: &mut *next_request_id,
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

        if self.busy() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }
}

fn render_toolbar(ui: &mut Ui, info: Option<&ToolbarInfo>, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        if ui
            .button("Открыть")
            .on_hover_text("Открыть PDF или изображения (Ctrl+O)")
            .clicked()
        {
            actions.push(Action::OpenDialog);
        }
        let save = ui.add_enabled(false, Button::new("Сохранить"));
        save.on_disabled_hover_text("Сохранение станет доступно после организации страниц");
        ui.separator();

        let has_doc = info.map(|i| i.page_count > 0).unwrap_or(false);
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
        layout: stored_layout,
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
    let mut scroll_to: Option<f32> = None;
    let mut goto_target: Option<usize> = None;
    if let Some(target) = page_goto.take() {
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
        let viewport_height = viewport.height().max(1.0);
        let range = visible_page_range(&layout, scroll_y, viewport_height);
        view.scroll_y = scroll_y;
        view.current_page = current_page_at(&layout, scroll_y, viewport_height);
        let canvas_height = layout.total_height.max(viewport_height);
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
        for index in range {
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
                continue;
            }
            if failed.contains(&key) {
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "Не удалось отобразить страницу",
                    FontId::proportional(16.0),
                    Color32::from_rgb(190, 70, 70),
                );
                continue;
            }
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
    });
    let actual_offset = output.state.clamped_offset().y;
    view.scroll_y = actual_offset;
    view.current_page =
        goto_target.unwrap_or_else(|| current_page_at(&layout, actual_offset, available_h));
    *stored_layout = layout;
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use egui::{Context, Pos2, RawInput, Rect, Vec2};

    use super::*;

    fn frame(app: &mut Page2BitApp, ctx: &Context) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
            max_texture_side: Some(8192),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| app.update_ui(ui));
        // Headless frames have no renderer to consume texture uploads.
        output.textures_delta.clear();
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

    #[test]
    fn opens_image_renders_visible_page_and_recovers_from_corrupt_file() {
        let temp = tempfile::tempdir().unwrap();
        let png_path = temp.path().join("page.png");
        image::RgbaImage::from_pixel(64, 48, image::Rgba([30, 90, 200, 255]))
            .save(&png_path)
            .unwrap();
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
}
