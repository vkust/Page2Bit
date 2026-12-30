//! DOCX package assembly (direct OOXML, python-docx-compatible template parts).

use std::collections::BTreeSet;
use std::io::{Cursor, Write};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::common::{emu, escape_attr, escape_text, pt_emu_trunc, py_round};

const DOC_HEADER: &str = include_str!("../../assets/docx/document_header.xml");
const APP_XML: &str = include_str!("../../assets/docx/docProps/app.xml");
const STYLES_TEMPLATE: &str = include_str!("../../assets/docx/word/styles.xml");
const SETTINGS_XML: &str = include_str!("../../assets/docx/word/settings.xml");
const WEB_SETTINGS_XML: &str = include_str!("../../assets/docx/word/webSettings.xml");
const FONT_TABLE_XML: &str = include_str!("../../assets/docx/word/fontTable.xml");
const THEME_XML: &str = include_str!("../../assets/docx/word/theme/theme1.xml");
const NUMBERING_TEMPLATE: &str = include_str!("../../assets/docx/word/numbering.xml");

const BASE_NUMBER_ABSTRACT_ID: &str = "7";
const FIRST_NUMBERED_LIST_ID: u32 = 10;
const FIRST_IMAGE_REL_ID: u32 = 9;

#[derive(Clone, Debug)]
pub struct StyleConfig {
    pub normal_font: String,
    pub normal_size_pt: f64,
    pub space_before_twips: i64,
    pub space_after_twips: i64,
    /// `Some(1.0)` sets `w:line="240" w:lineRule="auto"` in Normal spacing.
    pub normal_line_spacing: Option<f64>,
    pub patch_char_styles: bool,
}

#[derive(Clone, Debug)]
pub struct CoreProps {
    pub title: String,
    pub comments: String,
    pub category: String,
}

#[derive(Clone, Debug)]
pub struct SectionProps {
    pub page_w: f64,
    pub page_h: f64,
    /// left, right, top, bottom (points).
    pub margins: [f64; 4],
    pub header_pt: f64,
    pub footer_pt: f64,
}

impl SectionProps {
    pub fn sectpr_xml(&self) -> String {
        self.sectpr_xml_with_rsid(true)
    }

    pub fn sectpr_xml_with_rsid(&self, with_rsid: bool) -> String {
        let mut pg_sz = format!(
            r#"<w:pgSz w:w="{}" w:h="{}""#,
            super::common::twips(self.page_w),
            super::common::twips(self.page_h)
        );
        if self.page_w > self.page_h {
            pg_sz.push_str(r#" w:orient="landscape""#);
        }
        pg_sz.push_str("/>");
        let [left, right, top, bottom] = self.margins;
        let rsid = if with_rsid {
            r#" w:rsidR="00FC693F" w:rsidRPr="0006063C" w:rsidSect="00034616""#
        } else {
            ""
        };
        format!(
            r#"<w:sectPr{rsid}>{pg_sz}<w:pgMar w:top="{}" w:right="{}" w:bottom="{}" w:left="{}" w:header="{}" w:footer="{}" w:gutter="0"/><w:cols w:space="720"/><w:docGrid w:linePitch="360"/></w:sectPr>"#,
            super::common::twips(top),
            super::common::twips(right),
            super::common::twips(bottom),
            super::common::twips(left),
            super::common::twips(self.header_pt),
            super::common::twips(self.footer_pt)
        )
    }
}

struct ImagePart {
    data: Vec<u8>,
    name: String,
    ext: String,
    rel_id: String,
}

pub struct DocxBuilder {
    pub style: StyleConfig,
    pub core: CoreProps,
    section: SectionProps,
    body: Vec<String>,
    images: Vec<ImagePart>,
    image_exts: BTreeSet<String>,
    next_doc_pr_id: u32,
    numbering_starts: Vec<u32>,
}

impl DocxBuilder {
    pub fn new(style: StyleConfig, core: CoreProps, section: SectionProps) -> Self {
        Self {
            style,
            core,
            section,
            body: Vec::new(),
            images: Vec::new(),
            image_exts: BTreeSet::new(),
            next_doc_pr_id: 0,
            numbering_starts: Vec::new(),
        }
    }

    pub fn set_first_section(&mut self, section: SectionProps) {
        self.section = section;
    }

    pub fn add_section(&mut self, section: SectionProps) {
        let previous = self.section.sectpr_xml_with_rsid(false);
        self.body
            .push(format!("<w:p><w:pPr>{previous}</w:pPr></w:p>"));
        self.section = section;
    }

    pub fn push_xml(&mut self, xml: impl Into<String>) {
        self.body.push(xml.into());
    }

    pub(crate) fn push_body_slot(&mut self, xml: String) -> usize {
        self.body.push(xml);
        self.body.len() - 1
    }

    pub(crate) fn set_body(&mut self, idx: usize, xml: String) {
        self.body[idx] = xml;
    }

    pub(crate) fn body_item(&self, idx: usize) -> Option<&String> {
        self.body.get(idx)
    }

    pub fn next_picture_id(&mut self) -> u32 {
        self.next_doc_pr_id += 1;
        self.next_doc_pr_id
    }

    /// Register (or reuse) an image part; returns `(relationship_id, ext)`.
    pub fn add_image(&mut self, data: &[u8], ext_hint: &str) -> (String, String) {
        if let Some(existing) = self.images.iter().find(|part| part.data == data) {
            return (existing.rel_id.clone(), existing.ext.clone());
        }
        let ext = detect_image_ext(data, ext_hint);
        let index = self.images.len();
        let name = format!("image{}.{}", index + 1, ext);
        let rel_id = format!("rId{}", FIRST_IMAGE_REL_ID + index as u32);
        self.image_exts.insert(ext.clone());
        self.images.push(ImagePart {
            data: data.to_vec(),
            name: name.clone(),
            ext: ext.clone(),
            rel_id: rel_id.clone(),
        });
        (rel_id, ext)
    }

    /// Clone List Number's base numbering with a new numId/startOverride.
    pub fn new_numbered_list(&mut self, start: u32) -> u32 {
        let num_id = FIRST_NUMBERED_LIST_ID + self.numbering_starts.len() as u32;
        self.numbering_starts.push(start.max(1));
        num_id
    }

    pub fn build(&self) -> Result<Vec<u8>, String> {
        let styles_xml = build_styles(&self.style);
        let numbering_xml = build_numbering(&self.numbering_starts);
        let core_xml = build_core(&self.core);
        let mut document = String::from(DOC_HEADER);
        for element in &self.body {
            document.push_str(element);
        }
        document.push_str(&self.section.sectpr_xml());
        document.push_str("</w:body></w:document>");

        let mut document_rels = String::from(
            r#"<?xml version='1.0' encoding='UTF-8' standalone='yes'?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/><Relationship Id="rId6" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/webSettings" Target="webSettings.xml"/><Relationship Id="rId7" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/fontTable" Target="fontTable.xml"/><Relationship Id="rId8" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="theme/theme1.xml"/>"#,
        );
        for image in &self.images {
            document_rels.push_str(&format!(
                r#"<Relationship Id="{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/{}"/>"#,
                image.rel_id, image.name
            ));
        }
        document_rels.push_str("</Relationships>");

        let mut content_types = String::from(
            r#"<?xml version='1.0' encoding='UTF-8' standalone='yes'?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="jpeg" ContentType="image/jpeg"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>"#,
        );
        for ext in &self.image_exts {
            if ext == "jpeg" {
                continue;
            }
            let mime = image_mime(ext);
            content_types.push_str(&format!(
                r#"<Default Extension="{ext}" ContentType="{mime}"/>"#
            ));
        }
        for (part, kind) in [
            (
                "/docProps/app.xml",
                "application/vnd.openxmlformats-officedocument.extended-properties+xml",
            ),
            (
                "/docProps/core.xml",
                "application/vnd.openxmlformats-package.core-properties+xml",
            ),
            (
                "/word/document.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
            ),
            (
                "/word/fontTable.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.fontTable+xml",
            ),
            (
                "/word/numbering.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml",
            ),
            (
                "/word/settings.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml",
            ),
            (
                "/word/styles.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml",
            ),
            (
                "/word/theme/theme1.xml",
                "application/vnd.openxmlformats-officedocument.theme+xml",
            ),
            (
                "/word/webSettings.xml",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.webSettings+xml",
            ),
        ] {
            content_types.push_str(&format!(
                r#"<Override PartName="{part}" ContentType="{kind}"/>"#
            ));
        }
        content_types.push_str("</Types>");

        let root_rels = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes'?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/></Relationships>"#;

        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let mut write_file = |name: &str, bytes: &[u8]| -> Result<(), String> {
            writer
                .start_file(name, options)
                .map_err(|err| format!("zip start {name}: {err}"))?;
            writer
                .write_all(bytes)
                .map_err(|err| format!("zip write {name}: {err}"))
        };
        write_file("[Content_Types].xml", content_types.as_bytes())?;
        write_file("_rels/.rels", root_rels.as_bytes())?;
        write_file("docProps/app.xml", APP_XML.as_bytes())?;
        write_file("docProps/core.xml", core_xml.as_bytes())?;
        write_file("word/document.xml", document.as_bytes())?;
        write_file("word/_rels/document.xml.rels", document_rels.as_bytes())?;
        write_file("word/styles.xml", styles_xml.as_bytes())?;
        write_file("word/settings.xml", SETTINGS_XML.as_bytes())?;
        write_file("word/webSettings.xml", WEB_SETTINGS_XML.as_bytes())?;
        write_file("word/fontTable.xml", FONT_TABLE_XML.as_bytes())?;
        write_file("word/theme/theme1.xml", THEME_XML.as_bytes())?;
        write_file("word/numbering.xml", numbering_xml.as_bytes())?;
        for image in &self.images {
            write_file(&format!("word/media/{}", image.name), &image.data)?;
        }
        let cursor = writer
            .finish()
            .map_err(|err| format!("zip finish: {err}"))?;
        Ok(cursor.into_inner())
    }
}

fn image_mime(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "tiff" | "tif" => "image/tiff",
        "emf" => "image/x-emf",
        "wmf" => "image/x-wmf",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

pub fn detect_image_ext(data: &[u8], fallback: &str) -> String {
    if data.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return "png".to_string();
    }
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "jpg".to_string();
    }
    if data.starts_with(b"GIF8") {
        return "gif".to_string();
    }
    if data.starts_with(b"BM") {
        return "bmp".to_string();
    }
    if data.starts_with(&[b'I', b'I', 0x2A, 0x00]) || data.starts_with(&[b'M', b'M', 0x00, 0x2A]) {
        return "tiff".to_string();
    }
    let ext = fallback.trim().trim_start_matches('.').to_ascii_lowercase();
    match ext.as_str() {
        "" => "png".to_string(),
        "jpeg" => "jpg".to_string(),
        other => other.to_string(),
    }
}

fn build_core(core: &CoreProps) -> String {
    let title = if core.title.is_empty() {
        "<dc:title/>".to_string()
    } else {
        format!("<dc:title>{}</dc:title>", escape_text(&core.title))
    };
    format!(
        r#"<?xml version='1.0' encoding='UTF-8' standalone='yes'?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:dcmitype="http://purl.org/dc/dcmitype/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">{title}<dc:subject/><dc:creator>python-docx</dc:creator><cp:keywords/><dc:description>{}</dc:description><cp:lastModifiedBy/><cp:revision>1</cp:revision><dcterms:created xsi:type="dcterms:W3CDTF">2013-12-23T23:15:00Z</dcterms:created><dcterms:modified xsi:type="dcterms:W3CDTF">2013-12-23T23:15:00Z</dcterms:modified><cp:category>{}</cp:category></cp:coreProperties>"#,
        escape_text(&core.comments),
        escape_text(&core.category)
    )
}

fn build_numbering(starts: &[u32]) -> String {
    if starts.is_empty() {
        return NUMBERING_TEMPLATE.to_string();
    }
    let mut added = String::new();
    for (index, start) in starts.iter().enumerate() {
        let num_id = FIRST_NUMBERED_LIST_ID + index as u32;
        added.push_str(&format!(
            r#"<w:num w:numId="{num_id}"><w:abstractNumId w:val="{BASE_NUMBER_ABSTRACT_ID}"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="{start}"/></w:lvlOverride></w:num>"#
        ));
    }
    if let Some(pos) = NUMBERING_TEMPLATE.rfind("</w:numbering>") {
        let mut xml = String::with_capacity(NUMBERING_TEMPLATE.len() + added.len());
        xml.push_str(&NUMBERING_TEMPLATE[..pos]);
        xml.push_str(&added);
        xml.push_str(&NUMBERING_TEMPLATE[pos..]);
        xml
    } else {
        NUMBERING_TEMPLATE.to_string()
    }
}

fn find_style_range(styles: &str, style_id: &str) -> Option<(usize, usize)> {
    let needle = format!(r#"w:styleId="{style_id}""#);
    let attr_pos = styles.find(&needle)?;
    let start = styles[..attr_pos].rfind("<w:style")?;
    let rel_end = styles[attr_pos..].find("</w:style>")?;
    let end = attr_pos + rel_end + "</w:style>".len();
    Some((start, end))
}

fn patch_heading_style(
    styles: &mut String,
    style_id: &str,
    font: &str,
    patch_color: bool,
    ensure_bold: bool,
) {
    let Some((start, end)) = find_style_range(styles, style_id) else {
        return;
    };
    let element = styles[start..end].to_string();
    let Some(rpr_start) = element.find("<w:rPr>") else {
        return;
    };
    let Some(rpr_rel_end) = element[rpr_start..].find("</w:rPr>") else {
        return;
    };
    let rpr_end = rpr_start + rpr_rel_end;
    let mut rpr = element[rpr_start + "<w:rPr>".len()..rpr_end].to_string();
    if let Some(rf_start) = rpr.find("<w:rFonts") {
        if let Some(rf_rel_end) = rpr[rf_start..].find("/>") {
            let rf_end = rf_start + rf_rel_end + 2;
            let mut tag = rpr[rf_start..rf_end - 2].to_string();
            tag.push_str(&format!(
                r#" w:ascii="{}" w:hAnsi="{}"/>"#,
                escape_attr(font),
                escape_attr(font)
            ));
            rpr.replace_range(rf_start..rf_end, &tag);
        }
    }
    if patch_color {
        if let Some(color_start) = rpr.find("<w:color") {
            if let Some(color_rel_end) = rpr[color_start..].find("/>") {
                let color_end = color_start + color_rel_end + 2;
                rpr.replace_range(color_start..color_end, r#"<w:color w:val="000000"/>"#);
            }
        }
    }
    if ensure_bold && !rpr.contains("<w:b/>") && !rpr.contains("<w:b ") {
        let mut insert_at = 0usize;
        if let Some(rf_start) = rpr.find("<w:rFonts") {
            if let Some(rf_rel_end) = rpr[rf_start..].find("/>") {
                insert_at = rf_start + rf_rel_end + 2;
            }
        }
        rpr.insert_str(insert_at, "<w:b/><w:bCs/>");
    }
    let mut modified = String::new();
    modified.push_str(&element[..rpr_start]);
    modified.push_str("<w:rPr>");
    modified.push_str(&rpr);
    modified.push_str(&element[rpr_end..]);
    styles.replace_range(start..end, &modified);
}

fn build_styles(style: &StyleConfig) -> String {
    let mut styles = STYLES_TEMPLATE.to_string();
    if let Some((start, end)) = find_style_range(&styles, "Normal") {
        let mut spacing = format!(
            r#"<w:spacing w:before="{}" w:after="{}""#,
            style.space_before_twips, style.space_after_twips
        );
        if let Some(line_spacing) = style.normal_line_spacing {
            let line = py_round(line_spacing * 240.0, 0) as i64;
            spacing.push_str(&format!(r#" w:line="{line}" w:lineRule="auto""#));
        }
        spacing.push_str("/>");
        let emu_pt = pt_emu_trunc(style.normal_size_pt);
        let sz = ((emu_pt as f64 / 12700.0) * 2.0) as i64;
        let family = escape_attr(&style.normal_font);
        let normal = format!(
            r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/><w:rsid w:val="00FC693F"/><w:pPr>{spacing}</w:pPr><w:rPr><w:rFonts w:ascii="{family}" w:hAnsi="{family}"/><w:sz w:val="{sz}"/></w:rPr></w:style>"#
        );
        styles.replace_range(start..end, &normal);
    }
    for level in 1..=4 {
        patch_heading_style(
            &mut styles,
            &format!("Heading{level}"),
            &style.normal_font,
            true,
            false,
        );
        if style.patch_char_styles {
            patch_heading_style(
                &mut styles,
                &format!("Heading{level}Char"),
                &style.normal_font,
                true,
                true,
            );
        }
    }
    styles
}

pub fn inline_picture_run_xml(
    rel_id: &str,
    ext: &str,
    doc_pr_id: u32,
    cx_emu: i64,
    cy_emu: i64,
) -> String {
    let filename = format!("image.{ext}");
    format!(
        r#"<w:r><w:drawing><wp:inline xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><wp:extent cx="{cx_emu}" cy="{cy_emu}"/><wp:docPr id="{doc_pr_id}" name="Picture {doc_pr_id}"/><wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></wp:cNvGraphicFramePr><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="0" name="{filename}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{rel_id}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx_emu}" cy="{cy_emu}"/></a:xfrm><a:prstGeom prst="rect"/></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
    )
}

#[allow(clippy::too_many_arguments)]
pub fn anchored_picture_run_xml(
    rel_id: &str,
    ext: &str,
    doc_pr_id: u32,
    x_pt: f64,
    y_pt: f64,
    width_pt: f64,
    height_pt: f64,
    rel_height: i64,
    behind: bool,
) -> String {
    let cx = emu(width_pt);
    let cy = emu(height_pt);
    let pic_cx = pt_emu_trunc(width_pt);
    let pic_cy = pt_emu_trunc(height_pt);
    let ox = emu(x_pt);
    let oy = emu(y_pt);
    let behind_doc = if behind { 1 } else { 0 };
    let filename = format!("image.{ext}");
    format!(
        r#"<w:r><w:drawing><wp:anchor xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="{rel_height}" behindDoc="{behind_doc}" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="page"><wp:posOffset>{ox}</wp:posOffset></wp:positionH><wp:positionV relativeFrom="page"><wp:posOffset>{oy}</wp:posOffset></wp:positionV><wp:extent cx="{cx}" cy="{cy}"/><wp:wrapNone/><wp:docPr id="{doc_pr_id}" name="Picture {doc_pr_id}"/><wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></wp:cNvGraphicFramePr><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="0" name="{filename}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{rel_id}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{pic_cx}" cy="{pic_cy}"/></a:xfrm><a:prstGeom prst="rect"/></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>"#
    )
}

/// Render a Document to DOCX bytes.
pub fn render_docx_bytes(doc: &crate::model::Document, mode: &str) -> Result<Vec<u8>, String> {
    super::render_docx_mode_bytes(doc, mode)
}

/// Render a Document to a DOCX file.
pub fn render_docx(doc: &crate::model::Document, out_path: &str, mode: &str) -> Result<(), String> {
    let bytes = render_docx_bytes(doc, mode)?;
    std::fs::write(out_path, bytes).map_err(|err| format!("cannot write {out_path}: {err}"))
}
