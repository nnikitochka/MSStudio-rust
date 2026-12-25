//! Оригинальная точка каретки при последовательном расширении выделения.
use msstudio::editor_engine::Selection;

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
        // После обычной правки известен формат, хотя новые AST/спаны ещё не
        // готовы. Не принимаем YAML за произвольный текст только на этот кадр.
        let range = document.selection_step_with_mode(
            origin,
            current.range(),
            shrink,
            document.syntax_format().is_none(),
        )?;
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
