//! Bounded and unbounded consumers share the same VT cell traversal.
use std::{cmp, ops::Range};

use crate::{
    grid::Dimensions,
    index::{Column, Line, Point},
    selection::SelectionType,
    term::{
        Term,
        cell::{Flags, LineLength},
    },
};

/// The completed clipboard text would exceed its UTF-8 byte budget.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SelectionTooLarge;

fn push(out: &mut String, c: char, limit: usize) -> Result<(), SelectionTooLarge> {
    if c.len_utf8() > limit.saturating_sub(out.len()) {
        return Err(SelectionTooLarge);
    }
    out.push(c);
    Ok(())
}

impl<T> Term<T> {
    /// Convert the active selection to a String.
    pub fn selection_to_string(&self) -> Option<String> {
        self.selection_to_string_limited(usize::MAX).expect("unlimited selection")
    }

    /// Convert a selection without materializing the rest of an oversized range.
    /// The budget counts bytes after VT wrapping and block whitespace handling.
    pub fn selection_to_string_limited(
        &self,
        limit: usize,
    ) -> Result<Option<String>, SelectionTooLarge> {
        let Some((selection, range)) =
            self.selection.as_ref().and_then(|s| s.to_range(self).map(|range| (s, range)))
        else {
            return Ok(None);
        };
        let (start, end) = (range.start, range.end);
        if selection.ty == SelectionType::Block {
            let mut out = String::new();
            for line in (start.line.0..=end.line.0).map(Line::from) {
                if line != start.line {
                    push(&mut out, '\n', limit)?;
                }
                // Block selection trims trailing Unicode whitespace from every row.
                // Tentative whitespace past the limit need not be stored.
                let mut keep = out.len();
                let mut discarded = false;
                self.visit_line(
                    line,
                    start.column..end.column,
                    line == end.line || start.column.0 != 0,
                    |c| {
                        if c.is_whitespace() {
                            if !discarded {
                                discarded = push(&mut out, c, limit).is_err();
                            }
                        } else {
                            if discarded {
                                return Err(SelectionTooLarge);
                            }
                            push(&mut out, c, limit)?;
                            keep = out.len();
                        }
                        Ok(())
                    },
                )?;
                out.truncate(keep);
            }
            return Ok(Some(out));
        }
        let lines = selection.ty == SelectionType::Lines;
        let budget = limit.checked_sub(usize::from(lines)).ok_or(SelectionTooLarge)?;
        let mut out = self.copy_bounds(start, end, budget)?;
        if lines {
            out.push('\n');
        }
        Ok(Some(out))
    }

    /// Convert range between two points to a String.
    pub fn bounds_to_string(&self, start: Point, end: Point) -> String {
        self.copy_bounds(start, end, usize::MAX).expect("unlimited bounds")
    }

    fn copy_bounds(
        &self,
        start: Point,
        end: Point,
        limit: usize,
    ) -> Result<String, SelectionTooLarge> {
        let mut out = String::new();
        // One final newline is removed for non-block selections. Only that
        // extra byte can ever turn an over-budget prefix into a valid result.
        let budget = limit.saturating_add(1);
        for line in (start.line.0..=end.line.0).map(Line::from) {
            let left = if line == start.line { start.column } else { Column(0) };
            let right = if line == end.line { end.column } else { self.last_column() };
            self.visit_line(line, left..right, line == end.line, |c| push(&mut out, c, budget))?;
        }
        if out.ends_with('\n') {
            out.pop();
        }
        if out.len() > limit {
            return Err(SelectionTooLarge);
        }
        Ok(out)
    }

    /// Walk a physical row without first allocating a copy of it.
    fn visit_line(
        &self,
        line: Line,
        mut cols: Range<Column>,
        include_wrapped_wide: bool,
        mut emit: impl FnMut(char) -> Result<(), SelectionTooLarge>,
    ) -> Result<(), SelectionTooLarge> {
        let grid_line = &self.grid[line];
        let line_length = cmp::min(grid_line.line_length(), cols.end + 1);

        // Include wide char when trailing spacer is selected.
        if grid_line[cols.start].flags.contains(Flags::WIDE_CHAR_SPACER) {
            cols.start -= 1;
        }

        let mut tab_mode = false;
        for column in (cols.start.0..line_length.0).map(Column::from) {
            let cell = &grid_line[column];

            // Skip over cells until next tab-stop once a tab was found.
            if tab_mode {
                if self.tabs[column] || cell.c != ' ' {
                    tab_mode = false;
                } else {
                    continue;
                }
            }

            if cell.c == '\t' {
                tab_mode = true;
            }

            if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                // Push cells primary character.
                emit(cell.c)?;

                // Push zero-width characters.
                for c in cell.zerowidth().into_iter().flatten() {
                    emit(*c)?;
                }
            }
        }

        if cols.end >= self.columns() - 1
            && (line_length.0 == 0
                || !self.grid[line][line_length - 1].flags.contains(Flags::WRAPLINE))
        {
            emit('\n')?;
        }

        // If wide char is not part of the selection, but leading spacer is, include it.
        if line_length == self.columns()
            && line_length.0 >= 2
            && grid_line[line_length - 1].flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
            && include_wrapped_wide
        {
            // The placeholder is BEFORE the wrapped glyph, not after it.
            if line < self.bottommost_line() {
                let next = &self.grid[line + 1i32][Column(0)];
                if next.flags.contains(Flags::WIDE_CHAR) {
                    emit(next.c)?;
                    for &c in next.zerowidth().into_iter().flatten() {
                        emit(c)?;
                    }
                }
            }
        }

        Ok(())
    }
}
