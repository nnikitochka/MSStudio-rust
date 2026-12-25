//! Преобразование только видимых ячеек в снимок без GUI и копии scrollback.
use alacritty_terminal::{
    Term,
    grid::Dimensions,
    index::{Column, Line, Point},
    term::{TermMode, cell::Flags, color::Colors, point_to_viewport},
    vte::ansi::{Color, CursorShape, NamedColor, Rgb},
};

#[derive(Clone, Copy)]
pub struct TerminalPalette {
    pub foreground: Rgb,
    pub background: Rgb,
    pub selection: Rgb,
    pub cursor: Rgb,
    ansi_fg: [Rgb; 16],
    ansi_bg: [Rgb; 16],
}

const fn rgb(v: u32) -> Rgb {
    Rgb {
        r: (v >> 16) as u8,
        g: (v >> 8) as u8,
        b: v as u8,
    }
}

const fn ansi(colors: [u32; 16]) -> [Rgb; 16] {
    let mut result = [rgb(0); 16];
    let mut i = 0;
    while i < 16 {
        result[i] = rgb(colors[i]);
        i += 1;
    }
    result
}

impl TerminalPalette {
    pub const fn from_rgb(foreground: u32, background: u32, selection: u32, cursor: u32) -> Self {
        const ANSI: [u32; 16] = [
            0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5,
            0x666666, 0xf14c4c, 0x23d18b, 0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xffffff,
        ];
        Self::with_ansi(foreground, background, selection, cursor, ANSI, ANSI)
    }

    pub const fn with_ansi(
        foreground: u32,
        background: u32,
        selection: u32,
        cursor: u32,
        foreground_ansi: [u32; 16],
        background_ansi: [u32; 16],
    ) -> Self {
        Self {
            foreground: rgb(foreground),
            background: rgb(background),
            selection: rgb(selection),
            cursor: rgb(cursor),
            ansi_fg: ansi(foreground_ansi),
            ansi_bg: ansi(background_ansi),
        }
    }

    /// Resolve a stored ANSI index for read-only textual display, using the
    /// same role-aware palette as the PTY (without any session OSC overrides).
    pub fn ansi_color(&self, index: u8, background: bool) -> [u8; 3] {
        let color = self.indexed(usize::from(index), background);
        [color.r, color.g, color.b]
    }

    fn indexed(&self, n: usize, background: bool) -> Rgb {
        match n {
            0..=15 => {
                if background {
                    self.ansi_bg[n]
                } else {
                    self.ansi_fg[n]
                }
            }
            16..=231 => {
                let n = n - 16;
                let c = |v: usize| if v == 0 { 0 } else { (55 + v * 40) as u8 };
                Rgb {
                    r: c(n / 36),
                    g: c(n / 6 % 6),
                    b: c(n % 6),
                }
            }
            232..=255 => {
                let g = (8 + (n - 232) * 10) as u8;
                Rgb { r: g, g, b: g }
            }
            256 | 267 => self.foreground,
            257 | 268 => self.background,
            258 => self.cursor,
            259..=266 => dim(self.ansi_fg[n - 259], self.background),
            _ => self.foreground,
        }
    }
}

fn dim(fg: Rgb, bg: Rgb) -> Rgb {
    let mix = |a: u8, b: u8| ((u16::from(a) + u16::from(b)) / 2) as u8;
    Rgb {
        r: mix(fg.r, bg.r),
        g: mix(fg.g, bg.g),
        b: mix(fg.b, bg.b),
    }
}

fn indexed_role(palette: &TerminalPalette, colors: &Colors, n: usize, background: bool) -> Rgb {
    if n < alacritty_terminal::term::color::COUNT
        && let Some(color) = colors[n]
    {
        color
    } else {
        palette.indexed(n, background)
    }
}

// OSC color queries use the canonical foreground palette; explicit OSC
// overrides are shared by foreground and background as in xterm.
pub(super) fn indexed(palette: &TerminalPalette, colors: &Colors, n: usize) -> Rgb {
    indexed_role(palette, colors, n, false)
}

fn resolve(palette: &TerminalPalette, colors: &Colors, color: Color, background: bool) -> Rgb {
    match color {
        Color::Spec(rgb) => rgb,
        Color::Named(n) => indexed_role(palette, colors, n as usize, background),
        Color::Indexed(n) => indexed_role(palette, colors, n as usize, background),
    }
}
// IDEA Reworked default contrast for named/ANSI defaults; explicit RGB,
// extended 256 colors and OSC overrides retain their caller-specified colors.
// The bounded direct-index scratch cache has no per-cell heap or hash table.
const CONTRAST_SLOTS: usize = 18;
const CONTRAST_CACHE: usize = CONTRAST_SLOTS * CONTRAST_SLOTS * 4;

fn contrast_slot(colors: &Colors, color: Color) -> Option<usize> {
    let n = match color {
        Color::Spec(_) => return None,
        Color::Named(n) => n as usize,
        Color::Indexed(n) => n as usize,
    };
    if colors[n].is_some() {
        return None;
    }
    match n {
        0..=15 => Some(n),
        256 | 267 => Some(16),
        257 | 268 => Some(17),
        _ => None,
    }
}

fn luminance(rgb: Rgb) -> f64 {
    static LUT: std::sync::OnceLock<[f64; 256]> = std::sync::OnceLock::new();
    let lut = LUT.get_or_init(|| {
        std::array::from_fn(|i| {
            let c = i as f64 / 255.;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        })
    });
    lut[rgb.r as usize] * 0.2126 + lut[rgb.g as usize] * 0.7152 + lut[rgb.b as usize] * 0.0722
}

fn ratio(fg: Rgb, bg_lum: f64) -> f64 {
    let fg_lum = luminance(fg);
    (fg_lum.max(bg_lum) + 0.05) / (fg_lum.min(bg_lum) + 0.05)
}

fn step_contrast(mut fg: Rgb, bg: f64, required: f64, lighten: bool) -> Rgb {
    let change = |c: u8| {
        if lighten {
            c + (255 - c).div_ceil(10)
        } else {
            c - c.div_ceil(10)
        }
    };
    while ratio(fg, bg) < required {
        let next = Rgb {
            r: change(fg.r),
            g: change(fg.g),
            b: change(fg.b),
        };
        if next == fg {
            break;
        }
        fg = next;
    }
    fg
}

fn ensure_contrast(fg: Rgb, bg: Rgb, required: f64) -> Rgb {
    let bg_lum = luminance(bg);
    if ratio(fg, bg_lum) >= required {
        return fg;
    }
    let prefer_lighter = luminance(fg) >= bg_lum;
    let first = step_contrast(fg, bg_lum, required, prefer_lighter);
    if ratio(first, bg_lum) >= required {
        return first;
    }
    let other = step_contrast(fg, bg_lum, required, !prefer_lighter);
    if ratio(first, bg_lum) > ratio(other, bg_lum) {
        first
    } else {
        other
    }
}

fn contrast_key(colors: &Colors, fg: Color, bg: Color, flags: Flags, c: char) -> Option<usize> {
    // Reworked IDEA keeps box/block and Powerline glyph edges literal.
    if matches!(c as u32, 0x2500..=0x259f | 0xe0a4..=0xe0d6) {
        return None;
    }
    let fg = contrast_slot(colors, fg)?;
    let bg = contrast_slot(colors, bg)?;
    Some(
        (fg * CONTRAST_SLOTS + bg) * 4
            + usize::from(flags.contains(Flags::INVERSE)) * 2
            + usize::from(flags.contains(Flags::DIM)),
    )
}

#[derive(Clone)]
pub struct CellView {
    pub row: usize,
    pub column: usize,
    pub character: char,
    pub combining: Vec<char>,
    pub foreground: Rgb,
    pub background: Rgb,
    pub flags: Flags,
}
#[derive(Clone, Copy)]
pub struct CursorView {
    pub row: usize,
    pub column: usize,
    pub shape: CursorShape,
    pub color: Rgb,
}
pub struct Screen {
    pub columns: usize,
    pub rows: usize,
    pub mode: TermMode,
    pub scroll_offset: usize,
    pub history_size: usize,
    /// Абсолютная физическая строка движущегося конца выделения.
    pub selection_line: Option<i32>,
    pub background: Rgb,
    pub cells: Vec<CellView>,
    pub cursor: Option<CursorView>,
    pub links: Vec<super::TerminalLink>,
}
pub(super) fn capture<T: alacritty_terminal::event::EventListener>(
    term: &Term<T>,
    palette: &TerminalPalette,
) -> super::screen_links::Capture {
    let content = term.renderable_content();
    let mut cursor =
        point_to_viewport(content.display_offset, content.cursor.point).and_then(|point| {
            (point.line < term.screen_lines() && content.cursor.shape != CursorShape::Hidden)
                .then_some(CursorView {
                    row: point.line,
                    column: point.column.0,
                    shape: content.cursor.shape,
                    color: indexed(palette, content.colors, NamedColor::Cursor as usize),
                })
        });
    let mut cells = Vec::with_capacity(term.columns() * term.screen_lines());
    let mut osc_links = Vec::new();
    let starts_wrapped = content.display_offset < term.grid().history_size()
        && term.grid()[Point::new(
            Line(-(content.display_offset as i32) - 1),
            Column(term.columns() - 1),
        )]
        .flags
        .contains(Flags::WRAPLINE);
    let background = indexed(palette, content.colors, NamedColor::Background as usize);
    let mut contrast = [None; CONTRAST_CACHE];
    for indexed_cell in content.display_iter {
        let Some(point) = point_to_viewport(content.display_offset, indexed_cell.point) else {
            continue;
        };
        let cell = indexed_cell.cell;
        let fg = match (cell.fg, cell.flags.contains(Flags::BOLD)) {
            (Color::Named(named), true) => Color::Named(named.to_bright()),
            (color, _) => color,
        };
        let mut foreground = resolve(palette, content.colors, fg, false);
        let mut bg = resolve(palette, content.colors, cell.bg, true);
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut foreground, &mut bg);
        }
        if cell.flags.contains(Flags::DIM) {
            foreground = dim(foreground, bg);
        }
        if let Some(key) = contrast_key(content.colors, fg, cell.bg, cell.flags, cell.c) {
            let required = if cell.flags.contains(Flags::DIM) {
                2.25
            } else {
                4.5
            };
            foreground =
                *contrast[key].get_or_insert_with(|| ensure_contrast(foreground, bg, required));
        }
        if content.colors[NamedColor::Cursor as usize].is_none()
            && let Some(cursor) = &mut cursor
            && cursor.row == point.line
            && cursor.column == point.column.0
        {
            cursor.color = if foreground == bg {
                palette.cursor
            } else {
                foreground
            };
        }
        if content.selection.is_some_and(|s| {
            s.contains_cell(&indexed_cell, content.cursor.point, content.cursor.shape)
        }) {
            bg = palette.selection;
        }
        if cell.flags.contains(Flags::HIDDEN) {
            foreground = bg;
        }
        if let Some(link) = cell.hyperlink() {
            super::screen_links::add_osc(&mut osc_links, cells.len(), link);
        }
        cells.push(CellView {
            row: point.line,
            column: point.column.0,
            character: cell.c,
            combining: cell
                .zerowidth()
                .map(|z| z.iter().take(32).copied().collect())
                .unwrap_or_default(),
            foreground,
            background: bg,
            flags: cell.flags,
        });
    }
    let screen = Screen {
        columns: term.columns(),
        rows: term.screen_lines(),
        mode: content.mode,
        scroll_offset: content.display_offset,
        history_size: term.grid().history_size(),
        selection_line: term.selection.as_ref().map(|s| s.endpoint().0.line.0),
        background,
        cells,
        cursor,
        links: Vec::new(),
    };
    super::screen_links::Capture {
        screen,
        osc_links,
        starts_wrapped,
    }
}

#[cfg(test)]
pub(super) fn snapshot<T: alacritty_terminal::event::EventListener>(
    term: &Term<T>,
    palette: &TerminalPalette,
) -> Screen {
    capture(term, palette).finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Size;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::vte::ansi::Processor;

    #[test]
    fn ansi_roles_contrast_inverse_dim_and_literal_colors() {
        let mut fg = [0; 16];
        let mut bg = [0x191a1c; 16];
        fg[1] = 0xf27481;
        bg[1] = 0xba3f4b;
        let palette = TerminalPalette::with_ansi(0xbcbec4, 0x191a1c, 0x214283, 0xbcbec4, fg, bg);
        let mut term = Term::new(Default::default(), &Size::new(30, 4, 8, 19), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term,
            b"\x1b[30mA\x1b[31mB\x1b[41mC\x1b[7;2mD\x1b[0;38;2;1;2;3;48;2;4;5;6mE\x1b[0;38;5;21;48;5;196mF\x1b[0m");
        let s = snapshot(&term, &palette);
        assert!(ratio(s.cells[0].foreground, luminance(palette.background)) >= 4.5);
        assert_eq!(s.cells[1].foreground, rgb(0xf27481));
        assert_eq!(s.cells[2].background, rgb(0xba3f4b));
        assert_eq!(s.cells[3].background, rgb(0xf27481));
        assert_eq!(
            s.cells[3].foreground,
            ensure_contrast(dim(rgb(0xba3f4b), rgb(0xf27481)), rgb(0xf27481), 2.25)
        );
        assert_eq!(s.cells[4].foreground, rgb(0x010203));
        assert_eq!(s.cells[4].background, rgb(0x040506));
        assert_eq!(s.cells[5].foreground, rgb(0x0000ff));
        assert_eq!(s.cells[5].background, rgb(0xff0000));
        parser.advance(&mut term, b"\x1b]4;1;rgb:11/22/33\x07");
        let s = snapshot(&term, &palette);
        assert_eq!(s.cells[1].foreground, rgb(0x112233));
        assert_eq!(s.cells[2].background, rgb(0x112233));
        assert_eq!(indexed(&palette, term.colors(), 1), rgb(0x112233));
        assert!(
            contrast_key(
                term.colors(),
                Color::Indexed(0),
                Color::Named(NamedColor::Background),
                Flags::empty(),
                '─'
            )
            .is_none()
        );
    }
}
