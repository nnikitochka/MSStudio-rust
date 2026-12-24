//! Явно включаемый ввод использует тот же журнал и те же ограничения
//! рабочей области, но единственный текст хранит модель редактора.
use std::{borrow::Cow, sync::Arc, time::Instant};

use msstudio::editor_engine::{
    Command, EditError, EditImpact, EditOutcome, EditorBuffer, Replacement, Revision, Selection,
    TextLimit,
};
use unicode_segmentation::GraphemeCursor;

use super::{Documents, EditState, MAX_EDIT_BYTES, TextEncoding};
use crate::workspace::{
    AnalysisSnapshot, FileId, PreviewMetadata, PreviewText, SyntaxSnapshot, Workspace,
    editor_commands::{self, Operation},
    navigation,
};

const MAX_COMMANDS: usize = 4096;
const MAX_LINES: usize = 25_000;
// Опытный viewport пока раскладывает не более этого числа колонок.
// Файлы с более длинной строкой не переводим с обычного редактора.
const MAX_LINE_COLUMNS: usize = 8192;

pub(crate) struct ExperimentalDocument {
    pub revision: Revision,
    pub primary: Selection,
}

pub(crate) struct ExperimentalInput {
    pub id: FileId,
    pub epoch: u64,
    pub generation: u64,
    pub revision: Revision,
    pub commands: Vec<EditorInput>,
}

pub(crate) enum EditorInput {
    SetCaret { byte: usize, extend: bool },
    SetSelection { anchor: usize, head: usize },
    PublishSelection,
    Operation(Operation),
    Move { direction: EditorMove, extend: bool },
    Insert(String),
    Backspace,
    Delete,
    Undo,
    Redo,
    Copy,
    Cut,
    SelectAll,
}

#[derive(Clone, Copy)]
pub(crate) enum EditorMove {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up,
    Down,
    Home,
    End,
    DocumentStart,
    DocumentEnd,
}

#[derive(Default)]
pub(crate) struct ExperimentalFeedback {
    pub clipboard: Option<String>,
    pub primary: Option<String>,
    pub changed: bool,
    pub error: Option<EditError>,
}

pub(super) struct ExperimentalState {
    pub(super) buffer: EditorBuffer,
    pub(super) metadata: PreviewMetadata,
}

impl ExperimentalState {
    pub(super) fn new(preview: &PreviewText, limit: TextLimit) -> Option<Self> {
        if preview.max_line_columns() > MAX_LINE_COLUMNS {
            return None;
        }
        Some(Self {
            buffer: EditorBuffer::new(preview.text.to_string(), limit).ok()?,
            metadata: preview.metadata.clone(),
        })
    }

    fn preview(&self) -> PreviewText {
        PreviewText::experimental(self.buffer.view().clone(), self.metadata.clone())
    }

    pub(super) fn retained_bytes(&self) -> usize {
        self.buffer.retained_bytes() + self.metadata.bytes()
    }

    fn select(&mut self, byte: usize, extend: bool) -> Result<EditOutcome, EditError> {
        let selection = Selection {
            anchor: if extend {
                self.buffer.selections().primary().anchor
            } else {
                byte
            },
            head: byte,
        };
        self.buffer
            .set_selections(self.buffer.revision(), &[selection], 0)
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
        self.buffer.apply_guarded(
            self.buffer.revision(),
            &[Replacement {
                range: edit.range,
                text: &edit.text,
            }],
            &[edit.selection],
            0,
            guard,
        )
    }

    fn line_column(&self) -> (usize, usize) {
        let head = self.buffer.selections().primary().head;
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
    }
}

impl Documents {
    pub(in crate::workspace) fn has_experiment(&self, id: FileId) -> bool {
        self.states
            .get(&id)
            .is_some_and(|state| state.experimental.is_some())
    }

    pub(in crate::workspace) fn experimental_files(&self) -> impl Iterator<Item = FileId> + '_ {
        self.states
            .iter()
            .filter_map(|(&id, state)| state.experimental.is_some().then_some(id))
    }

    pub(in crate::workspace) fn experimental_preview(&self, id: FileId) -> Option<PreviewText> {
        Some(self.states.get(&id)?.experimental.as_ref()?.preview())
    }

    pub(in crate::workspace) fn experimental_bytes(&self, id: FileId) -> Option<usize> {
        let state = self.states.get(&id)?;
        Some(state.experimental.as_ref()?.retained_bytes() + state.disk_snapshot_bytes())
    }

    pub(in crate::workspace) fn sync_experimental_caret(&mut self, id: FileId, byte: usize) {
        if let Some(editor) = self
            .states
            .get_mut(&id)
            .and_then(|state| state.experimental.as_mut())
            && editor.buffer.selections().primary().head != byte
        {
            let _ = editor.select(byte, false);
        }
    }
}

impl Workspace {
    pub(crate) fn experimental_document(&self, id: FileId) -> Option<ExperimentalDocument> {
        let editor = self.edits.states.get(&id)?.experimental.as_ref()?;
        Some(ExperimentalDocument {
            revision: editor.buffer.revision(),
            primary: editor.buffer.selections().primary(),
        })
    }

    pub(in crate::workspace) fn enable_resident_experiments(&mut self) {
        // Worker восстановления мог загрузить активный файл до передачи
        // флага процесса новой рабочей области.
        let ids: Vec<_> = self.previews.keys().copied().collect();
        for id in ids {
            let (Some(state), Some(preview)) = (self.edits.states.get(&id), self.previews.get(&id))
            else {
                continue;
            };
            if !state.editable() || preview.pathological_editor_size() {
                continue;
            }
            let limit = match state.encoding {
                TextEncoding::Lf { bom } => TextLimit::new(MAX_EDIT_BYTES, false, bom),
                TextEncoding::Crlf { bom } => TextLimit::new(MAX_EDIT_BYTES, true, bom),
                TextEncoding::Mixed => continue,
            };
            let Some(candidate) = ExperimentalState::new(preview, limit) else {
                continue;
            };
            let needed = candidate.retained_bytes() + state.disk_snapshot_bytes();
            if !self.reserve_preview(id, needed) {
                continue;
            }
            let state = self
                .edits
                .states
                .get_mut(&id)
                .expect("кандидат не вытесняется");
            state.raw = None;
            state.experimental = Some(Box::new(candidate));
            self.previews.remove(&id);
        }
        if let Some(active) = self.active_file {
            let (line, column) = self.caret(active);
            self.set_caret(active, line, column);
        }
    }

    pub(crate) fn apply_experimental_input(
        &mut self,
        input: ExperimentalInput,
        now: Instant,
    ) -> ExperimentalFeedback {
        let mut feedback = ExperimentalFeedback::default();
        if self.epoch != input.epoch
            || self.active_file != Some(input.id)
            || self.edit_generation(input.id) != input.generation
            || input.commands.len() > MAX_COMMANDS
        {
            return feedback;
        }
        // Забираем ровно состояние текущего файла: reserve может вытеснить
        // другие чистые вкладки, но проверяется до изменения текста/undo.
        let Some(mut state) = self.edits.states.remove(&input.id) else {
            return feedback;
        };
        let editable = state.editable();
        let disk_bytes = state.disk_snapshot_bytes();
        let mut text_changed = false;
        if state
            .experimental
            .as_ref()
            .is_some_and(|editor| editor.buffer.revision() != input.revision)
        {
            feedback.error = Some(EditError::StaleRevision);
        }
        if let Some(editor) = state.experimental.as_mut()
            && editable
            && editor.buffer.revision() == input.revision
        {
            // Прежний снимок нужен на пакет только для переноса реальных
            // цветовых диапазонов. Например, при ResourceLimit их может
            // вообще не быть; тогда не вынуждаем ядро копировать документ.
            let before = editor
                .metadata
                .analysis
                .as_ref()
                .filter(|snapshot| match snapshot {
                    AnalysisSnapshot::Authoritative(snapshot)
                    | AnalysisSnapshot::Projected(snapshot) => {
                        snapshot.analysis.has_highlight_spans()
                    }
                })
                .map(|_| editor.preview());
            for event in input.commands {
                let revision = editor.buffer.revision();
                let mut clipboard_on_change = None;
                let mut max_columns = 0;
                let command_for_input = |event| match event {
                    EditorInput::Backspace => Command::Backspace,
                    EditorInput::Delete => Command::Delete,
                    EditorInput::Undo => Command::Undo,
                    EditorInput::Redo => Command::Redo,
                    _ => unreachable!("не текстовая команда"),
                };
                let metadata_bytes = editor.metadata.bytes();
                let guard = |impact: msstudio::editor_engine::EditImpact| {
                    max_columns = impact.max_edited_line_columns;
                    impact.lines <= MAX_LINES
                        && max_columns <= MAX_LINE_COLUMNS
                        && self.reserve_preview(
                            input.id,
                            impact.upper_retained_bytes + disk_bytes + metadata_bytes,
                        )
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
                        editor.select(byte, extend)
                    }
                    EditorInput::SetSelection { anchor, head } => {
                        if input.revision != revision {
                            feedback.error = Some(EditError::StaleRevision);
                            break;
                        }
                        editor
                            .buffer
                            .set_selections(revision, &[Selection { anchor, head }], 0)
                    }
                    EditorInput::PublishSelection => {
                        let range = editor.buffer.selections().primary().range();
                        if !range.is_empty() {
                            feedback.primary = Some(editor.buffer.text()[range].to_owned());
                        }
                        continue;
                    }
                    EditorInput::Move { direction, extend } => {
                        let head = move_caret(&editor.buffer, direction, extend);
                        editor.select(head, extend)
                    }
                    EditorInput::SelectAll => {
                        let end = editor.buffer.text().len();
                        editor.buffer.set_selections(
                            revision,
                            &[Selection {
                                anchor: 0,
                                head: end,
                            }],
                            0,
                        )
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
                    EditorInput::Insert(value) => {
                        if value.is_empty() {
                            continue;
                        }
                        normalize_input(&value).and_then(|value| {
                            editor
                                .buffer
                                .dispatch_guarded(revision, Command::Insert(&value), guard)
                        })
                    }
                    other => {
                        editor
                            .buffer
                            .dispatch_guarded(revision, command_for_input(other), guard)
                    }
                };
                match outcome {
                    Ok(EditOutcome::Unchanged) => {}
                    Ok(EditOutcome::SelectionChanged) => feedback.changed = true,
                    Ok(EditOutcome::TextChanged) => {
                        feedback.changed = true;
                        text_changed = true;
                        // Старые диапазоны не прикладываем к новому документу.
                        // Worker вернёт анализ только для актуальной ревизии.
                        editor.metadata.max_line_columns =
                            editor.metadata.max_line_columns.max(max_columns);
                        editor.metadata.first_error = None;
                        editor.metadata.analysis = None;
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
            if text_changed
                && let Some(before) = before
                && let Some(analysis) = before.highlight_analysis().and_then(|analysis| {
                    analysis.project_highlights(&before.text, editor.buffer.text())
                })
            {
                let snapshot = SyntaxSnapshot::new(analysis, editor.buffer.text(), false);
                let mut metadata = editor.metadata.clone();
                metadata.analysis = Some(AnalysisSnapshot::Projected(snapshot));
                if self.reserve_preview(
                    input.id,
                    editor.buffer.retained_bytes() + disk_bytes + metadata.bytes(),
                ) {
                    editor.metadata = metadata;
                }
            }
            if feedback.changed {
                self.carets.insert(input.id, editor.line_column());
            }
        }
        if text_changed {
            state.begin_revision(now);
        }
        self.edits.states.insert(input.id, state);
        feedback
    }
}

/// CRLF сокращается максимум вдвое. Проверяем предел сначала для сырого
/// ввода, затем для точной нормализованной длины до выделения новой строки.
/// Дальнейшие ограничения итогового документа проверяет транзакция.
fn normalize_input(text: &str) -> Result<Cow<'_, str>, EditError> {
    if text.len() > MAX_EDIT_BYTES * 2 {
        return Err(EditError::FileTooLarge);
    }
    if !text.contains('\r') {
        return if text.len() <= MAX_EDIT_BYTES {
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
    if len > MAX_EDIT_BYTES {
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
        direction => {
            let index = buffer.line_at(at).expect("действительная каретка");
            let line = buffer.line_range(index).expect("строка существует");
            match direction {
                EditorMove::Home | EditorMove::End => navigation::smart_line_edge(
                    text,
                    line,
                    at,
                    matches!(direction, EditorMove::Home),
                ),
                EditorMove::Up | EditorMove::Down => {
                    let neighbor = if matches!(direction, EditorMove::Up) {
                        index.checked_sub(1)
                    } else {
                        Some(index + 1)
                    };
                    let Some(target) = neighbor.and_then(|i| buffer.line_range(i)) else {
                        return at;
                    };
                    let column = text[line.start..at.min(line.end)].chars().count();
                    text[target.clone()]
                        .char_indices()
                        .nth(column)
                        .map_or(target.end, |(pos, _)| target.start + pos)
                }
                _ => unreachable!("горизонтальное движение разобрано отдельно"),
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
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
        workspace.configure_experimental_editor(true);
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
        let revision = workspace.experimental_document(id).unwrap().revision;
        let unproven_comment = ExperimentalInput {
            id,
            epoch: workspace.epoch(),
            generation: workspace.edit_generation(id),
            revision,
            commands: vec![EditorInput::Operation(Operation::ToggleComment)],
        };
        let refused = workspace.apply_experimental_input(unproven_comment, Instant::now());
        assert!(!refused.changed && refused.error.is_none());
        assert_eq!(
            workspace.experimental_document(id).unwrap().revision,
            revision
        );
        let input = ExperimentalInput {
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
        let result = workspace.apply_experimental_input(input, Instant::now());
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
        assert_ne!(
            workspace.experimental_document(id).unwrap().revision,
            revision
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod command_tests;
