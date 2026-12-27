//! Модель одного открытого документа. Ни UI, ни I/O, ни незавершённая IME
//! композиция не входят в текст и историю.
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use unicode_segmentation::GraphemeCursor;

use crate::text_policy::{
    MAX_FILE_BYTES, MAX_FULL_EDIT_BYTES, validate_edit_text, validate_large_editor_shape,
};

mod history;
mod line_index;
mod selection;
mod snapshot;
#[cfg(test)]
mod tests;

use history::{Delta, Entry, History};
use line_index::LineIndex;
pub use selection::{Selection, SelectionSet};
use snapshot::Content;
pub use snapshot::DocumentSnapshot;

const MAX_TEXT_BYTES: usize = MAX_FILE_BYTES as usize;
pub const MAX_UNDO_BYTES: usize = history::MAX_HISTORY_BYTES;
const MAX_REPLACEMENTS: usize = 32_768;
static NEXT_DOCUMENT: AtomicU64 = AtomicU64::new(1);

/// Привязка операции к одному открытию и снимку текста. Отмена создаёт
/// новую ревизию, даже если исходные байты совпали.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Revision {
    document: u64,
    sequence: u64,
}

impl Revision {
    pub(crate) fn same_document(self, other: Self) -> bool {
        self.document == other.document
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextLimit {
    encoded_bytes: usize,
    crlf: bool,
    bom: bool,
}

impl TextLimit {
    /// Лимит применяем к байтам на диске; в модели только UTF-8 с LF, без
    /// BOM-префикса, снятого при декодировании файла.
    pub const fn new(encoded_bytes: usize, crlf: bool, bom: bool) -> Self {
        Self {
            encoded_bytes,
            crlf,
            bom,
        }
    }

    fn permits(self, len: usize, newlines: usize) -> bool {
        len <= MAX_FULL_EDIT_BYTES
            && len + if self.crlf { newlines } else { 0 } + if self.bom { 3 } else { 0 }
                <= self.encoded_bytes.min(MAX_FULL_EDIT_BYTES)
    }
}

impl Default for TextLimit {
    fn default() -> Self {
        Self::new(MAX_TEXT_BYTES, false, false)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditError {
    StaleRevision,
    RevisionExhausted,
    InvalidBoundary,
    InvalidSelection,
    InvalidText,
    ReadOnly,
    FileTooLarge,
    ConflictingEdits,
    TooManyEdits,
    BudgetRejected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditOutcome {
    Unchanged,
    SelectionChanged,
    TextChanged,
    MetadataChanged,
}

/// Непрозрачный идентификатор позиции в истории одного буфера. В отличие
/// от ревизии текста, Undo/Redo возвращают то же состояние метаданных.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct HistoryState(u64);

/// Оценка результата до изменения текста, выделения или undo. Нужна
/// рабочей области для общих лимитов резидентных документов.
pub struct EditImpact {
    pub lines: usize,
    pub max_edited_line_columns: usize,
    pub upper_retained_bytes: usize,
    pub after_retained_bytes: usize,
}

/// Conservative contiguous envelope of an accepted text transaction. Multi-
/// range edits include intervening bytes, so consumers may drop choices inside
/// the envelope without retaining a full old snapshot or guessing a diff.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceChange {
    pub from: Revision,
    pub to: Revision,
    pub old: Range<usize>,
    pub inserted_len: usize,
}

/// Точный сплайс принятой текстовой транзакции. Диапазоны принадлежат
/// соответственно снимку до правки и её итоговому снимку.
#[derive(Clone, Debug)]
pub struct SourceSplice {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

/// Диапазон в исходном снимке, а не после применения предыдущих правок.
pub struct Replacement<'a> {
    pub range: Range<usize>,
    pub text: &'a str,
}

/// Команда выполняется сразу над состоянием после предыдущей команды.
/// Временная строка IME сюда не передаётся, только подтверждённый текст.
#[derive(Clone, Copy, Debug)]
pub enum Command<'a> {
    Insert(&'a str),
    Backspace,
    Delete,
    Undo,
    Redo,
}

struct PlannedEdit<'a> {
    before: Range<usize>,
    after: Range<usize>,
    value: &'a str,
}

/// Основное изменяемое содержимое, индекс строк и ограниченная история
/// дельт. Чтение для UI не выделяет копию текста.
pub struct EditorBuffer {
    current: DocumentSnapshot,
    limit: TextLimit,
    read_only: bool,
    selections: SelectionSet,
    history: History,
    history_state: HistoryState,
    last_history_state: u64,
    last_change: Option<SourceChange>,
    last_change_forward: bool,
}

impl EditorBuffer {
    pub fn new(text: String, limit: TextLimit) -> Result<Self, EditError> {
        validate_fragment(&text)?;
        Self::from_validated(text, limit, false)
    }

    /// Неизменяемый снимок для смешанных переводов строк и других
    /// закрытых для записи документов. CR/BOM остаются исходными байтами.
    pub fn new_read_only(text: String) -> Result<Self, EditError> {
        if text.len() > MAX_FULL_EDIT_BYTES {
            return Err(EditError::FileTooLarge);
        }
        validate_edit_text(&text).map_err(|_| EditError::InvalidText)?;
        Self::from_validated(
            text,
            TextLimit::new(MAX_FULL_EDIT_BYTES, false, false),
            true,
        )
    }

    pub fn text_limit_bytes(&self) -> usize {
        self.limit.encoded_bytes.min(MAX_FULL_EDIT_BYTES)
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    fn from_validated(text: String, limit: TextLimit, read_only: bool) -> Result<Self, EditError> {
        if !limit.permits(text.len(), text.bytes().filter(|&b| b == b'\n').count()) {
            return Err(EditError::FileTooLarge);
        }
        if text.len() > MAX_TEXT_BYTES && validate_large_editor_shape(&text).is_err() {
            return Err(EditError::BudgetRejected);
        }
        let lines = LineIndex::new(&text);
        let document = NEXT_DOCUMENT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| EditError::RevisionExhausted)?;
        Ok(Self {
            current: DocumentSnapshot {
                revision: Revision {
                    document,
                    sequence: 0,
                },
                content: Arc::new(Content { text, lines }),
            },
            limit,
            read_only,
            selections: SelectionSet::one(Selection::caret(0)),
            history: History::default(),
            history_state: HistoryState::default(),
            last_history_state: 0,
            last_change: None,
            last_change_forward: false,
        })
    }

    pub fn text(&self) -> &str {
        self.current.text()
    }

    pub fn revision(&self) -> Revision {
        self.current.revision()
    }

    /// UI может заимствовать текущий снимок, а worker — дешёво его клонировать.
    pub fn view(&self) -> &DocumentSnapshot {
        &self.current
    }

    /// Оценка резидентной памяти текущего содержимого, выделений и истории.
    /// Самостоятельно удерживаемые старые снимки сюда не входят.
    pub fn retained_bytes(&self) -> usize {
        self.current.content.text.capacity()
            + self.current.content.lines.heap_bytes()
            + size_of::<Content>()
            + self.selections.heap_bytes()
            + self.history.heap_bytes()
    }

    pub fn change_from(&self, revision: Revision) -> Option<&SourceChange> {
        self.last_change
            .as_ref()
            .filter(|change| change.from == revision && change.to == self.revision())
    }

    pub fn edit_splices_from(
        &self,
        from: Revision,
    ) -> Option<impl DoubleEndedIterator<Item = SourceSplice> + '_> {
        self.change_from(from)?;
        if !self.last_change_forward {
            return None;
        }
        let entry = self.history.undo.back()?;
        if entry.after_state != self.history_state || entry.changes.is_empty() {
            return None;
        }
        Some(entry.changes.iter().map(|delta| SourceSplice {
            old: delta.before..delta.before + delta.deleted.len(),
            new: delta.after..delta.after + delta.inserted.len(),
        }))
    }

    fn record_change(&mut self, from: Revision, entry: &Entry, forward: bool) {
        let first = entry.changes.first().expect("accepted transaction");
        let last = entry.changes.last().expect("accepted transaction");
        let old = if forward {
            first.before..last.before + last.deleted.len()
        } else {
            first.after..last.after + last.inserted.len()
        };
        let new = if forward {
            first.after..last.after + last.inserted.len()
        } else {
            first.before..last.before + last.deleted.len()
        };
        self.last_change = Some(SourceChange {
            from,
            to: self.revision(),
            old,
            inserted_len: new.len(),
        });
    }

    pub fn history_state(&self) -> HistoryState {
        self.history_state
    }

    pub fn retained_history_states(&self) -> impl Iterator<Item = HistoryState> + '_ {
        std::iter::once(self.history_state).chain(
            self.history
                .undo
                .iter()
                .chain(&self.history.redo)
                .flat_map(|entry| [entry.before_state, entry.after_state]),
        )
    }

    fn next_history_state(&mut self) -> Result<HistoryState, EditError> {
        self.last_history_state = self
            .last_history_state
            .checked_add(1)
            .ok_or(EditError::RevisionExhausted)?;
        Ok(HistoryState(self.last_history_state))
    }

    /// Отдельный шаг истории без фиктивной замены текста. Владелец буфера
    /// хранит собственные метаданные по состояниям, которые ещё достижимы.
    pub fn record_metadata_change(
        &mut self,
        expected: Revision,
    ) -> Result<HistoryState, EditError> {
        self.check_revision(expected)?;
        if self.read_only {
            return Err(EditError::ReadOnly);
        }
        let after_state = self.next_history_state()?;
        self.history.push(Entry {
            changes: Box::default(),
            before_state: self.history_state,
            after_state,
            before: self.selections.clone(),
            after: self.selections.clone(),
            before_len: self.text().len(),
            after_len: self.text().len(),
            before_lines: self.line_count(),
            after_lines: self.line_count(),
        });
        self.history_state = after_state;
        Ok(after_state)
    }

    pub fn history_bytes(&self) -> usize {
        self.history.heap_bytes()
    }

    pub fn selections(&self) -> &SelectionSet {
        &self.selections
    }

    pub fn line_count(&self) -> usize {
        self.current.line_count()
    }

    /// От нуля, без завершающего LF; после последнего LF есть пустая строка.
    pub fn line_range(&self, line: usize) -> Option<Range<usize>> {
        self.current.line_range(line)
    }

    pub fn line_at(&self, byte: usize) -> Option<usize> {
        self.current.line_at(byte)
    }

    /// Проверка токена охраняет текст. Отложенная операция, зависящая от
    /// выделения, также должна проверить совпадение исходного выделения.
    pub fn set_selections(
        &mut self,
        expected: Revision,
        selections: &[Selection],
        primary: usize,
    ) -> Result<EditOutcome, EditError> {
        self.check_revision(expected)?;
        let selections = SelectionSet::checked(selections, primary, |byte| {
            self.text().is_char_boundary(byte)
        })?;
        Ok(self.select(selections))
    }

    fn select(&mut self, selections: SelectionSet) -> EditOutcome {
        if self.selections == selections {
            return EditOutcome::Unchanged;
        }
        self.selections = selections;
        EditOutcome::SelectionChanged
    }

    fn check_revision(&self, expected: Revision) -> Result<(), EditError> {
        (self.revision() == expected)
            .then_some(())
            .ok_or(EditError::StaleRevision)
    }

    fn next_sequence(&self) -> Result<u64, EditError> {
        self.revision()
            .sequence
            .checked_add(1)
            .ok_or(EditError::RevisionExhausted)
    }

    /// Атомарно проверяет диапазоны с порядком по возрастанию, лимит текста,
    /// итоговые каретки и идентичность снимка. Ничего не меняет при отказе.
    pub fn apply(
        &mut self,
        expected: Revision,
        edits: &[Replacement<'_>],
        selections_after: &[Selection],
        primary: usize,
    ) -> Result<EditOutcome, EditError> {
        self.apply_guarded(expected, edits, selections_after, primary, |_| true)
    }

    pub fn apply_guarded(
        &mut self,
        expected: Revision,
        edits: &[Replacement<'_>],
        selections_after: &[Selection],
        primary: usize,
        guard: impl FnOnce(EditImpact) -> bool,
    ) -> Result<EditOutcome, EditError> {
        self.check_revision(expected)?;
        if self.read_only {
            return Err(EditError::ReadOnly);
        }
        if edits.len() > MAX_REPLACEMENTS {
            return Err(EditError::TooManyEdits);
        }
        let mut plan = Vec::with_capacity(edits.len());
        let mut head = 0;
        let mut output = 0;
        let mut newlines = self.line_count() - 1;
        let mut previous_start = None;
        for edit in edits {
            let range = &edit.range;
            if range.start < head || previous_start == Some(range.start) {
                return Err(EditError::ConflictingEdits);
            }
            let removed = self
                .text()
                .get(range.clone())
                .ok_or(EditError::InvalidBoundary)?;
            validate_fragment(edit.text)?;
            let start = output + range.start - head;
            output = start + edit.text.len();
            if output > self.text_limit_bytes() {
                return Err(EditError::FileTooLarge);
            }
            head = range.end;
            previous_start = Some(range.start);
            if removed != edit.text {
                newlines = newlines - self.current.content.lines.count_newlines(range)
                    + edit.text.bytes().filter(|&byte| byte == b'\n').count();
                plan.push(PlannedEdit {
                    before: range.clone(),
                    after: start..output,
                    value: edit.text,
                });
            }
        }
        let new_len = output + self.text().len() - head;
        if !self.limit.permits(new_len, newlines) {
            return Err(EditError::FileTooLarge);
        }
        let next = SelectionSet::checked(selections_after, primary, |byte| {
            if byte > new_len {
                return false;
            }
            let index = plan.partition_point(|edit| edit.after.start <= byte);
            let Some(edit) = index.checked_sub(1).map(|index| &plan[index]) else {
                return self.text().is_char_boundary(byte);
            };
            if byte <= edit.after.end {
                edit.value.is_char_boundary(byte - edit.after.start)
            } else {
                self.text()
                    .is_char_boundary(edit.before.end + byte - edit.after.end)
            }
        })?;
        if plan.is_empty()
            || (plan.len() > 1
                && new_len == self.text().len()
                && unchanged_text(self.text(), &plan))
        {
            return Ok(self.select(next));
        }
        let sequence = self.next_sequence()?;
        let future_lines = newlines + 1;
        let delta_bytes = plan
            .iter()
            .map(|edit| edit.before.len() + edit.value.len() + size_of::<Delta>())
            .sum::<usize>();
        // A large replacement must fit the bounded undo history. Refuse it
        // before creating huge delta copies or silently losing the ability
        // to undo. Ordinary one-MiB documents already satisfy this bound.
        if self.text_limit_bytes() > MAX_TEXT_BYTES && delta_bytes > history::MAX_HISTORY_BYTES {
            return Err(EditError::BudgetRejected);
        }
        if !guard(self.impact(
            new_len,
            future_lines,
            self.max_edited_line(&plan),
            delta_bytes,
        )) {
            return Err(EditError::BudgetRejected);
        }
        let after_state = self.next_history_state()?;
        let entry = Entry {
            before_state: self.history_state,
            after_state,
            changes: plan
                .into_iter()
                .map(|edit| Delta {
                    before: edit.before.start,
                    after: edit.after.start,
                    deleted: self.text()[edit.before].into(),
                    inserted: edit.value.into(),
                })
                .collect(),
            before: self.selections.clone(),
            after: next.clone(),
            before_len: self.text().len(),
            after_len: new_len,
            before_lines: self.line_count(),
            after_lines: future_lines,
        };
        let full = self.text_limit_bytes() > MAX_TEXT_BYTES;
        self.current.replace(
            sequence,
            entry.changes.iter().map(Delta::forward),
            new_len,
            full,
        );
        self.selections = next;
        self.record_change(expected, &entry, true);
        self.last_change_forward = true;
        self.history_state = after_state;
        self.history.push(entry);
        Ok(EditOutcome::TextChanged)
    }

    pub fn dispatch(
        &mut self,
        expected: Revision,
        command: Command<'_>,
    ) -> Result<EditOutcome, EditError> {
        self.dispatch_guarded(expected, command, |_| true)
    }

    pub fn dispatch_guarded(
        &mut self,
        expected: Revision,
        command: Command<'_>,
        guard: impl FnOnce(EditImpact) -> bool,
    ) -> Result<EditOutcome, EditError> {
        self.check_revision(expected)?;
        if self.read_only {
            return Err(EditError::ReadOnly);
        }
        let targets = match command {
            Command::Undo => return self.undo(false, guard),
            Command::Redo => return self.undo(true, guard),
            Command::Insert(_) => self.selections.clone(),
            Command::Backspace | Command::Delete => {
                let backward = matches!(command, Command::Backspace);
                let expand = |&selected: &Selection| {
                    if selected.is_caret() {
                        let range = adjacent_grapheme(self.text(), selected.head, backward);
                        Selection {
                            anchor: range.start,
                            head: range.end,
                        }
                    } else {
                        selected
                    }
                };
                if let [first] = self.selections.ranges() {
                    SelectionSet::one(expand(first))
                } else {
                    // Несколько кареток внутри одной графемы могут дать
                    // один диапазон удаления.
                    let selections: Vec<_> = self.selections.ranges().iter().map(expand).collect();
                    SelectionSet::normalize(&selections, self.selections.primary_index())
                }
            }
        };
        let value = match command {
            Command::Insert(value) => value,
            _ => "",
        };
        if value.len() > self.text_limit_bytes() {
            return Err(EditError::FileTooLarge);
        }
        if let [target] = targets.ranges() {
            let range = target.range();
            let next = Selection::caret(range.start + value.len());
            return self.apply_guarded(
                expected,
                &[Replacement { range, text: value }],
                &[next],
                0,
                guard,
            );
        }
        let mut removed = 0;
        let mut inserted = 0;
        let mut edits = Vec::with_capacity(targets.ranges().len());
        let mut selections = Vec::with_capacity(targets.ranges().len());
        for selection in targets.ranges() {
            let range = selection.range();
            inserted += value.len();
            selections.push(Selection::caret(range.start - removed + inserted));
            removed += range.len();
            edits.push(Replacement { range, text: value });
        }
        self.apply_guarded(
            expected,
            &edits,
            &selections,
            targets.primary_index(),
            guard,
        )
    }

    fn impact(
        &self,
        new_len: usize,
        lines: usize,
        max_edited_line_columns: usize,
        delta_bytes: usize,
    ) -> EditImpact {
        // Резервируем как старые allocations, так и верхнюю оценку новых
        // ёмкостей String и Vec, включая смену снимка/рост истории.
        EditImpact {
            lines,
            max_edited_line_columns,
            upper_retained_bytes: self.retained_bytes()
                + 2 * new_len
                + 2 * lines * size_of::<u32>()
                + delta_bytes
                + 128 * 1024,
            // Full buffers grow with exact-capacity rebuilds (snapshot.rs).
            // A unique unchanged allocation may stay larger after shrink.
            // Count bounded history, both possible line-index capacities,
            // selections and small engine allocations independently of old
            // snapshots temporarily retained by the worker.
            after_retained_bytes: self.current.content.text.capacity().max(new_len)
                + self
                    .current
                    .content
                    .lines
                    .heap_bytes()
                    .max(2 * lines * size_of::<u32>())
                + history::MAX_HISTORY_BYTES
                + 256 * 1024,
        }
    }

    fn max_edited_line(&self, plan: &[PlannedEdit<'_>]) -> usize {
        fn append(columns: &mut usize, maximum: &mut usize, text: &str) {
            for (index, line) in text.split('\n').enumerate() {
                if index > 0 {
                    *columns = 0;
                }
                *columns += line.chars().count();
                *maximum = (*maximum).max(*columns);
            }
        }
        let mut maximum = 0;
        let mut columns = 0;
        let mut cursor = 0;
        let mut end = None;
        for edit in plan {
            let start = self
                .line_range(self.current.content.lines.line_at(edit.before.start))
                .expect("строка сплайса")
                .start;
            if end.is_none_or(|end| start > end) {
                if let Some(end) = end {
                    append(&mut columns, &mut maximum, &self.text()[cursor..end]);
                }
                columns = 0;
                cursor = start;
            }
            append(
                &mut columns,
                &mut maximum,
                &self.text()[cursor..edit.before.start],
            );
            append(&mut columns, &mut maximum, edit.value);
            cursor = edit.before.end;
            end = self
                .line_range(self.current.content.lines.line_at(cursor))
                .map(|line| line.end);
        }
        if let Some(end) = end {
            append(&mut columns, &mut maximum, &self.text()[cursor..end]);
        }
        maximum
    }

    fn undo(
        &mut self,
        redo: bool,
        guard: impl FnOnce(EditImpact) -> bool,
    ) -> Result<EditOutcome, EditError> {
        let target = if redo {
            self.history.redo.last()
        } else {
            self.history.undo.back()
        };
        let Some(target) = target else {
            return Ok(EditOutcome::Unchanged);
        };
        if target.changes.is_empty() {
            if redo {
                let entry = self.history.redo.pop().expect("шаг метаданных");
                self.history_state = entry.after_state;
                self.history.undo.push_back(entry);
            } else {
                let entry = self.history.undo.pop_back().expect("шаг метаданных");
                self.history_state = entry.before_state;
                self.history.redo.push(entry);
            }
            return Ok(EditOutcome::MetadataChanged);
        }
        let (len, lines) = if redo {
            (target.after_len, target.after_lines)
        } else {
            (target.before_len, target.before_lines)
        };
        // Отмена и повтор восстанавливают уже принятый текст; проверяем
        // резидентный бюджет заново, поскольку другие вкладки могли вырасти.
        if !guard(self.impact(len, lines, 0, 0)) {
            return Err(EditError::BudgetRejected);
        }
        let sequence = self.next_sequence()?;
        let before = self.revision();
        let full = self.text_limit_bytes() > MAX_TEXT_BYTES;
        if redo {
            let entry = self.history.redo.pop().expect("есть отменённая правка");
            self.current.replace(
                sequence,
                entry.changes.iter().map(Delta::forward),
                entry.after_len,
                full,
            );
            self.selections = entry.after.clone();
            self.record_change(before, &entry, true);
            self.last_change_forward = false;
            self.history_state = entry.after_state;
            self.history.undo.push_back(entry);
        } else {
            let entry = self.history.undo.pop_back().expect("есть правка");
            self.current.replace(
                sequence,
                entry.changes.iter().map(Delta::inverse),
                entry.before_len,
                full,
            );
            self.selections = entry.before.clone();
            self.record_change(before, &entry, false);
            self.last_change_forward = false;
            self.history_state = entry.before_state;
            self.history.redo.push(entry);
        }
        Ok(EditOutcome::TextChanged)
    }
}

// Разные сплайсы в совокупности могут оставить байты без изменений.
// При равной длине и одной замене сравнение уже сделано при подготовке.
fn unchanged_text(original: &str, plan: &[PlannedEdit<'_>]) -> bool {
    let source = original.as_bytes();
    let mut before_end = 0;
    let mut after_end = 0;
    for edit in plan {
        if (before_end != after_end
            && source[before_end..edit.before.start] != source[after_end..edit.after.start])
            || source[edit.after.clone()] != *edit.value.as_bytes()
        {
            return false;
        }
        before_end = edit.before.end;
        after_end = edit.after.end;
    }
    debug_assert_eq!(before_end, after_end);
    true
}

fn validate_fragment(text: &str) -> Result<(), EditError> {
    if text.len() > MAX_FULL_EDIT_BYTES {
        return Err(EditError::FileTooLarge);
    }
    if text.contains('\r') || validate_edit_text(text).is_err() {
        return Err(EditError::InvalidText);
    }
    Ok(())
}

fn adjacent_grapheme(text: &str, byte: usize, backward: bool) -> Range<usize> {
    let cursor = || GraphemeCursor::new(byte, text.len(), true);
    // Весь существующий текст доступен как один непрерывный фрагмент.
    let boundary = cursor().is_boundary(text, 0).expect("полный UTF-8 текст");
    let start = if backward || !boundary {
        cursor()
            .prev_boundary(text, 0)
            .expect("полный UTF-8 текст")
            .unwrap_or(byte)
    } else {
        byte
    };
    let end = if !backward || !boundary {
        cursor()
            .next_boundary(text, 0)
            .expect("полный UTF-8 текст")
            .unwrap_or(byte)
    } else {
        byte
    };
    start..end
}
