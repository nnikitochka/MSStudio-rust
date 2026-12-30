//! Происхождение байтов между снимком worker и текущим буфером. Уже принятые
//! точные дельты читаются из ограниченной истории Undo/Redo только при
//! публикации. Исходники и отдельный журнал ввода не копируются.
use super::{DocumentSnapshot, EditorBuffer, history::Entry};
use std::ops::Range;

const MAX_REGIONS: usize = 512;
const MAX_WORK: usize = 65_536;

/// Координаты исходных неизменённых байтов и их начало в текущем тексте.
pub struct SourceMap {
    regions: Vec<(Range<usize>, usize)>,
}

impl SourceMap {
    pub fn regions(&self) -> &[(Range<usize>, usize)] {
        &self.regions
    }

    pub fn unchanged(&self, range: Range<usize>) -> Option<Range<usize>> {
        let i = self
            .regions
            .partition_point(|(r, _)| r.start <= range.start);
        let (old, start) = self.regions.get(i.checked_sub(1)?)?;
        if range.end > old.end
            || (range.is_empty() && (range.start == old.start || range.start == old.end))
        {
            return None;
        }
        let start = start + (range.start - old.start);
        Some(start..start + range.len())
    }

    fn apply(
        &mut self,
        step: &Entry,
        forward: bool,
        scratch: &mut Vec<(Range<usize>, usize)>,
        budget: &mut usize,
    ) -> Option<()> {
        *budget = budget.checked_sub(step.changes.len() + self.regions.len())?;
        let mut i = 0;
        scratch.clear();
        // Пересекаем отсортированные интервалы двумя курсорами. Сдвиг
        // применяется к координатам текущего шага, не к исходной ревизии.
        let mut keep = |middle: Range<usize>, dest: usize| -> Option<()> {
            while let Some((source, offset)) = self.regions.get(i) {
                let end = offset + source.len();
                if end <= middle.start {
                    i += 1;
                    continue;
                }
                if *offset >= middle.end {
                    break;
                }
                let lo = middle.start.max(*offset);
                let hi = middle.end.min(end);
                if lo < hi {
                    let old = source.start + (lo - offset);
                    let new = dest + (lo - middle.start);
                    if let Some((last, at)) = scratch.last_mut()
                        && last.end == old
                        && *at + last.len() == new
                    {
                        last.end += hi - lo;
                    } else {
                        if scratch.len() == MAX_REGIONS {
                            return None;
                        }
                        scratch.push((old..old + (hi - lo), new));
                    }
                }
                if end <= middle.end {
                    i += 1;
                } else {
                    break;
                }
            }
            Some(())
        };
        let (mut a, mut b) = (0, 0);
        for d in &step.changes {
            let (old, old_len, new, new_len) = if forward {
                (d.before, d.deleted.len(), d.after, d.inserted.len())
            } else {
                (d.after, d.inserted.len(), d.before, d.deleted.len())
            };
            keep(a..old, b)?;
            a = old + old_len;
            b = new + new_len;
        }
        keep(
            a..if forward {
                step.before_len
            } else {
                step.after_len
            },
            b,
        )?;
        std::mem::swap(&mut self.regions, scratch);
        Some(())
    }
}

impl EditorBuffer {
    /// Обычной одиночной правке хватает одного общего UTF-8 diff. Для
    /// несмежных замен внутри одного кадра используем реальные транзакции.
    pub fn has_intervening_edits(&self, snapshot: &DocumentSnapshot) -> bool {
        if self.revision() == snapshot.revision() {
            return false;
        }
        let Some(last) = self.change_from(snapshot.revision()) else {
            return true;
        };
        let latest = if last.forward {
            self.history.undo.back()
        } else {
            self.history.redo.last()
        };
        latest.is_some_and(|entry| entry.changes.len() > 1)
    }

    /// Возвращаем доказуемое отображение либо None, если владелец, история
    /// или лимит не позволяют это доказать. Сходство текста не заменяет дельты.
    pub fn projection_from(&self, snapshot: &DocumentSnapshot) -> Option<SourceMap> {
        if !self.revision().same_document(snapshot.revision()) {
            return None;
        }
        let mut result = SourceMap {
            regions: if snapshot.text().is_empty() {
                Vec::new()
            } else {
                vec![(0..snapshot.text().len(), 0)]
            },
        };
        if snapshot.state == self.current.state {
            return Some(result);
        }
        let mut scratch = Vec::new();
        let mut budget = MAX_WORK;
        if let Some(index) = self
            .history
            .undo
            .iter()
            .position(|step| step.before_state == snapshot.state)
        {
            for step in self.history.undo.iter().skip(index) {
                result.apply(step, true, &mut scratch, &mut budget)?;
            }
        } else {
            let index = self
                .history
                .redo
                .iter()
                .position(|step| step.after_state == snapshot.state)?;
            for step in &self.history.redo[index..] {
                result.apply(step, false, &mut scratch, &mut budget)?;
            }
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_engine::{Command, Replacement, Selection, TextLimit};
    #[test]
    fn composed_geometry_matches_surviving_original_bytes_after_many_edits() {
        let initial = "abcdefghijklmnopqrstuvwxyz".repeat(4);
        let mut b = EditorBuffer::new(initial.clone(), TextLimit::new(8192, false, false)).unwrap();
        let base = b.view().clone();
        let mut bytes: Vec<_> = (0..initial.len()).map(Some).collect();
        let mut seed = 0x5eeda9u64;
        for step in 0..96 {
            let from = seed as usize % (bytes.len() + 1);
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let end = from + (seed as usize % 3).min(bytes.len() - from);
            let value = if step % 4 == 0 {
                ""
            } else if step % 5 == 0 {
                "\n"
            } else {
                "_x"
            };
            let changed = &b.text()[from..end] != value;
            b.apply(
                b.revision(),
                &[Replacement {
                    range: from..end,
                    text: value,
                }],
                &[Selection::caret(0)],
                0,
            )
            .unwrap();
            if changed {
                bytes.splice(from..end, std::iter::repeat_n(None, value.len()));
            }
            let map = b.projection_from(&base).unwrap();
            for original in 0..initial.len() {
                let found = bytes.iter().position(|v| *v == Some(original));
                assert_eq!(
                    map.unchanged(original..original + 1),
                    found.map(|b| b..b + 1)
                );
            }
        }
        // Тот же документ с переполненной историей не ищет совпадения
        // содержимого: старый worker должен отказаться от недоказанного.
        for _ in 0..260 {
            b.dispatch(b.revision(), Command::Insert("x")).unwrap();
        }
        assert!(b.projection_from(&base).is_none());
    }

    #[test]
    fn exact_compound_transaction_undo_redo_and_branch_eviction() {
        let mut b =
            EditorBuffer::new("one Ж abc two".into(), TextLimit::new(4096, false, false)).unwrap();
        let base = b.view().clone();
        let keep = base.text().find("abc").unwrap();
        b.apply(
            b.revision(),
            &[
                Replacement {
                    range: 0..3,
                    text: "11111",
                },
                Replacement {
                    range: 11..14,
                    text: "Z",
                },
            ],
            &[Selection::caret(0)],
            0,
        )
        .unwrap();
        let changed = b.view().clone();
        assert_eq!(
            b.projection_from(&base).unwrap().unchanged(keep..keep + 3),
            Some(keep + 2..keep + 5)
        );
        assert_eq!(b.projection_from(&base).unwrap().unchanged(0..3), None);
        b.dispatch(b.revision(), Command::Undo).unwrap();
        assert_eq!(
            b.projection_from(&changed)
                .unwrap()
                .unchanged(keep + 2..keep + 5),
            Some(keep..keep + 3)
        );
        assert_eq!(
            b.projection_from(&base).unwrap().unchanged(0..3),
            Some(0..3)
        );
        b.dispatch(b.revision(), Command::Redo).unwrap();
        b.dispatch(b.revision(), Command::Undo).unwrap();
        b.dispatch(b.revision(), Command::Insert("?")).unwrap();
        assert!(b.projection_from(&changed).is_none());
        let other = EditorBuffer::new_read_only(base.text().to_owned()).unwrap();
        assert!(other.projection_from(&base).is_none());
    }
}
