//! Image file inputs: native image pages and temporary PDFs for OCR/LibreOffice.
//!
//! Accepts PNG/JPEG/WebP/BMP/TIFF/GIF, preserves original bytes when safe
//! (single frame, no EXIF orientation, PNG/JPEG), applies EXIF orientation and
//! flattens multi-frame TIFF/GIF into one page per frame.

use std::fs;
use std::io::Cursor;
use std::path::Path;

use image::codecs::gif::GifDecoder;
use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat};
use page2bit_render::model::{Block, Document, ImageAsset, Page};

use crate::error::{PdftoallError, Result};

pub const IMAGE_EXTENSIONS: [&str; 8] = [
    ".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tif", ".tiff", ".gif",
];
pub const IMAGE_PAGE_WIDTH: f64 = 595.28;
pub const IMAGE_PAGE_HEIGHT: f64 = 841.89;
pub const IMAGE_MARGIN: f64 = 18.0;

pub(crate) fn image_error(message: impl AsRef<str>) -> PdftoallError {
    PdftoallError::input(format!("cannot read image: {}", message.as_ref()))
}

fn suffix_lower(path: &str) -> String {
    Path::new(path)
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase()))
        .unwrap_or_default()
}

pub fn is_image_file(path: &str) -> bool {
    let suffix = suffix_lower(path);
    IMAGE_EXTENSIONS.contains(&suffix.as_str())
}

pub fn is_supported_input_name(name: &str) -> bool {
    let suffix = suffix_lower(name);
    suffix == ".pdf" || IMAGE_EXTENSIONS.contains(&suffix.as_str())
}

pub(crate) struct OpenedFrames {
    pub(crate) fmt: String,
    pub(crate) frames: Vec<DynamicImage>,
    pub(crate) raw: Vec<u8>,
    pub(crate) preserve_original: bool,
}

fn format_label(format: ImageFormat) -> String {
    match format {
        ImageFormat::Png => "PNG".to_string(),
        ImageFormat::Jpeg => "JPEG".to_string(),
        ImageFormat::Gif => "GIF".to_string(),
        ImageFormat::WebP => "WEBP".to_string(),
        ImageFormat::Tiff => "TIFF".to_string(),
        ImageFormat::Bmp => "BMP".to_string(),
        other => format!("{other:?}").to_uppercase(),
    }
}

pub(crate) fn has_alpha(frame: &DynamicImage) -> bool {
    matches!(
        frame,
        DynamicImage::ImageRgba8(_)
            | DynamicImage::ImageLumaA8(_)
            | DynamicImage::ImageRgba16(_)
            | DynamicImage::ImageLumaA16(_)
    )
}

pub(crate) fn decode_gif(raw: &[u8]) -> Result<Vec<DynamicImage>> {
    let decoder = GifDecoder::new(Cursor::new(raw)).map_err(|err| image_error(err.to_string()))?;
    let frames = decoder
        .into_frames()
        .collect_frames()
        .map_err(|err| image_error(err.to_string()))?;
    if frames.is_empty() {
        return Err(PdftoallError::input("cannot read image: no frames found"));
    }
    Ok(frames
        .into_iter()
        .map(|frame| DynamicImage::ImageRgba8(frame.into_buffer()))
        .collect())
}

fn tiff_frame_to_dynamic(
    width: u32,
    height: u32,
    color: tiff::ColorType,
    result: tiff::decoder::DecodingResult,
) -> std::result::Result<DynamicImage, String> {
    use tiff::decoder::DecodingResult;
    use tiff::ColorType as TiffColor;
    match (color, result) {
        (TiffColor::RGB(8), DecodingResult::U8(data)) => {
            image::RgbImage::from_raw(width, height, data)
                .map(DynamicImage::ImageRgb8)
                .ok_or_else(|| "invalid TIFF frame size".to_string())
        }
        (TiffColor::RGBA(8), DecodingResult::U8(data)) => {
            image::RgbaImage::from_raw(width, height, data)
                .map(DynamicImage::ImageRgba8)
                .ok_or_else(|| "invalid TIFF frame size".to_string())
        }
        (TiffColor::Gray(8), DecodingResult::U8(data)) => {
            image::GrayImage::from_raw(width, height, data)
                .map(DynamicImage::ImageLuma8)
                .ok_or_else(|| "invalid TIFF frame size".to_string())
        }
        (TiffColor::GrayA(8), DecodingResult::U8(data)) => {
            image::GrayAlphaImage::from_raw(width, height, data)
                .map(DynamicImage::ImageLumaA8)
                .ok_or_else(|| "invalid TIFF frame size".to_string())
        }
        _ => Err("unsupported TIFF color type".to_string()),
    }
}

pub(crate) fn decode_tiff(raw: &[u8]) -> Result<Vec<DynamicImage>> {
    let cursor = Cursor::new(raw);
    let mut decoder = match tiff::decoder::Decoder::new(cursor) {
        Ok(decoder) => decoder,
        Err(_) => return decode_with_image_reader(raw),
    };
    let mut frames = Vec::new();
    loop {
        let (width, height) = decoder
            .dimensions()
            .map_err(|err| image_error(err.to_string()))?;
        let color = decoder
            .colortype()
            .map_err(|err| image_error(err.to_string()))?;
        let result = match decoder.read_image() {
            Ok(result) => result,
            Err(err) => {
                if frames.is_empty() {
                    return decode_with_image_reader(raw);
                }
                return Err(image_error(err.to_string()));
            }
        };
        match tiff_frame_to_dynamic(width, height, color, result) {
            Ok(frame) => frames.push(frame),
            Err(err) => {
                if frames.is_empty() {
                    return decode_with_image_reader(raw);
                }
                return Err(image_error(err));
            }
        }
        if decoder.more_images() {
            decoder
                .next_image()
                .map_err(|err| image_error(err.to_string()))?;
        } else {
            break;
        }
    }
    if frames.is_empty() {
        return Err(PdftoallError::input("cannot read image: no frames found"));
    }
    Ok(frames)
}

/// Raw decode fallback used by `decode_tiff` when the `tiff` crate cannot
/// handle a frame. Orientation is intentionally not applied here: TIFF callers
/// (`image_pdf` geometry and the viewer) apply the metadata orientation exactly
/// once, and applying it here too would double-rotate fallback frames.
fn decode_with_image_reader(raw: &[u8]) -> Result<Vec<DynamicImage>> {
    let reader = image::ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .map_err(|err| image_error(err.to_string()))?;
    let decoder = reader
        .into_decoder()
        .map_err(|err| image_error(err.to_string()))?;
    let frame = DynamicImage::from_decoder(decoder).map_err(|err| image_error(err.to_string()))?;
    Ok(vec![frame])
}

pub(crate) fn open_frames(src: &str) -> Result<OpenedFrames> {
    let raw = fs::read(src).map_err(|err| image_error(err.to_string()))?;
    if raw.is_empty() {
        return Err(image_error("empty file"));
    }
    let format = image::guess_format(&raw).map_err(|err| image_error(err.to_string()))?;
    let fmt = format_label(format);

    if format == ImageFormat::Gif {
        let frames = decode_gif(&raw)?;
        return Ok(OpenedFrames {
            fmt,
            frames,
            raw,
            preserve_original: false,
        });
    }
    if format == ImageFormat::Tiff {
        let frames = decode_tiff(&raw)?;
        return Ok(OpenedFrames {
            fmt,
            frames,
            raw,
            preserve_original: false,
        });
    }

    let reader = image::ImageReader::new(Cursor::new(raw.as_slice()))
        .with_guessed_format()
        .map_err(|err| image_error(err.to_string()))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|err| image_error(err.to_string()))?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let color_type = decoder.color_type();
    let mut frame =
        DynamicImage::from_decoder(decoder).map_err(|err| image_error(err.to_string()))?;
    frame.apply_orientation(orientation);

    let color_ok = match format {
        ImageFormat::Png => matches!(
            color_type,
            image::ColorType::Rgb8
                | image::ColorType::Rgba8
                | image::ColorType::L8
                | image::ColorType::La8
        ),
        ImageFormat::Jpeg => {
            matches!(color_type, image::ColorType::Rgb8 | image::ColorType::L8)
        }
        _ => false,
    };
    let preserve_original = orientation == Orientation::NoTransforms
        && color_ok
        && matches!(format, ImageFormat::Png | ImageFormat::Jpeg);
    Ok(OpenedFrames {
        fmt,
        frames: vec![frame],
        raw,
        preserve_original,
    })
}

pub fn image_page_count(src: &str) -> Result<usize> {
    Ok(open_frames(src)?.frames.len())
}

fn encode_png(image: &DynamicImage) -> Result<Vec<u8>> {
    let mut cursor = Cursor::new(Vec::new());
    image
        .write_to(&mut cursor, ImageFormat::Png)
        .map_err(|err| image_error(err.to_string()))?;
    Ok(cursor.into_inner())
}

pub(crate) fn encode_jpeg(image: &image::RgbImage, quality: u8) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    encoder
        .encode_image(image)
        .map_err(|err| image_error(err.to_string()))?;
    Ok(out)
}

fn frame_bytes(
    frame: &DynamicImage,
    fmt: &str,
    original: Option<&[u8]>,
) -> Result<(Vec<u8>, String)> {
    if let Some(raw) = original {
        let ext = if fmt == "JPEG" { "jpg" } else { "png" };
        return Ok((raw.to_vec(), ext.to_string()));
    }
    let (width, height) = (frame.width(), frame.height());
    if has_alpha(frame) {
        let rgba = frame.to_rgba8();
        return Ok((
            encode_png(&DynamicImage::ImageRgba8(rgba))?,
            "png".to_string(),
        ));
    }
    if fmt == "JPEG" || width.max(height) > 1600 {
        let rgb = frame.to_rgb8();
        return Ok((encode_jpeg(&rgb, 92)?, "jpg".to_string()));
    }
    if matches!(frame, DynamicImage::ImageLuma8(_)) {
        return Ok((encode_png(frame)?, "png".to_string()));
    }
    let rgb = frame.to_rgb8();
    Ok((
        encode_png(&DynamicImage::ImageRgb8(rgb))?,
        "png".to_string(),
    ))
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round_ties_even() / 100.0
}

/// Build a native one-page-per-image (or per-frame) document.
pub fn image_to_document(src: &str) -> Result<Document> {
    let opened = open_frames(src)?;
    let mut pages: Vec<Page> = Vec::new();
    for (index, frame) in opened.frames.iter().enumerate() {
        let width = frame.width();
        let height = frame.height();
        if width == 0 || height == 0 {
            continue;
        }
        let original = if opened.preserve_original && index == 0 {
            Some(opened.raw.as_slice())
        } else {
            None
        };
        let (data, ext) = frame_bytes(frame, &opened.fmt, original)?;
        let (page_w, page_h) = if width > height {
            (IMAGE_PAGE_HEIGHT, IMAGE_PAGE_WIDTH)
        } else {
            (IMAGE_PAGE_WIDTH, IMAGE_PAGE_HEIGHT)
        };
        let avail_w = (page_w - 2.0 * IMAGE_MARGIN).max(1.0);
        let avail_h = (page_h - 2.0 * IMAGE_MARGIN).max(1.0);
        let scale = (avail_w / width as f64).min(avail_h / height as f64);
        let draw_w = width as f64 * scale;
        let draw_h = height as f64 * scale;
        let left = (page_w - draw_w) / 2.0;
        let top = (page_h - draw_h) / 2.0;
        let block = Block {
            kind: "image".to_string(),
            bbox: [
                round2(left),
                round2(top),
                round2(left + draw_w),
                round2(top + draw_h),
            ],
            image: Some(ImageAsset {
                data,
                ext,
                width,
                height,
            }),
            ..Block::default()
        };
        pages.push(Page {
            number: index + 1,
            width: round2(page_w),
            height: round2(page_h),
            blocks: vec![block],
            furniture: Vec::new(),
            background: None,
        });
    }
    if pages.is_empty() {
        return Err(PdftoallError::input("cannot read image: no frames found"));
    }
    Ok(Document {
        pages,
        source: src.to_string(),
        engine: "native".to_string(),
        title: String::new(),
        scanned: true,
    })
}

pub(crate) fn flatten_on_white(frame: &DynamicImage) -> image::RgbImage {
    if !has_alpha(frame) {
        return frame.to_rgb8();
    }
    let rgba = frame.to_rgba8();
    let (width, height) = rgba.dimensions();
    let mut rgb = image::RgbImage::new(width, height);
    for (x, y, pixel) in rgba.enumerate_pixels() {
        let alpha = pixel[3] as u32;
        let blend =
            |channel: u8| -> u8 { ((channel as u32 * alpha + 255 * (255 - alpha)) / 255) as u8 };
        rgb.put_pixel(
            x,
            y,
            image::Rgb([blend(pixel[0]), blend(pixel[1]), blend(pixel[2])]),
        );
    }
    rgb
}

/// Serialize numbered PDF objects (1-based) with a classic xref table and trailer.
pub(crate) fn serialize_pdf(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<usize> = vec![0];
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref_offset = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets.iter().skip(1) {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn write_image_pdf(pdf_frames: &[image::RgbImage], dst: &str) -> Result<()> {
    // Build one page per frame; embed each flattened frame as a JPEG (DCTDecode).
    let long_side = pdf_frames
        .iter()
        .map(|frame| frame.width().max(frame.height()))
        .max()
        .unwrap_or(1)
        .max(1) as f64;
    let resolution = (long_side / (IMAGE_PAGE_HEIGHT / 72.0)).max(24.0);
    let mut jpegs: Vec<Vec<u8>> = Vec::with_capacity(pdf_frames.len());
    for frame in pdf_frames {
        jpegs.push(encode_jpeg(frame, 95)?);
    }
    let count = pdf_frames.len();
    let mut objects: Vec<Vec<u8>> = Vec::new();
    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let kids: Vec<String> = (0..count).map(|i| format!("{} 0 R", 3 + i * 3)).collect();
    objects.push(
        format!(
            "<< /Type /Pages /Kids [{}] /Count {count} >>",
            kids.join(" ")
        )
        .into_bytes(),
    );
    for (index, frame) in pdf_frames.iter().enumerate() {
        let page_id = 3 + index * 3;
        let content_id = page_id + 1;
        let image_id = page_id + 2;
        let width_pt = frame.width() as f64 * 72.0 / resolution;
        let height_pt = frame.height() as f64 * 72.0 / resolution;
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width_pt:.2} {height_pt:.2}] \
                 /Resources << /XObject << /Im0 {image_id} 0 R >> >> /Contents {content_id} 0 R >>"
            )
            .into_bytes(),
        );
        let content = format!("q {width_pt:.2} 0 0 {height_pt:.2} 0 0 cm /Im0 Do Q");
        objects.push(
            format!(
                "<< /Length {} >>\nstream\n{}\nendstream",
                content.len(),
                content
            )
            .into_bytes(),
        );
        let jpeg = &jpegs[index];
        let mut image_obj = format!(
            "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB \
             /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            frame.width(),
            frame.height(),
            jpeg.len()
        )
        .into_bytes();
        image_obj.extend_from_slice(jpeg);
        image_obj.extend_from_slice(b"\nendstream");
        objects.push(image_obj);
    }
    let out = serialize_pdf(&objects);
    fs::write(dst, out).map_err(|err| image_error(err.to_string()))?;
    Ok(())
}

/// Write image frames to a PDF whose long page side is at most A4.
pub fn image_to_pdf(src: &str, dst: &str) -> Result<String> {
    let opened = open_frames(src)?;
    let pdf_frames: Vec<image::RgbImage> = opened.frames.iter().map(flatten_on_white).collect();
    if pdf_frames.is_empty() {
        return Err(PdftoallError::input("cannot read image: no frames found"));
    }
    write_image_pdf(&pdf_frames, dst)?;
    Ok(dst.to_string())
}

/// A temporary PDF wrapper for image inputs; removed on drop.
pub struct TempPdf {
    _dir: tempfile::TempDir,
    pub path: String,
}

/// Yield a temporary PDF for image inputs.
pub fn image_as_pdf(src: &str, stem: Option<&str>) -> Result<TempPdf> {
    let dir = tempfile::Builder::new()
        .prefix("pdftoall-image-")
        .tempdir()
        .map_err(|err| image_error(err.to_string()))?;
    let raw_name = stem
        .map(str::to_string)
        .or_else(|| {
            Path::new(src)
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "image".to_string());
    let base = raw_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("image")
        .to_string();
    let pdf_path = dir.path().join(format!("{base}.pdf"));
    let pdf_str = pdf_path.to_string_lossy().into_owned();
    image_to_pdf(src, &pdf_str)?;
    Ok(TempPdf {
        _dir: dir,
        path: pdf_str,
    })
}
