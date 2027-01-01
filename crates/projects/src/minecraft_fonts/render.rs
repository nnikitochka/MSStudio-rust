//! Растровый предпросмотр одного значения конфигурации, не редактор и не GPU-атлас.
//! Декодирование вызывается файловым worker; результат содержит только пиксели
//! текущего текста и позиции символов, которые должен показать шрифт IDE.

use std::collections::{BTreeMap, BTreeSet};

use msstudio_editor::text_colors::{Color, MAX_SPANS, Span, Style, StyledText};

use super::{FontBundle, FontProvider};

mod catalog;
mod glyphs;
mod legacy_unicode;
mod obfuscation;
mod scene;
mod unihex;

pub use catalog::{GlyphSamples, ObfuscationCache, ObfuscationCatalog, ObfuscationSprite};
pub use obfuscation::{
    InkAtlas, InkImage, InkMetrics, LoadedObfuscation, ObfuscatedCell, ObfuscatedInk,
    obfuscation_index,
};
pub use scene::{SceneBounds, SceneGeometry, SceneLimits};

use glyphs::Glyph;

/// Две точки растра на игровую единицу: нативное разрешение glyph Unihex,
/// целочисленная сетка для стандартного восьмипиксельного bitmap.
pub const PIXELS_PER_UNIT: f32 = 2.;
const MAX_SCALARS: usize = 512;
const MAX_WIDTH: i32 = 640;
const MAX_HEIGHT: i32 = 512;
const MAX_LINES: usize = 24;
const MAX_INLINE_WIDTH: i32 = 8192;
const MAX_INLINE_HEIGHT: i32 = 128;
const DEFAULT_ASCENT: i32 = 14;
const DEFAULT_DESCENT: i32 = 2;
const LINE_GAP: i32 = 2;
const FALLBACK_ADVANCE: f32 = 17.;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreviewError {
    ResourceLimit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreviewFallback {
    pub character: char,
    /// Координаты и ширина ячейки в пикселях `RasterPreview`.
    pub x: f32,
    pub baseline: f32,
    pub advance: f32,
    pub rgb: [u8; 3],
    pub italic: bool,
    pub bold: bool,
}

#[derive(Debug)]
pub struct RasterPreview {
    pub width: u32,
    pub height: u32,
    /// RGBA8 с непредумноженной альфой, сверху вниз.
    pub rgba: Vec<u8>,
    pub fallbacks: Vec<PreviewFallback>,
    /// Только подвижные чернила; базовый растр, каретка и геометрия постоянны.
    pub obfuscation: Option<ObfuscatedInk>,
    /// Позиции вставки в пикселях действительной однострочной раскладки.
    /// При переносе строк пусто: такой растр не используется как inline.
    pub caret_x: Vec<f32>,
    /// Не весь ввод поместился в заданные пределы предпросмотра.
    pub truncated: bool,
    /// Граф провайдеров неполон либо некоторые глифы доступны только в IDE.
    pub partial: bool,
}

impl RasterPreview {
    fn prepare_mask(&mut self) {
        let Some(ink) = &mut self.obfuscation else {
            return;
        };
        ink.prepare_first_frame();
        if ink.first_frame.is_some() {
            return;
        }
        // Непомерный атлас пользовательского шрифта: ограниченный missing-
        // контур вместо раскрытия исходного текста или выделения гигабайтов.
        for cell in &ink.cells {
            for y in (cell.baseline - 14).max(0)..(cell.baseline + 2).min(self.height as i32) {
                for x in cell.x.max(0)..(cell.x + 10).min(self.width as i32) {
                    if x - cell.x >= 2
                        && x - cell.x < 8
                        && y - cell.baseline >= -12
                        && y - cell.baseline < 0
                    {
                        continue;
                    }
                    let off = (y as usize * self.width as usize + x as usize) * 4;
                    self.rgba[off..off + 3].copy_from_slice(&cell.foreground);
                    self.rgba[off + 3] = 255;
                }
            }
        }
        self.partial = true;
        self.obfuscation = None;
    }
    pub fn texture_bytes(&self) -> usize {
        self.rgba.len()
            + self
                .obfuscation
                .as_ref()
                .map_or(0, ObfuscatedInk::texture_bytes)
    }
}

#[derive(Clone, Copy)]
struct Token {
    character: char,
    style: Style,
    offset: u16,
}

struct Placement {
    token: Token,
    x: f32,
    advance: f32,
}

struct Line {
    entries: Vec<Placement>,
    x: f32,
    left: f32,
    right: f32,
    ascent: i32,
    descent: i32,
}

impl Default for Line {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            x: 0.,
            left: 0.,
            right: 0.,
            ascent: DEFAULT_ASCENT,
            descent: DEFAULT_DESCENT,
        }
    }
}

/// Общая рамка и базовая линия игрового шрифта. Даже если конкретная
/// строка не содержит букв с диакритикой, их провайдер учитывается.
#[derive(Clone, Copy)]
struct InlineMetrics {
    ascent: i32,
    descent: i32,
}
impl InlineMetrics {
    fn for_bundle(bundle: &FontBundle) -> Self {
        let mut metrics = Self {
            ascent: DEFAULT_ASCENT,
            descent: DEFAULT_DESCENT,
        };
        for provider in &bundle.providers {
            if let FontProvider::Bitmap { height, ascent, .. } = provider
                && (1..=32).contains(height)
                && *ascent <= *height as i16
                && *ascent >= -32
            {
                let top = i32::from(*ascent) * PIXELS_PER_UNIT as i32;
                let bottom = i32::from(*height) * PIXELS_PER_UNIT as i32 - top;
                metrics.ascent = metrics.ascent.max(top);
                metrics.descent = metrics.descent.max(bottom);
            }
        }
        // Unihex имеет стандартный ascent 14, descent 2; они учтены выше.
        metrics
    }

    fn line(self) -> Line {
        Line {
            ascent: self.ascent,
            descent: self.descent,
            ..Line::default()
        }
    }
}

impl Line {
    fn geometry(&self, token: Token, glyph: Option<&Glyph>) -> (f32, f32, f32) {
        let advance = match token.character {
            '\t' => 32. - self.x.rem_euclid(32.),
            _ => glyph.map_or_else(
                || {
                    if token.character.is_whitespace() {
                        8.
                    } else {
                        FALLBACK_ADVANCE
                    }
                },
                |glyph| glyph.advance(token.style.bold),
            ),
        };
        let ink = glyph.map_or(advance, |glyph| {
            glyph.width as f32
                + glyph.shear(token.style.italic) as f32
                + if token.style.bold {
                    glyph.bold_offset as f32
                } else {
                    0.
                }
        });
        (
            advance,
            self.left.min(self.x).min(self.x + advance),
            self.right.max(self.x + advance.max(ink)),
        )
    }

    fn width(&self) -> i32 {
        (self.right.ceil() - self.left.floor()).max(1.) as i32
    }

    fn height(&self) -> i32 {
        self.ascent + self.descent + LINE_GAP
    }

    fn push(&mut self, token: Token, glyph: Option<&Glyph>) {
        let (advance, left, right) = self.geometry(token, glyph);
        if let Some(glyph) = glyph
            && glyph.height != 0
        {
            self.ascent = self.ascent.max(glyph.ascent);
            self.descent = self.descent.max(glyph.height as i32 - glyph.ascent);
        }
        self.entries.push(Placement {
            token,
            x: self.x,
            advance,
        });
        self.x += advance;
        self.left = left;
        self.right = right;
    }
}

fn tokens(text: &str, styles: &[Span]) -> (Vec<Token>, bool) {
    let mut result = Vec::new();
    let mut spans = styles.iter().take(MAX_SPANS).peekable();
    // Время ограничено первым префиксом, даже если вызывающий передал
    // длинную строку. Не принимаем незримые управляющие байты как глифы.
    for (count, (offset, character)) in text.char_indices().enumerate() {
        if count == MAX_SCALARS {
            return (result, true);
        }
        if character.is_control() && !matches!(character, '\t' | '\n') {
            continue;
        }
        while spans.peek().is_some_and(|span| span.range.end <= offset) {
            spans.next();
        }
        let style = spans
            .peek()
            .filter(|span| span.range.contains(&offset))
            .map_or_else(Style::default, |span| span.style);
        result.push(Token {
            character,
            style,
            // До первого неразрешённого скаляра не больше 2048 байт UTF-8.
            offset: offset as u16,
        });
    }
    (result, styles.len() > MAX_SPANS)
}

fn layout(
    tokens: Vec<Token>,
    glyphs: &BTreeMap<char, Glyph>,
    width_limit: i32,
    row_limit: usize,
) -> (Vec<Line>, bool) {
    let mut lines = Vec::new();
    let mut line = Line::default();
    let mut height = 0;
    for token in tokens {
        let glyph = glyphs.get(&token.character);
        let (_, left, right) = line.geometry(token, glyph);
        if token.character == '\n'
            || (!line.entries.is_empty() && (right.ceil() - left.floor()) > width_limit as f32)
        {
            height += line.height();
            lines.push(std::mem::take(&mut line));
            if lines.len() == row_limit || height + line.height() > MAX_HEIGHT {
                return (lines, true);
            }
            if token.character == '\n' {
                continue;
            }
        }
        line.push(token, glyph);
        if height + line.height() > MAX_HEIGHT {
            // Сохраняем только целые строки: последний глиф не обрезается
            // посередине и не попадает поверх соседней строки.
            return (lines, true);
        }
    }
    lines.push(line);
    (lines, false)
}

struct Surface {
    width: i32,
    height: i32,
    rgba: Vec<u8>,
}

impl Surface {
    fn pixel(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height || rgba[3] == 0 {
            return;
        }
        let at = ((y * self.width + x) * 4) as usize;
        let dst = &mut self.rgba[at..at + 4];
        if rgba[3] == 255 || dst[3] == 0 {
            dst.copy_from_slice(&rgba);
            return;
        }
        let sa = u32::from(rgba[3]);
        let da = u32::from(dst[3]);
        let alpha = sa * 255 + da * (255 - sa);
        for (src, dst) in rgba[..3].iter().zip(&mut dst[..3]) {
            let channel = u32::from(*src) * sa * 255 + u32::from(*dst) * da * (255 - sa);
            *dst = ((channel + alpha / 2) / alpha) as u8;
        }
        dst[3] = ((alpha + 127) / 255) as u8;
    }

    fn rectangle(&mut self, left: i32, top: i32, right: i32, bottom: i32, rgb: [u8; 3]) {
        for y in top.max(0)..bottom.min(self.height) {
            for x in left.max(0)..right.min(self.width) {
                self.pixel(x, y, [rgb[0], rgb[1], rgb[2], 255]);
            }
        }
    }

    fn glyph(&mut self, glyph: &Glyph, x: i32, baseline: i32, style: Style, rgb: [u8; 3]) {
        let top = baseline - glyph.ascent;
        for row in 0..glyph.height {
            let shear = if style.italic {
                ((glyph.ascent - row as i32).max(0) + 2) / 4
            } else {
                0
            };
            for col in 0..glyph.width {
                let at = (row * glyph.width + col) * 4;
                let src = &glyph.rgba[at..at + 4];
                let rgba = [
                    multiply(src[0], rgb[0]),
                    multiply(src[1], rgb[1]),
                    multiply(src[2], rgb[2]),
                    src[3],
                ];
                self.pixel(x + col as i32 + shear, top + row as i32, rgba);
                if style.bold && glyph.bold_offset != 0 {
                    self.pixel(
                        x + col as i32 + shear + glyph.bold_offset,
                        top + row as i32,
                        rgba,
                    );
                }
            }
        }
    }
}

fn multiply(a: u8, b: u8) -> u8 {
    ((u16::from(a) * u16::from(b) + 127) / 255) as u8
}

fn rgb(color: Option<Color>) -> Option<[u8; 3]> {
    match color {
        Some(Color::Rgb(rgb)) => Some(rgb),
        // В конфигурациях терминальный режим выключен; цвета ANSI требуют
        // палитры потребителя, поэтому не выдаём их за Minecraft RGB.
        _ => None,
    }
}

/// Набор только нужных глифов одного пакета видимых сообщений. Не
/// декодируем один и тот же atlas/Unihex заново для каждой строки.
pub struct PreviewGlyphs {
    catalog: Option<std::sync::Arc<ObfuscationCatalog>>,
    glyphs: BTreeMap<char, Glyph>,
    partial: bool,
    inline_metrics: InlineMetrics,
}
impl PreviewGlyphs {
    pub fn new(
        bundle: &FontBundle,
        chars: impl Iterator<Item = char>,
    ) -> Result<Self, PreviewError> {
        let mut wanted = BTreeSet::new();
        for ch in chars.filter(|ch| !matches!(ch, '\t' | '\n')) {
            wanted.insert(ch);
            if wanted.len() == MAX_SCALARS {
                break;
            }
        }
        let glyphs = glyphs::resolve(bundle, &mut wanted)?;
        Ok(Self {
            catalog: None,
            glyphs,
            partial: bundle.partial,
            inline_metrics: InlineMetrics::for_bundle(bundle),
        })
    }
    pub fn needs_obfuscation(bundle: &FontBundle, text: &str, spans: &[Span]) -> bool {
        spans.iter().take(MAX_SPANS).any(|s| {
            s.style.obfuscated
                && text.get(s.range.clone()).is_some_and(|s| {
                    s.chars()
                        .take(MAX_SCALARS)
                        .any(|ch| !ch.is_control() && ObfuscationCatalog::applies_in(bundle, ch))
                })
        })
    }

    /// Вызывается только для пакета, в котором есть активная маска.
    pub fn with_obfuscation(mut self, bundle: &FontBundle) -> Self {
        let saved = LoadedObfuscation::from_bundle(bundle);
        self.catalog = Some(saved.catalog);
        self.partial |= saved.partial;
        self
    }
    /// В редакторе горизонтальная прокрутка уже реализована. Не переносим
    /// текст при достижении ширины старой подсказки: сохраняем одну строку
    /// в общей для всей версии шрифта рамке и учитываем предел GPU.
    pub fn render_inline(
        &self,
        text: &str,
        spans: &[Span],
        default_rgb: [u8; 3],
        texture_limit: usize,
        byte_limit: usize,
    ) -> Result<RasterPreview, PreviewError> {
        let (tokens, limited) = tokens(text, spans);
        let max_width = texture_limit.min(MAX_INLINE_WIDTH as usize) as i32;
        let mut line = self.inline_metrics.line();
        if limited
            || text.chars().any(char::is_control)
            || line.height() > MAX_INLINE_HEIGHT
            || line.height() as usize > texture_limit
        {
            return Err(PreviewError::ResourceLimit);
        }
        for token in tokens {
            let glyph = self.glyphs.get(&token.character);
            let (_, left, right) = line.geometry(token, glyph);
            if token.character.is_control() || (right.ceil() - left.floor()) > max_width as f32 {
                return Err(PreviewError::ResourceLimit);
            }
            line.push(token, glyph);
        }
        if line.height() as usize > texture_limit
            || line.height() > MAX_INLINE_HEIGHT
            || line.width() as usize * line.height() as usize * 4 > byte_limit
            || line.ascent != self.inline_metrics.ascent
            || line.descent != self.inline_metrics.descent
        {
            return Err(PreviewError::ResourceLimit);
        }
        let mut image = render_lines(
            &[line],
            false,
            &self.glyphs,
            self.partial,
            self.catalog.as_ref(),
            default_rgb,
        );
        if image.texture_bytes() > byte_limit
            || image
                .obfuscation
                .as_ref()
                .is_some_and(|ink| ink.atlas.size.iter().any(|side| *side > texture_limit))
        {
            return Err(PreviewError::ResourceLimit);
        }
        image.prepare_mask();
        Ok(image)
    }

    pub fn render(&self, text: &str, spans: &[Span], default_rgb: [u8; 3]) -> RasterPreview {
        let (tokens, text_limited) = tokens(text, spans);
        let mut result = render(
            tokens,
            text_limited,
            &self.glyphs,
            self.partial,
            self.catalog.as_ref(),
            default_rgb,
        );
        result.prepare_mask();
        result
    }
}

/// Рисуем только выбранный, уже разобранный текст. Неподдерживаемые символы
/// не заменяются нарисованной имитацией: их отдаём контролируемому fallback.
pub fn rasterize_preview(
    bundle: &FontBundle,
    styled: &StyledText<'_>,
    default_rgb: [u8; 3],
) -> Result<RasterPreview, PreviewError> {
    let mut glyphs = PreviewGlyphs::new(bundle, styled.text.chars().take(MAX_SCALARS))?;
    if PreviewGlyphs::needs_obfuscation(bundle, &styled.text, &styled.spans) {
        glyphs = glyphs.with_obfuscation(bundle);
    }
    let mut result = glyphs.render(&styled.text, &styled.spans, default_rgb);
    result.truncated |= styled.limited;
    Ok(result)
}
fn render(
    tokens: Vec<Token>,
    text_limited: bool,
    glyphs: &BTreeMap<char, Glyph>,
    partial: bool,
    catalog: Option<&std::sync::Arc<ObfuscationCatalog>>,
    default_rgb: [u8; 3],
) -> RasterPreview {
    let (lines, layout_limited) = layout(tokens, glyphs, MAX_WIDTH, MAX_LINES);
    render_lines(
        &lines,
        text_limited || layout_limited,
        glyphs,
        partial,
        catalog,
        default_rgb,
    )
}

fn render_lines(
    lines: &[Line],
    truncated: bool,
    glyphs: &BTreeMap<char, Glyph>,
    partial: bool,
    catalog: Option<&std::sync::Arc<ObfuscationCatalog>>,
    default_rgb: [u8; 3],
) -> RasterPreview {
    let width = lines_width(lines);
    let caret_x = if let [line] = lines {
        let offset = -line.left.floor();
        line.entries
            .iter()
            .map(|p| offset + p.x)
            .chain(std::iter::once(offset + line.x))
            .collect()
    } else {
        Vec::new()
    };
    let mut image = paint_lines(
        lines,
        glyphs,
        (width, false),
        (truncated, partial),
        catalog,
        default_rgb,
        |placement| placement.token.style,
    );
    image.caret_x = caret_x;
    image
}

fn lines_width(lines: &[Line]) -> i32 {
    lines.iter().map(Line::width).max().unwrap_or(1)
}

fn line_offset(line: &Line, width: i32, centered: bool) -> f32 {
    let alignment = if centered {
        (width - line.width()).max(0) / 2
    } else {
        0
    };
    alignment as f32 - line.left.floor()
}

fn paint_lines(
    lines: &[Line],
    glyphs: &BTreeMap<char, Glyph>,
    (width, centered): (i32, bool),
    (truncated, partial): (bool, bool),
    catalog: Option<&std::sync::Arc<ObfuscationCatalog>>,
    default_rgb: [u8; 3],
    style_at: impl Fn(&Placement) -> Style,
) -> RasterPreview {
    let height = lines.iter().map(Line::height).sum::<i32>().max(1);
    let mut surface = Surface {
        width,
        height,
        rgba: vec![0; (width * height * 4) as usize],
    };
    let mut fallbacks = Vec::new();
    let mut cells = Vec::new();
    let mut top = 0;
    for line in lines {
        let baseline = top + line.ascent;
        let offset = line_offset(line, width, centered);
        // Фоны всех ячеек идут раньше глифов, иначе соседний фон сотрёт
        // наклонный, широкий либо перекрытый отрицательным пробелом глиф.
        for entry in &line.entries {
            let style = style_at(entry);
            let fg = rgb(style.foreground).unwrap_or(default_rgb);
            let bg = if style.inverse {
                Some(fg)
            } else {
                rgb(style.background)
            };
            if let Some(bg) = bg {
                let x = offset + entry.x;
                surface.rectangle(
                    x.round() as i32,
                    top,
                    (x + entry.advance).round() as i32,
                    top + line.height(),
                    bg,
                );
            }
        }
        for entry in &line.entries {
            let character = entry.token.character;
            let style = style_at(entry);
            let foreground = if style.inverse {
                rgb(style.background).unwrap_or([0; 3])
            } else {
                rgb(style.foreground).unwrap_or(default_rgb)
            };
            let foreground = if style.dim {
                foreground.map(|v| multiply(v, 170))
            } else {
                foreground
            };
            let x = offset + entry.x;
            let at = x.round() as i32;
            let end = (x + entry.advance).round() as i32;
            let glyph = glyphs.get(&character);
            if style.obfuscated
                && character != '\t'
                && catalog.is_some_and(|c| c.applies_to(character))
            {
                // У FontSet группа определяется *исходным* обычным advance,
                // в игровых единицах, а не width растровой маски или bold.
                let advance = glyph.map_or(6. * PIXELS_PER_UNIT, |g| g.advance(false));
                cells.push(ObfuscatedCell {
                    bucket: (advance / PIXELS_PER_UNIT).ceil() as i32,
                    x: at,
                    baseline,
                    top,
                    bottom: top + line.height(),
                    source: entry.token.offset,
                    foreground,
                    bold: style.bold,
                    italic: style.italic,
                    underline: style.underline,
                    strike: style.strikethrough,
                    end,
                });
            } else if let Some(glyph) = glyph {
                surface.glyph(glyph, at, baseline, style, foreground);
            } else if character != '\t' {
                fallbacks.push(PreviewFallback {
                    character,
                    x,
                    baseline: baseline as f32,
                    advance: entry.advance,
                    rgb: foreground,
                    italic: style.italic,
                    bold: style.bold,
                });
            }
            if style.underline {
                surface.rectangle(at, baseline + 2, end, baseline + 4, foreground);
            }
            if style.strikethrough {
                surface.rectangle(at, baseline - 6, end, baseline - 4, foreground);
            }
        }
        top += line.height();
    }
    RasterPreview {
        width: width as u32,
        height: height as u32,
        rgba: surface.rgba,
        partial: partial || !fallbacks.is_empty(),
        fallbacks,
        obfuscation: catalog
            .filter(|_| !cells.is_empty())
            .map(|catalog| ObfuscatedInk::new(std::sync::Arc::clone(catalog), cells)),
        caret_x: Vec::new(),
        truncated,
    }
}

#[cfg(test)]
mod tests;
