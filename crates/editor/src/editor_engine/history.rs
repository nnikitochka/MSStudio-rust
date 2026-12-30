use std::{collections::VecDeque, ops::Range};

use super::SelectionSet;

pub(super) const MAX_HISTORY_BYTES: usize = 4 * 1024 * 1024;
const MAX_HISTORY_ENTRIES: usize = 256;
pub(super) struct Delta {
    pub(super) before: usize,
    pub(super) after: usize,
    pub(super) deleted: Box<str>,
    pub(super) inserted: Box<str>,
}

impl Delta {
    pub(super) fn forward(&self) -> (Range<usize>, &str) {
        (
            self.before..self.before + self.deleted.len(),
            self.inserted.as_ref(),
        )
    }

    pub(super) fn inverse(&self) -> (Range<usize>, &str) {
        (
            self.after..self.after + self.inserted.len(),
            self.deleted.as_ref(),
        )
    }
}

pub(super) struct Entry {
    pub(super) before_state: u64,
    pub(super) after_state: u64,
    pub(super) changes: Box<[Delta]>,
    pub(super) before: SelectionSet,
    pub(super) after: SelectionSet,
    pub(super) before_len: usize,
    pub(super) after_len: usize,
    pub(super) before_lines: usize,
    pub(super) after_lines: usize,
}

impl Entry {
    fn bytes(&self) -> usize {
        let deltas = std::mem::size_of_val(self.changes.as_ref())
            + self
                .changes
                .iter()
                .map(|change| change.deleted.len() + change.inserted.len())
                .sum::<usize>();
        Self::required_bytes(deltas, &self.before, &self.after)
    }

    pub(super) fn required_bytes(
        deltas: usize,
        before: &SelectionSet,
        after: &SelectionSet,
    ) -> usize {
        size_of::<Self>() + deltas + before.heap_bytes() + after.heap_bytes()
    }
}

#[derive(Default)]
pub(super) struct History {
    pub(super) undo: VecDeque<Entry>,
    pub(super) redo: Vec<Entry>,
    bytes: usize,
}

impl History {
    pub(super) fn push(&mut self, entry: Entry) {
        self.bytes -= self
            .redo
            .drain(..)
            .map(|discarded| discarded.bytes())
            .sum::<usize>();
        let bytes = entry.bytes();
        // EditorBuffer допускает транзакцию только целиком, до мутации текста и истории.
        debug_assert!(bytes <= MAX_HISTORY_BYTES);
        while self.undo.len() >= MAX_HISTORY_ENTRIES || self.bytes + bytes > MAX_HISTORY_BYTES {
            self.bytes -= self
                .undo
                .pop_front()
                .expect("история превышает предел")
                .bytes();
        }
        self.bytes += bytes;
        self.undo.push_back(entry);
    }

    pub(super) fn heap_bytes(&self) -> usize {
        self.bytes
            + (self.undo.capacity() - self.undo.len() + self.redo.capacity() - self.redo.len())
                * size_of::<Entry>()
    }

    #[cfg(test)]
    pub(super) fn usage(&self) -> (usize, usize) {
        (self.undo.len() + self.redo.len(), self.bytes)
    }
}
