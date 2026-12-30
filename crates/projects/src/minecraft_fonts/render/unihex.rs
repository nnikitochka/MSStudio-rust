//! Потоковое чтение только необходимых записей Unihex. Архив не распаковывается
//! на диск; за один preview не строится таблица сотен тысяч символов.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Cursor, Read},
};

use zip::{
    read::{Config, ZipReadOptions},
    unstable::read::ZipIterable,
};

use crate::minecraft_fonts::GlyphSizeOverride;

use super::glyphs::Glyph;

const MAX_ZIP_BYTES: usize = 4 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 32;
const MAX_OVERRIDES: usize = 256;
const MAX_LINE_BYTES: u64 = 160;
// Официальные unifont_all_no_pua 15.x–17.x занимают около 7,7 МБ
// в потоке .hex; отдельная японская таблица — менее 0,7 МБ.
pub(super) const MAX_HEX_STREAM: u64 = 12 * 1024 * 1024;

pub(super) fn decode(
    bytes: &[u8],
    overrides: &[GlyphSizeOverride],
    wanted: &BTreeSet<char>,
    stream_budget: &mut u64,
    pixel_budget: &mut usize,
) -> Option<BTreeMap<char, Glyph>> {
    let mut glyphs = BTreeMap::new();
    visit(
        bytes,
        overrides,
        stream_budget,
        |ch| wanted.contains(&ch),
        |ch, cell| {
            if cell.blank {
                glyphs.insert(ch, Glyph::space(cell.advance()));
            } else if let Some(remaining) = pixel_budget.checked_sub(cell.width * 16) {
                *pixel_budget = remaining;
                let mut rgba = Vec::with_capacity(cell.width * 16 * 4);
                for row in cell.rows {
                    for bit in cell.left..cell.left + cell.width {
                        let alpha = if row & (1u32 << (31 - bit)) == 0 {
                            0
                        } else {
                            255
                        };
                        rgba.extend_from_slice(&[255, 255, 255, alpha]);
                    }
                }
                glyphs.insert(
                    ch,
                    Glyph {
                        width: cell.width,
                        height: 16,
                        ascent: 14,
                        advance: cell.advance(),
                        bold_offset: 1,
                        rgba,
                    },
                );
            }
            Some(())
        },
    )?;
    Some(glyphs)
}

pub(super) struct HexCell {
    pub(super) rows: [u32; 16],
    pub(super) left: usize,
    pub(super) width: usize,
    pub(super) blank: bool,
}

impl HexCell {
    pub(super) fn advance(&self) -> f32 {
        ((self.width / 2 + 1) * 2) as f32
    }
}

// Обычный предпросмотр читает только запрошенные глифы. Каталог &k
// использует тот же декодер, но сохраняет битовые строки без перевода в RGBA.
pub(super) fn visit(
    bytes: &[u8],
    overrides: &[GlyphSizeOverride],
    stream_budget: &mut u64,
    wanted: impl Fn(char) -> bool,
    mut emit: impl FnMut(char, HexCell) -> Option<()>,
) -> Option<()> {
    if bytes.len() > MAX_ZIP_BYTES
        || overrides.len() > MAX_OVERRIDES
        || overrides
            .iter()
            .any(|entry| entry.from > entry.to || entry.left > entry.right || entry.right >= 32)
        || !small_zip32(bytes)
    {
        return None;
    }
    let mut archive = ZipIterable::try_new(Cursor::new(bytes), Config::default()).ok()?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return None;
    }
    let entries = archive.files().ok()?;
    let mut line = Vec::with_capacity(MAX_LINE_BYTES as usize);
    while let Some(entry) = entries.next() {
        let entry = entry.ok()?;
        if !entry.is_file() || !entry.name_raw().ends_with(b".hex") {
            continue;
        }
        let size = entry.size();
        // Лимит общий для всех провайдеров и всех .hex, а не на файл.
        *stream_budget = stream_budget.checked_sub(size)?;
        let mut stream = BufReader::new(
            entry
                .with_reader(
                    entries.reader_mut(),
                    ZipReadOptions::new().enforce_header_consistency(true),
                )
                .ok()?
                .take(size + 1),
        );
        let mut read = 0u64;
        loop {
            line.clear();
            let length = stream
                .by_ref()
                .take(MAX_LINE_BYTES)
                .read_until(b'\n', &mut line)
                .ok()?;
            if length == 0 {
                break;
            }
            read += length as u64;
            if length as u64 == MAX_LINE_BYTES || read > size {
                return None;
            }
            let line = line.strip_suffix(b"\n").unwrap_or(&line);
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let Some(sep) = line.iter().position(|&b| b == b':') else {
                if line.is_empty() {
                    continue;
                }
                return None;
            };
            if !(4..=6).contains(&sep) {
                return None;
            }
            let Some(character) = char::from_u32(hex_u32(&line[..sep])?) else {
                // Отдельные Unihex включают зарезервированные code points.
                continue;
            };
            if !wanted(character) {
                continue;
            }
            let pixels = &line[sep + 1..];
            let nibble_width = match pixels.len() {
                32 => 2,
                64 => 4,
                96 => 6,
                128 => 8,
                _ => return None,
            };
            let bit_width = nibble_width * 4;
            let mut rows = [0u32; 16];
            for (row, pixels) in rows.iter_mut().zip(pixels.chunks_exact(nibble_width)) {
                *row = hex_u32(pixels)? << (32 - bit_width);
            }
            let mask = rows.iter().fold(0, |mask, row| mask | row);
            let (left, right) = overrides
                .iter()
                .find(|entry| (entry.from..=entry.to).contains(&character))
                .map_or_else(
                    || {
                        if mask == 0 {
                            (0, bit_width - 1)
                        } else {
                            (
                                mask.leading_zeros() as usize,
                                31 - mask.trailing_zeros() as usize,
                            )
                        }
                    },
                    |entry| (usize::from(entry.left), usize::from(entry.right)),
                );
            emit(
                character,
                HexCell {
                    rows,
                    left,
                    width: right - left + 1,
                    blank: mask == 0,
                },
            )?;
        }
        if read != size {
            return None;
        }
    }
    Some(())
}

fn hex_u32(bytes: &[u8]) -> Option<u32> {
    bytes.iter().try_fold(0u32, |value, &byte| {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => return None,
        };
        value.checked_mul(16)?.checked_add(u32::from(digit))
    })
}

fn small_zip32(bytes: &[u8]) -> bool {
    const FOOTER: usize = 22;
    // Ограничиваем число записей до создания ZIP reader. ZIP64 и split
    // архивы не нужны для подтверждённых небольших ресурсов Mojang.
    let offset = bytes.len().saturating_sub(FOOTER + usize::from(u16::MAX));
    bytes[offset..]
        .windows(FOOTER)
        .enumerate()
        .rev()
        .any(|(index, footer)| {
            if !footer.starts_with(b"PK\x05\x06") || footer[4..8] != [0; 4] {
                return false;
            }
            let count = u16::from_le_bytes([footer[10], footer[11]]) as usize;
            let comment = u16::from_le_bytes([footer[20], footer[21]]) as usize;
            count <= MAX_ZIP_ENTRIES
                && footer[8..10] == footer[10..12]
                && footer[12..16] != [0xff; 4]
                && footer[16..20] != [0xff; 4]
                && offset + index + FOOTER + comment == bytes.len()
        })
}
