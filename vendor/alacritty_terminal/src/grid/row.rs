//! Defines the Row type which makes up lines in the grid.
//!
//! MS Studio: cold history stores exact cells in a per-row dictionary. Column
//! reads borrow directly from it; only mutations materialize a dense row.

use std::cmp::{max, min};
use std::mem;
use std::ops::{Index, IndexMut, Range};
use std::slice;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize, ser::SerializeStruct};

use crate::grid::GridCell;
use crate::index::Column;
use crate::term::cell::ResetDiscriminant;

const MAX_PALETTE: usize = 128;
const TABLE_SIZE: usize = 256;
const MAX_PROBES: usize = 16;
const EMPTY: u8 = u8::MAX;

/// Cell storage is dense for the live grid, dictionary-indexed or uniform for
/// cold history. No second dense buffer or decoding cache is retained.
#[derive(Clone, Debug)]
enum Cells<T> {
    Dense(Vec<T>),
    Uniform { value: Box<T>, columns: usize },
    Indexed { values: Box<[T]>, columns: Box<[u8]> },
}

impl<T> Default for Cells<T> {
    fn default() -> Self {
        Self::Dense(Vec::new())
    }
}

/// A row in the grid.
#[derive(Default, Clone, Debug)]
pub struct Row<T> {
    inner: Cells<T>,

    /// Maximum number of occupied entries: all cells after this point are
    /// guaranteed to have the same reset value.
    pub(crate) occ: usize,
}

// Keep the upstream dense serde representation, including reference fixtures.
// The application disables serde; dictionary metadata never enters the format.
#[cfg(feature = "serde")]
impl<T: Serialize> Serialize for Row<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        struct LogicalCells<'a, T>(&'a Row<T>);
        impl<T: Serialize> Serialize for LogicalCells<'_, T> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_seq(self.0.iter())
            }
        }
        let mut row = serializer.serialize_struct("Row", 2)?;
        row.serialize_field("inner", &LogicalCells(self))?;
        row.serialize_field("occ", &self.occ)?;
        row.end()
    }
}

#[cfg(feature = "serde")]
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Row<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Dense<T> {
            inner: Vec<T>,
            occ: usize,
        }
        let row = Dense::deserialize(deserializer)?;
        Ok(Self::from_vec(row.inner, row.occ))
    }
}

impl<T: PartialEq> PartialEq for Row<T> {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

impl<T: Default> Row<T> {
    pub fn new(columns: usize) -> Row<T> {
        debug_assert!(columns >= 1);
        let mut inner = Vec::with_capacity(columns);
        inner.resize_with(columns, T::default);
        Row::from_vec(inner, 0)
    }

    /// Unused scrollback reserve need not allocate every individual blank cell.
    pub(super) fn uniform_blank(columns: usize) -> Self {
        Self { inner: Cells::Uniform { value: Box::new(T::default()), columns }, occ: 0 }
    }
}

impl<T> Row<T> {
    #[inline]
    pub fn from_vec(vec: Vec<T>, occ: usize) -> Self {
        Self { inner: Cells::Dense(vec), occ }
    }

    #[inline]
    pub fn len(&self) -> usize {
        match &self.inner {
            Cells::Dense(cells) => cells.len(),
            Cells::Uniform { columns, .. } => *columns,
            Cells::Indexed { columns, .. } => columns.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn last(&self) -> Option<&T> {
        self.len().checked_sub(1).map(|i| &self[Column(i)])
    }

    #[inline]
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &T> + ExactSizeIterator {
        (0..self.len()).map(|i| &self[Column(i)])
    }

    #[inline]
    pub fn is_clear(&self) -> bool
    where
        T: GridCell,
    {
        self.iter().all(GridCell::is_empty)
    }

    /// Heap allocation for cells and column codes, excluding cell-owned
    /// extra attributes and allocator overhead. Useful for differential tests.
    pub(super) fn allocated_bytes(&self) -> usize {
        match &self.inner {
            Cells::Dense(cells) => cells.capacity() * mem::size_of::<T>(),
            Cells::Uniform { .. } => mem::size_of::<T>(),
            Cells::Indexed { values, columns } => mem::size_of_val(values.as_ref()) + columns.len(),
        }
    }

    pub(super) fn is_compact(&self) -> bool {
        !matches!(self.inner, Cells::Dense(_))
    }
}

impl<T: Clone> Row<T> {
    /// Only write/resize paths need this; readers must use Column or iter().
    #[inline]
    pub(super) fn make_dense(&mut self) -> &mut Vec<T> {
        if self.is_compact() {
            let dense = match &self.inner {
                Cells::Uniform { value, columns } => vec![(**value).clone(); *columns],
                Cells::Indexed { values, columns } => {
                    columns.iter().map(|&i| values[i as usize].clone()).collect()
                },
                Cells::Dense(_) => unreachable!(),
            };
            self.inner = Cells::Dense(dense);
        }
        let Cells::Dense(cells) = &mut self.inner else { unreachable!() };
        cells
    }

    #[inline]
    pub fn last_mut(&mut self) -> Option<&mut T> {
        self.occ = self.len();
        self.make_dense().last_mut()
    }

    /// Mutating a range must also maintain the upstream occupied-cell bound.
    #[inline]
    pub fn slice_mut(&mut self, range: Range<usize>) -> &mut [T] {
        self.occ = max(self.occ, range.end);
        &mut self.make_dense()[range]
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        let len = self.len();
        self.slice_mut(0..len)
    }

    #[inline]
    pub fn append(&mut self, vec: &mut Vec<T>) {
        self.occ += vec.len();
        self.make_dense().append(vec);
    }

    #[inline]
    pub fn append_front(&mut self, mut vec: Vec<T>) {
        self.occ += vec.len();
        vec.append(self.make_dense());
        self.inner = Cells::Dense(vec);
    }

    #[inline]
    pub fn front_split_off(&mut self, at: usize) -> Vec<T> {
        self.occ = self.occ.saturating_sub(at);
        let inner = self.make_dense();
        let mut split = inner.split_off(at);
        mem::swap(&mut split, inner);
        split
    }
}

impl<T: Default + Clone> Row<T> {
    #[inline]
    pub fn grow(&mut self, columns: usize) {
        if self.len() < columns {
            self.make_dense().resize_with(columns, T::default);
        }
    }

    #[inline]
    pub fn shrink(&mut self, columns: usize) -> Option<Vec<T>>
    where
        T: GridCell,
    {
        if self.len() <= columns {
            return None;
        }
        let mut new_row = self.make_dense().split_off(columns);
        let index = new_row.iter().rposition(|c| !c.is_empty()).map_or(0, |i| i + 1);
        new_row.truncate(index);
        self.occ = min(self.occ, columns);
        if new_row.is_empty() { None } else { Some(new_row) }
    }

    #[inline]
    pub fn reset<D>(&mut self, template: &T)
    where
        T: ResetDiscriminant<D> + GridCell,
        D: PartialEq,
    {
        let len = self.len();
        debug_assert!(len != 0);

        if self[Column(len - 1)].discriminant() != template.discriminant() {
            self.occ = len;
        }
        let occ = self.occ;
        if self.is_compact() {
            // Preserve upstream's exact occupied-prefix reset. In particular,
            // a width grow can append default cells after an older colored
            // tail, so occ alone is NOT permission to replace that tail.
            // Cell reset is independent of prior contents. Fill only the
            // dirty prefix with the reset value, then copy the untouched suffix.
            let mut dense = Vec::with_capacity(len);
            if occ != 0 {
                let mut cell = T::default();
                cell.reset(template);
                dense.resize(occ, cell);
            }
            dense.extend((occ..len).map(|i| self[Column(i)].clone()));
            self.inner = Cells::Dense(dense);
        } else {
            for item in &mut self.make_dense()[..occ] {
                item.reset(template);
            }
        }
        self.occ = 0;
    }
}

impl<T: GridCell + PartialEq> Row<T> {
    /// Lossless dictionary of exact values. Work is bounded by the row width,
    /// 128 unique cells and 16 probes per cell. Incompressible rows stay dense.
    pub(super) fn compact(&mut self) {
        let Cells::Dense(cells) = &self.inner else { return };
        let dense_bytes = cells.capacity() * mem::size_of::<T>();
        if cells.is_empty() || dense_bytes < 128 {
            return;
        }

        // Store positions in the original row while testing profitability.
        // Clone actual values only once the compact representation is chosen.
        let mut table = [EMPTY; TABLE_SIZE];
        let mut unique = [0usize; MAX_PALETTE];
        let mut count = 0;
        let mut codes = Vec::with_capacity(cells.len());
        for (index, cell) in cells.iter().enumerate() {
            if let Some(&previous) = codes.last() {
                if cell == &cells[unique[previous as usize]] {
                    codes.push(previous);
                    continue;
                }
            }
            let Some(key) = cell.history_key() else { return };
            let mut slot = key as usize % TABLE_SIZE;
            let mut code = EMPTY;
            for _ in 0..MAX_PROBES {
                let found = table[slot];
                if found == EMPTY {
                    if count == MAX_PALETTE {
                        return;
                    }
                    code = count as u8;
                    unique[count] = index;
                    count += 1;
                    table[slot] = code;
                    break;
                } else if cell == &cells[unique[found as usize]] {
                    code = found;
                    break;
                }
                slot = (slot + 1) % TABLE_SIZE;
            }
            if code == EMPTY {
                return;
            }
            codes.push(code);
        }

        let compact_bytes = count * mem::size_of::<T>() + if count == 1 { 0 } else { cells.len() };
        // Require a useful saving even with allocator bookkeeping.
        if compact_bytes + max(64, dense_bytes / 5) > dense_bytes {
            return;
        }
        self.inner = if count == 1 {
            Cells::Uniform { value: Box::new(cells[0].clone()), columns: cells.len() }
        } else {
            let values = unique[..count].iter().map(|&i| cells[i].clone()).collect();
            Cells::Indexed { values, columns: codes.into_boxed_slice() }
        };
    }
}

impl<'a, T> IntoIterator for &'a Row<T> {
    type IntoIter = RowIter<'a, T>;
    type Item = &'a T;

    fn into_iter(self) -> Self::IntoIter {
        RowIter { row: self, indices: 0..self.len() }
    }
}

/// Logical iteration works identically on dense and compact rows.
pub struct RowIter<'a, T> {
    row: &'a Row<T>,
    indices: Range<usize>,
}
impl<'a, T> Iterator for RowIter<'a, T> {
    type Item = &'a T;
    fn next(&mut self) -> Option<Self::Item> {
        self.indices.next().map(|i| &self.row[Column(i)])
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.indices.size_hint()
    }
}
impl<T> DoubleEndedIterator for RowIter<'_, T> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.indices.next_back().map(|i| &self.row[Column(i)])
    }
}
impl<T> ExactSizeIterator for RowIter<'_, T> {}

impl<'a, T: Clone> IntoIterator for &'a mut Row<T> {
    type IntoIter = slice::IterMut<'a, T>;
    type Item = &'a mut T;

    fn into_iter(self) -> Self::IntoIter {
        self.as_mut_slice().iter_mut()
    }
}

impl<T> Index<Column> for Row<T> {
    type Output = T;

    #[inline]
    fn index(&self, index: Column) -> &T {
        match &self.inner {
            Cells::Dense(cells) => &cells[index.0],
            Cells::Uniform { value, columns } => {
                assert!(index.0 < *columns);
                value
            },
            Cells::Indexed { values, columns } => &values[columns[index.0] as usize],
        }
    }
}

impl<T: Clone> IndexMut<Column> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: Column) -> &mut T {
        self.occ = max(self.occ, *index + 1);
        &mut self.make_dense()[index.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::cell::{Cell, Flags};
    use crate::vte::ansi::{Color, Rgb};

    #[test]
    fn exact_dictionary_reads_and_mutations() {
        let template = Cell { bg: Color::Indexed(9), ..Cell::default() };
        let mut row = Row::new(300);
        row.reset(&template);
        for i in 0..300 {
            if i % 23 < 10 {
                row[Column(i)].fg = Color::Spec(Rgb { r: 1, g: 2, b: 3 });
                row[Column(i)].c = '界';
                row[Column(i)].flags = Flags::WIDE_CHAR;
            }
        }
        let original = row.clone();
        let original_occ = row.occ;
        row.compact();
        assert!(row.is_compact());
        assert_eq!(row, original);
        assert_eq!(row.occ, original_occ);
        assert!(row.iter().rev().eq(original.iter().rev()));
        assert!(row.allocated_bytes() < original.allocated_bytes() / 4);

        #[cfg(feature = "serde")]
        {
            // Retain original reference fixture format, not dictionary internals.
            assert_eq!(
                serde_json::to_value(&row).unwrap(),
                serde_json::to_value(&original).unwrap()
            );
            let roundtrip: Row<Cell> =
                serde_json::from_value(serde_json::to_value(&row).unwrap()).unwrap();
            assert_eq!(roundtrip, original);
            assert!(!roundtrip.is_compact());
        }

        // Sharing dictionary values cannot alias a mutation to another column.
        let mut expected = original.clone();
        row[Column(1)].fg = Color::Indexed(15);
        expected[Column(1)].fg = Color::Indexed(15);
        assert_eq!(row, expected);
        row.compact();
        row.slice_mut(0..10).clone_from_slice(&expected.as_mut_slice()[0..10]);
        assert_eq!(row, expected);
        row.compact();
        row.reset(&Cell::default());
        expected.reset(&Cell::default());
        assert_eq!(row, expected);
        assert_eq!(row.occ, expected.occ);
        assert!(!row.is_compact());
    }

    #[test]
    fn compact_reset_preserves_upstream_untouched_tail_after_width_grow() {
        let template = Cell { bg: Color::Indexed(9), ..Cell::default() };
        let mut dense = Row::new(80);
        dense.reset(&template);
        dense.grow(139);
        let mut cold = dense.clone();
        cold.compact();
        assert!(cold.is_compact());
        cold.reset(&Cell::default());
        dense.reset(&Cell::default());
        assert_eq!(cold, dense);
        assert_eq!(cold.occ, dense.occ);
    }

    #[test]
    fn dense_fallback_preserves_unique_and_extra_cells() {
        let mut row = Row::<Cell>::new(300);
        for i in 0..300 {
            row[Column(i)].c = char::from_u32(0x1000 + i as u32).unwrap();
        }
        let original = row.clone();
        row.compact();
        assert!(!row.is_compact());
        assert_eq!(row, original);

        let mut row = Row::<Cell>::new(300);
        row[Column(7)].push_zerowidth('\u{301}');
        row[Column(7)].set_underline_color(Some(Color::Indexed(5)));
        let original = row.clone();
        row.compact();
        assert!(!row.is_compact());
        assert_eq!(row, original);

        // A reserve row is uniform, and recycled contents reset to the
        // new template (including a changed background).
        let mut spare = Row::<Cell>::uniform_blank(300);
        let mut dense = Row::<Cell>::new(300);
        assert_eq!(spare, dense);
        let template = Cell { bg: Color::Indexed(11), ..Cell::default() };
        spare.reset(&template);
        dense.reset(&template);
        assert_eq!(spare, dense);
    }
}

// Modified by MS Studio; see MSSTUDIO-PATCH.md for the change notice.
