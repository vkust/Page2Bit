//! Core page rendering, text/search, region render and page image export.

use std::fs;
use std::path::{Path, PathBuf};

use image::{ImageFormat, RgbImage};
use page2bit_core::error::ErrorKind;
use page2bit_core::page_set::{probe_source, PageSet, SourceInfo, SourceKind};
use page2bit_core::pdf_view::{
    export_page_images, page_text, render_image_page, render_pdf_page, search_page, ExportScale,
    ImageExportFormat, PageText, PdfGlyph,
};

fn sample_pdf() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/quarterly-review.pdf")
}

fn pdfium_ready() -> bool {
    page2bit_core::pdfium::pdfium_available()
}

fn write_png_320x200(path: &Path) {
    let mut image = RgbImage::new(320, 200);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        *pixel = image::Rgb([(x % 256) as u8, (y % 256) as u8, 128]);
    }
    image.save(path).unwrap();
}

fn cyclic_pdf_bytes(media_box: &str, rotate: i32, content: &str) -> Vec<u8> {
    let page = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [{media_box}] /Rotate {rotate} \
         /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>"
    );
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        page.into_bytes(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        )
        .into_bytes(),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in &offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

#[test]
fn page_text_and_search_on_sample_pdf() {
    if !pdfium_ready() {
        return;
    }
    let pdfium = page2bit_core::pdfium::pdfium().unwrap();
    let doc = pdfium.load_pdf_from_file(&sample_pdf(), None).unwrap();
    let page = doc.pages().get(0).unwrap();
    let width = f64::from(page.width().value);
    let height = f64::from(page.height().value);
    drop(page);

    let text = page_text(&doc, 0, 0).unwrap();
    assert!(
        text.text.contains("Quarterly Operations Review"),
        "page text: {:?}",
        text.text
    );
    assert!(!text.glyphs.is_empty());

    let hits = search_page(&text, "quarterly", false);
    assert!(!hits.is_empty(), "expected case-insensitive hit");
    for bbox in &hits {
        assert!(
            bbox[2] > bbox[0] && bbox[3] > bbox[1],
            "empty bbox {bbox:?}"
        );
        assert!(
            bbox[0] >= -0.5 && bbox[1] >= -0.5 && bbox[2] <= width + 0.5 && bbox[3] <= height + 0.5,
            "bbox {bbox:?} outside {width}x{height}"
        );
    }
    assert!(search_page(&text, "quarterly", true).is_empty());
    assert!(!search_page(&text, "Quarterly", true).is_empty());
    assert!(search_page(&text, "", false).is_empty());
    assert!(search_page(&text, "", true).is_empty());
}

#[test]
fn render_pdf_page_handles_rotation_clip_and_validation() {
    if !pdfium_ready() {
        return;
    }
    let pdfium = page2bit_core::pdfium::pdfium().unwrap();
    let doc = pdfium.load_pdf_from_file(&sample_pdf(), None).unwrap();
    let page = doc.pages().get(0).unwrap();
    let width = f64::from(page.width().value);
    let height = f64::from(page.height().value);
    drop(page);

    let full = render_pdf_page(&doc, 0, 0, 1.0, None).unwrap();
    assert!(
        (full.width as f64 - width).abs() <= 1.0,
        "width {} vs {width}",
        full.width
    );
    assert!(
        (full.height as f64 - height).abs() <= 1.0,
        "height {} vs {height}",
        full.height
    );
    assert_eq!(full.rgba.len(), full.width * full.height * 4);
    let first = [full.rgba[0], full.rgba[1], full.rgba[2], full.rgba[3]];
    assert!(
        full.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| *pixel != first),
        "rendered page is uniform"
    );

    let rotated = render_pdf_page(&doc, 0, 90, 1.0, None).unwrap();
    assert!(
        (rotated.width as f64 - height).abs() <= 1.0,
        "rotated width {} vs {height}",
        rotated.width
    );
    assert!(
        (rotated.height as f64 - width).abs() <= 1.0,
        "rotated height {} vs {width}",
        rotated.height
    );
    assert_eq!(rotated.rgba.len(), rotated.width * rotated.height * 4);

    let equivalent = render_pdf_page(&doc, 0, -270, 1.0, None).unwrap();
    assert_eq!(equivalent.width, rotated.width);
    assert_eq!(equivalent.height, rotated.height);
    assert_eq!(equivalent.rgba, rotated.rgba);

    let clipped = render_pdf_page(&doc, 0, 90, 1.0, Some([10.0, 20.0, 110.0, 70.0])).unwrap();
    assert!(
        (clipped.width as i64 - 100).abs() <= 1,
        "clip width {}",
        clipped.width
    );
    assert!(
        (clipped.height as i64 - 50).abs() <= 1,
        "clip height {}",
        clipped.height
    );
    assert_eq!(clipped.rgba.len(), clipped.width * clipped.height * 4);

    let clamped = render_pdf_page(&doc, 0, 0, 1.0, Some([-10.0, -10.0, 50.0, 50.0])).unwrap();
    assert!(
        (clamped.width as i64 - 50).abs() <= 1,
        "clamped width {}",
        clamped.width
    );
    assert!(
        (clamped.height as i64 - 50).abs() <= 1,
        "clamped height {}",
        clamped.height
    );

    let err = render_pdf_page(&doc, 0, 0, 1.0, Some([100.0, 10.0, 50.0, 20.0])).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Value);
    let err = render_pdf_page(&doc, 0, 0, 1.0, Some([f64::NAN, 0.0, 50.0, 20.0])).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Value);
    let err = render_pdf_page(&doc, 0, 0, 1.0, Some([1000.0, 10.0, 1100.0, 20.0])).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Value);
    assert_eq!(
        render_pdf_page(&doc, 0, 45, 1.0, None).unwrap_err().kind,
        ErrorKind::Value
    );
    assert_eq!(
        render_pdf_page(&doc, 0, -30, 1.0, None).unwrap_err().kind,
        ErrorKind::Value
    );
    assert_eq!(
        render_pdf_page(&doc, 0, 0, 0.0, None).unwrap_err().kind,
        ErrorKind::Value
    );
    assert_eq!(
        render_pdf_page(&doc, 0, 0, f32::NAN, None)
            .unwrap_err()
            .kind,
        ErrorKind::Value
    );
    assert_eq!(
        render_pdf_page(&doc, 99, 0, 1.0, None).unwrap_err().kind,
        ErrorKind::Value
    );
}

#[test]
fn page_text_rotated_90_keeps_glyphs_in_displayed_bounds() {
    if !pdfium_ready() {
        return;
    }
    let pdfium = page2bit_core::pdfium::pdfium().unwrap();
    let doc = pdfium.load_pdf_from_file(&sample_pdf(), None).unwrap();
    let page = doc.pages().get(0).unwrap();
    let base_w = f64::from(page.width().value);
    let base_h = f64::from(page.height().value);
    drop(page);

    let rotated = page_text(&doc, 0, 90).unwrap();
    assert!(
        rotated.text.contains("Quarterly Operations Review"),
        "rotated page text: {:?}",
        rotated.text
    );
    assert!(!rotated.glyphs.is_empty());
    for glyph in &rotated.glyphs {
        let [x0, y0, x1, y1] = glyph.bbox;
        assert!(
            x0 >= -0.5 && x1 <= base_h + 0.5,
            "x {:?} not in 0..{base_h}",
            glyph.bbox
        );
        assert!(
            y0 >= -0.5 && y1 <= base_w + 0.5,
            "y {:?} not in 0..{base_w}",
            glyph.bbox
        );
        assert!(x1 >= x0 && y1 >= y0);
    }

    let hits = search_page(&rotated, "quarterly", false);
    assert!(!hits.is_empty());
    for bbox in &hits {
        assert!(bbox[0] >= -0.5 && bbox[2] <= base_h + 0.5, "{bbox:?}");
        assert!(bbox[1] >= -0.5 && bbox[3] <= base_w + 0.5, "{bbox:?}");
    }

    let equivalent = page_text(&doc, 0, -270).unwrap();
    assert_eq!(equivalent.text, rotated.text);

    let err = page_text(&doc, 0, 45).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Value);
    let err = page_text(&doc, 99, 0).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Value);
}

#[test]
fn render_pdf_page_respects_intrinsic_rotation() {
    if !pdfium_ready() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("rotated.pdf");
    fs::write(
        &path,
        cyclic_pdf_bytes("0 0 200 300", 90, "BT /F1 12 Tf 20 280 Td (Hello) Tj ET"),
    )
    .unwrap();
    let pdfium = page2bit_core::pdfium::pdfium().unwrap();
    let doc = pdfium.load_pdf_from_file(&path, None).unwrap();
    assert_eq!(doc.pages().len(), 1);

    // Absolute final rotation 0 undoes the intrinsic /Rotate 90 -> base 200x300.
    let unrotated = render_pdf_page(&doc, 0, 0, 1.0, None).unwrap();
    assert!(
        (unrotated.width as i64 - 200).abs() <= 1,
        "unrotated width {}",
        unrotated.width
    );
    assert!(
        (unrotated.height as i64 - 300).abs() <= 1,
        "unrotated height {}",
        unrotated.height
    );
    // Absolute final rotation 90 is the page's intrinsic display size 300x200.
    let intrinsic = render_pdf_page(&doc, 0, 90, 1.0, None).unwrap();
    assert!(
        (intrinsic.width as i64 - 300).abs() <= 1,
        "intrinsic width {}",
        intrinsic.width
    );
    assert!(
        (intrinsic.height as i64 - 200).abs() <= 1,
        "intrinsic height {}",
        intrinsic.height
    );

    // Absolute rotation 0 shows the raw page orientation: the text sits in the
    // top-left area and the bottom-left area is blank.
    assert!(has_dark_pixels(&unrotated, 0, 0, 100, 60));
    assert!(!has_dark_pixels(&unrotated, 0, 150, 100, 300));
    // Absolute rotation 90 rotates the text clockwise into the top-right area.
    assert!(has_dark_pixels(&intrinsic, 240, 0, 300, 80));
    assert!(!has_dark_pixels(&intrinsic, 0, 120, 100, 200));

    let text = page_text(&doc, 0, 0).unwrap();
    assert!(text.text.contains("Hello"), "text: {:?}", text.text);
    for glyph in &text.glyphs {
        let [x0, y0, x1, y1] = glyph.bbox;
        assert!(x0 >= -0.5 && x1 <= 200.5, "x {:?}", glyph.bbox);
        assert!(y0 >= -0.5 && y1 <= 300.5, "y {:?}", glyph.bbox);
    }
    let rotated = page_text(&doc, 0, 90).unwrap();
    assert!(rotated.text.contains("Hello"), "text: {:?}", rotated.text);
    for glyph in &rotated.glyphs {
        let [x0, y0, x1, y1] = glyph.bbox;
        assert!(x0 >= -0.5 && x1 <= 300.5, "x {:?}", glyph.bbox);
        assert!(y0 >= -0.5 && y1 <= 200.5, "y {:?}", glyph.bbox);
    }

    // Text authored sideways in raw page space (as on real /Rotate pages):
    // with the page's intrinsic rotation it displays as a horizontal line.
    let sideways_path = tmp.path().join("sideways.pdf");
    fs::write(
        &sideways_path,
        cyclic_pdf_bytes(
            "0 0 200 300",
            90,
            "BT /F1 12 Tf 0 1 -1 0 40 40 Tm (Hello) Tj ET",
        ),
    )
    .unwrap();
    let sideways_doc = pdfium.load_pdf_from_file(&sideways_path, None).unwrap();
    let sideways = page_text(&sideways_doc, 0, 90).unwrap();
    assert!(
        sideways.text.contains("Hello"),
        "sideways text: {:?}",
        sideways.text
    );
    for glyph in &sideways.glyphs {
        let [x0, y0, x1, y1] = glyph.bbox;
        assert!(x0 >= -0.5 && x1 <= 300.5, "x {:?}", glyph.bbox);
        assert!(y0 >= -0.5 && y1 <= 200.5, "y {:?}", glyph.bbox);
    }
}

fn has_dark_pixels(
    rendered: &page2bit_core::pdf_view::RenderedPage,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) -> bool {
    for y in y0..y1.min(rendered.height) {
        for x in x0..x1.min(rendered.width) {
            let offset = (y * rendered.width + x) * 4;
            let pixel = &rendered.rgba[offset..offset + 4];
            if pixel[0] < 200 && pixel[1] < 200 && pixel[2] < 200 {
                return true;
            }
        }
    }
    false
}

fn write_jpeg_with_orientation(path: &Path, orientation: u16) {
    let mut image = RgbImage::new(320, 160);
    for (x, _y, pixel) in image.enumerate_pixels_mut() {
        *pixel = if x < 160 {
            image::Rgb([220, 30, 30])
        } else {
            image::Rgb([30, 30, 220])
        };
    }
    image.save(path).unwrap();
    let raw = fs::read(path).unwrap();
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II");
    tiff.extend_from_slice(&42u16.to_le_bytes());
    tiff.extend_from_slice(&8u32.to_le_bytes());
    tiff.extend_from_slice(&1u16.to_le_bytes());
    tiff.extend_from_slice(&0x0112u16.to_le_bytes());
    tiff.extend_from_slice(&3u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&orientation.to_le_bytes());
    tiff.extend_from_slice(&[0, 0]);
    tiff.extend_from_slice(&0u32.to_le_bytes());
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(&tiff);
    let mut app1 = Vec::new();
    app1.extend_from_slice(&[0xFF, 0xE1]);
    app1.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    app1.extend_from_slice(&payload);
    let mut out = Vec::with_capacity(raw.len() + app1.len());
    out.extend_from_slice(&raw[..2]);
    out.extend_from_slice(&app1);
    out.extend_from_slice(&raw[2..]);
    fs::write(path, &out).unwrap();
}

fn write_tiff_with_orientation(
    path: &Path,
    width: u32,
    height: u32,
    orientation: u16,
    sixteen_bit: bool,
) {
    let file = fs::File::create(path).unwrap();
    let mut encoder = tiff::encoder::TiffEncoder::new(file).unwrap();
    if sixteen_bit {
        let mut image = encoder
            .new_image::<tiff::encoder::colortype::RGB16>(width, height)
            .unwrap();
        image
            .encoder()
            .write_tag(tiff::tags::Tag::Orientation, orientation)
            .unwrap();
        let mut pixels = Vec::with_capacity((width * height * 3) as usize);
        for _y in 0..height {
            for x in 0..width {
                if x < width / 2 {
                    pixels.extend_from_slice(&[60_000u16, 0, 0]);
                } else {
                    pixels.extend_from_slice(&[0, 0, 60_000u16]);
                }
            }
        }
        image.write_data(&pixels).unwrap();
    } else {
        let mut image = encoder
            .new_image::<tiff::encoder::colortype::RGB8>(width, height)
            .unwrap();
        image
            .encoder()
            .write_tag(tiff::tags::Tag::Orientation, orientation)
            .unwrap();
        let mut pixels = Vec::with_capacity((width * height * 3) as usize);
        for _y in 0..height {
            for x in 0..width {
                if x < width / 2 {
                    pixels.extend_from_slice(&[220u8, 30, 30]);
                } else {
                    pixels.extend_from_slice(&[30, 30, 220]);
                }
            }
        }
        image.write_data(&pixels).unwrap();
    }
}

#[test]
fn oriented_tiff_applies_orientation_exactly_once() {
    let tmp = tempfile::tempdir().unwrap();
    // Primary `tiff` crate decode path: 8-bit RGB with EXIF orientation 6.
    let primary = tmp.path().join("oriented8.tiff");
    write_tiff_with_orientation(&primary, 320, 160, 6, false);
    // Fallback `image` reader path: 16-bit RGB is rejected by
    // `tiff_frame_to_dynamic`, so `decode_tiff` falls back to the image crate.
    let fallback = tmp.path().join("oriented16.tiff");
    write_tiff_with_orientation(&fallback, 320, 160, 6, true);
    let mut decoder =
        tiff::decoder::Decoder::new(std::io::Cursor::new(fs::read(&fallback).unwrap())).unwrap();
    assert_eq!(
        decoder.colortype().unwrap(),
        tiff::ColorType::RGB(16),
        "16-bit TIFF must exercise the image-reader fallback path"
    );

    for path in [&primary, &fallback] {
        let infos = page2bit_core::image_pdf::image_page_infos(path).unwrap();
        assert_eq!(infos.len(), 1);
        assert_eq!(infos[0].orientation, 6, "{}", path.display());
        assert_eq!((infos[0].width_px, infos[0].height_px), (160, 320));

        let rendered = render_image_page(path, 0, 0, 1.0, None).unwrap();
        assert!(
            (rendered.width as i64 - 120).abs() <= 1,
            "{} width {}",
            path.display(),
            rendered.width
        );
        assert!(
            (rendered.height as i64 - 240).abs() <= 1,
            "{} height {}",
            path.display(),
            rendered.height
        );
        let pixel = |x: usize, y: usize| {
            let offset = (y * rendered.width + x) * 4;
            [
                rendered.rgba[offset],
                rendered.rgba[offset + 1],
                rendered.rgba[offset + 2],
            ]
        };
        // The raw left half (red) becomes the top half after one clockwise
        // orientation; a double rotation would leave the top-left blue.
        let top_left = pixel(rendered.width / 4, rendered.height / 4);
        let bottom_left = pixel(rendered.width / 4, rendered.height * 3 / 4);
        assert!(
            top_left[0] > 150 && top_left[2] < 100,
            "{} top-left {top_left:?}",
            path.display()
        );
        assert!(
            bottom_left[2] > 150 && bottom_left[0] < 100,
            "{} bottom-left {bottom_left:?}",
            path.display()
        );

        let rotated = render_image_page(path, 0, 90, 1.0, None).unwrap();
        assert!(
            (rotated.width as i64 - 240).abs() <= 1,
            "{} rotated width {}",
            path.display(),
            rotated.width
        );
        assert!(
            (rotated.height as i64 - 120).abs() <= 1,
            "{} rotated height {}",
            path.display(),
            rotated.height
        );

        // Original export keeps the oriented source pixels (160x320).
        let mut set = PageSet::new();
        let info = probe_source(path).unwrap();
        let source = set.add_source(info);
        set.insert_source(source, None, None).unwrap();
        let out_dir = tmp.path().join(path.file_stem().unwrap().to_str().unwrap());
        fs::create_dir(&out_dir).unwrap();
        let paths = export_page_images(
            &set,
            &[0],
            ExportScale::Original,
            ImageExportFormat::Png,
            &out_dir,
            "{name}",
        )
        .unwrap();
        let decoded = image::open(&paths[0]).unwrap();
        assert_eq!(
            (decoded.width(), decoded.height()),
            (160, 320),
            "{}",
            path.display()
        );
    }
}

#[test]
fn render_image_page_applies_exif_orientation() {
    let tmp = tempfile::tempdir().unwrap();
    let jpg = tmp.path().join("rotated.jpg");
    write_jpeg_with_orientation(&jpg, 6);

    // EXIF orientation 6 swaps the natural 320x160 frame to 160x320 px
    // (120x240 pt at 96 DPI).
    let rendered = render_image_page(&jpg, 0, 0, 1.0, None).unwrap();
    assert!(
        (rendered.width as i64 - 120).abs() <= 1,
        "width {}",
        rendered.width
    );
    assert!(
        (rendered.height as i64 - 240).abs() <= 1,
        "height {}",
        rendered.height
    );
    // The red left half becomes the top half after the 90-degree CW rotation.
    let pixel = |x: usize, y: usize| {
        let offset = (y * rendered.width + x) * 4;
        [
            rendered.rgba[offset],
            rendered.rgba[offset + 1],
            rendered.rgba[offset + 2],
        ]
    };
    let top = pixel(rendered.width / 2, rendered.height / 4);
    let bottom = pixel(rendered.width / 2, rendered.height * 3 / 4);
    assert!(top[0] > 150 && top[2] < 100, "top pixel {top:?}");
    assert!(
        bottom[2] > 150 && bottom[0] < 100,
        "bottom pixel {bottom:?}"
    );

    let rotated = render_image_page(&jpg, 0, 90, 1.0, None).unwrap();
    assert!(
        (rotated.width as i64 - 240).abs() <= 1,
        "rotated width {}",
        rotated.width
    );
    assert!(
        (rotated.height as i64 - 120).abs() <= 1,
        "rotated height {}",
        rotated.height
    );

    let mut set = PageSet::new();
    let info = probe_source(&jpg).unwrap();
    let source = set.add_source(info);
    set.insert_source(source, None, None).unwrap();
    let out_dir = tmp.path().join("out");
    fs::create_dir(&out_dir).unwrap();
    let paths = export_page_images(
        &set,
        &[0],
        ExportScale::Original,
        ImageExportFormat::Png,
        &out_dir,
        "{name}",
    )
    .unwrap();
    let decoded = image::open(&paths[0]).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (160, 320));
}

#[test]
fn render_image_page_scales_rotates_clips_and_rejects_corrupt() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    write_png_320x200(&png);

    let full = render_image_page(&png, 0, 0, 1.0, None).unwrap();
    assert!((full.width as i64 - 240).abs() <= 1, "width {}", full.width);
    assert!(
        (full.height as i64 - 150).abs() <= 1,
        "height {}",
        full.height
    );
    assert_eq!(full.rgba.len(), full.width * full.height * 4);
    let first = [full.rgba[0], full.rgba[1], full.rgba[2], full.rgba[3]];
    assert!(full
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| *pixel != first));

    let clipped = render_image_page(&png, 0, 0, 2.0, Some([24.0, 15.0, 120.0, 75.0])).unwrap();
    assert!(
        (clipped.width as i64 - 192).abs() <= 1,
        "clip width {}",
        clipped.width
    );
    assert!(
        (clipped.height as i64 - 120).abs() <= 1,
        "clip height {}",
        clipped.height
    );
    assert_eq!(clipped.rgba.len(), clipped.width * clipped.height * 4);

    let rotated = render_image_page(&png, 0, 90, 1.0, None).unwrap();
    assert!(
        (rotated.width as i64 - 150).abs() <= 1,
        "rotated width {}",
        rotated.width
    );
    assert!(
        (rotated.height as i64 - 240).abs() <= 1,
        "rotated height {}",
        rotated.height
    );
    assert_eq!(rotated.rgba.len(), rotated.width * rotated.height * 4);

    let err = render_image_page(&png, 0, 45, 1.0, None).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Value);
    let err = render_image_page(&png, 0, 0, -1.0, None).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Value);
    let err = render_image_page(&png, 0, 0, 1.0, Some([10.0, 10.0, 5.0, 20.0])).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Value);
    let err = render_image_page(&png, 3, 0, 1.0, None).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Value);

    let bad = tmp.path().join("broken.png");
    fs::write(&bad, b"not an image at all").unwrap();
    let err = render_image_page(&bad, 0, 0, 1.0, None).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Input);
    let missing = tmp.path().join("missing.png");
    let err = render_image_page(&missing, 0, 0, 1.0, None).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Input);
}

#[test]
fn search_page_handles_case_unicode_lines_and_overlaps() {
    let glyph = |text: &str, bbox: [f64; 4], line: usize| PdfGlyph {
        text: text.to_string(),
        bbox,
        line,
    };
    let text = PageText {
        text: "Привет\naaaa".to_string(),
        glyphs: vec![
            glyph("П", [0.0, 0.0, 10.0, 10.0], 0),
            glyph("р", [10.0, 0.0, 20.0, 10.0], 0),
            glyph("и", [20.0, 0.0, 30.0, 10.0], 0),
            glyph("в", [30.0, 0.0, 40.0, 10.0], 0),
            glyph("е", [40.0, 0.0, 50.0, 10.0], 0),
            glyph("т", [50.0, 0.0, 60.0, 10.0], 0),
            glyph("a", [0.0, 20.0, 10.0, 30.0], 1),
            glyph("a", [10.0, 20.0, 20.0, 30.0], 1),
            glyph("a", [20.0, 20.0, 30.0, 30.0], 1),
            glyph("a", [30.0, 20.0, 40.0, 30.0], 1),
        ],
    };

    let hits = search_page(&text, "привет", false);
    assert_eq!(hits, vec![[0.0, 0.0, 60.0, 10.0]]);
    assert!(search_page(&text, "привет", true).is_empty());
    assert_eq!(
        search_page(&text, "Привет", true),
        vec![[0.0, 0.0, 60.0, 10.0]]
    );
    assert!(search_page(&text, "ПРИВЕТ", true).is_empty());
    assert_eq!(
        search_page(&text, "рив", true),
        vec![[10.0, 0.0, 40.0, 10.0]]
    );

    // Matches never span a line break ("т" ends line 0, "a" starts line 1).
    assert!(search_page(&text, "тa", false).is_empty());
    assert!(search_page(&text, "тa", true).is_empty());

    // Non-overlapping duplicate matches.
    assert_eq!(
        search_page(&text, "aa", false),
        vec![[0.0, 20.0, 20.0, 30.0], [20.0, 20.0, 40.0, 30.0]]
    );
    assert_eq!(
        search_page(&text, "aaa", false),
        vec![[0.0, 20.0, 30.0, 30.0]]
    );

    assert!(search_page(&text, "", false).is_empty());
    assert!(search_page(&text, "", true).is_empty());
    assert!(search_page(&text, "zzz", false).is_empty());
}

#[test]
fn export_page_images_writes_png_and_jpeg_files() {
    if !pdfium_ready() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let out_dir = tmp.path().join("out");
    fs::create_dir(&out_dir).unwrap();

    let mut set = PageSet::new();
    let info = probe_source(&sample_pdf()).unwrap();
    let source = set.add_source(info);
    set.insert_source(source, Some(&[0, 2]), None).unwrap();

    let paths = export_page_images(
        &set,
        &[0, 1],
        ExportScale::Dpi(72.0),
        ImageExportFormat::Png,
        &out_dir,
        "{name}-page-{n}",
    )
    .unwrap();
    assert_eq!(
        paths,
        vec![
            out_dir.join("quarterly-review-page-1.png"),
            out_dir.join("quarterly-review-page-2.png"),
        ]
    );

    let pdfium = page2bit_core::pdfium::pdfium().unwrap();
    let doc = pdfium.load_pdf_from_file(&sample_pdf(), None).unwrap();
    for (position, path) in paths.iter().enumerate() {
        assert!(path.is_file());
        let decoded = image::open(path).unwrap();
        let rendered = render_pdf_page(&doc, [0, 2][position], 0, 1.0, None).unwrap();
        assert!(
            (decoded.width() as i64 - rendered.width as i64).abs() <= 1,
            "decoded width {} vs {}",
            decoded.width(),
            rendered.width
        );
        assert!(
            (decoded.height() as i64 - rendered.height as i64).abs() <= 1,
            "decoded height {} vs {}",
            decoded.height(),
            rendered.height
        );
    }
    drop(doc);

    // JPEG export produces a decodable file.
    let jpeg_dir = tmp.path().join("jpeg");
    fs::create_dir(&jpeg_dir).unwrap();
    let jpeg_paths = export_page_images(
        &set,
        &[1],
        ExportScale::Dpi(72.0),
        ImageExportFormat::Jpeg,
        &jpeg_dir,
        "export-{n}",
    )
    .unwrap();
    assert_eq!(jpeg_paths, vec![jpeg_dir.join("export-1.jpg")]);
    let bytes = fs::read(&jpeg_paths[0]).unwrap();
    assert!(bytes.starts_with(&[0xFF, 0xD8]));
    let decoded = image::load_from_memory_with_format(&bytes, ImageFormat::Jpeg).unwrap();
    assert!(decoded.width() > 0 && decoded.height() > 0);

    // Invalid DPI, empty indices and out-of-range indices are value errors.
    assert_eq!(
        export_page_images(
            &set,
            &[0],
            ExportScale::Dpi(10.0),
            ImageExportFormat::Png,
            &out_dir,
            "{name}-{n}"
        )
        .unwrap_err()
        .kind,
        ErrorKind::Value
    );
    assert_eq!(
        export_page_images(
            &set,
            &[0],
            ExportScale::Dpi(601.0),
            ImageExportFormat::Png,
            &out_dir,
            "{name}-{n}"
        )
        .unwrap_err()
        .kind,
        ErrorKind::Value
    );
    assert_eq!(
        export_page_images(
            &set,
            &[],
            ExportScale::Original,
            ImageExportFormat::Png,
            &out_dir,
            "{name}-{n}"
        )
        .unwrap_err()
        .kind,
        ErrorKind::Value
    );
    assert_eq!(
        export_page_images(
            &set,
            &[5],
            ExportScale::Original,
            ImageExportFormat::Png,
            &out_dir,
            "{name}-{n}"
        )
        .unwrap_err()
        .kind,
        ErrorKind::Value
    );

    // Image-only set: Original keeps source pixels, JPEG renders at 72 DPI,
    // and page rotation is applied.
    let png = tmp.path().join("photo.png");
    write_png_320x200(&png);
    let mut image_set = PageSet::new();
    let image_info = probe_source(&png).unwrap();
    let image_source = image_set.add_source(image_info);
    image_set.insert_source(image_source, None, None).unwrap();
    let image_dir = tmp.path().join("images");
    fs::create_dir(&image_dir).unwrap();

    let original = export_page_images(
        &image_set,
        &[0],
        ExportScale::Original,
        ImageExportFormat::Png,
        &image_dir,
        "{name}-{n}",
    )
    .unwrap();
    assert_eq!(original, vec![image_dir.join("photo-1.png")]);
    let decoded = image::open(&original[0]).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (320, 200));

    let jpeg = export_page_images(
        &image_set,
        &[0],
        ExportScale::Dpi(72.0),
        ImageExportFormat::Jpeg,
        &image_dir,
        "{name}-{n}",
    )
    .unwrap();
    assert_eq!(jpeg, vec![image_dir.join("photo-1.jpg")]);
    let bytes = fs::read(&jpeg[0]).unwrap();
    assert!(bytes.starts_with(&[0xFF, 0xD8]));
    let decoded = image::load_from_memory_with_format(&bytes, ImageFormat::Jpeg).unwrap();
    assert!((decoded.width() as i64 - 240).abs() <= 1);
    assert!((decoded.height() as i64 - 150).abs() <= 1);

    image_set.rotate(&[0], 90).unwrap();
    let rotated = export_page_images(
        &image_set,
        &[0],
        ExportScale::Original,
        ImageExportFormat::Png,
        &image_dir,
        "{name}-rot-{n}",
    )
    .unwrap();
    assert_eq!(rotated, vec![image_dir.join("photo-rot-1.png")]);
    let decoded = image::open(&rotated[0]).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (200, 320));

    // No temporary files are left behind.
    let mut leftovers: Vec<String> = fs::read_dir(&image_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with('.') || name.ends_with(".tmp"))
        .collect();
    leftovers.sort();
    assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
}

#[test]
fn export_page_images_leaves_no_partial_files_on_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    write_png_320x200(&png);
    let out_dir = tmp.path().join("out");
    fs::create_dir(&out_dir).unwrap();

    let mut set = PageSet::new();
    let image_info = probe_source(&png).unwrap();
    let image_source = set.add_source(image_info);
    set.insert_source(image_source, None, None).unwrap();
    let missing_pdf = tmp.path().join("missing.pdf");
    let pdf_source = set.add_source(SourceInfo {
        kind: SourceKind::Pdf(missing_pdf.clone()),
        page_count: 1,
        page_sizes_pt: vec![[200.0, 300.0]],
        page_rotations: vec![0],
    });
    set.insert_source(pdf_source, None, None).unwrap();

    let err = export_page_images(
        &set,
        &[0, 1],
        ExportScale::Original,
        ImageExportFormat::Png,
        &out_dir,
        "{name}-{n}",
    )
    .unwrap_err();
    assert!(
        err.kind == ErrorKind::Input || err.kind == ErrorKind::Value,
        "unexpected error kind {:?}: {}",
        err.kind,
        err.message
    );
    let entries: Vec<String> = fs::read_dir(&out_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        entries.is_empty(),
        "partial outputs left behind: {entries:?}"
    );

    let missing_out = tmp.path().join("absent");
    let err = export_page_images(
        &set,
        &[0],
        ExportScale::Original,
        ImageExportFormat::Png,
        &missing_out,
        "{name}",
    )
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Io);
    assert!(!missing_out.exists());
}

#[test]
fn search_page_folds_greek_final_sigma_consistently() {
    let glyph = |text: &str, x: f64| PdfGlyph {
        text: text.to_string(),
        bbox: [x, 0.0, x + 10.0, 10.0],
        line: 0,
    };
    let uppercase = PageText {
        text: "ΟΔΟΣ".to_string(),
        glyphs: vec![
            glyph("Ο", 0.0),
            glyph("Δ", 10.0),
            glyph("Ο", 20.0),
            glyph("Σ", 30.0),
        ],
    };
    for query in ["οδος", "οδοσ", "ΟΔΟΣ", "οΔοΣ"] {
        assert_eq!(
            search_page(&uppercase, query, false),
            vec![[0.0, 0.0, 40.0, 10.0]],
            "query {query:?}"
        );
    }
    assert!(search_page(&uppercase, "οδος", true).is_empty());

    let lowercase = PageText {
        text: "λογος".to_string(),
        glyphs: vec![
            glyph("λ", 0.0),
            glyph("ο", 10.0),
            glyph("γ", 20.0),
            glyph("ο", 30.0),
            glyph("ς", 40.0),
        ],
    };
    for query in ["ΛΟΓΟΣ", "λογοσ", "λογος"] {
        assert_eq!(
            search_page(&lowercase, query, false),
            vec![[0.0, 0.0, 50.0, 10.0]],
            "query {query:?}"
        );
    }
}

#[test]
fn export_page_images_rejects_duplicate_destinations() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    write_png_320x200(&png);
    let out_dir = tmp.path().join("out");
    fs::create_dir(&out_dir).unwrap();

    let mut set = PageSet::new();
    let info = probe_source(&png).unwrap();
    let source = set.add_source(info);
    set.insert_source(source, None, None).unwrap();
    set.insert_source(source, None, None).unwrap();
    assert_eq!(set.page_count(), 2);

    let err = export_page_images(
        &set,
        &[0, 1],
        ExportScale::Original,
        ImageExportFormat::Png,
        &out_dir,
        "{name}",
    )
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Value);
    assert!(err.message.contains("duplicate"), "{}", err.message);
    let leftovers: Vec<String> = fs::read_dir(&out_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        leftovers.is_empty(),
        "failed export must not write files: {leftovers:?}"
    );

    let paths = export_page_images(
        &set,
        &[0, 1],
        ExportScale::Original,
        ImageExportFormat::Png,
        &out_dir,
        "{name}-{n}",
    )
    .unwrap();
    assert_eq!(
        paths,
        vec![out_dir.join("photo-1.png"), out_dir.join("photo-2.png")]
    );
}
