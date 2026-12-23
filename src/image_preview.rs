//! Безопасный по размеру предварительный просмотр растровых изображений.
//!
//! Модуль работает только со снимком байтов, не знает о файловой системе,
//! интерфейсе, редактировании или хранилище проекта.

mod headers;

use std::io::Cursor;
use std::path::Path;

use image::{DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader, Limits};

use crate::projects::ProjectError;

pub(crate) const MAX_IMAGE_INPUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_DIMENSION: u32 = 8192;
const MAX_PIXELS: u64 = 8 * 1024 * 1024;
const DECODER_BUDGET: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImagePreviewFormat {
    Png,
    Jpeg,
    Gif,
    Bmp,
    WebP,
}

impl From<ImagePreviewFormat> for ImageFormat {
    fn from(format: ImagePreviewFormat) -> Self {
        match format {
            ImagePreviewFormat::Png => Self::Png,
            ImagePreviewFormat::Jpeg => Self::Jpeg,
            ImagePreviewFormat::Gif => Self::Gif,
            ImagePreviewFormat::Bmp => Self::Bmp,
            ImagePreviewFormat::WebP => Self::WebP,
        }
    }
}

#[derive(Debug)]
pub struct ImagePreview {
    pub width: u32,
    pub height: u32,
    /// Пиксели RGBA8, сверху вниз, alpha не premultiplied.
    pub rgba: Vec<u8>,
    pub format: ImagePreviewFormat,
}

impl ImagePreview {
    pub fn bytes(&self) -> usize {
        self.rgba.capacity()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImagePreviewError {
    Project(ProjectError),
    UnsupportedFormat,
    InputTooLarge,
    DimensionsTooLarge,
    DecodeFailed,
}

impl From<ProjectError> for ImagePreviewError {
    fn from(error: ProjectError) -> Self {
        Self::Project(error)
    }
}

impl From<std::io::Error> for ImagePreviewError {
    fn from(error: std::io::Error) -> Self {
        Self::Project(error.into())
    }
}

impl From<ImageError> for ImagePreviewError {
    fn from(error: ImageError) -> Self {
        // Никаких сообщений библиотеки с исходными байтами или приватными путями.
        match error {
            ImageError::Limits(_) => Self::DimensionsTooLarge,
            _ => Self::DecodeFailed,
        }
    }
}

/// Только подсказка для интерфейса. Решение об открытии основано на содержимом.
pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            [
                "png", "apng", "jpg", "jpeg", "jpe", "jfif", "gif", "bmp", "webp",
            ]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

pub(crate) fn probe(bytes: &[u8]) -> Option<ImagePreviewFormat> {
    headers::format(bytes)
}

/// Декодируем только проверенный снимок в памяти, не применяя EXIF/ICC и
/// не загружая анимацию целиком. Формат берём из заголовка, не расширения.
pub fn decode(bytes: &[u8]) -> Result<ImagePreview, ImagePreviewError> {
    if bytes.len() > MAX_IMAGE_INPUT_BYTES {
        return Err(ImagePreviewError::InputTooLarge);
    }
    let format = probe(bytes).ok_or(ImagePreviewError::UnsupportedFormat)?;
    headers::check(bytes, format)?;

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(DECODER_BUDGET);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format.into());
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    let rgba_bytes = check_dimensions(width, height)?;

    // Ограничиваем и исходный размер декодированных пикселей (PNG может
    // содержать 16-битные каналы), и объём преобразования в RGBA8.
    let raw_bytes = decoder.total_bytes();
    if raw_bytes.saturating_add(rgba_bytes) > DECODER_BUDGET {
        return Err(ImagePreviewError::DimensionsTooLarge);
    }
    limits.reserve(raw_bytes)?;
    decoder.set_limits(limits)?;

    // Сохраняет существующий буфер без копии, если декодер уже выдал RGBA8.
    let image = DynamicImage::from_decoder(decoder)?.into_rgba8();
    let rgba = image.into_raw();
    if rgba.len() as u64 != rgba_bytes {
        return Err(ImagePreviewError::DecodeFailed);
    }
    Ok(ImagePreview {
        width,
        height,
        rgba,
        format,
    })
}

fn check_dimensions(width: u32, height: u32) -> Result<u64, ImagePreviewError> {
    if width == 0 || height == 0 {
        return Err(ImagePreviewError::DecodeFailed);
    }
    let pixels = u64::from(width) * u64::from(height);
    if width > MAX_DIMENSION || height > MAX_DIMENSION || pixels > MAX_PIXELS {
        return Err(ImagePreviewError::DimensionsTooLarge);
    }
    Ok(pixels * 4)
}

#[cfg(test)]
mod tests;
