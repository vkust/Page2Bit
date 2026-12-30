//! Layout-faithful DOCX renderer ported from `render/docx_layout.py`.
#![allow(clippy::needless_range_loop)]

use super::common::*;
use super::metrics::{
    fit_cell_font_size, fit_line_spacing, line_stretch_amount, measure_word_width,
};
use super::package::{anchored_picture_run_xml, CoreProps, DocxBuilder, SectionProps, StyleConfig};
use crate::model::{
    cell_visual_lines, is_visual_line_break, sanitize_text, Block, Document, Page, Table,
    TableCell, TextLine, TextRun,
};

const SHAPETYPE: &str = concat!(
    r#"<v:shapetype id="_x0000_t202" coordsize="21600,21600" o:spt="202" "#,
    r#"path="m,l,21600r21600,l21600,xe">"#,
    r#"<v:stroke joinstyle="miter"/><v:path gradientshapeok="t" o:connecttype="rect"/>"#,
    "</v:shapetype>"
);

/// `_run_xml` from docx_layout.py.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_xml(
    text: &str,
    font: &str,
    size: f64,
    bold: bool,
    italic: bool,
    underline: bool,
    color: &str,
    char_spacing: i64,
    rise: f64,
) -> String {
    let text = sanitize_text(text);
    if text.is_empty() {
        return String::new();
    }
    let mut props = String::new();
    if !font.is_empty() {
        let family = escape_attr(font);
        props.push_str(&format!(
            r#"<w:rFonts w:ascii="{family}" w:hAnsi="{family}" w:cs="{family}" w:eastAsia="{family}"/>"#
        ));
    }
    if bold {
        props.push_str("<w:b/><w:bCs/>");
    }
    if italic {
        props.push_str("<w:i/><w:iCs/>");
    }
    if !color.is_empty() {
        props.push_str(&format!(
            r#"<w:color w:val="{}"/>"#,
            hex_color(color, "000000")
        ));
    }
    if char_spacing != 0 {
        props.push_str(&format!(r#"<w:spacing w:val="{char_spacing}"/>"#));
    }
    if rise.abs() > 0.05 {
        props.push_str(&format!(
            r#"<w:position w:val="{}"/>"#,
            round_int(rise * 2.0)
        ));
    }
    let sz = round_int(size.max(1.0) * 2.0).max(2);
    props.push_str(&format!(r#"<w:sz w:val="{sz}"/><w:szCs w:val="{sz}"/>"#));
    if underline {
        props.push_str(r#"<w:u w:val="single"/>"#);
    }
    format!(
        r#"<w:r><w:rPr>{props}</w:rPr><w:t xml:space="preserve">{}</w:t></w:r>"#,
        escape_text(&text)
    )
}

/// `_styled_runs_xml` options.
pub(crate) struct StyledDefaults<'a> {
    pub fallback_text: &'a str,
    pub fallback_font: &'a str,
    pub fallback_size: f64,
    pub fallback_bold: bool,
    pub fallback_italic: bool,
    pub fallback_color: &'a str,
    pub char_spacing: i64,
}

impl<'a> StyledDefaults<'a> {
    pub fn new(
        fallback_text: &'a str,
        fallback_font: &'a str,
        fallback_size: f64,
        fallback_color: &'a str,
    ) -> Self {
        Self {
            fallback_text,
            fallback_font,
            fallback_size,
            fallback_bold: false,
            fallback_italic: false,
            fallback_color,
            char_spacing: 0,
        }
    }
}

/// `_styled_runs_xml` from docx_layout.py.
pub(crate) fn styled_runs_xml(runs: &[TextRun], defaults: &StyledDefaults<'_>) -> String {
    if runs.is_empty() {
        return run_xml(
            defaults.fallback_text,
            defaults.fallback_font,
            defaults.fallback_size,
            defaults.fallback_bold,
            defaults.fallback_italic,
            false,
            defaults.fallback_color,
            defaults.char_spacing,
            0.0,
        );
    }
    let mut pieces = String::new();
    for run in runs {
        if is_visual_line_break(run) {
            pieces.push_str("<w:r><w:br/></w:r>");
            continue;
        }
        let text = run.text.as_str();
        if text.contains('\n') || text.contains('\r') {
            let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            for (part_index, part) in normalized.split('\n').enumerate() {
                if part_index > 0 {
                    pieces.push_str("<w:r><w:br/></w:r>");
                }
                if !part.is_empty() {
                    pieces.push_str(&run_xml(
                        part,
                        or_str(&run.font_name, defaults.fallback_font),
                        or_num(run.font_size, defaults.fallback_size),
                        run.bold,
                        run.italic,
                        run.underline,
                        or_str(&run.color, defaults.fallback_color),
                        defaults.char_spacing,
                        run.rise,
                    ));
                }
            }
            continue;
        }
        pieces.push_str(&run_xml(
            text,
            or_str(&run.font_name, defaults.fallback_font),
            or_num(run.font_size, defaults.fallback_size),
            run.bold,
            run.italic,
            run.underline,
            or_str(&run.color, defaults.fallback_color),
            defaults.char_spacing,
            run.rise,
        ));
    }
    pieces
}

/// `_line_run_xml` from docx_layout.py.
pub(crate) fn line_run_xml(
    line: &TextLine,
    block: &Block,
    default_font: &str,
    body_size: f64,
    char_spacing: i64,
) -> String {
    let defaults = StyledDefaults {
        fallback_text: &line.text,
        fallback_font: or_str3(&line.font_name, &block.font_name, default_font),
        fallback_size: if line.font_size != 0.0 {
            line.font_size
        } else if block.font_size != 0.0 {
            block.font_size
        } else {
            body_size
        },
        fallback_bold: line.bold || block.bold,
        fallback_italic: line.italic || block.italic,
        fallback_color: or_str(&line.color, &block.color),
        char_spacing,
    };
    styled_runs_xml(&line.runs, &defaults)
}

#[derive(Clone, Debug)]
struct ParaOptions<'a> {
    align: &'a str,
    line_height: f64,
    line_rule: &'a str,
    space_before: f64,
    space_after: f64,
    left_indent: f64,
    right_indent: f64,
    first_line_indent: f64,
    tab_stop: f64,
    tab_stops: Vec<(f64, &'a str)>,
    text_direction: &'a str,
}

impl<'a> Default for ParaOptions<'a> {
    fn default() -> Self {
        Self {
            align: "left",
            line_height: 0.0,
            line_rule: "exact",
            space_before: 0.0,
            space_after: 0.0,
            left_indent: 0.0,
            right_indent: 0.0,
            first_line_indent: 0.0,
            tab_stop: 0.0,
            tab_stops: Vec::new(),
            text_direction: "",
        }
    }
}

/// `_paragraph_xml` from docx_layout.py.
fn paragraph_xml(runs_xml: &str, opts: &ParaOptions<'_>) -> String {
    let jc = match opts.align {
        "center" => "center",
        "right" => "right",
        "justify" => "both",
        _ => "left",
    };
    let mut spacing = String::new();
    if opts.space_before > 0.0 {
        spacing.push_str(&format!(r#"w:before="{}" "#, twips(opts.space_before)));
    } else {
        spacing.push_str(r#"w:before="0" "#);
    }
    spacing.push_str(&format!(r#"w:after="{}""#, twips(opts.space_after)));
    if opts.line_height > 0.0 {
        spacing.push_str(&format!(
            r#" w:line="{}" w:lineRule="{}""#,
            twips(opts.line_height).max(1),
            opts.line_rule
        ));
    }
    let mut stops: Vec<(f64, &str)> = opts.tab_stops.clone();
    if opts.tab_stop > 0.0 {
        stops.push((opts.tab_stop, "left"));
    }
    let tabs_xml = if stops.is_empty() {
        String::new()
    } else {
        let mut tabs = String::from("<w:tabs>");
        for (position, kind) in &stops {
            tabs.push_str(&format!(
                r#"<w:tab w:val="{kind}" w:pos="{}"/>"#,
                twips(*position)
            ));
        }
        tabs.push_str("</w:tabs>");
        tabs
    };
    let text_dir = if opts.text_direction.is_empty() {
        String::new()
    } else {
        format!(r#"<w:textDirection w:val="{}"/>"#, opts.text_direction)
    };
    let ppr = format!(
        r#"<w:pPr><w:snapToGrid w:val="0"/>{tabs_xml}<w:spacing {spacing}/><w:ind w:left="{}" w:right="{}" w:firstLine="{}"/><w:contextualSpacing w:val="0"/><w:jc w:val="{jc}"/>{text_dir}</w:pPr>"#,
        twips(opts.left_indent),
        twips(opts.right_indent),
        twips(opts.first_line_indent)
    );
    format!("<w:p>{ppr}{runs_xml}</w:p>")
}

/// `_textbox_run_xml` from docx_layout.py.
#[allow(clippy::too_many_arguments)]
fn textbox_run_xml(
    shape_id: i32,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    paragraphs_xml: &str,
    fill: &str,
    z_index: i32,
    rotation: f64,
    include_shapetype: bool,
) -> String {
    let width = width.max(1.0);
    let height = height.max(1.0);
    let rotation_css = if rotation != 0.0 {
        format!("rotation:{rotation:.0};")
    } else {
        String::new()
    };
    let style = format!(
        "position:absolute;margin-left:{x:.2}pt;margin-top:{y:.2}pt;width:{width:.2}pt;height:{height:.2}pt;z-index:{z_index};{rotation_css}mso-wrap-style:none;mso-position-horizontal-relative:page;mso-position-vertical-relative:page;mso-fit-shape-to-text:f"
    );
    let fill_attrs = if !fill.is_empty() {
        format!(r##"fillcolor="#{}" filled="t""##, hex_color(fill, "000000"))
    } else {
        r#"filled="f""#.to_string()
    };
    let shape = format!(
        r##"<v:shape id="PdfToAllTextBox{shape_id}" o:spid="_x0000_s{}" type="#_x0000_t202" style="{style}" {fill_attrs} stroked="f"><v:textbox inset="0,0,0,0"><w:txbxContent>{paragraphs_xml}</w:txbxContent></v:textbox><w10:wrap type="none"/></v:shape>"##,
        1024 + shape_id
    );
    let inner = if include_shapetype {
        format!("{SHAPETYPE}{shape}")
    } else {
        shape
    };
    format!("<w:r {XML_NS}><w:pict>{inner}</w:pict></w:r>")
}

fn display_text(block: &Block) -> String {
    let text = sanitize_text(&block.text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if block.kind == "bullet" {
        let raw_marker = if block.marker.is_empty() {
            "•"
        } else {
            block.marker.as_str()
        };
        let marker = {
            let cleaned = sanitize_text(raw_marker).trim().to_string();
            if cleaned.is_empty() {
                "•".to_string()
            } else {
                cleaned
            }
        };
        if !text.is_empty() && !text.starts_with(&marker) {
            return format!("{marker} {text}").trim().to_string();
        }
        if text.is_empty() {
            return marker;
        }
    }
    text
}

/// `_bullet_marker_shape` from docx_layout.py.
fn bullet_marker_shape(block: &Block) -> Option<(f64, f64, f64, f64)> {
    if block.kind != "bullet" || block.marker_bbox.is_none() || block.marker_body_bbox.is_none() {
        return None;
    }
    if block.marker != "\u{25cf}" && block.marker != "\u{2022}" {
        return None;
    }
    let font = block.marker_font.to_lowercase();
    if !font.contains("dingbat") && !font.contains("symbol") {
        return None;
    }
    let size = if block.marker_size != 0.0 {
        block.marker_size
    } else {
        12.0
    };
    let x0 = block.marker_bbox?[0];
    let top = block.marker_bbox?[1];
    let diameter = 0.722 * size;
    Some((x0 + 0.053 * size, top + 0.274 * size, diameter, diameter))
}

/// `_bullet_marker_xml` from docx_layout.py.
fn bullet_marker_xml(block: &Block, shape_id: i32) -> String {
    let Some((x, y, width, height)) = bullet_marker_shape(block) else {
        return String::new();
    };
    let style = format!(
        "position:absolute;margin-left:{x:.2}pt;margin-top:{y:.2}pt;width:{width:.2}pt;height:{height:.2}pt;z-index:50;mso-wrap-style:none;mso-position-horizontal-relative:page;mso-position-vertical-relative:page"
    );
    format!(
        r##"<w:r {XML_NS}><w:pict><v:oval id="PdfToAllBullet{shape_id}" o:spid="_x0000_s{}" style="{style}" filled="t" fillcolor="#000000" stroked="f"/></w:pict></w:r>"##,
        4096 + shape_id
    )
}

/// `_strip_marker_from_line` from docx_layout.py.
fn strip_marker_from_line(line: &TextLine, block: &Block) -> TextLine {
    let raw_marker = if block.marker.is_empty() {
        "\u{25cf}"
    } else {
        block.marker.as_str()
    };
    let mut marker = sanitize_text(raw_marker).trim().to_string();
    if marker.is_empty() {
        marker = "\u{25cf}".to_string();
    }
    let mut runs: Vec<TextRun> = Vec::new();
    let mut removed = false;
    for run in &line.runs {
        let mut text = run.text.clone();
        if !removed {
            let stripped = text.trim_start().to_string();
            if stripped.starts_with(&marker) {
                removed = true;
                let rest: String = stripped.chars().skip(char_len(&marker)).collect();
                text = rest.trim_start().to_string();
            } else if stripped.is_empty() {
                continue;
            }
        }
        if text.is_empty() {
            continue;
        }
        runs.push(TextRun {
            text,
            font_name: run.font_name.clone(),
            font_size: run.font_size,
            bold: run.bold,
            italic: run.italic,
            underline: run.underline,
            color: run.color.clone(),
            rise: 0.0,
        });
    }
    let body_text = {
        let joined: String = runs.iter().map(|run| run.text.as_str()).collect();
        let trimmed = joined.trim().to_string();
        if trimmed.is_empty() {
            sanitize_text(&block.text)
        } else {
            trimmed
        }
    };
    TextLine {
        text: body_text,
        bbox: block.marker_body_bbox.unwrap_or(line.bbox),
        font_size: line.font_size,
        font_name: line.font_name.clone(),
        bold: line.bold,
        italic: line.italic,
        color: line.color.clone(),
        runs,
        ..TextLine::default()
    }
}

/// `_toc_line_runs_xml` from docx_layout.py.
fn toc_line_runs_xml(
    line: &TextLine,
    block: &Block,
    default_font: &str,
    body_size: f64,
    split: &(Vec<TextRun>, TextRun),
    char_spacing: i64,
) -> String {
    let (kept, number_run) = split;
    let fallback_font = or_str3(&line.font_name, &block.font_name, default_font);
    let fallback_size = if line.font_size != 0.0 {
        line.font_size
    } else if block.font_size != 0.0 {
        block.font_size
    } else {
        body_size
    };
    let fallback_color = or_str(&line.color, &block.color);
    let text_xml = styled_runs_xml(
        kept,
        &StyledDefaults {
            fallback_text: &line.text,
            fallback_font,
            fallback_size,
            fallback_bold: false,
            fallback_italic: false,
            fallback_color,
            char_spacing,
        },
    );
    let number_xml = styled_runs_xml(
        std::slice::from_ref(number_run),
        &StyledDefaults {
            fallback_text: &number_run.text,
            fallback_font,
            fallback_size,
            fallback_bold: false,
            fallback_italic: false,
            fallback_color,
            char_spacing,
        },
    );
    format!("{text_xml}<w:r {XML_NS}><w:tab/></w:r>{number_xml}")
}

/// `_block_textbox_xml` from docx_layout.py; returns only the XML.
pub(crate) fn block_textbox_xml(
    block: &Block,
    page_width: f64,
    body_size: f64,
    default_font: &str,
    shape_id: i32,
    include_shapetype: bool,
) -> Option<String> {
    let x0 = block.bbox[0];
    let mut top = block.bbox[1];
    let x1 = block.bbox[2];
    let mut bottom = block.bbox[3];
    let marker_shape = bullet_marker_shape(block);
    let marker_tab = marker_shape.is_none()
        && block.kind == "bullet"
        && block.marker_bbox.is_some()
        && block.marker_body_bbox.is_some();
    let mut text_lines: Vec<TextLine> = block
        .lines
        .iter()
        .filter(|line| !line.text.trim().is_empty())
        .cloned()
        .collect();
    if marker_shape.is_some() && !text_lines.is_empty() {
        let stripped = strip_marker_from_line(&text_lines[0], block);
        text_lines[0] = stripped;
    }
    if !text_lines.is_empty() && block.rotation.abs() >= 1.0 {
        let line = &text_lines[0];
        let bx0 = block.bbox[0];
        let btop = block.bbox[1];
        let bx1 = block.bbox[2];
        let bbottom = block.bbox[3];
        if bx1 > bx0 && bbottom > btop {
            let angle = block.rotation.rem_euclid(360.0);
            let length = bbottom - btop;
            let thickness = bx1 - bx0;
            let mut size = line.font_size;
            if size == 0.0 {
                size = block.font_size;
            }
            if size == 0.0 {
                size = body_size;
            }
            let runs_xml = line_run_xml(line, block, default_font, body_size, 0);
            let direction = if angle == 90.0 {
                "btLr"
            } else if angle == 270.0 {
                "tbRl"
            } else {
                "lrTb"
            };
            let para = paragraph_xml(
                &runs_xml,
                &ParaOptions {
                    align: "left",
                    line_height: thickness.max(size * 1.02),
                    line_rule: "exact",
                    space_before: 0.0,
                    text_direction: direction,
                    ..ParaOptions::default()
                },
            );
            let xml = textbox_run_xml(
                shape_id,
                bx0,
                btop,
                thickness,
                length,
                &para,
                &block.background,
                100 + shape_id,
                block.rotation,
                include_shapetype,
            );
            return Some(xml);
        }
    }
    let mut body_size_local = body_size;
    if !text_lines.is_empty() {
        let lines = text_lines;
        let first_top = lines
            .iter()
            .map(|line| line.bbox[1])
            .fold(f64::INFINITY, f64::min);
        let last_bottom = lines
            .iter()
            .map(|line| line.bbox[3])
            .fold(f64::NEG_INFINITY, f64::max);
        let left = lines
            .iter()
            .map(|line| line.bbox[0])
            .fold(f64::INFINITY, f64::min);
        let right = lines
            .iter()
            .map(|line| line.bbox[2])
            .fold(f64::NEG_INFINITY, f64::max);
        if bottom <= top {
            top = first_top;
            bottom = last_bottom;
        }
        let baseline_values: Vec<Option<f64>> = lines
            .iter()
            .map(|line| {
                if line.baseline != 0.0 {
                    Some(line.baseline)
                } else {
                    None
                }
            })
            .collect();
        let all_baselines = baseline_values
            .iter()
            .all(|value| value.is_some_and(|v| v > 0.0));
        let toc_block = toc_leader_regex().is_match(&block.text);
        let (box_x, mut box_y) = if marker_shape.is_some() {
            (left, first_top)
        } else {
            (
                if x1 > x0 { x0.min(left) } else { left },
                top.min(first_top),
            )
        };
        let natural_w = (right - box_x).max(1.0);
        let box_w = (page_width - box_x + 12.0).max(natural_w * 1.18 + 12.0);
        let last_line_size = lines.last().map(|line| line.font_size).unwrap_or(0.0);
        let mut box_h = (bottom - box_y).max(last_bottom - box_y + last_line_size * 0.35);
        let mut paragraphs: Vec<String> = Vec::new();
        let mut prev_top = box_y;
        let mut prev_height = 0.0_f64;

        if toc_block && marker_shape.is_none() && all_baselines && lines.len() >= 2 {
            let base_left = lines[1..]
                .iter()
                .map(|line| line.bbox[0])
                .fold(f64::INFINITY, f64::min);
            let cont_ok = lines[1..]
                .iter()
                .all(|line| (line.bbox[0] - base_left).abs() <= 2.0);
            let baseline_pitches: Vec<f64> = (1..lines.len())
                .map(|i| {
                    baseline_values[i].expect("checked") - baseline_values[i - 1].expect("checked")
                })
                .collect();
            if cont_ok && baseline_pitches.iter().all(|pitch| *pitch > 0.5) {
                let pitch = median(&baseline_pitches);
                let right_edge = median(
                    &lines[..lines.len() - 1]
                        .iter()
                        .map(|line| line.bbox[2])
                        .collect::<Vec<_>>(),
                );
                let splits: Vec<Option<(Vec<TextRun>, TextRun)>> = lines
                    .iter()
                    .map(|line| split_trailing_number_runs(line, block))
                    .collect();
                let mut joined = String::new();
                let mut tab_positions: Vec<f64> = Vec::new();
                for (index, line) in lines.iter().enumerate() {
                    if index > 0 {
                        joined.push_str("<w:br/>");
                    }
                    if let Some(split) = &splits[index] {
                        tab_positions.push((line.bbox[2] - box_x).max(1.0));
                        joined.push_str(&toc_line_runs_xml(
                            line,
                            block,
                            default_font,
                            body_size_local,
                            split,
                            0,
                        ));
                    } else {
                        joined.push_str(&line_run_xml(
                            line,
                            block,
                            default_font,
                            body_size_local,
                            0,
                        ));
                    }
                }
                let left_indent = (base_left - box_x).max(0.0);
                let first_indent = lines[0].bbox[0] - base_left;
                let right_indent = (box_x + page_width - (right_edge + 0.4)).max(0.0);
                let text_y = baseline_values[0].expect("checked") - word_baseline_offset(pitch);
                let tab_stops = if tab_positions.is_empty() {
                    Vec::new()
                } else {
                    vec![(median(&tab_positions), "right")]
                };
                let last_size = lines
                    .last()
                    .map(|line| {
                        if line.font_size != 0.0 {
                            line.font_size
                        } else if block.font_size != 0.0 {
                            block.font_size
                        } else {
                            body_size_local
                        }
                    })
                    .unwrap_or(body_size_local);
                box_h = (bottom - text_y)
                    .max(
                        baseline_values.last().copied().flatten().expect("checked")
                            + last_size * 0.5
                            - text_y,
                    )
                    .max(lines.len() as f64 * pitch);
                let paragraph = paragraph_xml(
                    &joined,
                    &ParaOptions {
                        align: "justify",
                        line_height: pitch,
                        line_rule: "exact",
                        space_before: 0.0,
                        left_indent,
                        right_indent,
                        first_line_indent: first_indent,
                        tab_stops,
                        ..ParaOptions::default()
                    },
                );
                let box_w = box_w.max(1.0);
                let box_h = box_h.max(1.0);
                let xml = textbox_run_xml(
                    shape_id,
                    box_x,
                    text_y,
                    box_w,
                    box_h,
                    &paragraph,
                    &block.background,
                    100 + shape_id,
                    block.rotation,
                    include_shapetype,
                );
                return Some(xml);
            }
        }

        let justified = block.align == "justify";
        if justified && lines.len() >= 2 && marker_shape.is_none() {
            let base_left = lines[1..]
                .iter()
                .map(|line| line.bbox[0])
                .fold(f64::INFINITY, f64::min);
            let cont_ok = lines[1..]
                .iter()
                .all(|line| (line.bbox[0] - base_left).abs() <= 2.0);
            let mut pitches: Vec<f64> = (1..lines.len())
                .map(|i| lines[i].bbox[1] - lines[i - 1].bbox[1])
                .collect();
            if all_baselines {
                let baseline_pitches: Vec<f64> = (1..lines.len())
                    .map(|i| {
                        baseline_values[i].expect("checked")
                            - baseline_values[i - 1].expect("checked")
                    })
                    .collect();
                if baseline_pitches.iter().any(|pitch| *pitch > 0.5) {
                    pitches = baseline_pitches;
                }
            }
            if cont_ok && pitches.iter().all(|pitch| *pitch > 0.5) {
                let pitch = median(&pitches);
                let right_edge = if lines.len() > 1 {
                    median(
                        &lines[..lines.len() - 1]
                            .iter()
                            .map(|line| line.bbox[2])
                            .collect::<Vec<_>>(),
                    )
                } else {
                    lines.last().map(|line| line.bbox[2]).unwrap_or(0.0)
                };
                let mut joined = String::new();
                let mut tab_stops: Vec<(f64, &str)> = Vec::new();
                for (index, line) in lines.iter().enumerate() {
                    if index > 0 {
                        joined.push_str("<w:br/>");
                    }
                    let mut char_spacing = 0i64;
                    let bullet_split = if index == 0 && block.kind == "bullet" {
                        split_bullet_runs(line, block, default_font, body_size_local)
                    } else {
                        None
                    };
                    if let Some((marker_run, body_specs)) = bullet_split {
                        let marker_xml = styled_runs_xml(
                            std::slice::from_ref(&marker_run),
                            &StyledDefaults::new(
                                &marker_run.text,
                                if marker_run.font_name.is_empty() {
                                    default_font
                                } else {
                                    &marker_run.font_name
                                },
                                if marker_run.font_size != 0.0 {
                                    marker_run.font_size
                                } else {
                                    body_size_local
                                },
                                &marker_run.color,
                            ),
                        );
                        let body_text: String =
                            body_specs.iter().map(|run| run.text.as_str()).collect();
                        let body_target = line.bbox[2] - line.marker_body_x;
                        let body_font =
                            or_str3(&line.font_name, &block.font_name, default_font).to_string();
                        let body_size_var = if line.font_size != 0.0 {
                            line.font_size
                        } else if block.font_size != 0.0 {
                            block.font_size
                        } else {
                            body_size_local
                        };
                        let body_measured = measure_word_width(
                            &body_text,
                            &body_font,
                            body_size_var,
                            line.bold || block.bold,
                            line.italic || block.italic,
                        );
                        let mut body_spacing = 0i64;
                        if let Some(measured) = body_measured {
                            if body_target > 0.0
                                && measured > body_target + 0.05
                                && !body_text.is_empty()
                            {
                                let chars = char_len(&body_text).max(1) as f64;
                                body_spacing = (-80i64).max(
                                    (-1i64)
                                        .min(((body_target - measured) * 20.0 / chars).floor()
                                            as i64),
                                );
                            }
                        }
                        body_size_local = body_size_var;
                        let body_xml = styled_runs_xml(
                            &body_specs,
                            &StyledDefaults {
                                fallback_text: &line.text,
                                fallback_font: &body_font,
                                fallback_size: body_size_var,
                                fallback_bold: false,
                                fallback_italic: false,
                                fallback_color: or_str(&line.color, &block.color),
                                char_spacing: body_spacing,
                            },
                        );
                        joined.push_str(&marker_xml);
                        joined.push_str(&format!("<w:r {XML_NS}><w:tab/></w:r>"));
                        joined.push_str(&body_xml);
                        if line.marker_body_x > box_x {
                            tab_stops.push((line.marker_body_x - box_x, "left"));
                        }
                        continue;
                    }
                    let target_w = right_edge - line.bbox[0];
                    let measured = measure_word_width(
                        &line.text,
                        or_str3(&line.font_name, &block.font_name, default_font),
                        if line.font_size != 0.0 {
                            line.font_size
                        } else if block.font_size != 0.0 {
                            block.font_size
                        } else {
                            body_size_local
                        },
                        line.bold || block.bold,
                        line.italic || block.italic,
                    );
                    if let Some(measured) = measured {
                        if measured > target_w + 0.2 && !line.text.is_empty() {
                            let excess = measured - target_w + 0.25;
                            let chars = char_len(&line.text).max(1) as f64;
                            char_spacing = (-1i64).min((-excess * 20.0 / chars).floor() as i64);
                        }
                    }
                    joined.push_str(&line_run_xml(
                        line,
                        block,
                        default_font,
                        body_size_local,
                        char_spacing,
                    ));
                }
                let left_indent = (base_left - box_x).max(0.0);
                let first_indent = lines[0].bbox[0] - base_left;
                let right_indent = (box_x + page_width - (right_edge + 0.4)).max(0.0);
                let text_y;
                if all_baselines {
                    text_y = baseline_values[0].expect("checked") - word_baseline_offset(pitch);
                    let last_size = lines
                        .last()
                        .map(|line| {
                            if line.font_size != 0.0 {
                                line.font_size
                            } else if block.font_size != 0.0 {
                                block.font_size
                            } else {
                                body_size_local
                            }
                        })
                        .unwrap_or(body_size_local);
                    box_h = (bottom - text_y)
                        .max(
                            baseline_values.last().copied().flatten().expect("checked")
                                + last_size * 0.5
                                - text_y,
                        )
                        .max(lines.len() as f64 * pitch);
                } else {
                    let first_size = if lines[0].font_size != 0.0 {
                        lines[0].font_size
                    } else if block.font_size != 0.0 {
                        block.font_size
                    } else {
                        body_size_local
                    };
                    let base_line_h = (lines[0].bbox[3] - lines[0].bbox[1]).max(first_size * 1.02);
                    let extra_top = (pitch - base_line_h).max(0.0);
                    text_y = box_y - extra_top;
                    box_h = (box_h + extra_top).max(1.0);
                }
                let paragraph = paragraph_xml(
                    &joined,
                    &ParaOptions {
                        align: "justify",
                        line_height: pitch,
                        line_rule: "exact",
                        space_before: 0.0,
                        left_indent,
                        right_indent,
                        first_line_indent: first_indent,
                        tab_stops,
                        ..ParaOptions::default()
                    },
                );
                paragraphs.push(paragraph);
                let box_w = box_w.max(1.0);
                let box_h = box_h.max(1.0);
                let xml = textbox_run_xml(
                    shape_id,
                    box_x,
                    text_y,
                    box_w,
                    box_h,
                    &paragraphs.join(""),
                    &block.background,
                    100 + shape_id,
                    block.rotation,
                    include_shapetype,
                );
                return Some(xml);
            }
        }

        let mut line_heights: Vec<f64> = Vec::new();
        let mut desired_tops: Vec<f64> = Vec::new();
        if all_baselines {
            for (index, line) in lines.iter().enumerate() {
                let mut size = line.font_size;
                if size == 0.0 {
                    size = block.font_size;
                }
                if size == 0.0 {
                    size = body_size_local;
                }
                let mut height = py_round(size * 1.15, 2);
                if index < lines.len() - 1 {
                    let gap = baseline_values[index + 1].expect("checked")
                        - baseline_values[index].expect("checked");
                    if gap > 0.5 {
                        height = height.min((size * 0.95).max(gap - 0.05));
                    }
                }
                line_heights.push(height);
                desired_tops
                    .push(baseline_values[index].expect("checked") - word_baseline_offset(height));
            }
            box_y = desired_tops[0];
            let last_size = lines.last().map(|line| line.font_size).unwrap_or(0.0);
            box_h = (bottom - box_y)
                .max(last_bottom - box_y + last_size * 0.35)
                .max(
                    desired_tops
                        .iter()
                        .zip(line_heights.iter())
                        .map(|(top, height)| top + height)
                        .fold(f64::NEG_INFINITY, f64::max)
                        - box_y
                        + last_size * 0.35,
                );
        }
        for (index, line) in lines.iter().enumerate() {
            let mut size = line.font_size;
            if size == 0.0 {
                size = block.font_size;
            }
            if size == 0.0 {
                size = body_size_local;
            }
            let lx0 = line.bbox[0];
            let ltop = line.bbox[1];
            let lx1 = line.bbox[2];
            let lbottom = line.bbox[3];
            let (line_h, before) = if all_baselines {
                let line_h = line_heights[index];
                let before = if index == 0 {
                    0.0
                } else {
                    (desired_tops[index] - (desired_tops[index - 1] + line_heights[index - 1]))
                        .max(0.0)
                };
                (line_h, before)
            } else {
                let line_h = (lbottom - ltop).max(size * 1.02);
                let before = if index == 0 {
                    (ltop - box_y).max(0.0)
                } else {
                    (ltop - prev_top - prev_height).max(0.0)
                };
                (line_h, before)
            };
            let indent = (lx0 - box_x).max(0.0);
            let mut right_indent = 0.0;
            let mut align = "left";
            if justified && index < lines.len() - 1 {
                align = "justify";
                right_indent = (box_x + page_width - (lx1 + 0.4)).max(0.0);
            }
            let mut char_spacing = 0i64;
            if !(marker_tab && index == 0) {
                char_spacing =
                    fit_line_spacing(line, block, default_font, body_size_local, lx1 - lx0) as i64;
            }
            let mut runs_xml =
                line_run_xml(line, block, default_font, body_size_local, char_spacing);
            let mut tab_stop = 0.0_f64;
            let mut tab_stops: Vec<(f64, &str)> = Vec::new();
            let bullet_split = if index == 0 && block.kind == "bullet" {
                split_bullet_runs(line, block, default_font, body_size_local)
            } else {
                None
            };
            if let Some((marker_run, body_specs)) = bullet_split {
                let marker_xml = styled_runs_xml(
                    std::slice::from_ref(&marker_run),
                    &StyledDefaults::new(
                        &marker_run.text,
                        if marker_run.font_name.is_empty() {
                            default_font
                        } else {
                            &marker_run.font_name
                        },
                        if marker_run.font_size != 0.0 {
                            marker_run.font_size
                        } else {
                            body_size_local
                        },
                        &marker_run.color,
                    ),
                );
                let body_text: String = body_specs.iter().map(|run| run.text.as_str()).collect();
                let body_target = line.bbox[2] - line.marker_body_x;
                let body_font =
                    or_str3(&line.font_name, &block.font_name, default_font).to_string();
                let body_size_var = if line.font_size != 0.0 {
                    line.font_size
                } else if block.font_size != 0.0 {
                    block.font_size
                } else {
                    body_size_local
                };
                let body_measured = measure_word_width(
                    &body_text,
                    &body_font,
                    body_size_var,
                    line.bold || block.bold,
                    line.italic || block.italic,
                );
                let mut body_spacing = 0i64;
                if let Some(measured) = body_measured {
                    if body_target > 0.0 && measured > body_target + 0.05 && !body_text.is_empty() {
                        let chars = char_len(&body_text).max(1) as f64;
                        body_spacing = (-80i64).max(
                            (-1i64).min(((body_target - measured) * 20.0 / chars).floor() as i64),
                        );
                    }
                }
                body_size_local = body_size_var;
                let body_xml = styled_runs_xml(
                    &body_specs,
                    &StyledDefaults {
                        fallback_text: &line.text,
                        fallback_font: &body_font,
                        fallback_size: body_size_var,
                        fallback_bold: false,
                        fallback_italic: false,
                        fallback_color: or_str(&line.color, &block.color),
                        char_spacing: body_spacing,
                    },
                );
                runs_xml = format!("{marker_xml}<w:r {XML_NS}><w:tab/></w:r>{body_xml}");
                if line.marker_body_x > box_x {
                    tab_stops.push((line.marker_body_x - box_x, "left"));
                }
            }
            if toc_block {
                if let Some(toc_split) = split_trailing_number_runs(line, block) {
                    runs_xml = toc_line_runs_xml(
                        line,
                        block,
                        default_font,
                        body_size_local,
                        &toc_split,
                        0,
                    );
                    tab_stops.push(((lx1 - box_x).max(1.0), "right"));
                    align = "left";
                    right_indent = 0.0;
                } else if line_stretch_amount(line, block, default_font, body_size_local) > 2.0 {
                    align = "justify";
                    right_indent = (box_x + page_width - (lx1 + 0.2)).max(0.0);
                    runs_xml = line_run_xml(line, block, default_font, body_size_local, 0);
                }
            }
            if marker_tab && index == 0 {
                let marker_body_x = block.marker_body_bbox.map(|bbox| bbox[0]).unwrap_or(lx0);
                tab_stop = (marker_body_x - box_x).max(1.0);
                let runs = line.runs.clone();
                if !runs.is_empty() {
                    let stripped = runs[0].text.trim();
                    if stripped.starts_with(&block.marker) {
                        let marker_run = TextRun {
                            text: stripped.to_string(),
                            font_name: runs[0].font_name.clone(),
                            font_size: runs[0].font_size,
                            bold: runs[0].bold,
                            italic: runs[0].italic,
                            underline: runs[0].underline,
                            color: runs[0].color.clone(),
                            rise: 0.0,
                        };
                        let marker_xml = styled_runs_xml(
                            std::slice::from_ref(&marker_run),
                            &StyledDefaults::new(
                                &block.marker,
                                default_font,
                                if marker_run.font_size != 0.0 {
                                    marker_run.font_size
                                } else {
                                    body_size_local
                                },
                                &marker_run.color,
                            ),
                        );
                        let body_runs = &runs[1..];
                        let body_xml = styled_runs_xml(
                            body_runs,
                            &StyledDefaults {
                                fallback_text: &block.text,
                                fallback_font: or_str(&block.font_name, default_font),
                                fallback_size: if block.font_size != 0.0 {
                                    block.font_size
                                } else {
                                    body_size_local
                                },
                                fallback_bold: block.bold,
                                fallback_italic: block.italic,
                                fallback_color: &block.color,
                                char_spacing: 0,
                            },
                        );
                        runs_xml = format!("{marker_xml}<w:r {XML_NS}><w:tab/></w:r>{body_xml}");
                    }
                }
            }
            paragraphs.push(paragraph_xml(
                &runs_xml,
                &ParaOptions {
                    align,
                    line_height: line_h,
                    line_rule: "exact",
                    space_before: before,
                    left_indent: indent,
                    right_indent,
                    tab_stop,
                    tab_stops,
                    ..ParaOptions::default()
                },
            ));
            prev_top = ltop;
            prev_height = line_h;
        }
        let fill = block.background.clone();
        let box_w = box_w.max(1.0);
        let box_h = box_h.max(1.0);
        let xml = textbox_run_xml(
            shape_id,
            box_x,
            box_y,
            box_w,
            box_h,
            &paragraphs.join(""),
            &fill,
            100 + shape_id,
            block.rotation,
            include_shapetype,
        );
        return Some(xml);
    }

    let text = display_text(block);
    if text.is_empty() {
        return None;
    }
    let (mut box_x, box_y, mut box_w, box_h);
    if x1 <= x0 || bottom <= top {
        box_w = (page_width - x0.max(0.0)).max(72.0);
        box_h = (body_size_local * 1.5).max(12.0);
        box_x = x0.max(0.0);
        box_y = top.max(0.0);
    } else {
        box_x = x0;
        box_y = top;
        box_w = (x1 - x0).max(8.0);
        box_h = (bottom - top).max(4.0);
    }
    let slack = 3.0_f64.max(box_w * 0.06);
    let size = if (5.0..=72.0).contains(&block.font_size) {
        block.font_size
    } else {
        estimate_font_size(&text, box_w + slack, box_h, body_size_local)
    };
    let estimated_lines = wrap_line_count(&text, size, box_w + slack);
    let mut align = if matches!(block.align.as_str(), "left" | "center" | "right") {
        block.align.clone()
    } else {
        String::new()
    };
    if align.is_empty() && estimated_lines == 1 && box_w < page_width * 0.8 {
        let center = (x0 + x1) / 2.0;
        if (center - page_width / 2.0).abs() <= 6.0_f64.max(page_width * 0.025) {
            align = "center".to_string();
            box_x = center - (box_w + slack) / 2.0;
            box_w += slack;
        } else if page_width - x1 <= 18.0_f64.max(page_width * 0.12) && box_w < page_width * 0.55 {
            align = "right".to_string();
            box_x = x0 - slack;
            box_w += slack;
        } else {
            align = "left".to_string();
            box_w += slack;
        }
    } else {
        if align.is_empty() {
            align = "left".to_string();
        }
        box_w += slack;
    }
    let runs_xml = styled_runs_xml(
        &[],
        &StyledDefaults {
            fallback_text: &text,
            fallback_font: or_str(&block.font_name, default_font),
            fallback_size: size,
            fallback_bold: block.bold,
            fallback_italic: block.italic,
            fallback_color: &block.color,
            char_spacing: 0,
        },
    );
    let line_h = (size * 1.15).max(1.0);
    let paragraphs = [paragraph_xml(
        &runs_xml,
        &ParaOptions {
            align: &align,
            line_height: line_h,
            line_rule: "exact",
            space_before: 0.0,
            ..ParaOptions::default()
        },
    )];
    let box_w = box_w.max(1.0);
    let box_h = box_h.max(1.0);
    let xml = textbox_run_xml(
        shape_id,
        box_x,
        box_y,
        box_w,
        box_h,
        &paragraphs.join(""),
        &block.background,
        100 + shape_id,
        block.rotation,
        include_shapetype,
    );
    Some(xml)
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let len = sorted.len();
    if len == 0 {
        return 0.0;
    }
    if len % 2 == 1 {
        sorted[len / 2]
    } else {
        (sorted[len / 2 - 1] + sorted[len / 2]) / 2.0
    }
}

/// `_toc_block_shapes` from docx_layout.py.
fn toc_block_shapes(
    block: &Block,
    page_width: f64,
    body_size: f64,
    default_font: &str,
    shape_id: i32,
    include_shapetype: bool,
) -> Option<Vec<String>> {
    let lines: Vec<&TextLine> = block
        .lines
        .iter()
        .filter(|line| !line.text.trim().is_empty())
        .collect();
    if lines.len() < 2 || lines.iter().any(|line| line.baseline == 0.0) {
        return None;
    }
    if !toc_leader_regex().is_match(&block.text) {
        return None;
    }
    if block.rotation.abs() >= 1.0 {
        return None;
    }
    let mut shapes: Vec<String> = Vec::new();
    let mut next_id = shape_id - 1;
    for line in &lines {
        next_id += 1;
        let size = if line.font_size != 0.0 {
            line.font_size
        } else if block.font_size != 0.0 {
            block.font_size
        } else {
            body_size
        };
        let line_height = py_round(size * 1.15, 2);
        let line_y = line.baseline - word_baseline_offset(line_height);
        let split = split_trailing_number_runs(line, block);
        let runs_xml = if let Some(split_ref) = &split {
            let (kept, _number) = split_ref;
            styled_runs_xml(
                kept,
                &StyledDefaults {
                    fallback_text: &line.text,
                    fallback_font: or_str3(&line.font_name, &block.font_name, default_font),
                    fallback_size: size,
                    fallback_bold: false,
                    fallback_italic: false,
                    fallback_color: or_str(&line.color, &block.color),
                    char_spacing: 0,
                },
            )
        } else {
            line_run_xml(line, block, default_font, body_size, 0)
        };
        let stretched =
            split.is_none() && line_stretch_amount(line, block, default_font, body_size) > 2.0;
        let line_x = line.bbox[0];
        let line_w = (page_width - line_x + 12.0).max(24.0);
        let (para, height) = if stretched {
            let right_indent = (line_x + page_width - (line.bbox[2] + 0.4)).max(0.0);
            let para = paragraph_xml(
                &format!("{runs_xml}<w:r {XML_NS}><w:br/></w:r>"),
                &ParaOptions {
                    align: "justify",
                    line_height,
                    line_rule: "exact",
                    space_before: 0.0,
                    right_indent,
                    ..ParaOptions::default()
                },
            );
            (para, (line_height * 2.0).max(2.0))
        } else {
            let para = paragraph_xml(
                &runs_xml,
                &ParaOptions {
                    align: "left",
                    line_height,
                    line_rule: "exact",
                    space_before: 0.0,
                    ..ParaOptions::default()
                },
            );
            (para, (size * 1.6).max(line_height + size * 0.5))
        };
        shapes.push(textbox_run_xml(
            next_id,
            line_x,
            line_y,
            line_w,
            height,
            &para,
            &block.background,
            100 + next_id,
            0.0,
            include_shapetype && shapes.is_empty(),
        ));
        if let Some((_, number_run)) = &split {
            next_id += 1;
            let number_size = if number_run.font_size != 0.0 {
                number_run.font_size
            } else {
                size
            };
            let font = or_str3(&number_run.font_name, &line.font_name, &block.font_name);
            let font = if font.is_empty() { default_font } else { font };
            let numbered = number_run.text.as_str();
            let measured = measure_word_width(
                numbered,
                font,
                number_size,
                number_run.bold,
                number_run.italic,
            )
            .unwrap_or_else(|| {
                (number_size * 0.5 * char_len(numbered) as f64).max(number_size * 0.5)
            });
            let number_height = py_round(number_size * 1.15, 2);
            let number_x = (line.bbox[2] - measured).max(0.0);
            let number_y = line.baseline - word_baseline_offset(number_height);
            let number_para = paragraph_xml(
                &styled_runs_xml(
                    std::slice::from_ref(number_run),
                    &StyledDefaults {
                        fallback_text: numbered,
                        fallback_font: font,
                        fallback_size: number_size,
                        fallback_bold: false,
                        fallback_italic: false,
                        fallback_color: or_str(&line.color, &block.color),
                        char_spacing: 0,
                    },
                ),
                &ParaOptions {
                    align: "left",
                    line_height: number_height,
                    line_rule: "exact",
                    space_before: 0.0,
                    ..ParaOptions::default()
                },
            );
            shapes.push(textbox_run_xml(
                next_id,
                number_x,
                number_y,
                measured + 6.0,
                (number_size * 2.0).max(number_height),
                &number_para,
                "",
                100 + next_id,
                0.0,
                false,
            ));
        }
    }
    Some(shapes)
}

/// `_layout_cell_line_pitch` from docx_layout.py.
fn layout_cell_line_pitch(cell: &TableCell, n_lines: usize, size: f64) -> Option<f64> {
    if n_lines <= 1 {
        return None;
    }
    let engine_pitch = cell.line_pitch;
    if engine_pitch > 0.5 && size * 0.70 <= engine_pitch && engine_pitch <= size * 4.0 {
        return Some(engine_pitch);
    }
    if let Some(bbox) = cell.bbox {
        if bbox.len() == 4 {
            let cell_h = bbox[3] - bbox[1];
            let avail = cell_h - cell.pad_top - cell.pad_bottom;
            if avail > 0.0 {
                let pitch = (avail - size) / (n_lines as f64 - 1.0);
                if size * 0.90 <= pitch && pitch <= size * 3.5 {
                    return Some(pitch);
                }
            }
        }
    }
    Some(py_round(size * 1.15, 2))
}

/// `_cell_paragraph_xml` from docx_layout.py.
fn cell_paragraph_xml(
    cell: &TableCell,
    fallback_font: &str,
    fallback_size: f64,
    use_line_pitch: bool,
    font_size_limit: Option<f64>,
) -> String {
    let mut align = if matches!(cell.align.as_str(), "left" | "center" | "right" | "justify") {
        cell.align.as_str()
    } else {
        "left"
    };
    if cell.rotation.abs() >= 1.0 {
        align = "left";
    }
    let runs: Vec<TextRun> = if font_size_limit.is_some() && !cell.runs.is_empty() {
        cell.runs
            .iter()
            .map(|run| {
                if is_visual_line_break(run) {
                    run.clone()
                } else {
                    let font_size = if run.font_size > 0.0 {
                        run.font_size.min(font_size_limit.unwrap_or(run.font_size))
                    } else {
                        run.font_size
                    };
                    TextRun {
                        font_size,
                        ..run.clone()
                    }
                }
            })
            .collect()
    } else {
        cell.runs.clone()
    };
    let fallback_size = match font_size_limit {
        Some(limit) => fallback_size.min(limit),
        None => fallback_size,
    };
    let mut runs_xml = styled_runs_xml(
        &runs,
        &StyledDefaults {
            fallback_text: &cell.text,
            fallback_font: or_str(&cell.font_name, fallback_font),
            fallback_size: or_num(cell.font_size, fallback_size),
            fallback_bold: cell.bold,
            fallback_italic: cell.italic,
            fallback_color: &cell.color,
            char_spacing: 0,
        },
    );
    if cell.text.contains('\n') && cell.runs.is_empty() {
        let pieces: Vec<String> = sanitize_text(&cell.text)
            .split('\n')
            .map(|part| {
                run_xml(
                    part,
                    or_str(&cell.font_name, fallback_font),
                    or_num(cell.font_size, fallback_size),
                    cell.bold,
                    cell.italic,
                    false,
                    &cell.color,
                    0,
                    0.0,
                )
            })
            .collect();
        runs_xml = pieces.join("<w:r><w:br/></w:r>");
    }
    if cell.text.is_empty() && runs_xml.is_empty() {
        runs_xml.clear();
    }
    let mut size = or_num(cell.font_size, fallback_size);
    if let Some(limit) = font_size_limit {
        size = size.min(limit);
    }
    let n_lines = cell_visual_lines(cell).len();
    let rotated = cell.rotation.abs() >= 1.0;
    if rotated {
        let mut pitch = if use_line_pitch {
            layout_cell_line_pitch(cell, n_lines, size)
        } else {
            None
        };
        if pitch.is_none() {
            pitch = Some(py_round(size * 1.15, 2));
        }
        return paragraph_xml(
            &runs_xml,
            &ParaOptions {
                align,
                line_height: pitch.unwrap_or(0.0),
                line_rule: "exact",
                left_indent: clamp(cell.pad_bottom, 0.0, 20.0),
                ..ParaOptions::default()
            },
        );
    }
    let pitch = if use_line_pitch {
        layout_cell_line_pitch(cell, n_lines, size)
    } else {
        None
    };
    if let Some(pitch) = pitch {
        paragraph_xml(
            &runs_xml,
            &ParaOptions {
                align,
                line_height: pitch,
                line_rule: "exact",
                ..ParaOptions::default()
            },
        )
    } else {
        paragraph_xml(
            &runs_xml,
            &ParaOptions {
                align,
                line_height: 0.0,
                line_rule: "auto",
                ..ParaOptions::default()
            },
        )
    }
}

/// `_table_xml` from docx_layout.py.
fn table_xml(
    block: &Block,
    body_size: f64,
    default_font: &str,
    page_has_background: bool,
) -> Option<String> {
    let table: &Table = block.table.as_ref()?;
    let mut rows = table.normalized();
    let mut n_rows = rows.len();
    let n_cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    if n_rows == 0 || n_cols == 0 {
        return None;
    }
    let bbox = table.bbox.unwrap_or(block.bbox);
    if bbox.len() != 4 {
        return None;
    }
    let bx0 = bbox[0];
    let btop = bbox[1];
    let bx1 = bbox[2];
    let bbottom = bbox[3];
    if bx1 <= bx0 || bbottom <= btop {
        return None;
    }
    let mut col_edges: Vec<f64> = if table.col_edges.len() == n_cols + 1 {
        table.col_edges.clone()
    } else {
        Vec::new()
    };
    let mut row_edges: Vec<f64> = if table.row_edges.len() == n_rows + 1 {
        table.row_edges.clone()
    } else {
        Vec::new()
    };
    if col_edges.is_empty() || (0..n_cols).any(|i| col_edges[i + 1] <= col_edges[i]) {
        col_edges = (0..=n_cols)
            .map(|i| bx0 + (bx1 - bx0) * i as f64 / n_cols as f64)
            .collect();
    }
    if row_edges.is_empty() || (0..n_rows).any(|i| row_edges[i + 1] <= row_edges[i]) {
        row_edges = (0..=n_rows)
            .map(|i| btop + (bbottom - btop) * i as f64 / n_rows as f64)
            .collect();
    }
    let col_ws: Vec<f64> = (0..n_cols)
        .map(|i| (col_edges[i + 1] - col_edges[i]).max(1.0))
        .collect();
    let mut row_hs: Vec<f64> = (0..n_rows)
        .map(|i| (row_edges[i + 1] - row_edges[i]).max(1.0))
        .collect();
    let table_x = col_edges[0];
    let mut table_y = row_edges[0];
    let table_w: f64 = col_ws.iter().sum();
    let total_twips = twips(table_w);

    let mut meta: Vec<Vec<Option<TableCell>>> = table.cell_grid();
    let native_meta = !meta.is_empty();
    if native_meta {
        for r in 0..n_rows {
            if r >= meta.len() {
                meta.push(vec![None; n_cols]);
            }
            for c in 0..n_cols {
                if let Some(cell) = meta[r][c].as_mut() {
                    if cell.text.is_empty() && c < rows[r].len() && !rows[r][c].is_empty() {
                        cell.text = rows[r][c].clone();
                    }
                }
            }
        }
        while n_rows > 1 && row_edges.len() == n_rows + 1 {
            let last = n_rows - 1;
            let height = row_edges[last + 1] - row_edges[last];
            let has_text = meta
                .get(last)
                .map(|row| {
                    row.iter().any(|cell| {
                        cell.as_ref()
                            .is_some_and(|cell| !cell.text.trim().is_empty())
                    })
                })
                .unwrap_or(false);
            if (0.0..4.5).contains(&height) && !has_text {
                rows.pop();
                meta.pop();
                row_edges.pop();
                n_rows -= 1;
            } else {
                break;
            }
        }
        row_hs = (0..n_rows)
            .map(|i| (row_edges[i + 1] - row_edges[i]).max(1.0))
            .collect();
        table_y = row_edges[0];
    } else {
        meta = (0..n_rows)
            .map(|r| {
                (0..n_cols)
                    .map(|c| {
                        Some(TableCell {
                            text: rows[r].get(c).cloned().unwrap_or_default(),
                            ..TableCell::default()
                        })
                    })
                    .collect()
            })
            .collect();
    }
    let ocr_table = meta.iter().any(|row| {
        row.iter().any(|cell| {
            cell.as_ref()
                .is_some_and(|cell| cell.runs.iter().any(|run| run.text == "\n"))
        })
    });

    let mut owner: Vec<Vec<Option<(usize, usize)>>> = vec![vec![None; n_cols]; n_rows];
    for r in 0..n_rows {
        for c in 0..n_cols {
            let Some(cell) = meta
                .get(r)
                .and_then(|row| row.get(c))
                .and_then(|x| x.as_ref())
            else {
                continue;
            };
            let rs = cell.rowspan.max(1) as usize;
            let cs = cell.colspan.max(1) as usize;
            for rr in r..n_rows.min(r + rs) {
                for cc in c..n_cols.min(c + cs) {
                    owner[rr][cc] = Some((r, c));
                }
            }
        }
    }

    let mut border_color = table.border_color.clone();
    if !native_meta && page_has_background {
        border_color = String::new();
    } else if border_color.is_empty() {
        border_color = if !native_meta {
            "808080".to_string()
        } else {
            String::new()
        };
    }
    let border_width = if table.border_width != 0.0 {
        table.border_width
    } else {
        0.5
    };
    let border_sz = round_int(border_width * 8.0).clamp(2, 48);
    let borders_xml = if !border_color.is_empty() {
        let edge = format!(
            r#"w:val="single" w:sz="{border_sz}" w:space="0" w:color="{}""#,
            hex_color(&border_color, "808080")
        );
        format!(
            "<w:tblBorders><w:top {edge}/><w:left {edge}/><w:bottom {edge}/><w:right {edge}/><w:insideH {edge}/><w:insideV {edge}/></w:tblBorders>"
        )
    } else {
        let no_edge = r#"w:val="nil" w:sz="0" w:space="0" w:color="auto""#;
        format!(
            "<w:tblBorders><w:top {no_edge}/><w:left {no_edge}/><w:bottom {no_edge}/><w:right {no_edge}/><w:insideH {no_edge}/><w:insideV {no_edge}/></w:tblBorders>"
        )
    };

    let mut rows_xml: Vec<String> = Vec::new();
    let mut first_left_mar: Option<f64> = None;
    for r in 0..n_rows {
        let mut cells_xml: Vec<String> = Vec::new();
        let mut c = 0usize;
        while c < n_cols {
            let mut origin = owner[r][c];
            let cell_opt: Option<TableCell> = if let Some((orow, ocol)) = origin {
                meta.get(orow)
                    .and_then(|row| row.get(ocol))
                    .and_then(|x| x.clone())
            } else {
                origin = Some((r, c));
                let mut candidate = meta
                    .get(r)
                    .and_then(|row| row.get(c))
                    .and_then(|x| x.clone());
                if candidate.is_none() {
                    candidate = Some(TableCell {
                        text: rows[r].get(c).cloned().unwrap_or_default(),
                        ..TableCell::default()
                    });
                }
                candidate
            };
            let mut cell = match cell_opt {
                Some(cell) => cell,
                None => {
                    origin = Some((r, c));
                    TableCell {
                        text: rows[r].get(c).cloned().unwrap_or_default(),
                        ..TableCell::default()
                    }
                }
            };
            let (orow, ocol) = origin.unwrap_or((r, c));
            let colspan = cell.colspan.max(1) as usize;
            let rowspan = cell.rowspan.max(1) as usize;
            if ocol < c {
                c += 1;
                continue;
            }
            if orow < r {
                let end_c = n_cols.min(c + colspan);
                let cell_w: f64 = col_ws[c..end_c].iter().sum();
                let tc_width = twips(cell_w);
                let span_xml = if colspan > 1 {
                    format!(r#"<w:gridSpan w:val="{colspan}"/>"#)
                } else {
                    String::new()
                };
                let tcpr = format!(
                    r#"<w:tcPr><w:tcW w:w="{tc_width}" w:type="dxa"/>{span_xml}<w:vMerge/><w:tcMar><w:top w:w="0" w:type="dxa"/><w:left w:w="0" w:type="dxa"/><w:bottom w:w="0" w:type="dxa"/><w:right w:w="0" w:type="dxa"/></w:tcMar><w:vAlign w:val="center"/></w:tcPr>"#
                );
                cells_xml.push(format!("<w:tc>{tcpr}<w:p/></w:tc>"));
                c += colspan;
                continue;
            }

            let end_c = n_cols.min(c + colspan);
            let cell_w: f64 = col_ws[c..end_c].iter().sum();
            let tc_width = twips(cell_w);
            let span_xml = if colspan > 1 {
                format!(r#"<w:gridSpan w:val="{colspan}"/>"#)
            } else {
                String::new()
            };
            let vmerge_xml = if rowspan > 1 {
                r#"<w:vMerge w:val="restart"/>"#.to_string()
            } else {
                String::new()
            };
            let fill = cell.fill.clone();
            let shd_xml = if !fill.is_empty() {
                format!(
                    r#"<w:shd w:val="clear" w:color="auto" w:fill="{}"/>"#,
                    hex_color(&fill, "000000")
                )
            } else {
                String::new()
            };
            let mut align =
                if matches!(cell.align.as_str(), "left" | "center" | "right" | "justify") {
                    cell.align.clone()
                } else {
                    "left".to_string()
                };
            let rotated_cell = cell.rotation.abs() >= 1.0;
            let mut bottom_mar = 0.0_f64;
            let left_mar: f64;
            let right_mar: f64;
            if native_meta {
                if rotated_cell {
                    align = "left".to_string();
                    let fallback_size = if (4.0..=72.0).contains(&cell.font_size) {
                        cell.font_size
                    } else if (4.0..=72.0).contains(&block.font_size) {
                        block.font_size
                    } else {
                        body_size
                    };
                    let n_lines = cell_visual_lines(&cell).len();
                    let pitch = if n_lines > 1 {
                        layout_cell_line_pitch(&cell, n_lines, fallback_size)
                            .unwrap_or_else(|| py_round(fallback_size * 1.15, 2))
                    } else {
                        py_round(fallback_size * 1.15, 2)
                    };
                    let cell_left_base = cell.bbox.map(|b| b[0]).unwrap_or(col_edges[c]);
                    let target_x = cell_left_base + cell.pad_left + fallback_size * 1.04;
                    let b_off = 0.787 * pitch + 0.63;
                    let cell_left = cell_left_base;
                    left_mar = clamp(target_x - cell_left - b_off, 0.0, cell_w.max(0.0));
                    right_mar = 0.0;
                    bottom_mar = 0.0;
                } else if align == "right" {
                    left_mar = 0.0;
                    right_mar = clamp(cell.pad_right, 0.0, 14.0);
                } else if align == "center" {
                    left_mar = 0.0;
                    right_mar = 0.0;
                } else if align == "justify" {
                    left_mar = clamp(cell.pad_left, 0.0, 16.0);
                    right_mar = clamp(cell.pad_right, 0.0, 16.0);
                } else {
                    left_mar = clamp(cell.pad_left, 0.0, 16.0);
                    right_mar = 0.0;
                }
            } else {
                left_mar = 2.0;
                right_mar = 2.0;
            }
            if r == 0 && c == 0 {
                first_left_mar = Some(left_mar);
            }
            let tc_mar = format!(
                r#"<w:tcMar><w:top w:w="0" w:type="dxa"/><w:left w:w="{}" w:type="dxa"/><w:bottom w:w="{}" w:type="dxa"/><w:right w:w="{}" w:type="dxa"/></w:tcMar>"#,
                twips(left_mar),
                twips(bottom_mar),
                twips(right_mar)
            );
            let mut text_dir_xml = String::new();
            if (cell.rotation - 90.0).abs() <= 5.0 {
                text_dir_xml = r#"<w:textDirection w:val="btLr"/>"#.to_string();
            } else if (cell.rotation - 270.0).abs() <= 5.0 {
                text_dir_xml = r#"<w:textDirection w:val="tbRl"/>"#.to_string();
            }
            let v_align = if rotated_cell || (ocr_table && r > 0 && cell.valign.is_empty()) {
                "top"
            } else if matches!(cell.valign.as_str(), "top" | "center" | "bottom") {
                cell.valign.as_str()
            } else {
                "center"
            };
            let tcpr = format!(
                r#"<w:tcPr><w:tcW w:w="{tc_width}" w:type="dxa"/>{span_xml}{vmerge_xml}{shd_xml}{tc_mar}{text_dir_xml}<w:vAlign w:val="{v_align}"/></w:tcPr>"#
            );
            let fallback_size = if (4.0..=72.0).contains(&cell.font_size) {
                cell.font_size
            } else if (4.0..=72.0).contains(&block.font_size) {
                block.font_size
            } else {
                body_size
            };
            if cell.text.is_empty() && cell.runs.is_empty() && r < rows.len() && c < rows[r].len() {
                cell.text = rows[r][c].clone();
            }
            if cell.font_size == 0.0 {
                cell.font_size = fallback_size;
            }
            let cell_fit = if rotated_cell {
                None
            } else {
                fit_cell_font_size(
                    &cell,
                    or_str(&cell.font_name, default_font),
                    fallback_size,
                    Some((cell_w - left_mar - right_mar - 0.8).max(1.0)),
                )
            };
            let size_before = or_num(cell.font_size, fallback_size);
            let limit = cell_fit.filter(|fit| *fit < size_before);
            let p_xml =
                cell_paragraph_xml(&cell, default_font, fallback_size, !block.ocr_line, limit);
            cells_xml.push(format!("<w:tc>{tcpr}{p_xml}</w:tc>"));
            c += colspan;
        }
        let row_h = row_hs[r];
        rows_xml.push(format!(
            r#"<w:tr><w:trPr><w:trHeight w:val="{}" w:hRule="exact"/><w:cantSplit/></w:trPr>{}</w:tr>"#,
            twips(row_h),
            cells_xml.join("")
        ));
    }

    let word_table_x = table_x + first_left_mar.unwrap_or(0.0) + 0.34;
    let grid = col_ws
        .iter()
        .map(|w| format!(r#"<w:gridCol w:w="{}"/>"#, twips(*w)))
        .collect::<String>();
    let xml = format!(
        r#"<w:tbl xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:tblPr><w:tblStyle w:val="TableGrid"/><w:tblpPr w:leftFromText="0" w:rightFromText="0" w:topFromText="0" w:bottomFromText="0" w:vertAnchor="page" w:horzAnchor="page" w:tblpX="{}" w:tblpY="{}"/><w:tblOverlap w:val="overlap"/><w:tblW w:w="{total_twips}" w:type="dxa"/><w:jc w:val="left"/>{borders_xml}<w:tblLayout w:type="fixed"/><w:tblCellMar><w:top w:w="0" w:type="dxa"/><w:left w:w="0" w:type="dxa"/><w:bottom w:w="0" w:type="dxa"/><w:right w:w="0" w:type="dxa"/></w:tblCellMar><w:tblLook w:val="04A0" w:firstRow="1" w:lastRow="0" w:firstColumn="1" w:lastColumn="0" w:noHBand="0" w:noVBand="1"/></w:tblPr><w:tblGrid>{grid}</w:tblGrid>{}</w:tbl>"#,
        twips(word_table_x),
        twips(table_y - 0.26),
        rows_xml.join("")
    );
    Some(xml)
}

/// `_picture_size` from docx_layout.py.
fn picture_size(block: &Block, page: &Page) -> (f64, f64, f64, f64) {
    let x0 = block.bbox[0];
    let top = block.bbox[1];
    let x1 = block.bbox[2];
    let bottom = block.bbox[3];
    let page_w = if page.width > 0.0 { page.width } else { 595.0 };
    let page_h = if page.height > 0.0 {
        page.height
    } else {
        842.0
    };
    if x1 <= x0 || bottom <= top {
        let img = block.image.as_ref();
        let w = img
            .map(|image| image.width as f64)
            .filter(|w| *w > 0.0)
            .unwrap_or(200.0);
        let h = img
            .map(|image| image.height as f64)
            .filter(|h| *h > 0.0)
            .unwrap_or(120.0);
        let scale = 1.0_f64.min(page_w / w.max(1.0)).min(page_h / h.max(1.0));
        return (0.0, 0.0, w * scale, h * scale);
    }
    let mut width = x1.min(page_w) - x0.max(0.0);
    let mut height = bottom.min(page_h) - top.max(0.0);
    if width <= 1.0 || height <= 1.0 {
        width = x1 - x0;
        height = bottom - top;
    }
    (x0.max(0.0), top.max(0.0), width.max(1.0), height.max(1.0))
}

/// `_style_defaults` from docx_layout.py.
fn style_defaults(doc: &Document) -> (f64, String) {
    let mut sizes: Vec<(f64, usize)> = Vec::new();
    let mut fonts: Vec<(String, usize)> = Vec::new();
    for page in &doc.pages {
        for block in &page.blocks {
            if matches!(
                block.kind.as_str(),
                "paragraph" | "bullet" | "caption" | "heading"
            ) && !block.text.is_empty()
            {
                if (5.0..=72.0).contains(&block.font_size) {
                    let key = py_round(block.font_size, 1);
                    let count = block.text.chars().count();
                    if let Some(entry) = sizes.iter_mut().find(|(size, _)| *size == key) {
                        entry.1 += count;
                    } else {
                        sizes.push((key, count));
                    }
                }
                if !block.font_name.is_empty() {
                    let count = block.text.chars().count();
                    if let Some(entry) = fonts.iter_mut().find(|(font, _)| *font == block.font_name)
                    {
                        entry.1 += count;
                    } else {
                        fonts.push((block.font_name.clone(), count));
                    }
                }
            }
        }
    }
    let mut best_size = (0.0_f64, 0usize);
    for (size, count) in &sizes {
        if count > &best_size.1 {
            best_size = (*size, *count);
        }
    }
    let body_size = if sizes.is_empty() { 10.0 } else { best_size.0 };
    let mut best_font = (String::new(), 0usize);
    for (font, count) in &fonts {
        if count > &best_font.1 {
            best_font = (font.clone(), *count);
        }
    }
    let default_font = if fonts.is_empty() {
        "Arial".to_string()
    } else {
        best_font.0
    };
    (body_size, default_font)
}

/// Render a Document to layout-DOCX bytes.
pub fn render_layout_docx_bytes(doc: &Document) -> Result<Vec<u8>, String> {
    let (body_size, default_font) = style_defaults(doc);
    let style = StyleConfig {
        normal_font: default_font.clone(),
        normal_size_pt: body_size,
        space_before_twips: 0,
        space_after_twips: 0,
        normal_line_spacing: None,
        patch_char_styles: false,
    };
    let core = CoreProps {
        title: if doc.title.is_empty() {
            String::new()
        } else {
            sanitize_text(&doc.title)
        },
        comments: format!(
            "Converted from PDF by PdfToAll (engine: {}, layout: exact)",
            doc.engine
        ),
        category: "PdfToAll DOCX layout".to_string(),
    };
    let fallback_page = Page {
        number: 1,
        width: 595.0,
        height: 842.0,
        ..Page::default()
    };
    let pages: Vec<&Page> = if doc.pages.is_empty() {
        vec![&fallback_page]
    } else {
        doc.pages.iter().collect()
    };
    let page_size = |page: &Page| -> (f64, f64) {
        (
            if page.width != 0.0 { page.width } else { 595.0 },
            if page.height != 0.0 {
                page.height
            } else {
                842.0
            },
        )
    };
    let (first_w, first_h) = page_size(pages[0]);
    let section = SectionProps {
        page_w: first_w,
        page_h: first_h,
        margins: [0.0, 0.0, 0.0, 0.0],
        header_pt: 0.0,
        footer_pt: 0.0,
    };
    let mut builder = DocxBuilder::new(style, core, section);

    let mut shape_id: i32 = 0;
    let mut shapetype_done = false;
    for (index, page) in pages.iter().enumerate() {
        let (page_w, page_h) = page_size(page);
        if index > 0 {
            builder.add_section(SectionProps {
                page_w,
                page_h,
                margins: [0.0, 0.0, 0.0, 0.0],
                header_pt: 0.0,
                footer_pt: 0.0,
            });
        }
        let mut anchor_runs = String::new();
        let page_blocks: Vec<&Block> = page.blocks.iter().chain(page.furniture.iter()).collect();

        // 0) background anchor picture.
        if let Some(background) = page.background.as_ref() {
            if !background.data.is_empty() {
                let (rel_id, ext) = builder.add_image(&background.data, &background.ext);
                let doc_pr_id = builder.next_picture_id();
                anchor_runs.push_str(&anchored_picture_run_xml(
                    &rel_id,
                    &ext,
                    doc_pr_id,
                    0.0,
                    0.0,
                    page_w,
                    page_h,
                    1 + index as i64 * 1000,
                    true,
                ));
            }
        }
        // 1) image blocks (behind text).
        for block in &page_blocks {
            if block.kind != "image" {
                continue;
            }
            let Some(image) = block.image.as_ref() else {
                continue;
            };
            if image.data.is_empty() {
                continue;
            }
            let (x, y, width, height) = picture_size(block, page);
            let (rel_id, ext) = builder.add_image(&image.data, &image.ext);
            let doc_pr_id = builder.next_picture_id();
            anchor_runs.push_str(&anchored_picture_run_xml(
                &rel_id,
                &ext,
                doc_pr_id,
                x,
                y,
                width,
                height,
                100 + index as i64 * 1000 + shape_id as i64,
                true,
            ));
        }
        // 2) text boxes.
        for block in &page_blocks {
            if block.kind == "table" || block.kind == "image" {
                continue;
            }
            if block.text.is_empty() && block.lines.is_empty() {
                continue;
            }
            shape_id += 1;
            let marker_xml = bullet_marker_xml(block, shape_id);
            if !marker_xml.is_empty() {
                anchor_runs.push_str(&marker_xml);
            }
            if let Some(toc_shapes) = toc_block_shapes(
                block,
                page_w,
                body_size,
                &default_font,
                shape_id,
                !shapetype_done,
            ) {
                for (offset, shape_xml) in toc_shapes.iter().enumerate() {
                    anchor_runs.push_str(shape_xml);
                    shapetype_done = true;
                    if offset > 0 {
                        shape_id += 1;
                    }
                }
                continue;
            }
            if let Some(xml) = block_textbox_xml(
                block,
                page_w,
                body_size,
                &default_font,
                shape_id,
                !shapetype_done,
            ) {
                shapetype_done = true;
                anchor_runs.push_str(&xml);
            }
        }
        // Anchor paragraph: python-docx paragraph properties + all runs.
        let anchor_para = format!(
            r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="20" w:lineRule="exact"/><w:ind w:left="0" w:right="0"/></w:pPr>{anchor_runs}</w:p>"#
        );
        builder.push_xml(anchor_para);

        // 3) floating tables.
        let page_has_background = page
            .background
            .as_ref()
            .is_some_and(|background| !background.data.is_empty());
        for block in &page_blocks {
            if block.kind != "table" {
                continue;
            }
            let Some(table) = block.table.as_ref() else {
                continue;
            };
            if table.rows.is_empty() {
                continue;
            }
            if let Some(xml) = table_xml(block, body_size, &default_font, page_has_background) {
                builder.push_xml(xml);
            }
        }
    }
    builder.build()
}
