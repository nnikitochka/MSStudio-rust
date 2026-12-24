//! Адаптер сеанса автопар штатного TextEdit: связывает общее состояние
//! происхождения с подтверждённым снимком и памятью виджета.
use crate::workspace::editor_commands::{
    Edit, Selection,
    pairs::{Generated, Pairs as PairState, Typed},
};
use crate::workspace::{PreviewText, SyntaxFormat, TextSource};
use eframe::egui::{Context, Id, util::IdTypeMap};
use std::ops::Range;

pub(super) use crate::workspace::editor_commands::pairs::trigger;

#[derive(Clone, Default)]
pub(in crate::ui::editor::editable) struct Pairs(PairState);

#[derive(Clone)]
struct Stored {
    expected: TextSource,
    pairs: Pairs,
}

fn memory_id(id: Id) -> Id {
    id.with("generated-closers")
}

pub(in crate::ui::editor::editable) fn release(data: &mut IdTypeMap, id: Id) {
    data.remove::<Stored>(memory_id(id));
}

pub(in crate::ui::editor::editable) fn load(ctx: &Context, id: Id, source: &TextSource) -> Pairs {
    let stored = ctx.data_mut(|data| data.get_temp::<Stored>(memory_id(id)));
    stored
        .filter(|stored| {
            stored.expected.same_identity(source) || stored.expected.as_ref() == source.as_ref()
        })
        .map_or_else(Pairs::default, |stored| stored.pairs)
}

impl Pairs {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn persist(&self, ctx: &Context, id: Id, expected: TextSource) {
        ctx.data_mut(|data| {
            if self.is_empty() {
                release(data, id);
            } else {
                data.insert_temp(
                    memory_id(id),
                    Stored {
                        expected,
                        pairs: self.clone(),
                    },
                );
            }
        });
    }

    pub fn edited(&mut self, removed: Range<usize>, added: usize) {
        self.0.edited(removed, added);
    }

    pub(super) fn register(&mut self, generated: Generated) {
        self.0.register(generated);
    }

    pub fn retain_selection(&mut self, source: &str, head: usize, anchor: usize) {
        self.0.retain_selection(source, head, anchor);
    }

    pub(super) fn type_text(
        &mut self,
        source: &str,
        selection: Selection,
        text: String,
        document: &PreviewText,
    ) -> Typed {
        let analyzed = document
            .analysis()
            .map(|analysis| (&*document.text, analysis));
        self.0
            .type_text(source, selection, text, document.syntax_format(), analyzed)
    }

    pub(super) fn backspace(
        &self,
        source: &str,
        selection: Selection,
        format: Option<SyntaxFormat>,
    ) -> Option<Edit> {
        let range = selection.range();
        if !range.is_empty() {
            return Some(Edit::replace(range, String::new()));
        }
        if let Some(edit) = self.0.paired_backspace(source, selection, format) {
            return Some(edit);
        }
        let at = range.start;
        let before = source[..at].char_indices().next_back()?.0;
        Some(Edit::replace(before..at, String::new()))
    }
}
