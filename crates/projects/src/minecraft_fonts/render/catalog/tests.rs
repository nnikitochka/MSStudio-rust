use std::io::{Cursor, Write};

use super::*;
use crate::minecraft_fonts::{FontBundle, FontProvider, LegacyPages};
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use zip::{ZipWriter, write::SimpleFileOptions};

fn bundle(version: &str, providers: Vec<FontProvider>) -> FontBundle {
    FontBundle {
        version: version.into(),
        providers,
        partial: false,
        needs_legacy_upgrade: false,
        obfuscation: Default::default(),
    }
}

fn png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(rgba, width, height, ExtendedColorType::Rgba8)
        .unwrap();
    png
}

fn unihex(rows: &[(&str, &str)]) -> FontProvider {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("fixture.hex", SimpleFileOptions::default())
        .unwrap();
    for &(cp, row) in rows {
        writeln!(zip, "{cp}:{}", row.repeat(16)).unwrap();
    }
    FontProvider::Unihex {
        zip: zip.finish().unwrap().into_inner().into(),
        size_overrides: vec![],
    }
}

#[test]
fn buckets_count_codepoints_not_occurrences_and_preserve_blank_candidates() {
    let catalog = ObfuscationCatalog::build(&bundle(
        "26.2",
        vec![
            FontProvider::Space {
                advances: BTreeMap::from([(' ', 4.), ('x', 3.25)]),
            },
            unihex(&[
                ("0041", "ff"),
                ("0041", "f0"),
                ("0078", "a4"),
                ("10000", "008B00"),
            ]),
        ],
    ))
    .unwrap();
    // Последнее вхождение A с шириной 4, U+10000 обрезан до 8 пикселей;
    // x из более раннего провайдера не заменён. Дробное продвижение округлено вверх.
    assert_eq!(
        (
            catalog.bucket_len(3),
            catalog.bucket_len(4),
            catalog.bucket_len(5)
        ),
        (1, 2, 1)
    );
    assert!(!catalog.applies_to(' '));
    assert!(catalog.applies_to('\u{a0}'));
    assert_eq!(catalog.sprite(4, 0).unwrap().width, 0);
    assert_eq!(catalog.sprite(4, 1).unwrap().width, 0);
    assert_eq!(catalog.bucket_extent(5), [8, 16]);
    assert_eq!(catalog.bucket_extent(4), [0, 0]);
    assert_eq!(catalog.bucket_extent(-1), [10, 16]);
    assert!(catalog.sprite(4, 2).is_none());
    let sprite = catalog.sprite(5, 0).unwrap();
    assert_eq!(
        (
            sprite.width,
            sprite.height,
            sprite.ascent,
            sprite.bold_offset
        ),
        (8, 16, 14, 1)
    );
    let mut pixels = [0xff; 8 * 4];
    sprite.write_row(4, &mut pixels);
    for (x, pixel) in pixels.chunks_exact(4).enumerate() {
        let expected = if 0x8B & (0x80 >> x) != 0 {
            [255; 4]
        } else {
            [0; 4]
        };
        assert_eq!(pixel, expected);
        assert_eq!(sprite.rgba(x, 4), expected);
    }
}

#[test]
fn legacy_uses_verified_page_cells_and_classic_font_excludes_unicode_from_pool() {
    let cp = 0x0416usize;
    let mut sizes = vec![0u8; 65536];
    sizes[cp] = 0x25;
    let mut rgba = vec![0; 256 * 256 * 4];
    let x = (cp & 15) * 16 + 2;
    let y = ((cp & 255) >> 4) * 16;
    let start = (y * 256 + x) * 4;
    rgba[start..start + 4].copy_from_slice(&[42, 84, 105, 127]);
    let legacy = FontProvider::LegacyUnicode {
        sizes: sizes.into(),
        pages: LegacyPages::memory(BTreeMap::from([(4, png(256, 256, &rgba).into())])),
        classic: false,
    };
    let modern = ObfuscationCatalog::build(&bundle("1.16.5", vec![legacy.clone()])).unwrap();
    let glyph = modern.sprite(3, 0).unwrap();
    assert_eq!((glyph.width, glyph.height), (4, 16));
    assert_eq!(glyph.rgba(0, 0), [42, 84, 105, 127]);
    let classic = ObfuscationCatalog::build(&bundle(
        "1.12.2",
        vec![
            FontProvider::Space {
                advances: BTreeMap::from([(' ', 4.)]),
            },
            legacy,
        ],
    ))
    .unwrap();
    assert_eq!(classic.bucket_len(3), 0);
    assert!(classic.applies_to(' '));
    assert!(classic.applies_to('╣'));
    assert!(!classic.applies_to('Ж'));
}

#[test]
fn classic_control_slots_use_unicode_width_and_first_bitmap_for_ink() {
    // Глиф во втором пустующем слоте нарочно непрозрачный: indexOf в старой
    // игре указывает на первый слот. Но getCharWidth(0) берёт glyph_sizes[0].
    let bitmap = FontProvider::Bitmap {
        png: png(2, 1, &[0, 0, 0, 0, 255, 255, 255, 255]).into(),
        height: 1,
        ascent: 1,
        chars: vec!["\0\0".to_owned()],
    };
    let mut sizes = vec![0; 65536];
    sizes[0] = 0x0f;
    let unicode = FontProvider::LegacyUnicode {
        sizes: sizes.into(),
        pages: LegacyPages::memory(BTreeMap::new()),
        classic: true,
    };
    let catalog = ObfuscationCatalog::build(&bundle("1.12.2", vec![bitmap, unicode])).unwrap();
    assert_eq!(catalog.bucket_len(9), 9);
    assert_eq!(catalog.bucket_extent(9), [0, 0]);
}
