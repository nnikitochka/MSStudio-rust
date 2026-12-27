//! Транзакционный ввод в единственный буфер документа с журналом
//! восстановления и ограничениями рабочей области.
use std::{borrow::Cow, ops::Range, sync::Arc, time::Instant};

use crate::domain::editor_engine::{
    Command, DocumentSnapshot, EditError, EditImpact, EditOutcome, EditorBuffer, Replacement,
    Revision, Selection, TextLimit,
};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

mod structure;
use structure::Expansion;
mod folding;
use folding::BufferFolds;
pub use folding::FoldView;

#[cfg(test)]
use super::MAX_EDIT_BYTES;
use super::{Documents, EditState};
use crate::workspace::{
    AnalysisSnapshot, FileId, MAX_EDITOR_LINE_COLUMNS, MAX_EDITOR_LINES, PreviewMetadata,
    PreviewText, SyntaxAnalysis, Workspace,
    editor_commands::{
        self, Operation,
        diagnostic::{self, DiagnosticDirection},
        drag::destination_selection,
        pairs::{self, Pairs},
    },
    navigation,
};

const MAX_COMMANDS: usize = 4096;

fn strict_fold_interior(range: &Range<usize>, byte: usize) -> bool {
    range.start < byte && byte < range.end
}

pub struct BufferView {
    pub revision: Revision,
    pub primary: Selection,
    pub caret_count: usize,
    pub displayed_caret: usize,
}

pub struct EditorBatch {
    pub id: FileId,
    pub epoch: u64,
    pub generation: u64,
    pub revision: Revision,
    pub commands: Vec<EditorInput>,
}

pub enum EditorInput {
    SetCaret {
        byte: usize,
        extend: bool,
    },
    SetSelection {
        anchor: usize,
        head: usize,
    },
    PublishSelection,
    EndTyping,
    ExpandSelection {
        shrink: bool,
    },
    Operation(Operation),
    Diagnostic(DiagnosticDirection),
    FindJump {
        range: Range<usize>,
        select: bool,
    },
    ReplaceRange {
        range: Range<usize>,
        text: String,
    },
    ToggleMarkdownTask {
        at: usize,
        expected: char,
    },
    OpenCommentLink {
        range: Range<usize>,
    },
    DropSelection {
        source: Selection,
        target: usize,
        copy: bool,
    },
    Move {
        direction: EditorMove,
        extend: bool,
    },
    MoveVertical {
        rows: i32,
        page_scroll: bool,
        extend: bool,
        exact: Option<(Selection, usize)>,
    },
    ScrollRows(i32),
    DeleteSurrounding {
        source: Selection,
        before_chars: usize,
        after_chars: usize,
    },
    PastePrimaryAt {
        source: Selection,
        target: usize,
        text: String,
    },
    Insert(String),
    ImeCommit(String),
    Type(String),
    Backspace,
    Delete,
    DeleteWord {
        backward: bool,
    },
    Undo,
    Redo,
    Copy,
    Cut,
    SelectAll,
}

impl EditorInput {
    fn valid_surrounding_batch(commands: &[Self]) -> bool {
        if !commands
            .iter()
            .any(|command| matches!(command, Self::DeleteSurrounding { .. }))
        {
            return true;
        }
        let mut deleted = false;
        let mut committed = false;
        for command in commands {
            match command {
                Self::EndTyping => {}
                Self::DeleteSurrounding { .. } if !deleted => deleted = true,
                Self::ImeCommit(_) if deleted && !committed => committed = true,
                _ => return false,
            }
        }
        true
    }

    pub fn permitted_read_only(&self) -> bool {
        matches!(
            self,
            Self::SetCaret { .. }
                | Self::SetSelection { .. }
                | Self::PublishSelection
                | Self::EndTyping
                | Self::ExpandSelection { .. }
                | Self::Diagnostic(_)
                | Self::FindJump { .. }
                | Self::OpenCommentLink { .. }
                | Self::Move { .. }
                | Self::MoveVertical { .. }
                | Self::ScrollRows(_)
                | Self::Copy
                | Self::SelectAll
        )
    }
}

#[derive(Clone, Copy)]
pub enum EditorMove {
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
    DocumentStart,
    DocumentEnd,
}

#[derive(Default)]
pub struct EditorFeedback {
    pub clipboard: Option<String>,
    pub primary: Option<String>,
    pub link: Option<String>,
    pub changed: bool,
    pub text_changed: bool,
    pub find_resume: Option<usize>,
    pub reveal_caret: bool,
    pub scroll_rows: i32,
    pub scroll_revision: Option<Revision>,
    pub surrounding_applied: bool,
    pub error: Option<EditError>,
}

impl EditorFeedback {
    fn scroll_by(&mut self, rows: i32) {
        self.scroll_rows = self.scroll_rows.saturating_add(rows);
        self.changed = true;
    }
}

pub(in crate::workspace) struct BufferState {
    pub(in crate::workspace) buffer: EditorBuffer,
    pub(in crate::workspace) metadata: PreviewMetadata,
    folding: BufferFolds,
    pairs: Pairs,
    expansion: Option<Expansion>,
    // Только запасная логическая колонка для смешанных пакетов.
    // Реальный пиксельный X последовательной навигации хранит UI.
    preferred_column: Option<usize>,
}

impl BufferState {
    pub(in crate::workspace) fn new(
        preview: &PreviewText,
        limit: Option<TextLimit>,
    ) -> Option<Self> {
        if preview.max_line_columns() > MAX_EDITOR_LINE_COLUMNS {
            return None;
        }
        let text = preview.text.to_string();
        let buffer = match limit {
            Some(limit) => EditorBuffer::new(text, limit),
            None => EditorBuffer::new_read_only(text),
        }
        .ok()?;
        let mut metadata = preview.metadata.clone();
        if !buffer.is_read_only() && buffer.text_limit_bytes() > super::MAX_EDIT_BYTES {
            metadata.full_edit_limit = Some(buffer.text_limit_bytes());
        }
        let folding = BufferFolds::new(buffer.view(), metadata.fold_index());
        Some(Self {
            buffer,
            metadata,
            folding,
            pairs: Pairs::default(),
            expansion: None,
            preferred_column: None,
        })
    }

    pub(in crate::workspace) fn preview(&self) -> PreviewText {
        PreviewText::from_buffer(self.buffer.view().clone(), self.metadata.clone())
    }

    pub(in crate::workspace) fn retained_bytes(&self) -> usize {
        self.retained_with_metadata(&self.metadata)
    }

    pub(in crate::workspace) fn retained_with_metadata(&self, metadata: &PreviewMetadata) -> usize {
        self.buffer.retained_bytes()
            + metadata.bytes()
            + self.pairs.heap_bytes()
            + self.folding.bytes()
    }

    pub(in crate::workspace) fn refresh_folds(&mut self) {
        self.folding
            .install(self.buffer.view(), self.metadata.fold_index());
    }

    fn analysis(&self) -> Option<&SyntaxAnalysis> {
        match &self.metadata.analysis {
            Some(AnalysisSnapshot::Authoritative(snapshot)) => Some(&snapshot.analysis),
            _ => None,
        }
    }

    fn retain_pairs(&mut self) {
        let selection = self.buffer.selections().primary();
        self.pairs
            .retain_selection(self.buffer.text(), selection.head, selection.anchor);
    }

    fn displayed_caret(&self) -> usize {
        let current = self.buffer.selections().primary();
        self.expansion
            .and_then(|trace| trace.origin(current))
            .unwrap_or(current.head)
    }

    fn selection_remains_visible(&self, hides: impl Fn(usize) -> bool) -> bool {
        let selections = self.buffer.selections();
        let selection = selections.primary();
        (selections.ranges().len() == 1 && selection.head == selection.anchor)
            || !(hides(self.displayed_caret())
                || selections
                    .ranges()
                    .iter()
                    .any(|selection| hides(selection.head) || hides(selection.anchor)))
    }

    fn set_selection(&mut self, selection: Selection) -> Result<EditOutcome, EditError> {
        let outcome = self
            .buffer
            .set_selections(self.buffer.revision(), &[selection], 0)?;
        self.expansion = None;
        self.preferred_column = None;
        Ok(outcome)
    }

    fn select(&mut self, byte: usize, extend: bool) -> Result<EditOutcome, EditError> {
        self.set_selection(Selection {
            anchor: if extend {
                self.buffer.selections().primary().anchor
            } else {
                byte
            },
            head: byte,
        })
    }

    fn expand(&mut self, shrink: bool) -> Result<EditOutcome, EditError> {
        let current = self.buffer.selections().primary();
        let Some((selection, trace)) =
            Expansion::step(&self.preview(), current, self.expansion, shrink)
        else {
            return Ok(EditOutcome::Unchanged);
        };
        let outcome = self
            .buffer
            .set_selections(self.buffer.revision(), &[selection], 0)?;
        self.expansion = trace;
        Ok(outcome)
    }

    fn apply_operation(
        &mut self,
        operation: Operation,
        before: Option<&PreviewText>,
        guard: impl FnOnce(EditImpact) -> bool,
    ) -> Result<EditOutcome, EditError> {
        let analyzed = match &self.metadata.analysis {
            // Даже ResourceLimit с нулём цветовых спанов является точным
            // результатом анализа: не подменяем его лексическим fallback.
            Some(AnalysisSnapshot::Authoritative(snapshot)) => {
                Some((self.buffer.text(), &snapshot.analysis))
            }
            _ => before
                .and_then(|before| before.analysis().map(|analysis| (&*before.text, analysis))),
        };
        let Some(edit) = operation.plan(
            self.buffer.text(),
            self.buffer.selections().primary(),
            self.metadata.syntax_format,
            analyzed,
        ) else {
            return Ok(EditOutcome::Unchanged);
        };
        self.replace_tracked(edit.range, &edit.text, edit.selection, guard)
    }

    /// Отражаем только принятую байтовую замену. При отказе ядро/история/
    /// происхождение пар остаются неизменными.
    fn replace_tracked(
        &mut self,
        range: Range<usize>,
        text: &str,
        selection: Selection,
        guard: impl FnOnce(EditImpact) -> bool,
    ) -> Result<EditOutcome, EditError> {
        let outcome = apply_splice(&mut self.buffer, range.clone(), text, selection, guard)?;
        if outcome == EditOutcome::TextChanged {
            self.pairs.edited(range, text.len());
        }
        self.expansion = None;
        Ok(outcome)
    }

    fn insert(
        &mut self,
        value: &str,
        guard: impl FnOnce(EditImpact) -> bool,
    ) -> Result<EditOutcome, EditError> {
        let value = normalize_input(value, self.buffer.text_limit_bytes())?;
        let range = self.buffer.selections().primary().range();
        let selection = Selection::caret(range.start + value.len());
        self.replace_tracked(range, &value, selection, guard)
    }

    fn paste_primary_at(
        &mut self,
        source: Selection,
        target: usize,
        text: &str,
        guard: impl FnOnce(EditImpact) -> bool,
    ) -> Result<EditOutcome, EditError> {
        if self.buffer.selections().primary() != source {
            return Err(EditError::StaleRevision);
        }
        let current = self.buffer.text();
        if !current.is_char_boundary(target)
            || !GraphemeCursor::new(target, current.len(), true)
                .is_boundary(current, 0)
                .unwrap_or(false)
        {
            return Err(EditError::InvalidBoundary);
        }
        let value = normalize_input(text, self.buffer.text_limit_bytes())?;
        if value.is_empty() {
            return Ok(EditOutcome::Unchanged);
        }
        // PRIMARY вставляется в точку щелчка, а не заменяет выделенный
        // фрагмент. Одна замена запоминает прежний диапазон для Undo.
        let outcome = self.replace_tracked(
            target..target,
            &value,
            Selection::caret(target + value.len()),
            guard,
        )?;
        self.pairs.clear();
        Ok(outcome)
    }

    fn delete_surrounding(
        &mut self,
        revision: Revision,
        source: Selection,
        before_chars: usize,
        after_chars: usize,
        guard: impl FnOnce(EditImpact) -> bool,
    ) -> Result<EditOutcome, EditError> {
        if self.buffer.selections().primary() != source {
            return Err(EditError::StaleRevision);
        }
        let range = source.range();
        let text = self.buffer.text();
        // Протокол IME задаёт число скаляров Unicode, не число графем
        // и не байты UTF-8. Не удаляем лишние символы при большом счётчике.
        let start = text[..range.start]
            .char_indices()
            .rev()
            .take(before_chars)
            .last()
            .map_or(range.start, |(byte, _)| byte);
        let end = text[range.end..]
            .char_indices()
            .take(after_chars)
            .last()
            .map_or(range.end, |(byte, ch)| range.end + byte + ch.len_utf8());
        if start == range.start && end == range.end {
            return Ok(EditOutcome::Unchanged);
        }
        let shift = range.start - start;
        let selection = Selection {
            anchor: source.anchor - shift,
            head: source.head - shift,
        };
        // Не копируем и не удаляем само выделение. При непустом
        // промежутке две непересекающиеся замены входят в одну транзакцию.
        let left = start..range.start;
        let right = range.end..end;
        let outer = start..end;
        let outcome = if range.is_empty() || left.is_empty() || right.is_empty() {
            let removed = if range.is_empty() {
                outer
            } else if left.is_empty() {
                right
            } else {
                left
            };
            self.replace_tracked(removed, "", selection, guard)?
        } else {
            self.buffer.apply_guarded(
                revision,
                &[
                    Replacement {
                        range: left,
                        text: "",
                    },
                    Replacement {
                        range: right,
                        text: "",
                    },
                ],
                &[selection],
                0,
                guard,
            )?
        };
        self.pairs.clear();
        self.expansion = None;
        Ok(outcome)
    }

    fn type_text(
        &mut self,
        value: String,
        guard: impl FnOnce(EditImpact) -> bool,
    ) -> Result<EditOutcome, EditError> {
        let format = self.metadata.syntax_format;
        if !pairs::trigger(&value, format) {
            return self.insert(&value, guard);
        }
        // Только односимвольный триггер может потребить provenance при
        // overtype. Рабочая копия ограничена 64 парами, не размером текста.
        let mut next = self.pairs.clone();
        let typed = next.type_text(
            self.buffer.text(),
            self.buffer.selections().primary(),
            value,
            format,
            self.analysis()
                .map(|analysis| (self.buffer.text(), analysis)),
        );
        let edit = typed.edit;
        let outcome = apply_splice(
            &mut self.buffer,
            edit.range.clone(),
            &edit.text,
            edit.selection,
            guard,
        )?;
        if outcome == EditOutcome::TextChanged {
            next.edited(edit.range, edit.text.len());
            if let Some(generated) = typed.generated {
                next.register(generated);
            }
        }
        self.pairs = next;
        self.expansion = None;
        Ok(outcome)
    }

    fn delete(
        &mut self,
        backward: bool,
        guard: impl FnOnce(EditImpact) -> bool,
    ) -> Result<EditOutcome, EditError> {
        if backward
            && let Some(edit) = self.pairs.paired_backspace(
                self.buffer.text(),
                self.buffer.selections().primary(),
                self.metadata.syntax_format,
            )
        {
            return self.replace_tracked(edit.range, &edit.text, edit.selection, guard);
        }
        // Обычное удаление по графемам остаётся в ядре. Для текущей одной
        // каретки это одна замена: новый head — начало удалённого диапазона.
        let before = self.buffer.text().len();
        let outcome = self.buffer.dispatch_guarded(
            self.buffer.revision(),
            if backward {
                Command::Backspace
            } else {
                Command::Delete
            },
            guard,
        )?;
        if outcome == EditOutcome::TextChanged && !self.pairs.is_empty() {
            let start = self.buffer.selections().primary().head;
            let removed = before - self.buffer.text().len();
            self.pairs.edited(start..start + removed, 0);
        }
        if outcome != EditOutcome::Unchanged {
            self.expansion = None;
        }
        Ok(outcome)
    }

    fn delete_word(
        &mut self,
        backward: bool,
        guard: impl FnOnce(EditImpact) -> bool,
    ) -> Result<EditOutcome, EditError> {
        let current = self.buffer.selections().primary();
        let mut range = current.range();
        if range.is_empty() {
            let at = current.head;
            let index = self.buffer.line_at(at).expect("действительная каретка");
            let line = self.buffer.line_range(index).expect("строка существует");
            range = navigation::word_deletion(self.buffer.text(), line, at, backward);
        }
        if range.is_empty() {
            return Ok(EditOutcome::Unchanged);
        }
        let selection = Selection::caret(range.start);
        self.replace_tracked(range, "", selection, guard)
    }

    fn diagnostic(
        &mut self,
        direction: DiagnosticDirection,
    ) -> Result<Option<EditOutcome>, EditError> {
        let caret = self.displayed_caret();
        let Some(target) =
            diagnostic::target_byte(self.buffer.text(), self.analysis(), caret, direction)
        else {
            return Ok(None);
        };
        // Повтор единственной ошибки раскрывает её, но не уничтожает выборку.
        if target == caret {
            return Ok(Some(EditOutcome::Unchanged));
        }
        self.select(target, false).map(Some)
    }

    fn find_jump(&mut self, range: Range<usize>, select: bool) -> Result<EditOutcome, EditError> {
        self.buffer
            .text()
            .get(range.clone())
            .ok_or(EditError::InvalidBoundary)?;
        let outcome = self.set_selection(Selection {
            anchor: range.start,
            head: if select { range.end } else { range.start },
        })?;
        self.pairs.clear();
        self.folding.reveal_range(self.buffer.view(), range);
        Ok(outcome)
    }

    fn replace_range(
        &mut self,
        range: Range<usize>,
        text: &str,
        guard: impl FnOnce(EditImpact) -> bool,
    ) -> Result<EditOutcome, EditError> {
        self.buffer
            .text()
            .get(range.clone())
            .ok_or(EditError::InvalidBoundary)?;
        // План поиска уже описан в нормализованных байтах. Скрытая
        // нормализация изменила бы рассчитанную позицию следующего совпадения.
        if text.len() > self.buffer.text_limit_bytes() {
            return Err(EditError::FileTooLarge);
        }
        let selection = Selection::caret(range.start + text.len());
        let outcome = self.replace_tracked(range, text, selection, guard)?;
        self.pairs.clear();
        Ok(outcome)
    }

    fn drop_selection(
        &mut self,
        revision: Revision,
        source: Selection,
        target: usize,
        copy: bool,
        guard: impl FnOnce(EditImpact) -> bool,
    ) -> Result<EditOutcome, EditError> {
        // Выделение может измениться без новой ревизии текста. Одного
        // совпадения байтовых границ недостаточно: проверяем и направление.
        if self.buffer.selections().ranges() != [source] {
            return Err(EditError::StaleRevision);
        }
        let range = source.range();
        let Some(selection) =
            destination_selection(self.buffer.text(), range.clone(), target, copy)?
        else {
            return Ok(EditOutcome::Unchanged);
        };
        // Не собираем замену с нетронутым текстом между исходником и целью.
        // Копируем только перемещаемый фрагмент, затем фиксируем одну транзакцию.
        let payload = self.buffer.text()[range.clone()].to_owned();
        let insert = Replacement {
            range: target..target,
            text: &payload,
        };
        let outcome = if copy {
            self.buffer
                .apply_guarded(revision, &[insert], &[selection], 0, guard)?
        } else {
            let before = target < range.start;
            let remove = Replacement { range, text: "" };
            let edits = if before {
                [insert, remove]
            } else {
                [remove, insert]
            };
            self.buffer
                .apply_guarded(revision, &edits, &[selection], 0, guard)?
        };
        if outcome != EditOutcome::Unchanged {
            self.pairs.clear();
            self.expansion = None;
        }
        Ok(outcome)
    }

    fn move_vertical(
        &mut self,
        rows: i32,
        extend: bool,
        exact: Option<(Selection, usize)>,
    ) -> Result<EditOutcome, EditError> {
        let selection = self.buffer.selections().primary();
        if exact.is_some_and(|(source, _)| source != selection) {
            return Err(EditError::StaleRevision);
        }
        if (rows == 0 && exact.is_none()) || rows.unsigned_abs() as usize > MAX_EDITOR_LINES {
            return Err(EditError::InvalidBoundary);
        }
        let text = self.buffer.text();
        let at = selection.head;
        let index = self.buffer.line_at(at).expect("действительная каретка");
        let line = self.buffer.line_range(index).expect("строка существует");
        let requested = index as i32 + rows;
        let target = usize::try_from(requested)
            .ok()
            .and_then(|index| self.buffer.line_range(index));
        let target = match target {
            Some(target) => target,
            None if requested < 0 => 0..0,
            None => text.len()..text.len(),
        };
        let column = self
            .preferred_column
            .unwrap_or_else(|| text[line.start..at.min(line.end)].graphemes(true).count());
        let destination = if let Some((_, byte)) = exact {
            if !(target.start..=target.end).contains(&byte)
                || !text.is_char_boundary(byte)
                || !GraphemeCursor::new(byte, text.len(), true)
                    .is_boundary(text, 0)
                    .unwrap_or(false)
            {
                return Err(EditError::InvalidBoundary);
            }
            byte
        } else {
            text[target.clone()]
                .grapheme_indices(true)
                .nth(column)
                .map_or(target.end, |(byte, _)| target.start + byte)
        };
        let outcome = self.select(destination, extend)?;
        self.preferred_column = Some(column);
        Ok(outcome)
    }

    fn line_column(&self) -> (usize, usize) {
        let head = self.displayed_caret();
        let line = self
            .buffer
            .line_at(head)
            .expect("положение каретки проверено движком");
        let range = self
            .buffer
            .line_range(line)
            .expect("каретка внутри документа");
        (
            line + 1,
            self.buffer.text()[range.start..head.min(range.end)]
                .chars()
                .count()
                + 1,
        )
    }
}

fn apply_splice(
    buffer: &mut EditorBuffer,
    range: Range<usize>,
    text: &str,
    selection: Selection,
    guard: impl FnOnce(EditImpact) -> bool,
) -> Result<EditOutcome, EditError> {
    buffer.apply_guarded(
        buffer.revision(),
        &[Replacement { range, text }],
        &[selection],
        0,
        guard,
    )
}

impl EditState {
    pub(super) fn disk_snapshot_bytes(&self) -> usize {
        self.base.len()
            + self.written.as_ref().map_or(0, |draft| {
                if Arc::ptr_eq(&self.base, draft) {
                    0
                } else {
                    draft.len()
                }
            })
            + self.raw.as_ref().map_or(0, |raw| {
                if Arc::ptr_eq(&self.base, raw)
                    || self
                        .written
                        .as_ref()
                        .is_some_and(|draft| Arc::ptr_eq(raw, draft))
                {
                    0
                } else {
                    raw.len()
                }
            })
    }
}

impl Documents {
    pub(in crate::workspace) fn has_editor_buffer(&self, id: FileId) -> bool {
        self.states
            .get(&id)
            .is_some_and(|state| state.editor_buffer.is_some())
    }

    pub(in crate::workspace) fn buffer_files(&self) -> impl Iterator<Item = FileId> + '_ {
        self.states
            .iter()
            .filter_map(|(&id, state)| state.editor_buffer.is_some().then_some(id))
    }

    pub(in crate::workspace) fn buffer_preview(&self, id: FileId) -> Option<PreviewText> {
        Some(self.states.get(&id)?.editor_buffer.as_ref()?.preview())
    }

    pub(in crate::workspace) fn buffer_bytes(&self, id: FileId) -> Option<usize> {
        let state = self.states.get(&id)?;
        Some(
            (state.editor_buffer.as_ref()?.retained_bytes() + state.disk_snapshot_bytes())
                .max(state.full_limit.map_or(0, super::full_weight)),
        )
    }

    pub(in crate::workspace) fn sync_buffer_caret(&mut self, id: FileId, byte: usize) -> bool {
        if let Some(editor) = self
            .states
            .get_mut(&id)
            .and_then(|state| state.editor_buffer.as_mut())
        {
            editor.pairs.clear();
            editor.expansion = None;
            editor.preferred_column = None;
            let primary = editor.buffer.selections().primary();
            if primary.head != byte || primary.anchor != byte {
                let _ = editor.select(byte, false);
            }
            return editor.folding.reveal_offsets(editor.buffer.view(), [byte]);
        }
        false
    }

    pub(in crate::workspace) fn buffer_caret(&self, id: FileId) -> Option<(usize, usize)> {
        self.states
            .get(&id)?
            .editor_buffer
            .as_ref()
            .map(|editor| editor.line_column())
    }
}

// Общий механизм ввода; запись и хранение снимков по-прежнему раздельны.
enum EditorSlot {
    Text(super::EditState),
    Nbt(Box<crate::workspace::nbt::NbtEditSession>),
}

impl EditorSlot {
    fn has_writable_buffer(&self) -> bool {
        match self {
            Self::Text(state) => state.has_writable_buffer(),
            Self::Nbt(edit) => !edit.saving,
        }
    }

    fn disk_snapshot_bytes(&self) -> usize {
        match self {
            Self::Text(state) => state.disk_snapshot_bytes(),
            Self::Nbt(edit) => edit.extra_bytes(),
        }
    }

    fn full_weight(&self) -> Option<usize> {
        match self {
            Self::Text(state) => state.full_limit.map(super::full_weight),
            Self::Nbt(_) => None,
        }
    }

    fn editor(&self) -> Option<&BufferState> {
        match self {
            Self::Text(state) => state.editor_buffer.as_deref(),
            Self::Nbt(edit) => Some(&edit.editor),
        }
    }

    fn editor_mut(&mut self) -> Option<&mut BufferState> {
        match self {
            Self::Text(state) => state.editor_buffer.as_deref_mut(),
            Self::Nbt(edit) => Some(&mut edit.editor),
        }
    }

    fn editor_and_types(
        &mut self,
    ) -> Option<(
        &mut BufferState,
        Option<&mut crate::workspace::nbt::TypeHistory>,
    )> {
        match self {
            Self::Text(state) => Some((state.editor_buffer.as_deref_mut()?, None)),
            Self::Nbt(edit) => Some((&mut edit.editor, Some(&mut edit.types))),
        }
    }

    fn nbt_before(&self) -> Option<DocumentSnapshot> {
        match self {
            Self::Nbt(edit) if edit.analysis.is_some() || edit.paint.is_some() => {
                Some(edit.editor.buffer.view().clone())
            }
            _ => None,
        }
    }

    fn begin_revision(&mut self, now: Instant, nbt_before: Option<&DocumentSnapshot>) {
        match self {
            Self::Text(state) => state.begin_revision(now),
            Self::Nbt(edit) => edit.changed(now, nbt_before.map(DocumentSnapshot::text)),
        }
    }
}

impl Workspace {
    fn take_editor_slot(&mut self, id: FileId) -> Option<EditorSlot> {
        if let Some(state) = self.edits.states.remove(&id) {
            return Some(EditorSlot::Text(state));
        }
        if matches!(
            self.nbt_tab(id),
            Some(crate::workspace::NbtState::Editable(_))
        ) && let Some(crate::workspace::NbtState::Editable(edit)) = self.nbts.remove(&id)
        {
            return Some(EditorSlot::Nbt(edit));
        }
        None
    }

    fn put_editor_slot(&mut self, id: FileId, slot: EditorSlot) {
        match slot {
            EditorSlot::Text(state) => {
                self.edits.states.insert(id, state);
            }
            EditorSlot::Nbt(edit) => {
                self.nbts
                    .insert(id, crate::workspace::NbtState::Editable(edit));
            }
        }
    }

    fn editor_for(&self, id: FileId) -> Option<&BufferState> {
        self.nbt_edit(id)
            .map(|edit| &edit.editor)
            .or_else(|| self.edits.states.get(&id)?.editor_buffer.as_deref())
    }

    fn editor_for_mut(&mut self, id: FileId) -> Option<&mut BufferState> {
        if let Some(crate::workspace::NbtState::Editable(edit)) = self.nbts.get_mut(&id) {
            Some(&mut edit.editor)
        } else {
            self.edits.states.get_mut(&id)?.editor_buffer.as_deref_mut()
        }
    }

    pub(in crate::workspace) fn sync_nbt_buffer_caret(&mut self, id: FileId, byte: usize) -> bool {
        let Some(edit) = self.nbt_edit_mut(id) else {
            return false;
        };
        let editor = &mut edit.editor;
        if editor.select(byte, false).is_err() {
            return false;
        }
        editor.folding.reveal_offsets(editor.buffer.view(), [byte])
    }

    /// Не оставляем происхождение скобок после передачи ввода другой панели,
    /// вкладке или оконному/IME контексту.
    pub fn end_editor_typing(&mut self) {
        if let Some(editor) = self.active_file.and_then(|id| self.editor_for_mut(id)) {
            editor.pairs.clear();
            editor.preferred_column = None;
        }
    }

    pub fn editor_buffer_view(&self, id: FileId) -> Option<BufferView> {
        let editor = self.editor_for(id)?;
        Some(BufferView {
            revision: editor.buffer.revision(),
            primary: editor.buffer.selections().primary(),
            caret_count: editor.buffer.selections().ranges().len(),
            displayed_caret: editor.displayed_caret(),
        })
    }

    pub fn editor_folding(&self, id: FileId) -> Option<FoldView> {
        self.editor_for(id)?.folding.view().cloned()
    }

    pub fn toggle_editor_fold(
        &mut self,
        id: FileId,
        epoch: u64,
        generation: u64,
        revision: Revision,
        token: u64,
        region_id: usize,
    ) -> bool {
        if self.epoch != epoch
            || self.active_file != Some(id)
            || self.edit_generation(id) != generation
        {
            return false;
        }
        let Some(mut state) = self.take_editor_slot(id) else {
            return false;
        };
        let disk_bytes = state.disk_snapshot_bytes();
        let full_weight = state.full_weight().unwrap_or(0);
        let changed = (|| {
            let editor = state.editor_mut()?;
            if editor.buffer.revision() != revision {
                return None;
            }
            let (region, collapse) = editor.folding.prepare_toggle(revision, token, region_id)?;
            let range = region.range();
            let interior = |at| strict_fold_interior(&range, at);
            // Одиночная каретка переезжает, каноническое выделение — нет.
            if collapse && !editor.selection_remains_visible(interior) {
                return None;
            }
            let needs_move = collapse
                && (interior(editor.displayed_caret())
                    || interior(editor.buffer.selections().primary().head));
            let budget = (editor.retained_bytes() + disk_bytes + editor.folding.toggle_headroom())
                .max(full_weight);
            if collapse && !self.reserve_preview(id, budget) {
                return None;
            }
            if needs_move && editor.select(range.start, false).is_err() {
                return None;
            }
            if editor.folding.toggle(editor.buffer.view(), region_id) {
                editor.pairs.clear();
                editor.preferred_column = None;
                self.carets.insert(id, editor.line_column());
                Some(())
            } else {
                None
            }
        })()
        .is_some();
        self.put_editor_slot(id, state);
        changed
    }

    pub(crate) fn set_editor_fold_group(
        &mut self,
        owner: crate::presentation::EditorPopupOwner,
        token: u64,
        group: crate::domain::folding::FoldGroup,
        collapse: bool,
    ) -> bool {
        let id = owner.id;
        if !owner.matches_workspace(self) {
            return false;
        }
        let Some(mut slot) = self.take_editor_slot(id) else {
            return false;
        };
        let disk_bytes = slot.disk_snapshot_bytes();
        let full_weight = slot.full_weight().unwrap_or(0);
        let changed = (|| {
            let editor = slot.editor_mut()?;
            let plan = editor.folding.plan_group(
                owner.revision,
                token,
                group,
                editor.buffer.selections().primary().range(),
                collapse,
            )?;
            let moved = plan.hidden_by(editor.displayed_caret());
            if collapse && !editor.selection_remains_visible(|byte| plan.hidden_by(byte).is_some())
            {
                return None;
            }
            // Новая структура складок и её проекция публикуются вместе.
            let weight =
                (editor.retained_bytes() + disk_bytes + plan.reserve_bytes()).max(full_weight);
            if collapse && !self.reserve_preview(id, weight) {
                return None;
            }
            if collapse
                && let Some(byte) = moved
                && editor.select(byte, false).is_err()
            {
                return None;
            }
            if editor.folding.apply_group(editor.buffer.view(), plan) {
                editor.pairs.clear();
                editor.preferred_column = None;
                self.carets.insert(id, editor.line_column());
                Some(())
            } else {
                None
            }
        })()
        .is_some();
        self.put_editor_slot(id, slot);
        changed
    }

    pub(crate) fn editor_fold_group_changes(
        &self,
        owner: crate::presentation::EditorPopupOwner,
        token: u64,
        group: crate::domain::folding::FoldGroup,
        after_caret_move: bool,
        collapse: bool,
    ) -> bool {
        self.editor_for(owner.id).is_some_and(|editor| {
            editor.folding.group_changes(
                owner.revision,
                token,
                group,
                if after_caret_move {
                    0..0
                } else {
                    editor.buffer.selections().primary().range()
                },
                collapse,
                |range| {
                    after_caret_move
                        || editor
                            .selection_remains_visible(|byte| strict_fold_interior(&range, byte))
                },
            )
        })
    }

    pub(crate) fn editor_popup_can_collapse(&self, id: FileId, range: &Range<usize>) -> bool {
        self.editor_for(id).is_some_and(|editor| {
            editor.selection_remains_visible(|byte| strict_fold_interior(range, byte))
        })
    }

    pub(crate) fn editor_popup_selected_text(&self, id: FileId) -> Option<&str> {
        let editor = self.editor_for(id)?;
        let range = editor.buffer.selections().primary().range();
        editor
            .buffer
            .text()
            .get(range)
            .filter(|text| !text.is_empty())
    }

    pub(crate) fn expand_editor_fold(
        &mut self,
        id: FileId,
        epoch: u64,
        generation: u64,
        revision: Revision,
        range: Range<usize>,
    ) -> bool {
        if self.epoch != epoch
            || self.active_file != Some(id)
            || self.edit_generation(id) != generation
        {
            return false;
        }
        let Some(mut state) = self.take_editor_slot(id) else {
            return false;
        };
        let changed = (|| {
            let editor = state.editor_mut()?;
            if editor.buffer.revision() != revision {
                return None;
            }
            if editor.folding.expand(editor.buffer.view(), range) {
                Some(())
            } else {
                None
            }
        })()
        .is_some();
        self.put_editor_slot(id, state);
        changed
    }

    pub fn apply_editor_batch(&mut self, input: EditorBatch, now: Instant) -> EditorFeedback {
        if self.active_file != Some(input.id) {
            return EditorFeedback::default();
        }
        self.apply_editor_batch_inner(input, now)
    }

    /// Отдельный вход формы: только замена одного скаляра в известном
    /// документе текущей сборки. Обычный ввод по-прежнему требует активную вкладку.
    pub(crate) fn apply_configuration_scalar(
        &mut self,
        input: EditorBatch,
        now: Instant,
    ) -> EditorFeedback {
        let Some(source) = self.file(input.id).and_then(|meta| meta.source.as_ref()) else {
            return EditorFeedback::default();
        };
        let Some(kind) = crate::configuration::ConfigurationFile::for_path(source.relative_path())
        else {
            return EditorFeedback::default();
        };
        if !self.open_files.contains(&input.id)
            || self.active_root != Some(source.root_id())
            || self.configuration_files(source.root_id())[kind as usize] != Some(input.id)
            || !self.can_edit(input.id)
            || !matches!(
                input.commands.as_slice(),
                [EditorInput::EndTyping, EditorInput::ReplaceRange { .. }]
            )
        {
            return EditorFeedback::default();
        }
        self.apply_editor_batch_inner(input, now)
    }

    fn apply_editor_batch_inner(&mut self, input: EditorBatch, now: Instant) -> EditorFeedback {
        let mut feedback = EditorFeedback::default();
        if self.epoch != input.epoch
            || self.edit_generation(input.id) != input.generation
            || input.commands.len() > MAX_COMMANDS
        {
            return feedback;
        }
        if !EditorInput::valid_surrounding_batch(&input.commands) {
            feedback.error = Some(EditError::StaleRevision);
            return feedback;
        }
        // Hit-test при отпускании принадлежит отдельному жесту. Не
        // применяем соседний ввод, если UI прислал неоднозначный пакет.
        if input.commands.len() != 1
            && input.commands.iter().any(|command| {
                matches!(
                    command,
                    EditorInput::DropSelection { .. }
                        | EditorInput::OpenCommentLink { .. }
                        | EditorInput::PastePrimaryAt { .. }
                )
            })
        {
            feedback.error = Some(EditError::StaleRevision);
            return feedback;
        }
        // Забираем ровно состояние текущего файла: reserve может вытеснить
        // другие чистые вкладки, но проверяется до изменения текста/undo.
        let Some(mut state) = self.take_editor_slot(input.id) else {
            return feedback;
        };
        let editable = state.has_writable_buffer();
        if !editable && !input.commands.iter().all(EditorInput::permitted_read_only) {
            // Отказ всему пакету: до проверки разрешений не передаём ни
            // выделение, ни буфер обмена, ни любую возможную правку текста.
            self.put_editor_slot(input.id, state);
            return feedback;
        }
        let disk_bytes = state.disk_snapshot_bytes();
        let full_weight = state.full_weight();
        let nbt_before = editable.then(|| state.nbt_before()).flatten();
        let mut text_changed = false;
        let mut types_changed = false;
        if state
            .editor()
            .is_some_and(|editor| editor.buffer.revision() != input.revision)
        {
            feedback.error = Some(EditError::StaleRevision);
        }
        if let Some((editor, mut types)) = state.editor_and_types()
            && editor.buffer.revision() == input.revision
        {
            // Прежний снимок нужен на пакет только для переноса реальных
            // цветовых диапазонов. Например, при ResourceLimit их может
            // вообще не быть; тогда не вынуждаем ядро копировать документ.
            let markdown_before =
                (editable && editor.metadata.markdown.is_some()).then(|| editor.preview());
            let before =
                (editable
                    && (editor.metadata.configuration.is_some()
                        || editor
                            .metadata
                            .indent_guides
                            .as_ref()
                            .is_some_and(|guides| guides.has_rows())
                        || editor.metadata.analysis.as_ref().is_some_and(
                            |snapshot| match snapshot {
                                AnalysisSnapshot::Authoritative(snapshot)
                                | AnalysisSnapshot::Projected(snapshot) => {
                                    snapshot.analysis.has_highlight_spans()
                                        || !snapshot.analysis.sticky_scopes().scopes().is_empty()
                                }
                            },
                        )))
                .then(|| editor.preview());
            let initial_type_bytes = types.as_ref().map_or(0, |types| types.bytes());
            for event in input.commands {
                let history_state = editor.buffer.history_state();
                let history_command = matches!(event, EditorInput::Undo | EditorInput::Redo);
                let choices_bytes = types.as_ref().map_or(0, |types| {
                    let count = types.current(&editor.buffer).len();
                    types.bytes().saturating_sub(initial_type_bytes)
                        + if count != 0 && !history_command {
                            crate::workspace::nbt::TypeHistory::additional_bytes(count)
                        } else {
                            0
                        }
                });
                let displayed_before = editor.displayed_caret();
                let revision = editor.buffer.revision();
                let vertical = matches!(event, EditorInput::MoveVertical { .. });
                let mut clipboard_on_change = None;
                let mut max_columns = 0;
                let metadata_bytes =
                    editor.metadata.bytes() + editor.pairs.heap_bytes() + editor.folding.bytes();
                let guard = |impact: crate::domain::editor_engine::EditImpact| {
                    max_columns = impact.max_edited_line_columns;
                    let bytes = full_weight.map_or(
                        impact.upper_retained_bytes + disk_bytes + choices_bytes + metadata_bytes,
                        |reserved| {
                            reserved.max(impact.after_retained_bytes + disk_bytes + metadata_bytes)
                        },
                    );
                    // 64MiB is the retained workspace budget; Full explicitly
                    // allows a bounded temporary COW edit while an older
                    // snapshot is still held by the drawing/save worker.
                    let temporary_ok = full_weight.is_none()
                        || impact.upper_retained_bytes + disk_bytes + metadata_bytes
                            <= 128 * 1024 * 1024;
                    impact.lines <= MAX_EDITOR_LINES
                        && max_columns <= MAX_EDITOR_LINE_COLUMNS
                        && temporary_ok
                        && self.reserve_preview(input.id, bytes)
                };
                let outcome = match event {
                    EditorInput::SetCaret { byte, extend } => {
                        // Hit-test измерен для отрисованной версии. После
                        // текстовой команды не переносим координату наугад:
                        // следующий ввод не должен попасть в другое место.
                        if input.revision != revision {
                            feedback.error = Some(EditError::StaleRevision);
                            break;
                        }
                        let outcome = editor.select(byte, extend);
                        if outcome.is_ok() {
                            editor.pairs.clear();
                        }
                        outcome
                    }
                    EditorInput::SetSelection { anchor, head } => {
                        if input.revision != revision {
                            feedback.error = Some(EditError::StaleRevision);
                            break;
                        }
                        let outcome = editor.set_selection(Selection { anchor, head });
                        if outcome.is_ok() {
                            editor.pairs.clear();
                        }
                        outcome
                    }
                    EditorInput::EndTyping => {
                        editor.pairs.clear();
                        editor.preferred_column = None;
                        continue;
                    }
                    EditorInput::ExpandSelection { shrink } => editor.expand(shrink),
                    EditorInput::Diagnostic(direction) => {
                        editor.diagnostic(direction).map(|outcome| {
                            if outcome.is_some() {
                                feedback.reveal_caret = true;
                                feedback.changed = true;
                            }
                            outcome.unwrap_or(EditOutcome::Unchanged)
                        })
                    }
                    EditorInput::FindJump { range, select } => {
                        if input.revision != revision {
                            feedback.error = Some(EditError::StaleRevision);
                            break;
                        }
                        let outcome = editor.find_jump(range, select);
                        if outcome.is_ok() {
                            feedback.reveal_caret = true;
                            feedback.changed = true;
                        }
                        outcome
                    }
                    EditorInput::ReplaceRange { range, text } => {
                        if input.revision != revision {
                            feedback.error = Some(EditError::StaleRevision);
                            break;
                        }
                        let outcome = editor.replace_range(range, &text, guard);
                        if outcome.is_ok() {
                            feedback.reveal_caret = true;
                            feedback.changed = true;
                        }
                        if outcome == Ok(EditOutcome::TextChanged) {
                            feedback.find_resume = Some(editor.buffer.selections().primary().head);
                        }
                        outcome
                    }
                    EditorInput::OpenCommentLink { range } => {
                        if let Some(AnalysisSnapshot::Authoritative(snapshot)) =
                            &editor.metadata.analysis
                            && snapshot.links.contains(&range)
                            && let Some(address) = editor
                                .buffer
                                .text()
                                .get(range)
                                .filter(|address| crate::domain::links::is_http_link(address))
                        {
                            feedback.link = Some(address.to_owned());
                        }
                        continue;
                    }
                    EditorInput::ToggleMarkdownTask { at, expected } => {
                        if input.revision != revision {
                            feedback.error = Some(EditError::StaleRevision);
                            break;
                        }
                        let document = editor.preview();
                        let index = document.line_index(at.min(document.text.len()));
                        let range = document.line_range(index);
                        if document
                            .markdown()
                            .and_then(|md| md.task(index, &document.text[range.clone()]))
                            != Some((at.saturating_sub(range.start), expected))
                            || at < range.start
                        {
                            Err(EditError::StaleRevision)
                        } else {
                            let selection = editor.buffer.selections().primary();
                            editor.replace_tracked(
                                at..at + 1,
                                if expected == ' ' { "x" } else { " " },
                                selection,
                                guard,
                            )
                        }
                    }
                    EditorInput::DropSelection {
                        source,
                        target,
                        copy,
                    } => editor.drop_selection(input.revision, source, target, copy, guard),
                    EditorInput::PublishSelection => {
                        let range = editor.buffer.selections().primary().range();
                        if !range.is_empty() && range.len() <= super::MAX_EDIT_BYTES {
                            feedback.primary = Some(editor.buffer.text()[range].to_owned());
                        }
                        continue;
                    }
                    EditorInput::Move { direction, extend } => {
                        let head = move_caret(&editor.buffer, direction, extend);
                        editor.select(head, extend)
                    }
                    EditorInput::MoveVertical {
                        rows,
                        page_scroll,
                        extend,
                        exact,
                    } => {
                        if exact.is_some() && input.revision != revision {
                            feedback.error = Some(EditError::StaleRevision);
                            break;
                        }
                        let outcome = editor.move_vertical(rows, extend, exact);
                        if page_scroll && outcome.is_ok() {
                            feedback.scroll_by(rows);
                        }
                        outcome
                    }
                    EditorInput::ScrollRows(rows @ (-1 | 1)) => {
                        feedback.scroll_by(rows);
                        continue;
                    }
                    EditorInput::ScrollRows(_) => Err(EditError::InvalidBoundary),
                    EditorInput::SelectAll => {
                        let end = editor.buffer.text().len();
                        editor.set_selection(Selection {
                            anchor: 0,
                            head: end,
                        })
                    }
                    EditorInput::Copy => {
                        if let Some(value) = editor_commands::copy_text(
                            editor.buffer.text(),
                            editor.buffer.selections().primary(),
                        ) {
                            feedback.clipboard = Some(value);
                        }
                        continue;
                    }
                    EditorInput::Cut | EditorInput::Operation(Operation::Cut) => {
                        clipboard_on_change = editor_commands::copy_text(
                            editor.buffer.text(),
                            editor.buffer.selections().primary(),
                        );
                        editor.apply_operation(Operation::Cut, before.as_ref(), guard)
                    }
                    EditorInput::Operation(operation) => {
                        editor.apply_operation(operation, before.as_ref(), guard)
                    }
                    EditorInput::DeleteSurrounding {
                        source,
                        before_chars,
                        after_chars,
                    } => {
                        if input.revision != revision {
                            feedback.error = Some(EditError::StaleRevision);
                            break;
                        }
                        let outcome = editor.delete_surrounding(
                            revision,
                            source,
                            before_chars,
                            after_chars,
                            guard,
                        );
                        feedback.surrounding_applied = outcome.is_ok();
                        outcome
                    }
                    EditorInput::PastePrimaryAt {
                        source,
                        target,
                        text,
                    } => editor.paste_primary_at(source, target, &text, guard),
                    EditorInput::ImeCommit(value) if matches!(value.as_str(), "\n" | "\r") => {
                        // Такой протокольный Commit не заменяет обычное событие Enter.
                        continue;
                    }
                    EditorInput::Insert(value) | EditorInput::ImeCommit(value) => {
                        if value.is_empty() {
                            continue;
                        }
                        editor.insert(&value, guard)
                    }
                    EditorInput::Type(value) => {
                        if value.is_empty() {
                            continue;
                        }
                        editor.type_text(value, guard)
                    }
                    EditorInput::Backspace => editor.delete(true, guard),
                    EditorInput::Delete => editor.delete(false, guard),
                    EditorInput::DeleteWord { backward } => editor.delete_word(backward, guard),
                    EditorInput::Undo | EditorInput::Redo => {
                        let outcome = editor.buffer.dispatch_guarded(
                            revision,
                            if matches!(event, EditorInput::Undo) {
                                Command::Undo
                            } else {
                                Command::Redo
                            },
                            guard,
                        );
                        if outcome.is_ok() {
                            editor.pairs.clear();
                            if outcome != Ok(EditOutcome::Unchanged) {
                                editor.expansion = None;
                            }
                        }
                        outcome
                    }
                };
                if outcome == Ok(EditOutcome::TextChanged) {
                    editor.folding.changed(&editor.buffer, revision);
                    if let Some(types) = types.as_deref_mut()
                        && !history_command
                    {
                        types.edited(history_state, revision, &editor.buffer);
                        types.prune(&editor.buffer);
                    }
                }
                if outcome.is_ok() {
                    let displayed = editor.displayed_caret();
                    let endpoints = editor
                        .buffer
                        .selections()
                        .ranges()
                        .iter()
                        .flat_map(|selection| [selection.anchor, selection.head])
                        .chain(std::iter::once(displayed));
                    if editor
                        .folding
                        .reveal_offsets(editor.buffer.view(), endpoints)
                    {
                        feedback.changed = true;
                        feedback.reveal_caret = true;
                    }
                    if !vertical {
                        editor.preferred_column = None;
                    }
                    editor.retain_pairs();
                    // Даже при прежнем диапазоне завершившийся структурный
                    // режим может визуально перенести каретку на его край.
                    feedback.changed |= displayed_before != editor.displayed_caret();
                }
                match outcome {
                    Ok(EditOutcome::Unchanged) => {}
                    Ok(EditOutcome::SelectionChanged) => feedback.changed = true,
                    Ok(EditOutcome::MetadataChanged) => {
                        feedback.changed = true;
                        types_changed = true;
                    }
                    Ok(EditOutcome::TextChanged) => {
                        feedback.changed = true;
                        text_changed = true;
                        // Старые диапазоны не прикладываем к новому документу.
                        // Worker вернёт анализ только для актуальной ревизии.
                        editor.metadata.max_line_columns =
                            editor.metadata.max_line_columns.max(max_columns);
                        editor.metadata.first_error = None;
                        editor.metadata.analysis = None;
                        editor.metadata.indent_guides = None;
                        editor.metadata.markdown = None;
                        if let Some(configuration) = &mut editor.metadata.configuration {
                            configuration.confirmed = false;
                        }
                        if let Some(value) = clipboard_on_change {
                            feedback.clipboard = Some(value);
                        }
                    }
                    Err(error) => {
                        feedback.error = Some(error);
                        // Не отправляем прочие команды пакета к неожиданному
                        // выделению/тексту после отказа.
                        break;
                    }
                }
            }
            if text_changed && let Some(before) = before {
                let current = editor.preview();
                let mut metadata = editor.metadata.clone();
                metadata.analysis = before.projected_analysis(&current.text);
                metadata.indent_guides = before.projected_guides(&current);
                metadata.configuration = before.projected_configuration(&current.text);
                if self.reserve_preview(
                    input.id,
                    editor.retained_with_metadata(&metadata) + disk_bytes,
                ) {
                    editor.metadata = metadata;
                }
            }
            if text_changed
                && let Some(previous) = markdown_before
                && let Some(md) = previous
                    .markdown()
                    .and_then(|md| md.edited_line(&previous.text, editor.buffer.text()))
            {
                let mut metadata = editor.metadata.clone();
                metadata.markdown = Some(std::sync::Arc::new(md));
                if self.reserve_preview(
                    input.id,
                    editor.retained_with_metadata(&metadata) + disk_bytes,
                ) {
                    editor.metadata = metadata;
                }
            }
            if feedback.scroll_rows != 0 {
                // Если после Page в том же пакете была принята правка,
                // скролл принадлежит конечному снимку, а не старой версии.
                feedback.scroll_revision = Some(editor.buffer.revision());
            }
            if feedback.changed {
                self.carets.insert(input.id, editor.line_column());
            }
        }
        if text_changed {
            state.begin_revision(now, nbt_before.as_ref());
            feedback.text_changed = true;
        } else if types_changed && let EditorSlot::Nbt(edit) = &mut state {
            edit.metadata_changed(now);
        }
        self.put_editor_slot(input.id, state);
        feedback
    }
}

/// CRLF сокращается максимум вдвое. Проверяем предел сначала для сырого
/// ввода, затем для точной нормализованной длины до выделения новой строки.
/// Дальнейшие ограничения итогового документа проверяет транзакция.
fn normalize_input(text: &str, limit: usize) -> Result<Cow<'_, str>, EditError> {
    let limit = limit.min(4 * 1024 * 1024);
    if text.len() > limit * 2 {
        return Err(EditError::FileTooLarge);
    }
    if !text.contains('\r') {
        return if text.len() <= limit {
            Ok(Cow::Borrowed(text))
        } else {
            Err(EditError::FileTooLarge)
        };
    }

    let crlf = text
        .as_bytes()
        .windows(2)
        .filter(|pair| *pair == b"\r\n")
        .count();
    let len = text.len() - crlf;
    if len > limit {
        return Err(EditError::FileTooLarge);
    }

    let mut normalized = String::with_capacity(len);
    let mut start = 0;
    for (offset, _) in text.match_indices('\r') {
        normalized.push_str(&text[start..offset]);
        normalized.push('\n');
        start = offset + 1 + usize::from(text.as_bytes().get(offset + 1) == Some(&b'\n'));
    }
    normalized.push_str(&text[start..]);
    Ok(Cow::Owned(normalized))
}

fn move_caret(buffer: &EditorBuffer, direction: EditorMove, extend: bool) -> usize {
    let selection = buffer.selections().primary();
    let range = selection.range();
    let at = selection.head;
    let text = buffer.text();
    match direction {
        EditorMove::DocumentStart => 0,
        EditorMove::DocumentEnd => text.len(),
        EditorMove::WordLeft | EditorMove::WordRight => {
            navigation::word_edge(text, at, matches!(direction, EditorMove::WordLeft))
        }
        EditorMove::Left | EditorMove::Right => {
            let left = matches!(direction, EditorMove::Left);
            if !extend && !range.is_empty() {
                return if left { range.start } else { range.end };
            }
            let mut cursor = GraphemeCursor::new(at, text.len(), true);
            if left {
                cursor.prev_boundary(text, 0).ok().flatten().unwrap_or(at)
            } else {
                cursor.next_boundary(text, 0).ok().flatten().unwrap_or(at)
            }
        }
        EditorMove::Home | EditorMove::End => {
            let index = buffer.line_at(at).expect("действительная каретка");
            let line = buffer.line_range(index).expect("строка существует");
            navigation::smart_line_edge(text, line, at, matches!(direction, EditorMove::Home))
        }
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;
    use crate::workspace::{LoadedDocument, SyntaxDiagnosticKind, SyntaxFormat};
    use std::{fmt::Write, path::Path};

    #[test]
    fn zero_spans_do_not_force_copy_on_edit_or_keep_stale_diagnostics() {
        let mut source = "# stays\n".to_owned();
        // Больше 16 384 цветовых токенов, но в пределах лимитов
        // редактирования по байтам, строкам и ширине каждой строки.
        for index in 0..12_000 {
            writeln!(source, "key_{index}: 42").unwrap();
        }
        let mut workspace = Workspace::demo();
        let id = FileId::PluginDescriptor;
        let document = LoadedDocument::new(source, Ok(None), Path::new("plugin.yml"));
        assert!(workspace.insert_loaded(id, document));

        let source_address = {
            let preview = workspace.document(id).unwrap();
            let analysis = preview.analysis().unwrap();
            assert!(!analysis.has_highlight_spans());
            assert!(
                analysis
                    .diagnostics()
                    .any(|diagnostic| diagnostic.kind == SyntaxDiagnosticKind::ResourceLimit)
            );
            preview.text.as_ptr()
        };
        let revision = workspace.editor_buffer_view(id).unwrap().revision;
        let unproven_comment = EditorBatch {
            id,
            epoch: workspace.epoch(),
            generation: workspace.edit_generation(id),
            revision,
            commands: vec![EditorInput::Operation(Operation::ToggleComment)],
        };
        let refused = workspace.apply_editor_batch(unproven_comment, Instant::now());
        assert!(!refused.changed && refused.error.is_none());
        assert_eq!(workspace.editor_buffer_view(id).unwrap().revision, revision);
        let input = EditorBatch {
            id,
            epoch: workspace.epoch(),
            generation: workspace.edit_generation(id),
            revision,
            commands: vec![
                EditorInput::SetCaret {
                    byte: "# stays\n".len(),
                    extend: false,
                },
                EditorInput::Move {
                    direction: EditorMove::Right,
                    extend: true,
                },
                EditorInput::Insert("x".into()),
            ],
        };
        let result = workspace.apply_editor_batch(input, Instant::now());
        assert!(result.changed && result.error.is_none());
        let preview = workspace.document(id).unwrap();
        assert!(preview.text.starts_with("# stays\nxey_0: 42"));
        // Замена одного байта не увеличивает ёмкость String. Если бы
        // удерживали старый снимок, Arc заставил бы создать другой буфер.
        assert_eq!(preview.text.as_ptr(), source_address);
        assert!(preview.analysis().is_none());
        assert!(preview.highlight_analysis().is_none());
        assert!(preview.first_error().is_none());
        assert_eq!(preview.syntax_format(), Some(SyntaxFormat::Yaml));
        assert_ne!(workspace.editor_buffer_view(id).unwrap().revision, revision);
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod command_tests;

#[cfg(all(test, any(target_os = "linux", windows)))]
mod pair_and_navigation_tests;

#[cfg(all(test, any(target_os = "linux", windows)))]
mod structure_tests;

#[cfg(all(test, any(target_os = "linux", windows)))]
mod drag_tests;

#[cfg(all(test, any(target_os = "linux", windows)))]
mod link_tests;

#[cfg(all(test, any(target_os = "linux", windows)))]
mod word_delete_tests;

#[cfg(all(test, any(target_os = "linux", windows)))]
mod vertical_tests;

#[cfg(all(test, any(target_os = "linux", windows)))]
mod readonly_tests;

#[cfg(all(test, any(target_os = "linux", windows)))]
mod long_row_tests;

#[cfg(all(test, any(target_os = "linux", windows)))]
mod primary_tests;

#[cfg(all(test, any(target_os = "linux", windows)))]
mod ime_surrounding_tests;
