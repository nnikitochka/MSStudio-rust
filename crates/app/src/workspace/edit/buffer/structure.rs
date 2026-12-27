//! Оригинальная точка каретки при последовательном расширении выделения.
use crate::domain::editor_engine::Selection;

use crate::workspace::PreviewText;

#[derive(Clone, Copy)]
pub(super) struct Expansion {
    origin: usize,
    selection: Selection,
}

impl Expansion {
    pub fn origin(self, current: Selection) -> Option<usize> {
        (self.selection == current).then_some(self.origin)
    }

    pub fn step(
        document: &PreviewText,
        current: Selection,
        previous: Option<Self>,
        shrink: bool,
    ) -> Option<(Selection, Option<Self>)> {
        let origin = previous
            .and_then(|trace| trace.origin(current))
            .unwrap_or(current.head);
        let range = document.selection_step(origin, current.range(), shrink)?;
        let selection = if current.head < current.anchor {
            Selection {
                anchor: range.end,
                head: range.start,
            }
        } else {
            Selection {
                anchor: range.start,
                head: range.end,
            }
        };
        let next = (!range.is_empty()).then_some(Self { origin, selection });
        Some((selection, next))
    }
}
