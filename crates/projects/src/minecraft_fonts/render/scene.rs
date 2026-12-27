//! Раскладка игровой сцены неизменна при перекраске и переиспользует исходные глифы.

use std::{collections::BTreeMap, ops::Range};

use super::{
    Glyph, Line, MAX_LINES, Placement, PreviewError, PreviewGlyphs, RasterPreview, Span, Style,
    layout, line_offset, lines_width, paint_lines, tokens,
};
use crate::minecraft_fonts::FontBundle;

const MAX_SCENE_WIDTH: u32 = 1280;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SceneLimits {
    width: i32,
    rows: usize,
    centered: bool,
    inspect: bool,
}

impl SceneLimits {
    pub fn new(width: u32, rows: usize, centered: bool, inspect: bool) -> Self {
        Self {
            width: width.clamp(1, MAX_SCENE_WIDTH) as i32,
            rows: rows.clamp(1, MAX_LINES),
            centered,
            inspect,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SceneBounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Debug, Eq, PartialEq)]
struct SceneGlyphHit {
    /// Диапазон скаляра в исходном отображаемом UTF-8, даже если он замаскирован.
    range: Range<usize>,
    bounds: SceneBounds,
}

/// Маска не зависит от знака, который скрывает, и не меняется от перекраски.
pub fn obfuscated_character(index: usize, character: char) -> char {
    const MASK: [char; 8] = ['A', 'K', 'M', 'R', 'W', 'X', '7', '9'];
    if character.is_whitespace() {
        character
    } else {
        MASK[index % MASK.len()]
    }
}

pub struct SceneGeometry {
    limits: SceneLimits,
    width: i32,
    lines: Vec<Line>,
    glyphs: BTreeMap<char, Glyph>,
    rows: Vec<SceneBounds>,
    hits: Vec<SceneGlyphHit>,
    truncated: bool,
    partial: bool,
}

impl SceneGeometry {
    pub fn prepare(
        bundle: &FontBundle,
        text: &str,
        spans: &[Span],
        limits: SceneLimits,
    ) -> Result<Self, PreviewError> {
        let (mut text_tokens, limited) = tokens(text, spans);
        for token in &mut text_tokens {
            if token.style.obfuscated {
                token.character = obfuscated_character(token.offset as usize, token.character);
            }
            // Раскладка хранит только признаки, которые меняют глиф или его метрики;
            // результат можно перекрасить, не декодируя PNG/Unihex ещё раз.
            token.style = Style {
                italic: token.style.italic,
                bold: token.style.bold,
                ..Style::default()
            };
        }
        let PreviewGlyphs {
            glyphs, partial, ..
        } = PreviewGlyphs::new(bundle, text_tokens.iter().map(|token| token.character))?;
        let (lines, layout_limited) = layout(text_tokens, &glyphs, limits.width, limits.rows);
        let width = lines_width(&lines).min(limits.width);
        let too_wide = lines.iter().any(|line| line.width() > width);
        let (rows, hits) = layout_bounds(
            &lines,
            &glyphs,
            text,
            width,
            limits.centered,
            limits.inspect,
        );
        Ok(Self {
            limits,
            width,
            lines,
            glyphs,
            rows,
            hits,
            truncated: limited || layout_limited || too_wide,
            partial,
        })
    }

    pub fn paint(
        &self,
        spans: &[Span],
        default_rgb: [u8; 3],
        input_clipped: bool,
    ) -> RasterPreview {
        let style_at = |placement: &Placement| {
            let at = placement.token.offset as usize;
            let index = spans.partition_point(|span| span.range.end <= at);
            spans
                .get(index)
                .filter(|span| span.range.contains(&at))
                .map_or_else(Style::default, |span| span.style)
        };
        paint_lines(
            &self.lines,
            &self.glyphs,
            (self.width, self.limits.centered),
            (self.truncated || input_clipped, self.partial),
            default_rgb,
            style_at,
        )
    }

    pub fn rows(&self) -> &[SceneBounds] {
        &self.rows
    }

    pub fn byte_at(&self, x: f32, y: f32) -> Option<usize> {
        // При наклоне и отрицательном пробеле последующая ячейка рисуется поверх.
        self.hits.iter().rev().find_map(|hit| {
            let bounds = hit.bounds;
            (x >= bounds.left as f32
                && x < bounds.right as f32
                && y >= bounds.top as f32
                && y < bounds.bottom as f32)
                .then_some(hit.range.start)
        })
    }
}

fn layout_bounds(
    lines: &[Line],
    glyphs: &BTreeMap<char, Glyph>,
    text: &str,
    width: i32,
    centered: bool,
    inspect: bool,
) -> (Vec<SceneBounds>, Vec<SceneGlyphHit>) {
    let mut rows = Vec::with_capacity(lines.len());
    let mut hits = Vec::new();
    let mut top = 0;
    for line in lines {
        let height = line.height();
        let offset = line_offset(line, width, centered);
        rows.push(SceneBounds {
            left: (offset + line.left.floor()) as i32,
            top,
            right: ((offset + line.left.floor()) as i32 + line.width()).min(width),
            bottom: top + height,
        });
        if inspect {
            let baseline = top + line.ascent;
            for entry in &line.entries {
                let start = entry.token.offset as usize;
                if let Some(bounds) = glyph_bounds(entry, glyphs, offset, baseline, width) {
                    let end = start + text[start..].chars().next().map_or(0, char::len_utf8);
                    hits.push(SceneGlyphHit {
                        range: start..end,
                        bounds,
                    });
                }
            }
        }
        top += height;
    }
    (rows, hits)
}

fn glyph_bounds(
    entry: &Placement,
    glyphs: &BTreeMap<char, Glyph>,
    offset: f32,
    baseline: i32,
    width: i32,
) -> Option<SceneBounds> {
    let character = entry.token.character;
    if character.is_whitespace() {
        return None;
    }
    let at = (offset + entry.x).round() as i32;
    let (top, bottom, right) = if let Some(glyph) = glyphs.get(&character) {
        let extra = glyph.shear(entry.token.style.italic)
            + if entry.token.style.bold {
                glyph.bold_offset
            } else {
                0
            };
        (
            baseline - glyph.ascent,
            baseline - glyph.ascent + glyph.height as i32,
            at + glyph.width as i32 + extra,
        )
    } else {
        // Ячейка отсутствующего знака отведена fallback тем же advance.
        (
            baseline - super::DEFAULT_ASCENT,
            baseline + super::DEFAULT_DESCENT,
            at + entry.advance.round() as i32,
        )
    };
    let left = at.max(0);
    let right = right.min(width);
    (left < right && top < bottom).then_some(SceneBounds {
        left,
        top,
        right,
        bottom,
    })
}
