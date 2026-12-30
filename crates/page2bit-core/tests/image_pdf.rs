//! Natural image page geometry and single-page PDF synthesis.

use std::fs;
use std::path::Path;

use image::{RgbImage, RgbaImage};
use page2bit_core::error::ErrorKind;
use page2bit_core::image_pdf::{image_page_infos, image_page_to_pdf};

fn write_rgb_png(path: &Path) -> Vec<u8> {
    let mut image = RgbImage::new(320, 200);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        *pixel = image::Rgb([(x % 256) as u8, (y % 256) as u8, 128]);
    }
    image.save(path).unwrap();
    fs::read(path).unwrap()
}

fn write_rgba_png(path: &Path) -> Vec<u8> {
    let mut image = RgbaImage::new(320, 200);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        *pixel = image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 200]);
    }
    image.save(path).unwrap();
    fs::read(path).unwrap()
}

fn write_rgb_jpeg(path: &Path) -> Vec<u8> {
    let image = RgbImage::from_pixel(320, 160, image::Rgb([20, 140, 80]));
    image.save(path).unwrap();
    fs::read(path).unwrap()
}

fn write_jpeg_with_orientation(path: &Path, orientation: u16) -> Vec<u8> {
    let image = RgbImage::from_pixel(320, 160, image::Rgb([20, 140, 80]));
    image.save(path).unwrap();
    let raw = fs::read(path).unwrap();
    // Build an APP1 EXIF segment with orientation (rotate 90 CW for 6).
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II");
    tiff.extend_from_slice(&42u16.to_le_bytes());
    tiff.extend_from_slice(&8u32.to_le_bytes());
    tiff.extend_from_slice(&1u16.to_le_bytes()); // one IFD entry
    tiff.extend_from_slice(&0x0112u16.to_le_bytes()); // orientation tag
    tiff.extend_from_slice(&3u16.to_le_bytes()); // SHORT
    tiff.extend_from_slice(&1u32.to_le_bytes()); // count
    tiff.extend_from_slice(&orientation.to_le_bytes());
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

fn write_multipage_tiff(path: &Path) {
    let file = fs::File::create(path).unwrap();
    let mut encoder = tiff::encoder::TiffEncoder::new(file).unwrap();
    let landscape = vec![255u8; 300 * 200 * 3];
    let portrait = vec![255u8; 200 * 300 * 3];
    let small = vec![255u8; 120 * 80 * 3];
    encoder
        .write_image::<tiff::encoder::colortype::RGB8>(300, 200, &landscape)
        .unwrap();
    encoder
        .write_image::<tiff::encoder::colortype::RGB8>(200, 300, &portrait)
        .unwrap();
    encoder
        .write_image::<tiff::encoder::colortype::RGB8>(120, 80, &small)
        .unwrap();
}

fn pdfium_ready() -> bool {
    page2bit_core::pdfium::pdfium_available()
}

#[test]
fn generated_png_and_jpeg_use_96_dpi_natural_size() {
    let tmp = tempfile::tempdir().unwrap();

    let png = tmp.path().join("photo.png");
    write_rgb_png(&png);
    let infos = image_page_infos(&png).unwrap();
    assert_eq!(infos.len(), 1);
    let info = &infos[0];
    assert_eq!((info.width_px, info.height_px), (320, 200));
    assert!((info.dpi - 96.0).abs() < 1e-9, "dpi {}", info.dpi);
    assert!((info.width_pt - 240.0).abs() < 1e-6);
    assert!((info.height_pt - 150.0).abs() < 1e-6);
    assert!(matches!(info.orientation, 0 | 1));

    let jpg = tmp.path().join("photo.jpg");
    write_rgb_jpeg(&jpg);
    let infos = image_page_infos(&jpg).unwrap();
    assert_eq!(infos.len(), 1);
    let info = &infos[0];
    assert_eq!((info.width_px, info.height_px), (320, 160));
    assert!((info.dpi - 96.0).abs() < 1e-9, "dpi {}", info.dpi);
    assert!((info.width_pt - 240.0).abs() < 1e-6);
    assert!((info.height_pt - 120.0).abs() < 1e-6);
    assert!(matches!(info.orientation, 0 | 1));
}

#[test]
fn exif_orientation_swaps_pixel_dimensions() {
    let tmp = tempfile::tempdir().unwrap();
    let jpg = tmp.path().join("rotated.jpg");
    write_jpeg_with_orientation(&jpg, 6);
    let infos = image_page_infos(&jpg).unwrap();
    assert_eq!(infos.len(), 1);
    let info = &infos[0];
    assert_eq!(info.orientation, 6);
    assert_eq!((info.width_px, info.height_px), (160, 320));
    assert!((info.width_pt - 120.0).abs() < 1e-6);
    assert!((info.height_pt - 240.0).abs() < 1e-6);
}

#[test]
fn multipage_tiff_reports_every_frame() {
    let tmp = tempfile::tempdir().unwrap();
    let tif = tmp.path().join("multi.tiff");
    write_multipage_tiff(&tif);
    let infos = image_page_infos(&tif).unwrap();
    assert_eq!(infos.len(), 3);
    assert_eq!((infos[0].width_px, infos[0].height_px), (300, 200));
    assert!((infos[0].width_pt - 225.0).abs() < 1e-6);
    assert!((infos[0].height_pt - 150.0).abs() < 1e-6);
    assert!((infos[0].dpi - 96.0).abs() < 1e-9);
    assert_eq!((infos[1].width_px, infos[1].height_px), (200, 300));
    assert!((infos[1].width_pt - 150.0).abs() < 1e-6);
    assert!((infos[1].height_pt - 225.0).abs() < 1e-6);
    assert_eq!((infos[2].width_px, infos[2].height_px), (120, 80));
    assert!((infos[2].width_pt - 90.0).abs() < 1e-6);
    assert!((infos[2].height_pt - 60.0).abs() < 1e-6);
}

#[test]
fn corrupt_images_are_input_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let bad = tmp.path().join("broken.png");
    fs::write(&bad, b"not an image".repeat(20)).unwrap();
    let err = image_page_infos(&bad).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Input);
    let err = image_page_to_pdf(&bad, 0, &tmp.path().join("broken.pdf")).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Input);

    let missing = tmp.path().join("missing.png");
    let err = image_page_infos(&missing).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Input);
}

#[test]
fn image_page_to_pdf_rejects_out_of_range_frame() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    write_rgba_png(&png);
    let err = image_page_to_pdf(&png, 1, &tmp.path().join("out.pdf")).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Input);
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn grayscale_jpeg_is_embedded_verbatim_as_device_gray() {
    let tmp = tempfile::tempdir().unwrap();
    let jpg = tmp.path().join("gray.jpg");
    let gray = image::GrayImage::from_pixel(64, 32, image::Luma([128]));
    gray.save(&jpg).unwrap();
    let raw = fs::read(&jpg).unwrap();
    let infos = image_page_infos(&jpg).unwrap();
    assert_eq!(infos.len(), 1);
    assert_eq!((infos[0].width_px, infos[0].height_px), (64, 32));
    let pdf = tmp.path().join("gray.pdf");
    image_page_to_pdf(&jpg, 0, &pdf).unwrap();
    let bytes = fs::read(&pdf).unwrap();
    assert!(
        contains_bytes(&bytes, &raw),
        "grayscale JPEG bytes should be embedded verbatim"
    );
    assert!(contains_bytes(&bytes, b"/ColorSpace /DeviceGray"));
    assert!(!contains_bytes(&bytes, b"/ColorSpace /DeviceRGB"));
}

#[test]
fn image_page_to_pdf_preserves_plain_jpeg_bytes_verbatim() {
    let tmp = tempfile::tempdir().unwrap();
    let jpg = tmp.path().join("photo.jpg");
    let raw = write_rgb_jpeg(&jpg);
    let pdf = tmp.path().join("photo.pdf");
    image_page_to_pdf(&jpg, 0, &pdf).unwrap();
    let bytes = fs::read(&pdf).unwrap();
    assert!(bytes.starts_with(b"%PDF-1.4"));
    assert!(
        bytes
            .windows(raw.len())
            .any(|window| window == raw.as_slice()),
        "plain JPEG bytes should be embedded without re-encoding"
    );
    assert!(contains_bytes(&bytes, b"/ColorSpace /DeviceRGB"));

    // Oriented JPEG is re-encoded so raw bytes must not appear verbatim.
    let rotated = tmp.path().join("rotated.jpg");
    let raw_rotated = write_jpeg_with_orientation(&rotated, 6);
    let rotated_pdf = tmp.path().join("rotated.pdf");
    image_page_to_pdf(&rotated, 0, &rotated_pdf).unwrap();
    let bytes = fs::read(&rotated_pdf).unwrap();
    assert!(!bytes
        .windows(raw_rotated.len())
        .any(|window| window == raw_rotated.as_slice()));
}

#[test]
fn image_page_to_pdf_matches_natural_size_in_pdfium() {
    if !pdfium_ready() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let pdfium = page2bit_core::pdfium::pdfium().unwrap();

    let png = tmp.path().join("photo.png");
    write_rgba_png(&png);
    let png_pdf = tmp.path().join("photo.pdf");
    image_page_to_pdf(&png, 0, &png_pdf).unwrap();
    let doc = pdfium.load_pdf_from_file(&png_pdf, None).unwrap();
    assert_eq!(doc.pages().len(), 1);
    let page = doc.pages().get(0).unwrap();
    assert!((page.width().value as f64 - 240.0).abs() < 0.1);
    assert!((page.height().value as f64 - 150.0).abs() < 0.1);
    drop(page);
    drop(doc);

    let rotated = tmp.path().join("rotated.jpg");
    write_jpeg_with_orientation(&rotated, 6);
    let rotated_pdf = tmp.path().join("rotated.pdf");
    image_page_to_pdf(&rotated, 0, &rotated_pdf).unwrap();
    let doc = pdfium.load_pdf_from_file(&rotated_pdf, None).unwrap();
    let page = doc.pages().get(0).unwrap();
    assert!((page.width().value as f64 - 120.0).abs() < 0.1);
    assert!((page.height().value as f64 - 240.0).abs() < 0.1);
    drop(page);
    drop(doc);

    let tif = tmp.path().join("multi.tiff");
    write_multipage_tiff(&tif);
    let tif_pdf = tmp.path().join("frame1.pdf");
    image_page_to_pdf(&tif, 1, &tif_pdf).unwrap();
    let doc = pdfium.load_pdf_from_file(&tif_pdf, None).unwrap();
    let page = doc.pages().get(0).unwrap();
    assert!((page.width().value as f64 - 150.0).abs() < 0.1);
    assert!((page.height().value as f64 - 225.0).abs() < 0.1);
}
