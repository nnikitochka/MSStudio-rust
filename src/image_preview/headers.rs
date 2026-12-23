//! Предварительные проверки размеров до вызова декодера.
//!
//! У PNG и WebP контейнер и сжатые данные могут иметь отдельные заголовки.
//! Проверяем размеры до выделения больших буферов, а непосредственно
//! формат, CRC и декодирование делегируем image.

use image::{ImageFormat, guess_format};

use super::{ImagePreviewError as Error, ImagePreviewFormat as Format, check_dimensions};

pub(super) fn format(bytes: &[u8]) -> Option<Format> {
    match guess_format(bytes).ok()? {
        ImageFormat::Png => Some(Format::Png),
        ImageFormat::Jpeg => Some(Format::Jpeg),
        // У форматов с ASCII сигнатурой проверяем также структуру заголовка,
        // чтобы обычные текстовые файлы не стали изображениями при восстановлении вкладок.
        ImageFormat::Gif if bytes.len() >= 13 && binary_header(bytes) => Some(Format::Gif),
        ImageFormat::Bmp
            if bytes.get(6..10) == Some(&[0; 4])
                && bytes.get(14..18).is_some_and(|size| {
                    matches!(le32(size), Ok(12 | 40 | 52 | 56 | 64 | 108 | 124))
                }) =>
        {
            Some(Format::Bmp)
        }
        ImageFormat::WebP
            if bytes
                .get(12..16)
                .is_some_and(|tag| matches!(tag, b"VP8 " | b"VP8L" | b"VP8X"))
                && binary_header(bytes) =>
        {
            Some(Format::WebP)
        }
        _ => None,
    }
}

fn binary_header(bytes: &[u8]) -> bool {
    // В настоящем заголовке GIF встречаются двоичные поля. Не принять
    // обычный текст "GIF89a ..." за картинку при ленивом восстановлении.
    let bytes = &bytes[..bytes.len().min(64)];
    bytes
        .iter()
        .any(|&byte| byte < b' ' && !matches!(byte, b'\r' | b'\n' | b'\t' | 0x0b | 0x0c))
        || std::str::from_utf8(bytes).is_err_and(|error| error.error_len().is_some())
}

pub(super) fn check(bytes: &[u8], format: Format) -> Result<(), Error> {
    match format {
        Format::Png => {
            if bytes.get(8..16) != Some(b"\0\0\0\rIHDR") {
                return Err(Error::DecodeFailed);
            }
            check_dimensions(be32(field(bytes, 16, 4)?)?, be32(field(bytes, 20, 4)?)?)?;
        }
        Format::Gif => {
            check_dimensions(
                u32::from(le16(field(bytes, 6, 2)?)?),
                u32::from(le16(field(bytes, 8, 2)?)?),
            )?;
        }
        Format::Bmp => {
            let dib_size = le32(field(bytes, 14, 4)?)?;
            let (width, height) = if dib_size == 12 {
                (
                    u32::from(le16(field(bytes, 18, 2)?)?),
                    u32::from(le16(field(bytes, 20, 2)?)?),
                )
            } else {
                let width = le32(field(bytes, 18, 4)?)? as i32;
                let height = le32(field(bytes, 22, 4)?)? as i32;
                if width <= 0 {
                    return Err(Error::DecodeFailed);
                }
                (width as u32, height.unsigned_abs())
            };
            check_dimensions(width, height)?;
        }
        Format::WebP => check_webp(bytes)?,
        Format::Jpeg => {}
    }
    Ok(())
}

/// RIFF-контейнер WebP может заявлять маленький canvas, а VP8 bitstream —
/// значительно больший кадр. Декодер проверяет их совпадение только после
/// некоторых аллокаций. Проверяем каждый заголовок кадра заранее.
fn check_webp(bytes: &[u8]) -> Result<(), Error> {
    let declared_end = usize::try_from(le32(field(bytes, 4, 4)?)?)
        .ok()
        .and_then(|size| size.checked_add(8))
        .ok_or(Error::DecodeFailed)?;
    // Декодер обходит контейнер до конца доступных данных; не допускаем
    // скрытых непроверенных чанков после заявленного конца RIFF.
    if declared_end != bytes.len() {
        return Err(Error::DecodeFailed);
    }
    let mut chunks = bytes.get(12..).ok_or(Error::DecodeFailed)?;
    let mut canvas = None;
    let mut saw_frame = false;
    let mut inspected = 0;
    while !chunks.is_empty() {
        let (tag, body) = chunk(&mut chunks, &mut inspected)?;
        match tag {
            b"VP8X" if canvas.is_none() && !saw_frame => {
                if body.len() != 10 {
                    return Err(Error::DecodeFailed);
                }
                let size = (le24(field(body, 4, 3)?) + 1, le24(field(body, 7, 3)?) + 1);
                check_dimensions(size.0, size.1)?;
                canvas = Some(size);
            }
            b"VP8 " | b"VP8L" => {
                check_frame(tag, body, canvas)?;
                saw_frame = true;
            }
            b"ANMF" => {
                let (width, height) = canvas.ok_or(Error::DecodeFailed)?;
                let x = le24(field(body, 0, 3)?) * 2;
                let y = le24(field(body, 3, 3)?) * 2;
                let frame = (le24(field(body, 6, 3)?) + 1, le24(field(body, 9, 3)?) + 1);
                check_dimensions(frame.0, frame.1)?;
                if x + frame.0 > width || y + frame.1 > height {
                    return Err(Error::DecodeFailed);
                }
                let mut nested = body.get(16..).ok_or(Error::DecodeFailed)?;
                let mut found = false;
                while !nested.is_empty() {
                    let (tag, body) = chunk(&mut nested, &mut inspected)?;
                    if matches!(tag, b"VP8 " | b"VP8L") {
                        check_frame(tag, body, Some(frame))?;
                        found = true;
                    }
                }
                if !found {
                    return Err(Error::DecodeFailed);
                }
                saw_frame = true;
            }
            b"VP8X" => return Err(Error::DecodeFailed),
            _ => {}
        }
    }
    saw_frame.then_some(()).ok_or(Error::DecodeFailed)
}

fn check_frame(tag: &[u8], bytes: &[u8], expected: Option<(u32, u32)>) -> Result<(), Error> {
    let size = if tag == b"VP8L" {
        if bytes.first() != Some(&0x2f) {
            return Err(Error::DecodeFailed);
        }
        let header = le32(field(bytes, 1, 4)?)?;
        ((header & 0x3fff) + 1, ((header >> 14) & 0x3fff) + 1)
    } else {
        if bytes.get(3..6) != Some(&[0x9d, 0x01, 0x2a]) {
            return Err(Error::DecodeFailed);
        }
        (
            u32::from(le16(field(bytes, 6, 2)?)? & 0x3fff),
            u32::from(le16(field(bytes, 8, 2)?)? & 0x3fff),
        )
    };
    check_dimensions(size.0, size.1)?;
    if expected.is_some_and(|canvas| canvas != size) {
        return Err(Error::DecodeFailed);
    }
    Ok(())
}

/// Чанки RIFF имеют выравнивание на два байта. Одна граница и один общий
/// бюджет на контейнер и кадры, без рекурсии и копирования содержимого.
fn chunk<'a>(chunks: &mut &'a [u8], inspected: &mut usize) -> Result<(&'a [u8], &'a [u8]), Error> {
    *inspected += 1;
    if *inspected > 4096 {
        return Err(Error::DecodeFailed);
    }
    let bytes = *chunks;
    let tag = field(bytes, 0, 4)?;
    let size = usize::try_from(le32(field(bytes, 4, 4)?)?).map_err(|_| Error::DecodeFailed)?;
    let end = 8usize.checked_add(size).ok_or(Error::DecodeFailed)?;
    let next = end.checked_add(size % 2).ok_or(Error::DecodeFailed)?;
    let body = field(bytes, 8, size)?;
    *chunks = bytes.get(next..).ok_or(Error::DecodeFailed)?;
    Ok((tag, body))
}

fn field(bytes: &[u8], offset: usize, len: usize) -> Result<&[u8], Error> {
    let end = offset.checked_add(len).ok_or(Error::DecodeFailed)?;
    bytes.get(offset..end).ok_or(Error::DecodeFailed)
}

fn le24(bytes: &[u8]) -> u32 {
    // Вызывается только с проверенным трёхбайтовым полем WebP.
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0])
}

fn le32(bytes: &[u8]) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(
        bytes.try_into().map_err(|_| Error::DecodeFailed)?,
    ))
}

fn be32(bytes: &[u8]) -> Result<u32, Error> {
    Ok(u32::from_be_bytes(
        bytes.try_into().map_err(|_| Error::DecodeFailed)?,
    ))
}

fn le16(bytes: &[u8]) -> Result<u16, Error> {
    Ok(u16::from_le_bytes(
        bytes.try_into().map_err(|_| Error::DecodeFailed)?,
    ))
}
