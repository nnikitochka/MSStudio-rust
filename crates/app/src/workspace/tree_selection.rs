//! Один набор выбора для любой проекции дерева. Диапазон определяется
//! только порядком реальных видимых строк, а не порядком в HashSet.
use std::{collections::HashSet, hash::Hash};

use crate::domain::session::MAX_TREE_SELECTION;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TreeSelectionMode {
    Replace,
    Toggle,
    Range,
    Extend,
    Context,
}

#[derive(Clone, Debug)]
pub(super) struct SelectionSet<T> {
    members: HashSet<T>,
    lead: Option<T>,
    anchor: Option<T>,
    // Короткое поколение жеста; не физическая stamp/revision корня.
    revision: u32,
}

impl<T> Default for SelectionSet<T> {
    fn default() -> Self {
        Self {
            members: HashSet::new(),
            lead: None,
            anchor: None,
            revision: 0,
        }
    }
}

impl<T: Copy + Eq + Hash + Ord> SelectionSet<T> {
    pub(super) fn revision(&self) -> u32 {
        self.revision
    }

    pub(super) fn len(&self) -> usize {
        self.members.len()
    }

    fn changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub(super) fn lead(&self) -> Option<T> {
        self.lead
    }

    pub(super) fn anchor(&self) -> Option<T> {
        self.anchor
    }

    pub(super) fn contains(&self, item: T) -> bool {
        self.members.contains(&item)
    }

    pub(super) fn members(&self) -> impl Iterator<Item = T> + '_ {
        self.members.iter().copied()
    }

    pub(super) fn clear(&mut self) -> bool {
        let changed = !self.members.is_empty();
        self.members.clear();
        self.lead = None;
        self.anchor = None;
        if changed {
            self.changed();
        }
        changed
    }

    pub(super) fn single(&mut self, item: T) -> bool {
        if self.members.len() == 1 && self.lead == Some(item) && self.anchor == Some(item) {
            return false;
        }
        self.clear();
        self.members.insert(item);
        self.lead = Some(item);
        self.anchor = Some(item);
        self.changed();
        true
    }

    pub(super) fn restore(
        &mut self,
        members: impl IntoIterator<Item = T>,
        lead: Option<T>,
        anchor: Option<T>,
    ) {
        self.clear();
        self.members
            .extend(members.into_iter().take(MAX_TREE_SELECTION));
        self.lead = lead
            .filter(|v| self.members.contains(v))
            .or_else(|| self.members.iter().copied().min());
        self.anchor = anchor.filter(|v| self.members.contains(v)).or(self.lead);
        self.changed();
    }

    pub(super) fn retain(&mut self, mut valid: impl FnMut(T) -> bool) {
        let before = self.members.len();
        self.members.retain(|v| valid(*v));
        if before != self.members.len() {
            self.changed();
        }
        if self.lead.is_none_or(|v| !self.members.contains(&v)) {
            self.lead = self.members.iter().copied().min();
        }
        if self.anchor.is_none_or(|v| !self.members.contains(&v)) {
            self.anchor = self.lead;
        }
    }

    /// В runtime выбор ограничен только размером уже индексированного
    /// дерева. Лимит файловой транзакции проверяется отдельно.
    pub(super) fn choose(&mut self, item: T, mode: TreeSelectionMode, visible: &[T]) -> bool {
        let Some(index) = visible.iter().position(|v| *v == item) else {
            return false;
        };
        match mode {
            TreeSelectionMode::Replace => self.single(item),
            TreeSelectionMode::Context if self.contains(item) => false,
            TreeSelectionMode::Context => self.single(item),
            TreeSelectionMode::Toggle => {
                if self.members.remove(&item) {
                    if self.lead == Some(item) {
                        self.lead = visible.iter().copied().find(|v| self.members.contains(v));
                    }
                    if self.anchor == Some(item) {
                        self.anchor = self.lead;
                    }
                } else {
                    self.members.insert(item);
                    self.lead = Some(item);
                    self.anchor = Some(item);
                }
                self.changed();
                true
            }
            TreeSelectionMode::Range | TreeSelectionMode::Extend => {
                let Some(anchor) = self
                    .anchor
                    .and_then(|a| visible.iter().position(|v| *v == a))
                else {
                    return self.single(item);
                };
                let range = &visible[index.min(anchor)..=index.max(anchor)];
                let mut next = if mode == TreeSelectionMode::Extend {
                    self.members.clone()
                } else {
                    HashSet::new()
                };
                next.extend(range.iter().copied());
                let changed = self.members != next || self.lead != Some(item);
                self.members = next;
                self.lead = Some(item);
                if changed {
                    self.changed();
                }
                changed
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn range_toggle_and_context_preserve_real_members_and_anchor() {
        let rows = [1, 4, 8, 9, 15];
        let mut set = SelectionSet::default();
        assert!(set.choose(4, TreeSelectionMode::Replace, &rows));
        assert!(set.choose(15, TreeSelectionMode::Range, &rows));
        assert!(set.contains(4) && set.contains(8) && set.contains(9) && set.contains(15));
        assert!(!set.contains(1));
        assert_eq!(set.anchor(), Some(4));
        assert!(!set.choose(8, TreeSelectionMode::Context, &rows));
        assert!(set.choose(1, TreeSelectionMode::Extend, &rows));
        assert_eq!(set.lead(), Some(1));
        assert!(set.choose(15, TreeSelectionMode::Toggle, &rows));
        assert!(!set.contains(15));
        assert!(!set.choose(999, TreeSelectionMode::Toggle, &rows));
    }
    #[test]
    fn selection_is_not_limited_by_batch_operand_budget() {
        let rows: Vec<_> = (0..4096).collect();
        let mut set = SelectionSet::default();
        set.single(0);
        assert!(set.choose(4095, TreeSelectionMode::Range, &rows));
        assert_eq!(set.lead(), Some(4095));
        assert_eq!(set.members().count(), 4096);
    }
}
