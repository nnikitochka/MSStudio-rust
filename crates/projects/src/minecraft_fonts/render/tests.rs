use std::{
    borrow::Cow,
    io::{Cursor, Write},
};

use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::minecraft_fonts::{FontProvider, GlyphSizeOverride};
use msstudio_editor::text_colors::{FormatPolicy, Span, parse};

use super::*;

fn bitmap() -> FontProvider {
    // Две ячейки 2×2: у A один окрашенный столбец, у Ж — два.
    let mut px = vec![0u8; 4 * 2 * 4];
    for (x, y) in [(0, 0), (0, 1), (2, 0), (3, 1)] {
        let at = (y * 4 + x) * 4;
        px[at..at + 4].copy_from_slice(&[255; 4]);
    }
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&px, 4, 2, ExtendedColorType::Rgba8)
        .unwrap();
    FontProvider::Bitmap {
        png: png.into(),
        height: 2,
        ascent: 2,
        chars: vec!["AЖ".into()],
    }
}

fn unifont(hex: &str, overrides: Vec<GlyphSizeOverride>) -> FontProvider {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file(
            "字体.hex",
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        )
        .unwrap();
    writer.write_all(hex.as_bytes()).unwrap();
    FontProvider::Unihex {
        zip: writer.finish().unwrap().into_inner().into(),
        size_overrides: overrides,
    }
}

fn bundle(providers: Vec<FontProvider>) -> FontBundle {
    FontBundle {
        version: "fixture".into(),
        providers,
        partial: false,
        needs_legacy_upgrade: false,
        obfuscation: Default::default(),
    }
}

fn plain(text: &str) -> StyledText<'_> {
    StyledText {
        text: Cow::Borrowed(text),
        spans: Vec::new(),
        formatted: false,
        limited: false,
    }
}

fn glyph_pixel(preview: &RasterPreview, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * preview.width + x) * 4) as usize;
    preview.rgba[at..at + 4].try_into().unwrap()
}

#[test]
fn bitmap_uses_ascent_advance_and_exact_colors_from_shared_parser() {
    let parsed = parse("&cA<green>Ж</green>漢", FormatPolicy::LOGS);
    let result = rasterize_preview(&bundle(vec![bitmap()]), &parsed, [190; 3]).unwrap();
    assert_eq!(result.height, 18);
    // Каждый X происходит из реального advance, в том числе fallback.
    assert_eq!(result.caret_x, vec![0., 4., 10., 27.]);
    assert_eq!(glyph_pixel(&result, 0, 10), [255, 85, 85, 255]);
    assert_eq!(glyph_pixel(&result, 2, 10), [0; 4]);
    assert_eq!(glyph_pixel(&result, 4, 10), [85, 255, 85, 255]);
    assert_eq!(result.fallbacks.len(), 1);
    let fallback = &result.fallbacks[0];
    assert_eq!(
        (
            fallback.character,
            fallback.x,
            fallback.baseline,
            fallback.rgb
        ),
        ('漢', 10., 14., [255, 85, 85])
    );
    assert!(result.partial);
    assert!(!result.truncated);
}

#[test]
fn ordered_providers_and_unihex_crop_preserve_network_font_metrics() {
    let encoded = format!("6F22:{}\r\n10000:{}\n", "8000".repeat(16), "80".repeat(16));
    let fonts = bundle(vec![
        FontProvider::Space {
            advances: BTreeMap::from([(' ', 4.), ('A', 1.)]),
        },
        bitmap(),
        unifont(
            &encoded,
            vec![GlyphSizeOverride {
                from: '漢',
                to: '漢',
                left: 0,
                right: 15,
            }],
        ),
    ]);
    let result = rasterize_preview(&fonts, &plain("A 漢\u{10000}!"), [255; 3]).unwrap();
    assert_eq!(glyph_pixel(&result, 0, 0), [0; 4]); // A обслужен Space, не Bitmap.
    assert_eq!(glyph_pixel(&result, 10, 0), [255; 4]);
    assert_eq!(glyph_pixel(&result, 11, 0), [0; 4]);
    assert_eq!(glyph_pixel(&result, 28, 0), [255; 4]);
    assert_eq!(result.fallbacks[0].x, 30.);
    assert_eq!(result.fallbacks[0].character, '!');
}

#[test]
fn layout_bounds_and_decorations_apply_without_changing_original_text() {
    let text = "Ж".repeat(1400);
    let source = StyledText {
        text: Cow::Borrowed(&text),
        spans: vec![Span {
            range: 0..text.len(),
            style: Style {
                underline: true,
                strikethrough: true,
                bold: true,
                italic: true,
                ..Style::default()
            },
        }],
        formatted: true,
        limited: false,
    };
    let result = rasterize_preview(&bundle(vec![bitmap()]), &source, [100, 150, 200]).unwrap();
    assert!(result.truncated);
    assert!(result.width <= MAX_WIDTH as u32 && result.height <= MAX_HEIGHT as u32);
    assert_eq!(
        result.rgba.len(),
        (result.width * result.height * 4) as usize
    );
    assert!(result.fallbacks.is_empty());
    assert_eq!(glyph_pixel(&result, 0, 8), [100, 150, 200, 255]);
    assert_eq!(glyph_pixel(&result, 0, 16), [100, 150, 200, 255]);
    assert_eq!(source.text, text);
}

#[test]
fn hostile_provider_metadata_and_archive_lines_fall_back_without_fake_glyphs() {
    let mut invalid = bitmap();
    if let FontProvider::Bitmap { chars, .. } = &mut invalid {
        chars.push("extra".into());
    }
    let overlong = format!("0041:{}\n", "f".repeat(1024));
    let result = rasterize_preview(
        &bundle(vec![invalid, unifont(&overlong, Vec::new())]),
        &plain("A"),
        [99; 3],
    )
    .unwrap();
    assert!(result.partial);
    assert_eq!(result.fallbacks[0].character, 'A');
    assert!(result.rgba.iter().all(|&b| b == 0));
    let too_many = (0..100)
        .map(|_| FontProvider::Space {
            advances: BTreeMap::new(),
        })
        .collect();
    assert!(matches!(
        rasterize_preview(&bundle(too_many), &plain("A"), [99; 3]),
        Err(PreviewError::ResourceLimit)
    ));
}

#[test]
fn inline_all_values_share_font_wide_metrics_and_long_rows_never_wrap() {
    let FontProvider::Bitmap { png, .. } = bitmap() else {
        unreachable!();
    };
    let ordinary = FontProvider::Bitmap {
        png: png.clone(),
        height: 8,
        ascent: 7,
        chars: vec!["A\0".to_owned()],
    };
    let accented = FontProvider::Bitmap {
        png,
        height: 12,
        ascent: 10,
        chars: vec!["\0Ж".to_owned()],
    };
    let font = bundle(vec![ordinary, accented]);
    let first = PreviewGlyphs::new(&font, "A".chars())
        .unwrap()
        .render_inline("A", &[], [255; 3], 2048, 4_000_000)
        .unwrap();
    let both = PreviewGlyphs::new(&font, "AЖ".chars()).unwrap();
    let second = both
        .render_inline("AЖ", &[], [255; 3], 2048, 4_000_000)
        .unwrap();
    assert_eq!(first.height, 26);
    assert_eq!(first.height, second.height);
    assert_eq!(first.caret_x, &second.caret_x[..2]);
    for y in 0..first.height {
        for x in 0..first.width {
            assert_eq!(
                glyph_pixel(&first, x, y),
                glyph_pixel(&second, x, y),
                "same glyph at {x},{y}"
            );
        }
    }
    let long = "A".repeat(90);
    let inline = both
        .render_inline(&long, &[], [255; 3], 2048, 4_000_000)
        .unwrap();
    assert!(inline.width > 640);
    assert_eq!(inline.height, first.height);
    assert_eq!(inline.caret_x.len(), 91);
    assert!(
        both.render_inline(&long, &[], [255; 3], 640, 4_000_000)
            .is_err()
    );
    assert!(both.render_inline(&long, &[], [255; 3], 2048, 100).is_err());
}

#[test]
fn game_scene_repaints_pixels_at_the_same_bounds_and_utf8_positions() {
    let fonts = bundle(vec![bitmap()]);
    let text = "AЖ\nЖ";
    let geometry =
        SceneGeometry::prepare(&fonts, text, &[], SceneLimits::new(32, 3, true, true)).unwrap();
    let a = geometry.paint(&[], [20, 40, 60], false);
    let b = geometry.paint(&[], [90, 60, 30], false);
    assert_eq!((a.width, a.height), (b.width, b.height));
    assert_ne!(a.rgba, b.rgba);
    assert!(
        a.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(b.rgba.as_chunks::<4>().0.iter())
            .all(|(a, b)| a[3] == b[3])
    );
    assert_eq!(geometry.rows().len(), 2);
    assert_eq!(geometry.rows()[1].left, 2);
    assert_eq!(geometry.byte_at(3., 28.), Some(4));
    assert_eq!(geometry.byte_at(1., 28.), None);
    assert!(geometry.byte_at(3., 34.).is_none());
    assert!(b.fallbacks.is_empty());
}

#[test]
fn game_scene_wraps_to_width_limits_rows_and_masks_obfuscated_ink() {
    let fonts = bundle(vec![bitmap()]);
    let width = SceneLimits::new(8, 2, false, true);
    let text = "ЖЖЖ";
    let geometry = SceneGeometry::prepare(&fonts, text, &[], width).unwrap();
    let image = geometry.paint(&[], [255; 3], false);
    assert!(image.width <= 8);
    assert_eq!(geometry.rows().len(), 2);
    assert!(image.truncated);
    assert_eq!(geometry.byte_at(1., 28.), Some(2));
    assert_eq!(geometry.byte_at(1., 46.), None);

    let styles = [Span {
        range: 0..2,
        style: Style {
            obfuscated: true,
            ..Style::default()
        },
    }];
    let masked = SceneGeometry::prepare(&fonts, "Ж", &styles, width).unwrap();
    let reference = SceneGeometry::prepare(&fonts, "Ж", &[], width).unwrap();
    let result = masked.paint(&styles, [255; 3], false);
    assert!(result.rgba.iter().all(|byte| *byte == 0));
    let ink = result.obfuscation.unwrap();
    assert_eq!(ink.cells.len(), 1);
    let cell = &ink.cells[0];
    assert_eq!(cell.bucket, 3);
    assert_eq!(ink.catalog.bucket_len(cell.bucket), 1);
    assert_eq!(
        ink.catalog
            .sample(&[(cell.bucket, 0)], 2_000)
            .unwrap()
            .sprite(cell.bucket, 0)
            .unwrap()
            .width,
        4
    );
    assert_eq!(masked.rows(), reference.rows());
    assert_eq!(masked.byte_at(0., 11.), reference.byte_at(0., 11.));
}

#[test]
fn obfuscation_is_ink_only_and_shares_version_resources_across_renders() {
    let font = bundle(vec![
        bitmap(),
        FontProvider::Space {
            advances: std::collections::BTreeMap::from([(' ', 4.)]),
        },
    ]);
    let plain = PreviewGlyphs::new(&font, "AЖ ".chars()).unwrap();
    let layout = plain
        .render_inline("A ЖA", &[], [255; 3], 512, 100000)
        .unwrap();
    assert!(font.obfuscation.is_empty());
    let active = plain.with_obfuscation(&font);
    for spelling in [
        "&kA Ж&rA",
        "§KA Ж§rA",
        "<obf>A Ж</obf>A",
        "<obfuscated>A Ж</obfuscated>A",
    ] {
        let styled = parse(spelling, FormatPolicy::LOGS);
        assert_eq!(styled.text, "A ЖA");
        let preview = active
            .render_inline(&styled.text, &styled.spans, [255; 3], 512, 100000)
            .unwrap();
        assert_eq!(preview.width, layout.width);
        assert_eq!(preview.caret_x, layout.caret_x);
        let ink = preview.obfuscation.unwrap();
        assert_eq!(
            ink.cells
                .iter()
                .map(|c| (c.source, c.bucket))
                .collect::<Vec<_>>(),
            [(0, 2), (2, 3)]
        );
        assert!(std::sync::Arc::ptr_eq(
            &ink.catalog,
            active.catalog.as_ref().unwrap()
        ));
    }
    let styled = parse("&c&k&l&o&nЖ&fA", FormatPolicy::LOGS);
    let preview = active
        .render_inline(&styled.text, &styled.spans, [0; 3], 512, 100000)
        .unwrap();
    let ink = preview.obfuscation.unwrap();
    let c = &ink.cells[0];
    assert!(c.bold && c.italic && c.underline);
    assert_eq!(c.bucket, 3);
    assert_eq!(c.foreground, [255, 85, 85]);
    assert_eq!(ink.cells.len(), 1);
}

#[test]
fn unavailable_replacement_catalog_does_not_expose_mask_or_lose_normal_font() {
    // Базовый пакет разрешает A/Ж из первого провайдера; только полный
    // каталог сталкивается с повреждённым, не использованным до этого Unihex.
    let fonts = bundle(vec![
        bitmap(),
        FontProvider::Unihex {
            zip: std::sync::Arc::from(&b"bad zip"[..]),
            size_overrides: Vec::new(),
        },
    ]);
    let glyphs = PreviewGlyphs::new(&fonts, "AЖ".chars())
        .unwrap()
        .with_obfuscation(&fonts);
    let styled = parse("&kA&rЖ", FormatPolicy::LOGS);
    let result = glyphs
        .render_inline(&styled.text, &styled.spans, [255; 3], 512, 100000)
        .unwrap();
    assert!(result.partial);
    assert!(result.fallbacks.is_empty());
    assert_eq!(glyph_pixel(&result, 0, 10), [0; 4]);
    assert_ne!(glyph_pixel(&result, 4, 10), [0; 4]);
    let ink = result.obfuscation.unwrap();
    assert_eq!(ink.cells.len(), 1);
    assert_eq!(ink.catalog.bucket_len(ink.cells[0].bucket), 0);
}

#[test]
fn atlas_writer_preserves_neighbouring_ink_and_rejects_small_target() {
    let font = bundle(vec![bitmap()]);
    let style = parse("&kЖ", FormatPolicy::LOGS);
    let render = rasterize_preview(&font, &style, [255; 3]).unwrap();
    let ink = render.obfuscation.as_ref().unwrap();
    let c = ink.cells[0];
    let sample = ink.catalog.sample(&[(c.bucket, 0)], 2048).unwrap();
    let sprite = sample.sprite(c.bucket, 0).unwrap();
    assert!(ink.atlas.fits(ink.catalog.bucket_extent(c.bucket), sprite));
    assert!(!ink.atlas.fits([0, 0], sprite));
    let mut buffer = [207u8; 32];
    assert_eq!(
        ink.atlas
            .write(&mut buffer, 1, [0, 0], [4, 16], Some(sprite)),
        InkMetrics::default()
    );
    assert_eq!(buffer, [207u8; 32]);
}
