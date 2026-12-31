//! Pictures: anything an upload might be, turned into the JPEGs Tapes keeps.

use std::io::Cursor;
use std::path::Path;

use anyhow::Result;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageReader};

/// Read a picture in any format the image crate knows, or None.
pub fn open(raw: &[u8]) -> Option<DynamicImage> {
    ImageReader::new(Cursor::new(raw)).with_guessed_format().ok()?.decode().ok()
}

pub fn jpeg(img: &DynamicImage, quality: u8) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality).encode_image(&img.to_rgb8())?;
    Ok(out)
}

/// A cover upload as the JPEG embedded in songs, or None when it isn't a picture.
pub fn to_jpeg(raw: &[u8]) -> Option<Vec<u8>> {
    jpeg(&open(raw)?, 88).ok()
}

/// The picture as a square JPEG `size` across.
pub fn square(raw: &[u8], size: u32) -> Option<Vec<u8>> {
    let img = open(raw)?;
    jpeg(&DynamicImage::ImageRgb8(img.to_rgb8()).resize_exact(size, size, FilterType::CatmullRom), 88).ok()
}

/// The picture as a JPEG at most `max` across, never enlarged.
pub fn shrink(raw: &[u8], max: u32) -> Option<Vec<u8>> {
    let img = open(raw)?;
    let img = if img.width() > max || img.height() > max { img.thumbnail(max, max) } else { img };
    jpeg(&img, 85).ok()
}

/// A cover's thumbnail, at most 500 across, kept under the covers folder by the file's hash.
pub fn write_thumbnail(raw: &[u8], cover_dir: &Path, hash: &str) -> bool {
    std::fs::create_dir_all(cover_dir).is_ok()
        && shrink(raw, 500).is_some_and(|data| std::fs::write(cover_dir.join(format!("{hash}.jpg")), data).is_ok())
}
