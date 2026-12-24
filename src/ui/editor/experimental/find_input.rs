//! Переход/замена из общего Find принадлежат конкретной ревизии,
//! а не координатам или рабочей копии текстового виджета.

use crate::{
    localization::Key,
    presentation::{EditorDocument, EditorInput, ExperimentalInput},
};

use super::super::find::EditorFind;

pub(in crate::ui::editor) fn merge(
    active: &EditorDocument,
    find: EditorFind,
    body: Option<Result<ExperimentalInput, Key>>,
) -> Option<Result<ExperimentalInput, Key>> {
    if find.rejected {
        return Some(Err(Key::EditorDocumentLimit));
    }
    let publish = find.select_jump && find.edit.is_none();
    let command = if let Some(edit) = find.edit {
        Some(EditorInput::ReplaceRange {
            range: edit.range,
            text: edit.text,
        })
    } else {
        find.jump.map(|range| EditorInput::FindJump {
            range,
            select: find.select_jump,
        })
    };
    let Some(command) = command else {
        return body;
    };
    // Панель поиска и редактор могут оба получить события в одном
    // кадре. Не применяем ввод к другому месту на основе догадки
    // о порядке событий. Сбрасывать provenance безопасно.
    let mut input = match body {
        Some(Ok(input))
            if input
                .commands
                .iter()
                .all(|cmd| matches!(cmd, EditorInput::EndTyping)) =>
        {
            input
        }
        Some(Err(reason)) => return Some(Err(reason)),
        Some(Ok(_)) => return Some(Err(Key::EditorExperimentalInputInterrupted)),
        None => ExperimentalInput {
            id: active.id,
            epoch: active.epoch,
            generation: active.generation,
            revision: active.experimental.as_ref()?.revision,
            commands: Vec::new(),
        },
    };
    // Здесь могли быть только идемпотентные сбросы серии. Достаточно
    // одного, чтобы финальный пакет не переполнил лимит команд.
    input.commands.truncate(1);
    input.commands.push(command);
    if publish {
        input.commands.push(EditorInput::PublishSelection);
    }
    Some(Ok(input))
}
