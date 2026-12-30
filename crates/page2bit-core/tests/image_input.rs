//! Image inputs: native pages, EXIF orientation, multipage TIFF, temp PDFs.

use std::fs;

use image::{ImageFormat, RgbImage, RgbaImage};
use page2bit_core::error::ErrorKind;
use page2bit_core::image_input::{
    image_as_pdf, image_page_count, image_to_document, image_to_pdf, is_image_file,
    is_supported_input_name, IMAGE_PAGE_HEIGHT, IMAGE_PAGE_WIDTH,
};

fn write_png(path: &std::path::Path) -> Vec<u8> {
    let mut image = RgbaImage::new(320, 200);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        *pixel = image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255]);
    }
    image.save(path).unwrap();
    fs::read(path).unwrap()
}

fn write_jpeg_with_orientation(path: &std::path::Path) -> Vec<u8> {
    let image = RgbImage::from_pixel(320, 160, image::Rgb([20, 140, 80]));
    image.save(path).unwrap();
    let raw = fs::read(path).unwrap();
    // Build an APP1 EXIF segment with orientation=6 (rotate 90 CW).
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II");
    tiff.extend_from_slice(&42u16.to_le_bytes());
    tiff.extend_from_slice(&8u32.to_le_bytes());
    tiff.extend_from_slice(&1u16.to_le_bytes()); // one IFD entry
    tiff.extend_from_slice(&0x0112u16.to_le_bytes()); // orientation tag
    tiff.extend_from_slice(&3u16.to_le_bytes()); // SHORT
    tiff.extend_from_slice(&1u32.to_le_bytes()); // count
    tiff.extend_from_slice(&6u16.to_le_bytes()); // value 6
    tiff.extend_from_slice(&[0, 0]);
    tiff.extend_from_slice(&0u32.to_le_bytes()); // no next IFD
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(&tiff);
    let mut app1 = Vec::new();
    app1.extend_from_slice(&[0xFF, 0xE1]);
    app1.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    app1.extend_from_slice(&payload);
    // Insert after SOI (FF D8).
    let mut out = Vec::with_capacity(raw.len() + app1.len());
    out.extend_from_slice(&raw[..2]);
    out.extend_from_slice(&app1);
    out.extend_from_slice(&raw[2..]);
    fs::write(path, &out).unwrap();
    out
}

#[test]
fn image_detection_and_native_document() {
    assert!(is_image_file("photo.PNG"));
    assert!(!is_image_file("photo.pdf"));
    assert!(is_supported_input_name("photo.jpeg"));
    assert!(is_supported_input_name("doc.pdf"));
    assert!(!is_supported_input_name("notes.txt"));

    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    let raw = write_png(&png);
    let src = png.to_string_lossy().into_owned();
    assert_eq!(image_page_count(&src).unwrap(), 1);

    let doc = image_to_document(&src).unwrap();
    assert!(doc.scanned);
    assert_eq!(doc.pages.len(), 1);
    let page = &doc.pages[0];
    assert!((page.width - IMAGE_PAGE_HEIGHT).abs() < 0.1);
    assert!((page.height - IMAGE_PAGE_WIDTH).abs() < 0.1);
    let block = &page.blocks[0];
    assert_eq!(block.kind, "image");
    let image = block.image.as_ref().unwrap();
    assert_eq!((image.width, image.height), (320, 200));
    assert_eq!(image.data, raw, "original PNG bytes preserved");
    let [x0, top, x1, bottom] = block.bbox;
    assert!(0.0 <= x0 && x0 < x1 && x1 <= page.width);
    assert!(0.0 <= top && top < bottom && bottom <= page.height);
    assert!((x0 - (page.width - x1)).abs() < 0.05);
    assert!((top - (page.height - bottom)).abs() < 0.05);
}

#[test]
fn jpeg_exif_orientation_and_multipage_tiff() {
    let tmp = tempfile::tempdir().unwrap();
    let jpg = tmp.path().join("photo.jpg");
    write_jpeg_with_orientation(&jpg);
    let src = jpg.to_string_lossy().into_owned();
    let doc = image_to_document(&src).unwrap();
    let page = &doc.pages[0];
    assert!(
        page.height > page.width,
        "EXIF orientation rotates 320x160 to 160x320"
    );
    let image = page.blocks[0].image.as_ref().unwrap();
    assert_eq!((image.width, image.height), (160, 320));
    assert!(image.data.starts_with(&[0xFF, 0xD8]));

    // Multipage TIFF with landscape and portrait frames.
    let tif = tmp.path().join("multi.tiff");
    {
        let file = std::fs::File::create(&tif).unwrap();
        let mut encoder = tiff::encoder::TiffEncoder::new(file).unwrap();
        let landscape = vec![255u8; 300 * 200 * 3];
        let portrait = vec![255u8; 200 * 300 * 3];
        encoder
            .write_image::<tiff::encoder::colortype::RGB8>(300, 200, &landscape)
            .unwrap();
        encoder
            .write_image::<tiff::encoder::colortype::RGB8>(200, 300, &portrait)
            .unwrap();
    }
    let src = tif.to_string_lossy().into_owned();
    assert_eq!(image_page_count(&src).unwrap(), 2);
    let doc = image_to_document(&src).unwrap();
    assert_eq!(doc.pages.len(), 2);
    assert!(doc.pages[0].width > doc.pages[0].height);
    assert!(doc.pages[1].height > doc.pages[1].width);
}

#[test]
fn image_to_pdf_writes_readable_pdf() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    write_png(&png);
    let pdf = tmp.path().join("wrapped.pdf");
    let src = png.to_string_lossy().into_owned();
    let dst = pdf.to_string_lossy().into_owned();
    image_to_pdf(&src, &dst).unwrap();
    let bytes = fs::read(&pdf).unwrap();
    assert!(bytes.starts_with(b"%PDF-1.4"));
    assert!(bytes.ends_with(b"%%EOF\n"));
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("/Type /Page"));
    assert!(text.contains("/Filter /DCTDecode"));

    let temp_pdf = image_as_pdf(&src, None).unwrap();
    assert!(temp_pdf.path.ends_with("photo.pdf"));
    assert!(std::path::Path::new(&temp_pdf.path).is_file());
    let temp_path = temp_pdf.path.clone();
    drop(temp_pdf);
    assert!(!std::path::Path::new(&temp_path).exists());
}

#[test]
fn broken_image_is_reported_as_input_error() {
    let tmp = tempfile::tempdir().unwrap();
    let bad = tmp.path().join("broken.png");
    fs::write(&bad, b"not an image".repeat(20)).unwrap();
    let src = bad.to_string_lossy().into_owned();
    let err = image_to_document(&src).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Input);
    assert!(err.message.contains("cannot read image"), "{}", err.message);
    assert!(image_page_count(&src).is_err());
}

#[test]
fn formats_save_and_roundtrip_across_supported_types() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    write_png(&png);
    let loaded = image::open(&png).unwrap();
    // BMP save/load
    let bmp = tmp.path().join("photo.bmp");
    loaded
        .to_rgb8()
        .save_with_format(&bmp, ImageFormat::Bmp)
        .unwrap();
    let src = bmp.to_string_lossy().into_owned();
    let doc = image_to_document(&src).unwrap();
    assert_eq!(doc.pages.len(), 1);
    assert_eq!(doc.pages[0].blocks[0].image.as_ref().unwrap().width, 320);
    // WebP save/load
    let webp = tmp.path().join("photo.webp");
    loaded
        .to_rgb8()
        .save_with_format(&webp, ImageFormat::WebP)
        .unwrap();
    let src = webp.to_string_lossy().into_owned();
    let doc = image_to_document(&src).unwrap();
    assert_eq!(doc.pages.len(), 1);
}
