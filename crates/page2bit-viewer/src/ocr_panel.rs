//! Right-hand collapsible «Текст» panel: OCR plain text of the current page,
//! OCR text search, copy and cached MD/DOCX/XLSX/PPTX export.

use egui::{Button, RichText, ScrollArea, TextEdit, TextStyle, Ui};
use page2bit_core::page_set::page_plain_text;
use page2bit_viewer::jobs::TargetFormat;
use page2bit_viewer::ocr::search_ocr_text;

use crate::tab::DocumentTab;

pub enum TextPanelAction {
    CopyText(String),
    Export {
        indices: Vec<usize>,
        format: TargetFormat,
    },
    Recognize,
    GotoPage(usize),
}

/// Render the text panel for `tab`. Search hits and export buttons use the
/// cached OCR results in `tab.session`.
pub fn render_text_panel(ui: &mut Ui, tab: &mut DocumentTab, actions: &mut Vec<TextPanelAction>) {
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.strong("Текст");
        if ui
            .button("Распознать")
            .on_hover_text("Распознать выбранные страницы или текущую страницу (UniDoc)")
            .clicked()
        {
            actions.push(TextPanelAction::Recognize);
        }
    });
    ui.separator();
    let count = tab.session.page_count();
    if count == 0 {
        ui.label("Нет страниц");
        return;
    }
    let current = tab.view.current_page.min(count - 1);
    let Some(page_ref) = tab.session.pages().get(current).copied() else {
        return;
    };
    let text = tab
        .session
        .ocr_page(page_ref.id)
        .map(|page| page_plain_text(page));
    let selected: Vec<usize> = tab
        .selection
        .selected()
        .iter()
        .copied()
        .filter(|&index| index < count)
        .collect();
    let selected_all_recognized = !selected.is_empty()
        && selected
            .iter()
            .all(|&index| tab.session.ocr_for_page_index(index).is_some());
    let export_indices: Option<Vec<usize>> = if selected_all_recognized {
        Some(selected.clone())
    } else if tab.session.ocr_for_page_index(current).is_some() {
        Some(vec![current])
    } else {
        None
    };

    ui.horizontal_wrapped(|ui| {
        let can_copy = text.as_deref().is_some_and(|text| !text.is_empty());
        if ui
            .add_enabled(can_copy, Button::new("Копировать"))
            .on_hover_text("Скопировать текст OCR текущей страницы")
            .clicked()
        {
            if let Some(text) = &text {
                actions.push(TextPanelAction::CopyText(text.clone()));
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("Экспорт:");
        for format in TargetFormat::ALL {
            let enabled = export_indices.is_some();
            if ui
                .add_enabled(enabled, Button::new(format.label()))
                .on_hover_text(match &export_indices {
                    Some(indices) if indices.len() > 1 => {
                        "Экспортировать выбранные распознанные страницы"
                    }
                    Some(_) => "Экспортировать распознанную страницу",
                    None => "Нужен OCR: распознайте страницу или выбранные страницы",
                })
                .clicked()
            {
                if let Some(indices) = &export_indices {
                    actions.push(TextPanelAction::Export {
                        indices: indices.clone(),
                        format,
                    });
                }
            }
        }
    });
    ui.separator();
    ui.label("Поиск по распознанному тексту:");
    ui.add(
        TextEdit::singleline(&mut tab.ocr_query)
            .id_salt(("page2bit-ocr-search", tab.id))
            .hint_text("Слово или фраза…")
            .desired_width(f32::INFINITY),
    );
    let query = tab.ocr_query.trim().to_string();
    if !query.is_empty() {
        let hits = search_ocr_text(&tab.session, &query);
        if hits.is_empty() {
            ui.label(RichText::new("Совпадений нет").weak());
        } else {
            ScrollArea::vertical()
                .id_salt(("page2bit-ocr-hits", tab.id))
                .max_height(150.0)
                .show(ui, |ui| {
                    for hit in hits {
                        let label = format!("стр. {}: {}", hit.page_index + 1, hit.snippet);
                        if ui
                            .selectable_label(hit.page_index == current, label)
                            .on_hover_text("Перейти к странице")
                            .clicked()
                        {
                            actions.push(TextPanelAction::GotoPage(hit.page_index));
                        }
                    }
                });
        }
    }
    ui.separator();
    ui.label(format!("Страница {}", current + 1));
    match &text {
        Some(text) if !text.trim().is_empty() => {
            let mut display = text.clone();
            let height = (ui.available_height() - 8.0).max(80.0);
            ScrollArea::vertical()
                .id_salt(("page2bit-ocr-text", tab.id))
                .max_height(height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut display)
                            .id_salt(("page2bit-ocr-text-edit", tab.id))
                            .font(TextStyle::Monospace)
                            .desired_width(f32::INFINITY),
                    );
                });
        }
        Some(_) => {
            ui.label("На этой странице нет распознанного текста.");
        }
        None => {
            ui.label("Страница не распознана. Нажмите «Распознать», чтобы извлечь текст (UniDoc).");
        }
    }
}
