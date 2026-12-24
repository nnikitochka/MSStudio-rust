use std::ops::Range;

use super::EditError;

const MAX_SELECTIONS: usize = 1024;

/// Направленный диапазон. Обе позиции — байты UTF-8, не номера символов.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub const fn caret(byte: usize) -> Self {
        Self {
            anchor: byte,
            head: byte,
        }
    }

    pub fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub(super) fn is_caret(self) -> bool {
        self.anchor == self.head
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Ranges {
    One(Selection),
    Many(Box<[Selection]>),
}

/// Хранит непересекающиеся диапазоны по порядку документа и основной диапазон.
/// Одиночная каретка не требует выделения памяти.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectionSet {
    ranges: Ranges,
    primary: usize,
}

impl SelectionSet {
    pub(super) fn one(selection: Selection) -> Self {
        Self {
            ranges: Ranges::One(selection),
            primary: 0,
        }
    }

    pub fn ranges(&self) -> &[Selection] {
        match &self.ranges {
            Ranges::One(selection) => std::slice::from_ref(selection),
            Ranges::Many(selections) => selections,
        }
    }

    pub fn primary_index(&self) -> usize {
        self.primary
    }

    pub fn primary(&self) -> Selection {
        self.ranges()[self.primary]
    }

    pub(super) fn heap_bytes(&self) -> usize {
        match &self.ranges {
            Ranges::One(_) => 0,
            Ranges::Many(items) => std::mem::size_of_val(items.as_ref()),
        }
    }

    pub(super) fn checked(
        ranges: &[Selection],
        primary: usize,
        valid_boundary: impl Fn(usize) -> bool,
    ) -> Result<Self, EditError> {
        if primary >= ranges.len() || ranges.len() > MAX_SELECTIONS {
            return Err(EditError::InvalidSelection);
        }
        // До нормализации, иначе некорректная позиция может исчезнуть при слиянии.
        if ranges
            .iter()
            .any(|range| !valid_boundary(range.anchor) || !valid_boundary(range.head))
        {
            return Err(EditError::InvalidBoundary);
        }
        Ok(Self::normalize(ranges, primary))
    }

    pub(super) fn normalize(ranges: &[Selection], primary: usize) -> Self {
        if let [selection] = ranges {
            return Self::one(*selection);
        }
        let mut ordered: Vec<_> = ranges.iter().copied().enumerate().collect();
        ordered.sort_unstable_by_key(|(index, selection)| {
            let range = selection.range();
            (range.start, range.end, *index)
        });
        let mut merged: Vec<Selection> = Vec::with_capacity(ordered.len());
        let mut primary_index = 0;
        for (index, selection) in ordered {
            let position = merged.len();
            if let Some(previous) = merged.last_mut() {
                let left = previous.range();
                let right = selection.range();
                // Две смежные выделенные области остаются самостоятельными.
                // Каретка на границе принадлежит выделению, а не дублирует ввод.
                if right.start < left.end
                    || right.start == left.end && (previous.is_caret() || selection.is_caret())
                {
                    let backward =
                        if (index == primary || previous.is_caret()) && !selection.is_caret() {
                            selection.anchor > selection.head
                        } else {
                            previous.anchor > previous.head
                        };
                    let end = left.end.max(right.end);
                    *previous = if backward {
                        Selection {
                            anchor: end,
                            head: left.start,
                        }
                    } else {
                        Selection {
                            anchor: left.start,
                            head: end,
                        }
                    };
                    if index == primary {
                        primary_index = position - 1;
                    }
                    continue;
                }
            }
            if index == primary {
                primary_index = position;
            }
            merged.push(selection);
        }
        if let [selection] = merged.as_slice() {
            return Self::one(*selection);
        }
        Self {
            ranges: Ranges::Many(merged.into_boxed_slice()),
            primary: primary_index,
        }
    }
}
