//! Типы следуют общей истории редактора, но не попадают в его JSON-текст.
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use crate::domain::{
    editor_engine::{EditorBuffer, HistoryState, Revision, SourceSplice},
    nbt::NbtTypeAnchor,
};

#[derive(Default)]
pub(in crate::workspace) struct TypeHistory {
    states: HashMap<HistoryState, Arc<[NbtTypeAnchor]>>,
}

impl TypeHistory {
    pub(in crate::workspace) fn current(&self, buffer: &EditorBuffer) -> &[NbtTypeAnchor] {
        self.states
            .get(&buffer.history_state())
            .map_or(&[], Arc::as_ref)
    }

    pub(super) fn snapshot(&self, buffer: &EditorBuffer) -> Arc<[NbtTypeAnchor]> {
        self.states
            .get(&buffer.history_state())
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn record(&mut self, state: HistoryState, choices: Arc<[NbtTypeAnchor]>) {
        if choices.is_empty() {
            self.states.remove(&state);
        } else {
            self.states.insert(state, choices);
        }
    }

    pub(in crate::workspace) fn edited(
        &mut self,
        before: HistoryState,
        revision: Revision,
        buffer: &EditorBuffer,
    ) {
        let Some(old) = self.states.get(&before) else {
            return;
        };
        let choices = if let Some(splices) = buffer.edit_splices_from(revision) {
            let splices: Vec<_> = splices.collect();
            if splices
                .first()
                .is_none_or(|first| old.iter().all(|choice| choice.range.end < first.old.start))
            {
                old.clone()
            } else {
                old.iter()
                    .map(|anchor| {
                        let mut anchor = anchor.clone();
                        let start =
                            splices.partition_point(|splice| splice.old.end < anchor.range.start);
                        let end =
                            splices.partition_point(|splice| splice.old.start <= anchor.range.end);
                        let prefix = start.checked_sub(1).map_or(0, |index| {
                            let prior = &splices[index];
                            prior.new.end as isize - prior.old.end as isize
                        });
                        for splice in splices[start..end].iter().rev() {
                            project(&mut anchor, splice, buffer.text());
                        }
                        anchor.range.start = anchor
                            .range
                            .start
                            .checked_add_signed(prefix)
                            .expect("начало перенесённого диапазона");
                        anchor.range.end = anchor
                            .range
                            .end
                            .checked_add_signed(prefix)
                            .expect("конец перенесённого диапазона");
                        anchor
                    })
                    .collect::<Vec<_>>()
                    .into()
            }
        } else {
            old.iter()
                .map(|anchor| NbtTypeAnchor {
                    range: 0..buffer.text().len(),
                    exact: false,
                    ..anchor.clone()
                })
                .collect::<Vec<_>>()
                .into()
        };
        self.record(buffer.history_state(), choices);
    }

    pub(in crate::workspace) fn prune(&mut self, buffer: &EditorBuffer) {
        if !self.states.is_empty() {
            let retained: HashSet<_> = buffer.retained_history_states().collect();
            self.states.retain(|state, _| retained.contains(state));
        }
    }

    pub(in crate::workspace) fn bytes(&self) -> usize {
        let mut unique = HashSet::new();
        self.states.capacity() * 48
            + self
                .states
                .values()
                .filter(|choices| unique.insert(choices.as_ptr()))
                .map(|choices| std::mem::size_of_val(choices.as_ref()) + 32)
                .sum::<usize>()
    }

    pub(in crate::workspace) fn additional_bytes(count: usize) -> usize {
        count * size_of::<NbtTypeAnchor>() + 1024
    }
}

fn project(anchor: &mut NbtTypeAnchor, splice: &SourceSplice, after: &str) {
    let old = &splice.old;
    let range = anchor.range.clone();
    let delta = splice.new.len() as isize - old.len() as isize;
    let shift = |at: usize| at.checked_add_signed(delta).expect("диапазон после правки");
    // У границы числа вставленная цифра относится к тому же литералу.
    // Разделитель или пробел не должны увеличивать подтверждённый диапазон.
    let numeric_boundary = old.is_empty()
        && anchor.exact
        && matches!(
            anchor.ty.kind,
            crate::domain::nbt::TagKind::Byte
                | crate::domain::nbt::TagKind::Short
                | crate::domain::nbt::TagKind::Int
                | crate::domain::nbt::TagKind::Long
                | crate::domain::nbt::TagKind::Float
                | crate::domain::nbt::TagKind::Double
        )
        && after.get(splice.new.clone()).is_some_and(|text| {
            !text.is_empty()
                && text
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'))
        });
    anchor.range = if old.end <= range.start && !(numeric_boundary && old.end == range.start) {
        shift(range.start)..shift(range.end)
    } else if range.end <= old.start && !(numeric_boundary && range.end == old.start) {
        range
    } else if range.start <= old.start && old.end <= range.end {
        range.start..shift(range.end)
    } else {
        // Частично затронутый токен нельзя применить по байтовому адресу.
        // В worker его может восстановить только проверенное происхождение.
        anchor.exact = false;
        range.start.min(old.start)..shift(range.end.max(old.end))
    };
    anchor.exact &= !anchor.range.is_empty();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        editor_engine::{Command, Replacement, Selection, TextLimit},
        nbt::{NbtType, TagKind},
    };

    #[test]
    fn disjoint_editor_splices_keep_the_manual_type_in_between() {
        let text = r#"{"first":1,"kept":42,"last":3}"#;
        let mut buffer =
            EditorBuffer::new(text.into(), TextLimit::new(1024, false, false)).unwrap();
        let at = text.find("42").unwrap();
        let original = buffer.history_state();
        let revision = buffer.revision();
        let mut types = TypeHistory::default();
        types.record(
            original,
            vec![NbtTypeAnchor {
                range: at..at + 2,
                exact: true,
                origin: None,
                ty: NbtType {
                    kind: TagKind::Long,
                    list_element: None,
                },
            }]
            .into(),
        );
        let first = text.find('1').unwrap();
        let last = text.rfind('3').unwrap();
        let updates = [
            Replacement {
                range: first..first + 1,
                text: "100",
            },
            Replacement {
                range: last..last + 1,
                text: "300",
            },
        ];
        buffer
            .apply(revision, &updates, &[Selection::caret(0)], 0)
            .unwrap();
        types.edited(original, revision, &buffer);
        let selected = &types.current(&buffer)[0];
        assert_eq!(selected.range, at + 2..at + 4);
        assert!(selected.exact);
        assert_eq!(selected.ty.kind, TagKind::Long);
        assert_eq!(&buffer.text()[selected.range.clone()], "42");
        let before_undo = buffer.revision();
        buffer.dispatch(before_undo, Command::Undo).unwrap();
        assert!(buffer.edit_splices_from(before_undo).is_none());
        assert_eq!(types.current(&buffer)[0].range, at..at + 2);
    }
}
