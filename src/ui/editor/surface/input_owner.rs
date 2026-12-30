//! Владелец ввода между кадрами, фокус, предварительное извлечение событий и отмена композиции.

use crate::ui::keymap::{self, Bindings};
use msstudio::keymap::ActionId;

use super::{
    Action, Context, EditorBatch, EditorDocument, EditorInput, EditorModel, Event, FileId, Id,
    ImeEvent, Interaction, Key, MAX_PLATFORM_EVENTS, WindowAction, key_command, keyboard_event,
    markdown, metrics, publishes_keyboard_selection, vertical,
};

pub(in crate::ui) fn widget_id(epoch: u64, file: FileId, generation: u64) -> Id {
    Id::unique(("document-text-widget", epoch, file, generation))
}

pub(in crate::ui) fn release_inactive(
    data: &mut eframe::egui::util::IdTypeMap,
    active: Option<Id>,
) {
    let key = Id::unique("document-editor-interaction");
    if let Some(mut state) = data.get_temp::<Interaction>(key)
        && Some(state.owner) != active
    {
        state.cancel_composition();
        state.gesture.cancel();
        state.timer_reveal = None;
        state.text_drag = None;
        state.task_press = None;
        state.comment_link.cancel();
        state.vertical_goal = None;
        state.owned_last_frame = false;
        data.insert_temp(key, state);
    }
}

pub(in crate::ui::editor) fn release_inactive_in_context(ctx: &Context) {
    ctx.data_mut(|data| release_inactive(data, None));
}

pub(in crate::ui) fn release_widget(data: &mut eframe::egui::util::IdTypeMap, owner: Id) {
    crate::ui::editor::find::release(data, owner);
    crate::ui::editor::color_preview::release(data, owner);
    markdown::release(data, owner);
    crate::ui::editor::code_vision::release(data, owner);
    data.remove::<eframe::egui::scroll_area::State>(crate::ui::scroll::state_id(
        "editor-markdown-preview",
        owner,
    ));
    data.remove::<eframe::egui::scroll_area::State>(crate::ui::scroll::state_id(
        "editor-preview",
        owner,
    ));
}

/// Глобальные комбинации и другие панели уже могли удалить событие
/// переключения из пакета ввода. Не угадываем, какие клавиши после него
/// были адресованы новому файлу: прекращаем ввод на старом снимке.
pub(in crate::ui) fn loses_input_owner(
    queued: &[Action],
    file: FileId,
    has_other_tabs: bool,
) -> bool {
    queued.iter().any(|action| match *action {
        Action::NextFile | Action::PreviousFile => has_other_tabs,
        Action::OpenFile(other) => other != file,
        Action::CloseFile(closed)
        | Action::OpenHoconUsage { file: closed, .. }
        | Action::SetCaret(closed, ..)
        | Action::NavigateStickyScope(closed, ..)
        | Action::ToggleFold(closed, ..)
        | Action::ExpandFold(closed, ..) => closed == file,
        // Адресные команды общей строки состояния работают с фоновым
        // запросом, не переключая документ или владельца ввода.
        Action::Resource(
            crate::presentation::ResourceAction::CancelCatalogOperation(_)
            | crate::presentation::ResourceAction::CancelPreloadOperation(_)
            | crate::presentation::ResourceAction::ResumePreloadOperation(_),
        ) => false,
        Action::PageLargeFile(..)
        | Action::ResolveLargeFile(..)
        | Action::OpenEconomicFile(_)
        | Action::SelectConfigurationGroup(_)
        | Action::Resource(_)
        | Action::SetConfiguration(_)
        | Action::ToggleConfigurationSecret(..)
        | Action::BeginConfigurationSecretEdit(..)
        | Action::CancelConfigurationSecret
        | Action::OpenFileAt(..)
        | Action::NavigateDiagnostic(..)
        | Action::NavigateDiagnosticAt(..)
        | Action::CloseFocusedContent
        | Action::CloseFileGroup(..)
        | Action::SelectRoot(_)
        | Action::PrepareDelete(_)
        | Action::PrepareMove(_)
        | Action::PrepareTreeBatch(..)
        | Action::MoveTreeBatch(_)
        | Action::AddServerRoot
        | Action::ChangeRootPath(_)
        | Action::RemoveServerRoot(_)
        | Action::RetryRoot(_)
        | Action::SetFoldGroup(..)
        | Action::CopyEditorReference(_)
        | Action::FindEditorSelection(_)
        | Action::OpenLog(..)
        | Action::ActivateLog(_)
        | Action::CloseLog(_)
        | Action::SelectLog(..)
        | Action::OpenRunSettings(_)
        | Action::OpenSettings
        | Action::OpenMaterials(_)
        | Action::OpenPluginDependencies(_)
        | Action::PluginBoard(..)
        | Action::RunServer(_)
        | Action::RerunServer(..)
        | Action::ShowServerConsole(_)
        | Action::ManageProjects
        | Action::OpenSearch
        | Action::ToggleMenu
        | Action::CloseMenu
        | Action::Escape
        | Action::ShowSwitcher(_)
        | Action::ConfirmSwitcher
        | Action::ChooseSwitcher(_)
        | Action::FocusPanel(_)
        | Action::ActivatePanel(_)
        | Action::TogglePanel(_)
        | Action::TogglePanelMaximized(_)
        | Action::ToggleAllPanels
        | Action::HidePanel(_)
        | Action::HideActivePanel
        | Action::RevealFile(_)
        | Action::CopyFilePath(_, _)
        | Action::CopyTreePath(_, _)
        | Action::NewEntry(_, _)
        | Action::RenameEntry(_)
        | Action::CopyTreeMenuPath(_, _)
        | Action::CopyTreeFile(_)
        | Action::UndoTreeFile
        | Action::PasteTreeFile(_)
        | Action::ClearTreeSelection(..)
        | Action::SelectTreeMember(..)
        | Action::SelectAllTree(..)
        | Action::OpenFileExternally(_, _)
        | Action::SelectTreeNode(_)
        | Action::ActivateTreeNode(_)
        | Action::ActivateSelectedTreeNode
        | Action::SelectPluginNode(_)
        | Action::ActivatePluginNode(_)
        | Action::TogglePluginFolder(_)
        | Action::ActivateSelectedPluginNode
        | Action::MovePluginSelection(_)
        | Action::ToggleFolder(_)
        | Action::Window(WindowAction::Close | WindowAction::Minimize) => true,
        Action::Unavailable
        | Action::HideHoconUsageLenses
        | Action::HideAllCodeVision
        | Action::CancelStorageOperation(_)
        | Action::Notification(_)
        | Action::SearchLogs
        | Action::MeasureLogDurations(..)
        | Action::PageLog(..)
        | Action::StopServer(_)
        | Action::ResizePanel(..)
        | Action::ResizeServerConsole(_)
        | Action::FocusEditor
        | Action::SetTreeScroll(..)
        | Action::SetPluginsScroll(..)
        | Action::ExpandTreeDropFolder(_)
        | Action::ExpandBatchDropFolder(_)
        | Action::ResolveTreeBatch(_)
        | Action::ForgetTreeBatchUndo
        | Action::CancelTreeCut
        | Action::TreePasteAmbiguous
        | Action::SetEditorScroll(..)
        | Action::MoveTreeSelection(_)
        | Action::MoveTreeRange(..)
        | Action::CaretRevealHandled(_)
        | Action::RetrySave(_)
        | Action::SaveNbt(_)
        | Action::DismissProjectNotice
        | Action::MoveSwitcher(_)
        | Action::Window(WindowAction::ToggleMaximize)
        | Action::ResolveImport(_)
        | Action::ResolveUndo(_)
        | Action::DismissUndoUncertain
        | Action::ResolveMove(_)
        | Action::DismissMoveUncertain
        | Action::ResolveDelete(_)
        | Action::DismissDeleteUncertain => false,
    })
}

pub(in crate::ui) fn has_document_input(input: &EditorBatch) -> bool {
    input.commands.iter().any(|command| {
        !matches!(
            command,
            EditorInput::SetCaret { .. }
                | EditorInput::SetSelection { .. }
                | EditorInput::Move { .. }
                | EditorInput::MoveVertical { .. }
                | EditorInput::ScrollRows(_)
                | EditorInput::Diagnostic(_)
                | EditorInput::ExpandSelection { .. }
                | EditorInput::FindJump { .. }
                | EditorInput::EndTyping
                | EditorInput::PublishSelection
        )
    })
}

/// Канонический редактор сам обрабатывает Tab, стрелки и Escape. Egui
/// определяет навигацию фокуса ещё до отрисовки, поэтому эти клавиши
/// принадлежат поверхности, а не соседним виджетам.
pub(in crate::ui::editor) fn request_editor_focus(ctx: &Context, owner: Id) {
    ctx.memory_mut(|memory| {
        if !memory.has_focus(owner) {
            memory.request_focus(owner);
        }
        memory.set_focus_lock_filter(
            owner,
            eframe::egui::EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            },
        );
    });
}

pub(in crate::ui) fn typing_has_owner(ctx: &Context, target: &EditorBatch) -> bool {
    let owner = widget_id(target.epoch, target.id, target.generation);
    !eframe::egui::Popup::is_any_open(ctx)
        && Interaction::lookup(ctx, owner).is_some_and(|state| state.owned_last_frame)
        && ctx.memory(|memory| memory.focused().is_none_or(|id| id == owner))
        && ctx.input(|input| input.focused && input.viewport().visible() != Some(false))
}

pub(in crate::ui) fn composition_active(ctx: &Context, owner: Id) -> bool {
    Interaction::lookup(ctx, owner).is_some_and(|state| state.owns_composition)
}

pub(in crate::ui) fn invalidate_composition(ctx: &Context, owner: Id) {
    if let Some(mut state) = Interaction::lookup(ctx, owner) {
        state.cancel_composition();
        state.invalid_ime_commit = true;
        state.interrupt_ime_next = true;
        state.store(ctx);
        ctx.request_repaint();
    }
}

pub(in crate::ui) fn advance_composition(
    ctx: &Context,
    owner: Id,
    revision: msstudio::editor_engine::Revision,
) {
    if let Some(mut state) = Interaction::lookup(ctx, owner)
        && state.owns_composition
    {
        state.composition_revision = Some(revision);
        state.store(ctx);
    }
}

pub(in crate::ui::editor) fn pointer_captured(ctx: &Context, document: &EditorDocument) -> bool {
    let owner = widget_id(document.epoch, document.id, document.generation);
    document.editor_buffer.as_ref().is_some_and(|model| {
        Interaction::lookup(ctx, owner).is_some_and(|state| state.captures_pointer(model))
    })
}

/// Обычный набор клавиш уже принадлежит этой поверхности. Его можно
/// применить перед построением модели, не раскладывая предыдущий снимок.
/// Мышь, IME и глобальные команды требуют обычного порядка обработки.
pub(in crate::ui) fn take_prepaint_input(
    ctx: &Context,
    target: EditorBatch,
) -> Option<EditorBatch> {
    take_prepaint_prefix(ctx, target, usize::MAX)
}

/// При активном lookup обрабатываем ввод до следующей команды его списка,
/// не переставляя события и не вводя второй обработчик редактирования.
pub(in crate::ui) fn take_prepaint_prefix(
    ctx: &Context,
    mut target: EditorBatch,
    limit: usize,
) -> Option<EditorBatch> {
    let owner = widget_id(target.epoch, target.id, target.generation);
    if !typing_has_owner(ctx, &target)
        || !Interaction::lookup(ctx, owner).is_some_and(|state| {
            !state.gesture.dragging()
                && state.text_drag.is_none()
                && !state.comment_link.held(target.revision)
                && !state.owns_composition
        })
    {
        return None;
    }
    let bindings = keymap::active(ctx);
    let commands = ctx.input_mut(|input| {
        let limit = limit.min(input.events.len());
        if limit == 0
            || input.events.len() >= MAX_PLATFORM_EVENTS
            || !input.focused
            || input.viewport().visible() == Some(false)
            || input.viewport().close_requested()
            || input.pointer.any_down()
            || input.modifiers.alt
            || !input.events[..limit]
                .iter()
                .all(|event| is_prepaint_event(event, &bindings))
        {
            return None;
        }
        let mut commands = Vec::new();
        let mut index = 0;
        let mut next_text = None;
        input.events.retain_mut(|event| {
            index += 1;
            if index > limit {
                return true;
            }
            if next_text
                .take()
                .is_some_and(|key| keymap::paired_text(key, event))
            {
                return false;
            }
            if let Some(command) = keyboard_event(event, &bindings) {
                if let Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                    && (modifiers.alt || modifiers.ctrl || modifiers.mac_cmd)
                {
                    next_text = Some(*key);
                }
                commands.push(command);
                false
            } else {
                true
            }
        });
        (!commands.is_empty()).then_some(commands)
    })?;
    target.commands = commands;
    if target.commands.iter().any(publishes_keyboard_selection) {
        // Один итоговый диапазон, а не публикация после каждой стрелки.
        target.commands.push(EditorInput::PublishSelection);
    }
    let frame = ctx.cumulative_frame_nr();
    let reset_goal = target
        .commands
        .iter()
        .any(|command| !matches!(command, EditorInput::Copy));
    ctx.data_mut(|data| {
        data.insert_temp(
            Id::unique("editor-prepaint-activity"),
            (owner, frame, reset_goal),
        )
    });
    Some(target)
}

/// Пустое состояние без диапазона приходит от Wayland и при обычном
/// перемещении каретки. В путях ниже владелец уже проверен и активной
/// композиции нет; это уведомление остаётся для штатной маршрутизации.
fn is_empty_preedit_notification(event: &Event) -> bool {
    matches!(event, Event::Ime(ImeEvent::Preedit { text, active_range_chars: None }) if text.is_empty())
}

pub(in crate::ui) fn completion_prefix_has_input(events: &[Event], bindings: &Bindings) -> bool {
    events.iter().any(|event| match event {
        Event::Text(text) | Event::Paste(text) => !text.is_empty(),
        Event::Ime(_) if is_empty_preedit_notification(event) => false,
        Event::Copy | Event::Cut | Event::Ime(_) => true,
        Event::Key {
            key,
            physical_key,
            pressed: true,
            modifiers,
            ..
        } => {
            bindings.matches(ActionId::EditorPaste, event)
                || key_command(bindings, *key, *physical_key, *modifiers).is_some()
        }
        _ => false,
    })
}

pub(super) fn is_prepaint_event(event: &Event, bindings: &Bindings) -> bool {
    // Собственная клавиша вставки требует чтения буфера после проверки
    // владельца ввода. Нативное событие Paste уже несёт готовые байты.
    if vertical::Motion::from_event(event, 0., metrics::EDITOR_LINE_HEIGHT).is_some()
        || (matches!(event, Event::Key { .. }) && bindings.matches(ActionId::EditorPaste, event))
    {
        return false;
    }
    match event {
        Event::Text(_) => true,
        Event::Ime(_) if is_empty_preedit_notification(event) => true,
        Event::Paste(_) => bindings.matches(ActionId::EditorPaste, event),
        Event::Copy => bindings.matches(ActionId::EditorCopy, event),
        Event::Cut => bindings.matches(ActionId::EditorCut, event),
        Event::ModifiersChanged(mods) => !mods.alt,
        // Отпускание клавиши не порождает EditorInput. Сохраняем событие
        // для обычной маршрутизации, но оно не мешает применить текст
        // до следующей явной команды (например, отпускание Ctrl+Space).
        Event::Key { pressed: false, .. } => true,
        Event::Key {
            key,
            physical_key,
            modifiers,
            ..
        } => {
            let command = key_command(bindings, *key, *physical_key, *modifiers);
            !modifiers.alt
                && !matches!(command, Some(EditorInput::ScrollRows(_)))
                && (command.is_some()
                    || matches!(
                        key,
                        Key::ControlLeft | Key::ControlRight | Key::ShiftLeft | Key::ShiftRight
                    )
                    || (!modifiers.ctrl
                        && !modifiers.command
                        && !modifiers.mac_cmd
                        && (*key == Key::Space || key.symbol_or_name().len() == 1)))
        }
        _ => false,
    }
}

pub(in crate::ui) fn takes_escape(ctx: &Context, model: &EditorModel) -> bool {
    model.active
        && model.document.as_ref().is_some_and(|doc| {
            doc.editor_buffer.is_some()
                && Interaction::lookup(ctx, widget_id(doc.epoch, doc.id, doc.generation))
                    .is_some_and(|state| {
                        state.owns_composition
                            || state.gesture.dragging()
                            || doc
                                .editor_buffer
                                .as_ref()
                                .is_some_and(|model| state.captures_pointer(model))
                    })
        })
}
