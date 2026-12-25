//! Преобразование только видимых ячеек в снимок без GUI и копии scrollback.
use alacritty_terminal::{
    Term,
    grid::Dimensions,
    term::{TermMode, cell::Flags, color::Colors, point_to_viewport},
    vte::ansi::{Color, CursorShape, NamedColor, Rgb},
};

#[derive(Clone, Copy)]
pub struct TerminalPalette {
    pub foreground: Rgb,
    pub background: Rgb,
    pub selection: Rgb,
    pub cursor: Rgb,
}
impl TerminalPalette {
    pub fn from_rgb(foreground: u32, background: u32, selection: u32, cursor: u32) -> Self {
        fn rgb(v: u32) -> Rgb {
            Rgb {
                r: (v >> 16) as u8,
                g: (v >> 8) as u8,
                b: v as u8,
            }
        }
        Self {
            foreground: rgb(foreground),
            background: rgb(background),
            selection: rgb(selection),
            cursor: rgb(cursor),
        }
    }
    pub(super) fn indexed(&self, n: usize) -> Rgb {
        // xterm ANSI 16 + стандартный 6×6×6 cube и grayscale ramp.
        const ANSI: [u32; 16] = [
            0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5,
            0x666666, 0xf14c4c, 0x23d18b, 0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xffffff,
        ];
        fn rgb(v: u32) -> Rgb {
            Rgb {
                r: (v >> 16) as u8,
                g: (v >> 8) as u8,
                b: v as u8,
            }
        }
        match n {
            0..=15 => rgb(ANSI[n]),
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
            259..=266 => dim(rgb(ANSI[n - 259])),
            _ => self.foreground,
        }
    }
}
fn dim(c: Rgb) -> Rgb {
    Rgb {
        r: (c.r as u16 * 2 / 3) as u8,
        g: (c.g as u16 * 2 / 3) as u8,
        b: (c.b as u16 * 2 / 3) as u8,
    }
}
pub(super) fn indexed(palette: &TerminalPalette, colors: &Colors, n: usize) -> Rgb {
    if n < alacritty_terminal::term::color::COUNT
        && let Some(color) = colors[n]
    {
        color
    } else {
        palette.indexed(n)
    }
}
fn resolve(palette: &TerminalPalette, colors: &Colors, color: Color) -> Rgb {
    match color {
        Color::Spec(rgb) => rgb,
        Color::Named(n) => indexed(palette, colors, n as usize),
        Color::Indexed(n) => indexed(palette, colors, n as usize),
    }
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
    pub background: Rgb,
    pub cells: Vec<CellView>,
    pub cursor: Option<CursorView>,
}
pub(super) fn snapshot<T: alacritty_terminal::event::EventListener>(
    term: &Term<T>,
    palette: &TerminalPalette,
) -> Screen {
    let content = term.renderable_content();
    let cursor =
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
    let background = indexed(palette, content.colors, NamedColor::Background as usize);
    for indexed_cell in content.display_iter {
        let Some(point) = point_to_viewport(content.display_offset, indexed_cell.point) else {
            continue;
        };
        let cell = indexed_cell.cell;
        let fg = match (cell.fg, cell.flags.contains(Flags::BOLD)) {
            (Color::Named(named), true) => Color::Named(named.to_bright()),
            (color, _) => color,
        };
        let mut foreground = resolve(palette, content.colors, fg);
        let mut bg = resolve(palette, content.colors, cell.bg);
        if cell.flags.contains(Flags::DIM) {
            foreground = dim(foreground);
        }
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut foreground, &mut bg);
        }
        if content.selection.is_some_and(|s| {
            s.contains_cell(&indexed_cell, content.cursor.point, content.cursor.shape)
        }) {
            bg = palette.selection;
        }
        if cell.flags.contains(Flags::HIDDEN) {
            foreground = bg;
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
    Screen {
        columns: term.columns(),
        rows: term.screen_lines(),
        mode: content.mode,
        scroll_offset: content.display_offset,
        background,
        cells,
        cursor,
    }
}
