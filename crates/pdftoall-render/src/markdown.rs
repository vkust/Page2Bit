//! Markdown renderer ported from `src/pdftoall/render/markdown.py`.

use std::sync::LazyLock;

use base64::Engine as _;
use regex::Regex;

use crate::flow::prepare_flow_blocks;
use crate::model::{
    cell_visual_lines, sanitize_text, Block, Document, Page, Table, TableCell, TextLine, TextRun,
};

static TOC_LEADER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?::{2,}|\.{4,}|(?:\.\s*){4,})").expect("TOC regex"));
static MONO_FONT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(courier|consolas|monaco|menlo|mono|code|fixed)").expect("mono regex")
});
static MARKER_TEXT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\s*)([•●○◦▪▫■□❖◆◇·➢➤])\s*").expect("marker regex"));
static MARKER_LETTER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z\u{0410}-\u{044f}]\)$|^[A-Za-z\u{0410}-\u{044f}]\.$")
        .expect("letter marker regex")
});
static MARKER_DIGIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d+[.)]$").expect("digit marker regex"));

const MIME_BY_EXT: &[(&str, &str)] = &[
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("bmp", "image/bmp"),
    ("webp", "image/webp"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
];

fn hex(color: &str) -> String {
    let mut value = color.trim().trim_start_matches('#').to_uppercase();
    if value.len() == 3 {
        value = value.chars().flat_map(|ch| [ch, ch]).collect();
    }
    if value.len() == 6 && value.chars().all(|ch| ch.is_ascii_hexdigit()) {
        format!("#{value}")
    } else {
        String::new()
    }
}

fn visible_color(color: &str, on_fill: bool) -> String {
    let value = hex(color);
    if value.is_empty() {
        return String::new();
    }
    let r = u8::from_str_radix(&value[1..3], 16).unwrap_or(0);
    let g = u8::from_str_radix(&value[3..5], 16).unwrap_or(0);
    let b = u8::from_str_radix(&value[5..7], 16).unwrap_or(0);
    if r.max(g).max(b) < 0x38 {
        return String::new();
    }
    if !on_fill && r.min(g).min(b) > 0xE6 {
        return String::new();
    }
    value
}

fn effective_fill(fill: &str) -> String {
    let value = hex(fill);
    if value.is_empty() || value == "#FFFFFF" {
        String::new()
    } else {
        value
    }
}

fn escape_md(text: &str, table: bool) -> String {
    let flattened = text.replace("\r\n", " ").replace(['\r', '\n', '\t'], " ");
    let mut escaped = String::with_capacity(flattened.len());
    for ch in flattened.chars() {
        if matches!(ch, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '~') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    if table {
        escaped.replace('|', "\\|")
    } else {
        escaped
    }
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace("\r\n", " ")
        .replace(['\r', '\n', '\t'], " ")
}

#[derive(Clone, Copy)]
struct BaseStyle<'a> {
    font_name: &'a str,
    font_size: f64,
    bold: bool,
    italic: bool,
    color: &'a str,
}

fn base_style_from_line(line: &TextLine) -> BaseStyle<'_> {
    BaseStyle {
        font_name: &line.font_name,
        font_size: line.font_size,
        bold: line.bold,
        italic: line.italic,
        color: &line.color,
    }
}

fn base_style_from_cell(cell: &TableCell) -> BaseStyle<'_> {
    BaseStyle {
        font_name: &cell.font_name,
        font_size: cell.font_size,
        bold: cell.bold,
        italic: cell.italic,
        color: &cell.color,
    }
}

fn normalize_run(
    run: &TextRun,
    block: &Block,
    line: Option<&TextLine>,
    cell: Option<&TableCell>,
) -> TextRun {
    let base = line
        .map(base_style_from_line)
        .or_else(|| cell.map(base_style_from_cell));
    let text = sanitize_text(&run.text);
    let font_name = if !run.font_name.is_empty() {
        run.font_name.clone()
    } else if let Some(base) = base.filter(|b| !b.font_name.is_empty()) {
        base.font_name.to_string()
    } else if !block.font_name.is_empty() {
        block.font_name.clone()
    } else {
        String::new()
    };
    let base_size = base.map(|b| b.font_size).unwrap_or(0.0);
    let font_size = if run.font_size != 0.0 {
        run.font_size
    } else if base_size != 0.0 {
        base_size
    } else {
        block.font_size
    };
    let bold = run.bold || base.is_some_and(|b| b.bold) || block.bold;
    let italic = run.italic || base.is_some_and(|b| b.italic) || block.italic;
    let underline = run.underline;
    let color = if !run.color.is_empty() {
        run.color.clone()
    } else if let Some(base) = base.filter(|b| !b.color.is_empty()) {
        base.color.to_string()
    } else if !block.color.is_empty() {
        block.color.clone()
    } else {
        String::new()
    };
    TextRun {
        text,
        font_name,
        font_size,
        bold,
        italic,
        underline,
        color,
        rise: run.rise,
    }
}

fn line_runs(line: &TextLine, block: &Block) -> Vec<TextRun> {
    if !line.runs.is_empty() {
        return line
            .runs
            .iter()
            .filter(|run| !sanitize_text(&run.text).is_empty())
            .map(|run| normalize_run(run, block, Some(line), None))
            .collect();
    }
    vec![normalize_run(
        &TextRun {
            text: line.text.clone(),
            ..TextRun::default()
        },
        block,
        Some(line),
        None,
    )]
}

fn strip_leading_marker(runs: Vec<TextRun>, marker: &str) -> Vec<TextRun> {
    if runs.is_empty() {
        return runs;
    }
    let marker = marker.trim();
    let Some(first_index) = runs.iter().position(|run| !run.text.is_empty()) else {
        return runs;
    };
    let first = runs[first_index].clone();
    let text = first.text.clone();
    let leading_len = text.len() - text.trim_start().len();
    let leading = &text[..leading_len];
    let stripped = text.trim_start();
    let mut consumed = false;
    let mut new_text = text.clone();
    if !marker.is_empty() && stripped.starts_with(marker) {
        let rest = stripped[marker.len()..].trim_start_matches([' ', '\t', '\u{a0}']);
        consumed = true;
        new_text = format!("{leading}{rest}");
    } else if !marker.is_empty() {
        if let Some(captures) = MARKER_TEXT_RE.captures(stripped) {
            let matched = captures.get(0).expect("capture 0 always exists");
            consumed = true;
            new_text = format!("{leading}{}", &stripped[matched.end()..]);
        }
    }
    if !consumed
        && !marker.is_empty()
        && (MARKER_DIGIT_RE.is_match(marker) || MARKER_LETTER_RE.is_match(marker))
    {
        if let Some(rest) = stripped.strip_prefix(marker) {
            let rest_trimmed = rest.trim_start();
            if rest_trimmed.len() < rest.len() {
                consumed = true;
                new_text = format!("{leading}{rest_trimmed}");
            }
        }
    }
    if consumed {
        let mut new_runs = runs;
        if !new_text.is_empty() {
            new_runs[first_index] = TextRun {
                text: new_text,
                ..first
            };
        } else {
            new_runs.remove(first_index);
        }
        return new_runs;
    }
    runs
}

fn merge_runs(runs: Vec<TextRun>) -> Vec<TextRun> {
    let mut merged: Vec<TextRun> = Vec::new();
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        if let Some(prev) = merged.last_mut() {
            if prev.bold == run.bold
                && prev.italic == run.italic
                && prev.underline == run.underline
                && prev.color == run.color
                && prev.font_name == run.font_name
            {
                prev.text.push_str(&run.text);
                continue;
            }
        }
        merged.push(run);
    }
    merged
}

fn split_newlines(runs: &[TextRun]) -> Vec<Vec<TextRun>> {
    let mut groups: Vec<Vec<TextRun>> = vec![Vec::new()];
    for run in runs {
        let text = run.text.as_str();
        for (index, part) in text.split('\n').enumerate() {
            if index > 0 {
                groups.push(Vec::new());
            }
            if !part.is_empty() {
                let mut piece = run.clone();
                piece.text = part.to_string();
                groups.last_mut().expect("groups never empty").push(piece);
            }
        }
    }
    groups
        .into_iter()
        .filter(|group| !group.is_empty())
        .collect()
}

fn block_line_groups(block: &Block) -> Vec<Vec<TextRun>> {
    let mut groups: Vec<Vec<TextRun>>;
    if !block.runs.is_empty() {
        let base: Vec<TextRun> = block
            .runs
            .iter()
            .filter(|run| !sanitize_text(&run.text).is_empty())
            .map(|run| normalize_run(run, block, None, None))
            .collect();
        groups = split_newlines(&base);
    } else if !block.lines.is_empty() {
        groups = Vec::new();
        for line in &block.lines {
            if !sanitize_text(&line.text).trim().is_empty() || !line.runs.is_empty() {
                groups.push(line_runs(line, block));
            }
        }
    } else {
        let base = vec![normalize_run(
            &TextRun {
                text: block.text.clone(),
                ..TextRun::default()
            },
            block,
            None,
            None,
        )];
        groups = split_newlines(&base);
    }
    if (block.kind == "bullet" || block.kind == "heading") && !groups.is_empty() {
        let first = groups.remove(0);
        groups.insert(0, strip_leading_marker(first, &block.marker));
    }
    groups
        .into_iter()
        .filter(|group| !group.is_empty())
        .map(merge_runs)
        .collect()
}

fn block_runs(block: &Block) -> Vec<TextRun> {
    let groups = block_line_groups(block);
    let mut runs: Vec<TextRun> = Vec::new();
    let mut previous_group: Vec<TextRun> = Vec::new();
    for (index, group) in groups.into_iter().enumerate() {
        if index > 0 && !previous_group.is_empty() {
            let previous_text: String = previous_group.iter().map(|r| r.text.as_str()).collect();
            if !(previous_text.trim_end().ends_with('-')
                || previous_text.trim_end().ends_with('\u{ad}'))
            {
                let style = previous_group.last().expect("non-empty group");
                runs.push(TextRun {
                    text: " ".to_string(),
                    font_name: style.font_name.clone(),
                    font_size: style.font_size,
                    bold: style.bold,
                    italic: style.italic,
                    underline: false,
                    color: style.color.clone(),
                    rise: 0.0,
                });
            }
        }
        runs.extend(group.iter().cloned());
        previous_group = group;
    }
    merge_runs(runs)
}

fn wrap_emphasis(text: &str, run: &TextRun, suppress_bold: bool, table: bool) -> String {
    if text.is_empty() {
        return String::new();
    }
    let text = text.replace(['\r', '\n', '\t'], " ");
    let leading_len = text.len() - text.trim_start().len();
    let leading = &text[..leading_len];
    let trailing_start = text.trim_end().len();
    let trailing = &text[trailing_start..];
    let core = text.trim();
    if core.is_empty() {
        return format!("{leading}{trailing}");
    }
    let color = visible_color(&run.color, false);
    let bold = run.bold && !suppress_bold;
    let italic = run.italic;
    let mut inner;
    if MONO_FONT_RE.is_match(&run.font_name) {
        let ticks = if core.contains('`') { "``" } else { "`" };
        inner = format!("{ticks}{core}{ticks}");
        if bold {
            inner = format!("<strong>{inner}</strong>");
        }
        if italic {
            inner = format!("<em>{inner}</em>");
        }
    } else {
        inner = escape_md(core, table);
        if bold && italic {
            inner = format!("***{inner}***");
        } else if bold {
            inner = format!("**{inner}**");
        } else if italic {
            inner = format!("*{inner}*");
        }
    }
    if run.underline {
        inner = format!("<u>{inner}</u>");
    }
    if !color.is_empty() {
        inner = format!(r#"<span style="color:{color}">{inner}</span>"#);
    }
    format!("{leading}{inner}{trailing}")
}

fn inline_md(runs: &[TextRun], suppress_bold: bool, table: bool) -> String {
    let mut parts = String::new();
    for run in runs {
        let text = sanitize_text(&run.text);
        if !text.is_empty() {
            parts.push_str(&wrap_emphasis(&text, run, suppress_bold, table));
        }
    }
    parts
}

fn html_run(run: &TextRun, suppress_bold: bool, on_fill: bool) -> String {
    let text = escape_html(&sanitize_text(&run.text));
    if text.is_empty() {
        return String::new();
    }
    let leading_len = text.len() - text.trim_start().len();
    let leading = &text[..leading_len];
    let trailing_start = text.trim_end().len();
    let trailing = &text[trailing_start..];
    let core = text.trim();
    if core.is_empty() {
        return format!("{leading}{trailing}");
    }
    let mut core = core.to_string();
    if MONO_FONT_RE.is_match(&run.font_name) {
        core = format!("<code>{core}</code>");
    }
    if run.underline {
        core = format!("<u>{core}</u>");
    }
    let color = visible_color(&run.color, on_fill);
    if !color.is_empty() {
        core = format!(r#"<span style="color:{color}">{core}</span>"#);
    }
    if run.italic {
        core = format!("<em>{core}</em>");
    }
    if run.bold && !suppress_bold {
        core = format!("<strong>{core}</strong>");
    }
    format!("{leading}{core}{trailing}")
}

fn inline_html(runs: &[TextRun], suppress_bold: bool, on_fill: bool) -> String {
    runs.iter()
        .map(|run| html_run(run, suppress_bold, on_fill))
        .collect()
}

fn escape_line_start(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let leading_len = text.len() - text.trim_start().len();
    let leading = &text[..leading_len];
    let rest = &text[leading_len..];
    let first = rest.chars().next();
    if let Some(ch) = first {
        if matches!(ch, '#' | '>' | '+' | '-') {
            let after = &rest[ch.len_utf8()..];
            if after.is_empty() || after.starts_with(char::is_whitespace) {
                return format!("{leading}\\{rest}");
            }
        }
        if ch.is_ascii_digit() {
            let digits_len = rest.chars().take_while(|c| c.is_ascii_digit()).count();
            let byte_len: usize = rest.chars().take(digits_len).map(char::len_utf8).sum();
            if let Some(punct) = rest[byte_len..].chars().next() {
                if matches!(punct, '.' | ')') {
                    let after = &rest[byte_len + punct.len_utf8()..];
                    if after.is_empty() || after.starts_with(char::is_whitespace) {
                        return format!("{leading}{}\\{}{}", &rest[..byte_len], punct, after);
                    }
                }
            }
        }
    }
    text.to_string()
}

fn toc_line_runs(block: &Block) -> Option<Vec<Vec<TextRun>>> {
    let groups = block_line_groups(block);
    if groups.len() < 2 {
        return None;
    }
    let texts: Vec<String> = groups
        .iter()
        .map(|group| group.iter().map(|run| run.text.as_str()).collect())
        .collect();
    if !texts.iter().any(|text| TOC_LEADER_RE.is_match(text)) {
        return None;
    }
    Some(groups)
}

fn heading_markdown(block: &Block) -> String {
    let groups = block_line_groups(block);
    if groups.is_empty() {
        return String::new();
    }
    let level = block.level.clamp(1, 6);
    let align = if block.align == "center" || block.align == "right" {
        block.align.as_str()
    } else {
        ""
    };
    if !align.is_empty() {
        let inner = if groups.len() > 1 {
            groups
                .iter()
                .map(|group| inline_html(group, true, false))
                .collect::<Vec<_>>()
                .join("<br>")
        } else {
            inline_html(&groups[0], true, false)
        };
        format!(r#"<h{level} align="{align}">{inner}</h{level}>"#)
    } else {
        let runs = block_runs(block);
        let text = inline_md(&runs, true, false);
        format!("{} {text}", "#".repeat(level as usize))
            .trim()
            .to_string()
    }
}

fn paragraph_markdown(block: &Block) -> String {
    if let Some(toc) = toc_line_runs(block) {
        return toc
            .iter()
            .map(|runs| inline_md(runs, false, false))
            .collect::<Vec<_>>()
            .join("  \n");
    }
    let align = if block.align == "center" || block.align == "right" {
        block.align.as_str()
    } else {
        ""
    };
    if !align.is_empty() {
        let groups = block_line_groups(block);
        if groups.is_empty() {
            return String::new();
        }
        let inner = if groups.len() > 1 {
            groups
                .iter()
                .map(|group| inline_html(group, false, false))
                .collect::<Vec<_>>()
                .join("<br>")
        } else {
            inline_html(&groups[0], false, false)
        };
        return format!(r#"<p align="{align}">{inner}</p>"#);
    }
    let runs = block_runs(block);
    if runs.is_empty() {
        return String::new();
    }
    escape_line_start(&inline_md(&runs, false, false))
}

fn caption_markdown(block: &Block) -> String {
    let groups = block_line_groups(block);
    if groups.is_empty() {
        return String::new();
    }
    let runs = block_runs(block);
    let align = if block.align == "center" || block.align == "right" {
        block.align.as_str()
    } else {
        ""
    };
    if !align.is_empty() {
        let inner = groups
            .iter()
            .map(|group| inline_html(group, false, false))
            .collect::<Vec<_>>()
            .join("<br>");
        return format!(r#"<p align="{align}">{inner}</p>"#);
    }
    let mut text = inline_md(&runs, false, false);
    if !block.italic && !runs.iter().any(|run| run.italic) {
        text = format!("*{text}*");
    }
    text
}

fn list_markdown(block: &Block) -> (String, &'static str) {
    let runs = block_runs(block);
    let content = inline_md(&runs, false, false);
    let marker = block.marker.trim();
    if content.is_empty() && marker.is_empty() {
        return (String::new(), "");
    }
    if MARKER_DIGIT_RE.is_match(marker) {
        return (
            format!("{marker} {content}").trim_end().to_string(),
            "ordered",
        );
    }
    if MARKER_LETTER_RE.is_match(marker) {
        return (
            format!("{marker} {content}").trim_end().to_string(),
            "lettered",
        );
    }
    (format!("- {content}").trim_end().to_string(), "bullet")
}

fn cell_lines(cell: Option<&TableCell>, fallback: &str) -> Vec<Vec<TextRun>> {
    if let Some(cell) = cell {
        let mut lines = cell_visual_lines(cell);
        if lines.is_empty() && !fallback.is_empty() {
            lines = vec![vec![TextRun {
                text: fallback.to_string(),
                bold: cell.bold,
                italic: cell.italic,
                color: cell.color.clone(),
                font_name: cell.font_name.clone(),
                ..TextRun::default()
            }]];
        }
        if !lines.is_empty() {
            let block = Block::default();
            let normalized: Vec<Vec<TextRun>> = lines
                .into_iter()
                .map(|line| {
                    line.into_iter()
                        .filter(|run| !sanitize_text(&run.text).is_empty())
                        .map(|run| normalize_run(&run, &block, None, Some(cell)))
                        .collect()
                })
                .collect();
            return normalized;
        }
    }
    let text = sanitize_text(fallback);
    if text.is_empty() {
        return vec![Vec::new()];
    }
    text.split('\n')
        .map(|part| {
            vec![TextRun {
                text: part.to_string(),
                ..TextRun::default()
            }]
        })
        .collect()
}

fn cell_is_header(cell: Option<&TableCell>) -> bool {
    match cell {
        Some(cell) => cell.bold || !effective_fill(&cell.fill).is_empty(),
        None => false,
    }
}

fn cell_has_spans(cell: Option<&TableCell>) -> bool {
    match cell {
        Some(cell) => cell.rowspan.max(1) > 1 || cell.colspan.max(1) > 1,
        None => false,
    }
}

fn table_needs_html(table: &Table) -> bool {
    let grid = table.cell_grid();
    if grid.is_empty() {
        return false;
    }
    for row in &grid {
        for cell in row {
            let Some(cell) = cell else { continue };
            if cell_has_spans(Some(cell)) || !effective_fill(&cell.fill).is_empty() {
                return true;
            }
        }
    }
    false
}

fn table_column_aligns(table: &Table, cols: usize) -> Vec<String> {
    let grid = table.cell_grid();
    let mut aligns = Vec::with_capacity(cols);
    for c in 0..cols {
        let mut votes: Vec<(String, usize)> = Vec::new();
        if !grid.is_empty() {
            for row in &grid {
                let cell = row.get(c).and_then(|cell| cell.as_ref());
                if let Some(cell) = cell {
                    if matches!(cell.align.as_str(), "left" | "center" | "right") {
                        if let Some(entry) =
                            votes.iter_mut().find(|(align, _)| *align == cell.align)
                        {
                            entry.1 += 1;
                        } else {
                            votes.push((cell.align.clone(), 1));
                        }
                    }
                }
            }
        }
        if let Some((align, _)) = votes.iter().max_by_key(|(_, count)| *count) {
            aligns.push(align.clone());
        } else {
            aligns.push("left".to_string());
        }
    }
    aligns
}

fn pipe_table(table: &Table) -> String {
    let rows = table.normalized();
    if rows.is_empty() {
        return String::new();
    }
    let cols = rows[0].len();
    let grid = table.cell_grid();
    let cell_md =
        |r: usize, c: usize, rows: &Vec<Vec<String>>, grid: &Vec<Vec<Option<TableCell>>>| {
            let cell = if !grid.is_empty() && r < grid.len() && c < grid[r].len() {
                grid[r][c].as_ref()
            } else {
                None
            };
            let fallback = rows
                .get(r)
                .and_then(|row| row.get(c))
                .map(String::as_str)
                .unwrap_or("");
            let lines = cell_lines(cell, fallback);
            lines
                .iter()
                .map(|line| inline_md(line, r == 0 && cell_is_header(cell), true))
                .collect::<Vec<_>>()
                .join("<br>")
        };
    let aligns = table_column_aligns(table, cols);
    let header: Vec<String> = (0..cols).map(|c| cell_md(0, c, &rows, &grid)).collect();
    let separators: Vec<&str> = aligns
        .iter()
        .map(|align| match align.as_str() {
            "center" => ":---:",
            "right" => "---:",
            _ => "---",
        })
        .collect();
    let mut lines = vec![
        format!("| {} |", header.join(" | ")),
        format!("| {} |", separators.join(" | ")),
    ];
    for r in 1..rows.len() {
        let cells: Vec<String> = (0..cols).map(|c| cell_md(r, c, &rows, &grid)).collect();
        lines.push(format!("| {} |", cells.join(" | ")));
    }
    lines.join("\n")
}

fn html_cell(cell: Option<&TableCell>, fallback: &str, header: bool, on_fill: bool) -> String {
    let tag = if header { "th" } else { "td" };
    let mut attrs: Vec<String> = Vec::new();
    let align = cell
        .map(|cell| cell.align.as_str())
        .filter(|align| matches!(*align, "left" | "center" | "right"))
        .unwrap_or("");
    if !align.is_empty() {
        attrs.push(format!(r#"align="{align}""#));
    }
    if let Some(cell) = cell {
        if cell.colspan.max(1) > 1 {
            attrs.push(format!(r#"colspan="{}""#, cell.colspan));
        }
        if cell.rowspan.max(1) > 1 {
            attrs.push(format!(r#"rowspan="{}""#, cell.rowspan));
        }
        let fill = if !cell.fill.is_empty() {
            effective_fill(&cell.fill)
        } else {
            String::new()
        };
        if !fill.is_empty() {
            attrs.push(format!(r#"style="background-color:{fill}""#));
        }
    }
    let lines = cell_lines(cell, fallback);
    let mut parts: Vec<String> = Vec::new();
    for line in &lines {
        let mut html_runs = String::new();
        for run in line {
            let mut run = run.clone();
            if (run.color.is_empty() || run.color == "#000000")
                && cell.is_some_and(|cell| !cell.color.is_empty())
            {
                run.color = cell.expect("checked").color.clone();
            }
            html_runs.push_str(&html_run(&run, header, on_fill));
        }
        parts.push(html_runs);
    }
    let mut inner = parts.join("<br>");
    if inner.is_empty() {
        inner = "&nbsp;".to_string();
    }
    let attr_text = if attrs.is_empty() {
        String::new()
    } else {
        format!(" {}", attrs.join(" "))
    };
    format!("<{tag}{attr_text}>{inner}</{tag}>")
}

fn html_table(table: &Table) -> String {
    let rows = table.normalized();
    if rows.is_empty() {
        return String::new();
    }
    let cols = rows[0].len();
    let grid = table.cell_grid();
    let mut covered: std::collections::HashSet<(usize, usize)> = std::collections::HashSet::new();
    if !grid.is_empty() {
        for (r, row) in grid.iter().enumerate() {
            for (c, cell) in row.iter().enumerate() {
                let Some(cell) = cell else { continue };
                let rs = cell.rowspan.max(1) as usize;
                let cs = cell.colspan.max(1) as usize;
                for rr in r..(r + rs).min(rows.len()) {
                    for cc in c..(c + cs).min(cols) {
                        if (rr, cc) != (r, c) {
                            covered.insert((rr, cc));
                        }
                    }
                }
            }
        }
    }
    let first_row = grid.first();
    let header = first_row.is_some_and(|row| row.iter().any(|cell| cell_is_header(cell.as_ref())));
    let row_html = |r: usize| -> String {
        let mut row_cells: Vec<String> = Vec::new();
        for c in 0..cols {
            let cell = if !grid.is_empty() && r < grid.len() && c < grid[r].len() {
                grid[r][c].as_ref()
            } else {
                None
            };
            if cell.is_none() && covered.contains(&(r, c)) {
                continue;
            }
            let fallback = rows
                .get(r)
                .and_then(|row| row.get(c))
                .map(String::as_str)
                .unwrap_or("");
            let is_header = header && r == 0;
            let on_fill = cell.is_some_and(|cell| !effective_fill(&cell.fill).is_empty());
            row_cells.push(html_cell(cell, fallback, is_header, on_fill));
        }
        format!("<tr>{}</tr>", row_cells.join(""))
    };
    let mut lines = vec![
        r#"<table border="1" cellspacing="0" cellpadding="4" style="border-collapse: collapse;">"#
            .to_string(),
    ];
    if !table.col_edges.is_empty() && table.col_edges.len() == cols + 1 {
        let total = (table.col_edges[cols] - table.col_edges[0]).max(1.0);
        let mut widths = String::new();
        for c in 0..cols {
            let width = (table.col_edges[c + 1] - table.col_edges[c]) / total * 100.0;
            widths.push_str(&format!(r#"<col style="width: {width:.1}%;">"#));
        }
        lines.push(format!("<colgroup>{widths}</colgroup>"));
    }
    if header {
        lines.push("<thead>".to_string());
        lines.push(row_html(0));
        lines.push("</thead>".to_string());
        if rows.len() > 1 {
            lines.push("<tbody>".to_string());
            for r in 1..rows.len() {
                lines.push(row_html(r));
            }
            lines.push("</tbody>".to_string());
        }
    } else {
        for r in 0..rows.len() {
            lines.push(row_html(r));
        }
    }
    lines.push("</table>".to_string());
    lines.join("\n")
}

fn table_markdown(table: Option<&Table>) -> String {
    let Some(table) = table else {
        return String::new();
    };
    if table.rows.is_empty() {
        return String::new();
    }
    if table_needs_html(table) {
        html_table(table)
    } else {
        pipe_table(table)
    }
}

fn image_markdown(block: &Block, index: usize) -> String {
    let Some(image) = block.image.as_ref() else {
        return String::new();
    };
    if image.data.is_empty() {
        return String::new();
    }
    let ext = image.ext.to_lowercase().trim_start_matches('.').to_string();
    let mime = MIME_BY_EXT
        .iter()
        .find(|(candidate, _)| *candidate == ext)
        .map(|(_, mime)| (*mime).to_string())
        .unwrap_or_else(|| format!("image/{ext}"));
    let encoded = base64::engine::general_purpose::STANDARD.encode(&image.data);
    let alt = if index == 0 {
        "image".to_string()
    } else {
        format!("image {index}")
    };
    format!("![{alt}](data:{mime};base64,{encoded})")
}

fn render_page(page: &Page, image_counter: &mut usize) -> String {
    let page_width = if page.width != 0.0 { page.width } else { 595.0 };
    let content_w = (page_width * 0.82).max(72.0);
    let blocks = prepare_flow_blocks(page, content_w);
    let mut chunks: Vec<String> = Vec::new();
    let mut previous_kind = String::new();
    for block in &blocks {
        let mut kind = block.kind.clone();
        let markdown = match block.kind.as_str() {
            "heading" => heading_markdown(block),
            "bullet" => {
                let (markdown, list_kind) = list_markdown(block);
                if !list_kind.is_empty() {
                    kind = list_kind.to_string();
                }
                markdown
            }
            "caption" => caption_markdown(block),
            "paragraph" => paragraph_markdown(block),
            "table" => table_markdown(block.table.as_ref()),
            "image" => {
                *image_counter += 1;
                image_markdown(block, *image_counter)
            }
            _ => {
                if !block.text.is_empty() && block.kind != "footer" {
                    let runs = block_runs(block);
                    if runs.is_empty() {
                        String::new()
                    } else {
                        inline_md(&runs, false, false)
                    }
                } else {
                    String::new()
                }
            }
        };
        if markdown.trim().is_empty() {
            continue;
        }
        if !chunks.is_empty() {
            if (previous_kind == "bullet" || previous_kind == "ordered") && kind == previous_kind {
                chunks.push(format!("\n{markdown}"));
            } else if previous_kind == "lettered" && kind == "lettered" {
                chunks.push(format!("  \n{markdown}"));
            } else {
                chunks.push(format!("\n\n{markdown}"));
            }
        } else {
            chunks.push(markdown);
        }
        previous_kind = kind;
    }
    chunks.concat()
}

/// Render a `Document` to Markdown (UTF-8 string, trailing newline when non-empty).
pub fn render_markdown(doc: &Document) -> String {
    let mut image_counter = 0usize;
    let page_texts: Vec<String> = doc
        .pages
        .iter()
        .map(|page| render_page(page, &mut image_counter))
        .collect();
    let mut parts: Vec<String> = Vec::new();
    for page_text in page_texts {
        if page_text.trim().is_empty() {
            continue;
        }
        if !parts.is_empty() {
            parts.push(
                r#"<div class="md-page-break" style="page-break-after: always;"></div>"#
                    .to_string(),
            );
        }
        parts.push(page_text);
    }
    let body = parts.join("\n\n");
    if body.is_empty() {
        String::new()
    } else {
        format!("{}\n", body.trim_end())
    }
}
