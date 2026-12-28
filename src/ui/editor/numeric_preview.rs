//! Визуальные запятые не являются символами документа. Один компактный
//! описатель числа отображает обе стороны вставки на одну исходную границу.

use std::ops::Range;

use crate::{presentation::EditorDocument, workspace::PreviewText};
use eframe::egui::Context;

/// На выбранном числе показываем исходное написание. Не привязываем это к
/// доступности ввода: модаль или сохранение не должны менять рисунок редактора.
#[derive(Clone, Copy, Default)]
pub(super) struct Reveal(Option<(usize, usize)>);

impl Reveal {
    pub(super) fn for_editor(active: &EditorDocument) -> Self {
        Self(
            active
                .editor_buffer
                .as_ref()
                .map(|model| (model.primary.head, model.primary.anchor)),
        )
    }

    fn contains(self, range: &Range<usize>) -> bool {
        self.0.is_some_and(|(head, anchor)| {
            (range.start..=range.end).contains(&head) || (range.start..=range.end).contains(&anchor)
        })
    }
}

pub(super) fn enabled(context: &Context) -> bool {
    crate::ui::widgets::group_numeric_literals(context)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Grouping {
    first: usize,
    separators: usize,
}

impl Grouping {
    fn new(integer: Range<usize>) -> Self {
        let count = integer.len();
        debug_assert!(count >= 4);
        Self {
            first: integer.start + (count - 1) % 3 + 1,
            separators: (count - 1) / 3,
        }
    }

    pub(super) fn count(self) -> usize {
        self.separators
    }

    /// Каноническая позиция каретки — справа от вставленной запятой.
    pub(super) fn display(self, raw: usize) -> usize {
        raw + self.before(raw, true)
    }

    /// Конец выделения не включает запятую, если сама граница не пересечена.
    pub(super) fn display_end(self, raw: usize) -> usize {
        raw + self.before(raw, false)
    }

    fn before(self, raw: usize, inclusive: bool) -> usize {
        let at = raw.saturating_sub(usize::from(!inclusive));
        if at < self.first {
            0
        } else {
            (1 + (at - self.first) / 3).min(self.separators)
        }
    }

    pub(super) fn raw(self, display: usize) -> usize {
        if display <= self.first {
            display
        } else {
            display - (display - self.first).div_ceil(4).min(self.separators)
        }
    }

    pub(super) fn synthetic(self, glyph: usize) -> bool {
        glyph >= self.first
            && (glyph - self.first).is_multiple_of(4)
            && (glyph - self.first) / 4 < self.separators
    }

    pub(super) fn text(self, raw: &str) -> String {
        let mut out = String::with_capacity(raw.len() + self.separators);
        let mut start = 0;
        for at in (0..self.separators).map(|i| self.first + i * 3) {
            out.push_str(&raw[start..at]);
            out.push(',');
            start = at;
        }
        out.push_str(&raw[start..]);
        out
    }
}

pub(super) fn visit(
    document: &PreviewText,
    fragment: Range<usize>,
    reveal: Reveal,
    mut visitor: impl FnMut(Range<usize>, Grouping),
) {
    msstudio_app::workspace::numeric_preview_value::visit(document, fragment, |range, integer| {
        if !reveal.contains(&range) {
            visitor(range, Grouping::new(integer));
        }
    });
}

pub(super) fn separator_count(
    document: &PreviewText,
    fragment: Range<usize>,
    reveal: Reveal,
) -> usize {
    let mut count = 0;
    visit(document, fragment, reveal, |_, grouping| {
        count += grouping.count()
    });
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_digit_boundaries_roundtrip_and_commas_have_no_extra_source_position() {
        for digits in [4, 5, 6, 7, 9, 20] {
            let raw = format!("-{}.25e+3", "1".repeat(digits));
            let grouping = Grouping::new(1..digits + 1);
            let visual = grouping.text(&raw);
            assert_eq!(visual.replace(',', ""), raw);
            for i in 0..=raw.len() {
                assert_eq!(grouping.raw(grouping.display(i)), i);
                assert_eq!(grouping.raw(grouping.display_end(i)), i);
            }
            for (i, glyph) in visual.bytes().enumerate() {
                if glyph == b',' {
                    assert!(grouping.synthetic(i));
                    assert_eq!(grouping.raw(i), grouping.raw(i + 1));
                } else {
                    assert!(!grouping.synthetic(i));
                    assert_eq!(raw.as_bytes()[grouping.raw(i)], glyph);
                }
            }
        }
    }
}
