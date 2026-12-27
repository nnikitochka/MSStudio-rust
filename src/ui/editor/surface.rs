//! Ввод виртуальной поверхности редактора. GUI передаёт команды
//! владельцу документа, а не хранит текст, undo или рабочую копию.

use eframe::egui::{
    Context, CursorIcon, Event, IMEPurpose, Id, ImeEvent, Key, PointerButton, Pos2, Rect, Response,
    Ui, Vec2, output::IMEOutput, pos2, vec2,
};

use crate::{
    localization::Key as Label,
    presentation::{Action, EditorBatch, EditorDocument, EditorInput, EditorModel, WindowAction},
    theme::{EditorPalette, metrics},
    workspace::{EditorMove, FileId},
};

use super::{
    caret, color,
    keyboard_commands::key_command,
    markdown,
    viewport::{CONTENT_TOP, VisualLine, caret_bottom_clearance, max_scroll_y},
};

mod comment_link;
mod composition;
pub(in crate::ui::editor) mod composition_projection;
pub(super) mod find_input;
mod pointer;
mod primary_paste;
mod selection_rows;
mod text_drag;
mod timed_selection;
pub(in crate::ui) mod vertical;

use pointer::{Gesture, Hit, PointerHit, PointerKind};

const MAX_PLATFORM_EVENTS: usize = 4096;

#[derive(Clone, Copy)]
struct TaskPress {
    revision: msstudio::editor_engine::Revision,
    at: usize,
    expected: char,
    position: Pos2,
}
#[derive(Clone)]
struct Interaction {
    owner: Id,
    frame: u64,
    caret: usize,
    revision: msstudio::editor_engine::Revision,
    gesture: Gesture,
    folds: Option<std::sync::Weak<msstudio::folding::FoldProjection>>,
    text_drag: Option<text_drag::Drag>,
    task_press: Option<TaskPress>,
    comment_link: comment_link::LinkGesture,
    vertical_goal: Option<vertical::Goal>,
    editable: bool,
    skip_reveal: bool,
    timer_reveal: Option<(
        msstudio::editor_engine::Revision,
        msstudio::editor_engine::Selection,
        Rect,
    )>,
    preedit: composition::Preview,
    preedit_active: bool,
    logical_focus: bool,
    editing_focus: bool,
    owned_last_frame: bool,
    invalid_ime_commit: bool,
    interrupt_ime_next: bool,
    composition_revision: Option<msstudio::editor_engine::Revision>,
    projected: Option<(
        msstudio::editor_engine::Revision,
        msstudio::editor_engine::Selection,
    )>,
    projection_dirty: bool,
    discard_projection_wheel: bool,
    owns_composition: bool,
}

impl Interaction {
    fn lookup(ctx: &Context, owner: Id) -> Option<Self> {
        Self::previous(ctx).filter(|previous| {
            previous.owner == owner && ctx.cumulative_frame_nr().saturating_sub(previous.frame) <= 1
        })
    }

    fn previous(ctx: &Context) -> Option<Self> {
        ctx.data(|data| data.get_temp::<Self>(Id::unique("document-editor-interaction")))
    }

    fn cancel_composition(&mut self) -> bool {
        let had_composition = self.owns_composition;
        self.invalid_ime_commit |= had_composition;
        self.owns_composition = false;
        self.preedit_active = false;
        self.preedit.clear();
        self.composition_revision = None;
        had_composition
    }

    fn captures_pointer(&self, document: &crate::presentation::BufferView) -> bool {
        self.text_drag
            .as_ref()
            .is_some_and(|drag| drag.matches(document))
            || self.comment_link.held(document.revision)
            || self
                .task_press
                .is_some_and(|p| p.revision == document.revision)
    }

    fn store(self, ctx: &Context) {
        ctx.data_mut(|data| data.insert_temp(Id::unique("document-editor-interaction"), self));
    }
}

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

pub(super) fn release_inactive_in_context(ctx: &Context) {
    ctx.data_mut(|data| release_inactive(data, None));
}

pub(in crate::ui) fn release_widget(data: &mut eframe::egui::util::IdTypeMap, owner: Id) {
    super::find::release(data, owner);
    super::color_preview::release(data, owner);
    markdown::release(data, owner);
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
        | Action::SetCaret(closed, ..)
        | Action::NavigateStickyScope(closed, ..)
        | Action::ToggleFold(closed, ..)
        | Action::ExpandFold(closed, ..)
        | Action::ChooseNbtType(closed, ..) => closed == file,
        Action::PageLargeFile(..)
        | Action::ResolveLargeFile(..)
        | Action::OpenEconomicFile(_)
        | Action::SelectConfigurationGroup(_)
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
        | Action::OpenTreePathPicker(_)
        | Action::ChooseTreePath(_)
        | Action::CloseTreePathPicker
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
pub(super) fn request_editor_focus(ctx: &Context, owner: Id) {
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

pub(super) fn pointer_captured(ctx: &Context, document: &EditorDocument) -> bool {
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
    let os = ctx.os();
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
                .all(|event| is_prepaint_event(event, os))
        {
            return None;
        }
        let mut commands = Vec::new();
        let mut index = 0;
        input.events.retain_mut(|event| {
            index += 1;
            if index > limit {
                return true;
            }
            if let Some(command) = keyboard_event(event, os) {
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

pub(in crate::ui) fn completion_prefix_has_input(
    events: &[Event],
    os: eframe::egui::os::OperatingSystem,
) -> bool {
    events.iter().any(|event| match event {
        Event::Text(text) | Event::Paste(text) => !text.is_empty(),
        Event::Copy | Event::Cut | Event::Ime(_) => true,
        Event::Key {
            key,
            physical_key,
            pressed: true,
            modifiers,
            ..
        } => key_command(*key, *physical_key, *modifiers, os).is_some(),
        _ => false,
    })
}

fn is_prepaint_event(event: &Event, os: eframe::egui::os::OperatingSystem) -> bool {
    if vertical::Motion::from_event(event, 0., metrics::EDITOR_LINE_HEIGHT).is_some() {
        return false;
    }
    match event {
        Event::Text(_) | Event::Paste(_) | Event::Copy | Event::Cut => true,
        Event::ModifiersChanged(mods) => !mods.alt,
        Event::Key {
            key,
            physical_key,
            modifiers,
            ..
        } => {
            let command = key_command(*key, *physical_key, *modifiers, os);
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

/// На кадр держим только несколько точек hit test, не дополнительную
/// раскладку или текст. События остаются в своём исходном порядке.
pub(super) struct Surface<'a> {
    active: &'a EditorDocument,
    typography: super::typography::Typography,
    state: Interaction,
    old_caret: usize,
    skip_reveal: bool,
    timer_reveal: bool,
    scroll_bounds: Option<SelectionBounds>,
    hover_selected: bool,
    pointer: Vec<PointerHit>,
    primary_paste: Option<primary_paste::Paste>,
    fills: Vec<selection_rows::Fill>,
    markdown: Option<markdown::View>,
    task_toggle: Option<(usize, char)>,
    markdown_geometry: Option<std::sync::Arc<std::sync::Mutex<markdown::Geometry>>>,
    caret_rect: Option<(Rect, f32)>,
    completion_anchor: Option<Rect>,
    focused_overlays: [Option<Rect>; 2],
    composition_row: Option<composition::Row>,
    projection: Option<composition_projection::Projection>,
    preview_rendered: Option<composition::Preview>,
    projecting: bool,
    projection_changed: bool,
    projection_started: bool,
    restore_projection: bool,
    reveal_projection_exit: bool,
    projection_cursor: Option<Rect>,
    enabled: bool,
    focused: bool,
    viewport_rect: Rect,
    sticky_bottom: Option<f32>,
    previous_owner: bool,
    prepaint_activity: bool,
    revision_changed: bool,
    overflow: bool,
    interrupt_previous: bool,
}

#[derive(Clone, Copy)]
struct SelectionBounds {
    viewport: Rect,
    offset: Vec2,
    maximum: Vec2,
    cell_width: f32,
}

fn selection_event_is_ambiguous(event: &Event, composing: bool) -> bool {
    if !composing
        && matches!(
            event, Event::Ime(ImeEvent::Preedit { text, .. } | ImeEvent::Commit(text)) if text.is_empty()
        )
    {
        return false;
    }
    !matches!(
        event,
        Event::PointerMoved(_)
            | Event::MouseMoved(_)
            | Event::ModifiersChanged(_)
            | Event::PointerButton {
                button: PointerButton::Primary,
                ..
            }
            | Event::Key { pressed: false, .. }
            | Event::WindowFocused(true)
    )
}

impl<'a> Surface<'a> {
    pub(super) fn new(
        ui: &Ui,
        active: &'a EditorDocument,
        owner: Id,
        document_rect: Rect,
        viewport_rect: Rect,
        editor_active: bool,
        field_focus: bool,
    ) -> Option<Self> {
        let model = active.editor_buffer.as_ref()?;
        let caret = model.displayed_caret;
        let saved = Interaction::previous(ui.ctx());
        let previous = saved.as_ref().filter(|previous| {
            previous.owner == owner
                && ui
                    .ctx()
                    .cumulative_frame_nr()
                    .saturating_sub(previous.frame)
                    <= 1
        });
        let previous_owner = previous.is_some_and(|state| state.owned_last_frame);
        let interrupt_previous = previous.is_none()
            && saved
                .as_ref()
                .is_some_and(|state| state.owns_composition || state.invalid_ime_commit);
        let mut state = previous.cloned().unwrap_or(Interaction {
            owner,
            frame: ui.ctx().cumulative_frame_nr(),
            caret,
            revision: model.revision,
            gesture: Gesture::default(),
            folds: None,
            text_drag: None,
            task_press: None,
            comment_link: comment_link::LinkGesture::default(),
            vertical_goal: None,
            editable: active.editable,
            skip_reveal: false,
            timer_reveal: None,
            preedit: composition::Preview::default(),
            preedit_active: false,
            logical_focus: editor_active,
            editing_focus: editor_active,
            owned_last_frame: false,
            invalid_ime_commit: interrupt_previous,
            interrupt_ime_next: false,
            composition_revision: None,
            projected: None,
            projection_dirty: false,
            discard_projection_wheel: saved
                .as_ref()
                .is_some_and(|state| state.projected.is_some() || state.discard_projection_wheel),
            owns_composition: false,
        });
        let mut interrupt_previous =
            interrupt_previous || std::mem::take(&mut state.interrupt_ime_next);
        let folds = super::folding::projection(active).map(std::sync::Arc::downgrade);
        if !super::folding::same_projection(&state.folds, &folds) {
            // Same source revision does not imply the same pointer geometry.
            state.gesture.cancel();
            state.timer_reveal = None;
            state.text_drag = None;
            state.task_press = None;
            state.comment_link.cancel();
            state.vertical_goal = None;
            interrupt_previous |= state.cancel_composition();
            state.folds = folds;
        }
        if state.owns_composition && state.composition_revision != Some(model.revision) {
            interrupt_previous |= state.cancel_composition();
        }
        // Переход в режим чтения сохраняет диапазон, но не продолжает
        // незавершённый захват текста, ссылку или набор с прошлым правом.
        if state.editable != active.editable {
            state.gesture.cancel();
            state.comment_link.cancel();
            state.text_drag = None;
            state.vertical_goal = None;
            state.cancel_composition();
            state.editable = active.editable;
        }
        if state
            .task_press
            .is_some_and(|p| p.revision != model.revision)
            || !active.editable
        {
            state.task_press = None;
        }
        state.gesture.reconcile(model.revision);
        let expected_reveal = state.timer_reveal.take();
        if expected_reveal
            .is_some_and(|expected| expected != (model.revision, model.primary, viewport_rect))
        {
            state.gesture.cancel();
        }
        if state.gesture.dragging()
            && ui.input(|input| {
                (state.gesture.timer_active()
                    && input
                        .raw
                        .events
                        .iter()
                        .any(|e| selection_event_is_ambiguous(e, state.owns_composition)))
                    || input.raw.events.iter().any(|e| {
                        matches!(
                            e,
                            Event::PointerGone
                                | Event::WindowFocused(false)
                                | Event::Key {
                                    key: Key::Escape,
                                    pressed: true,
                                    ..
                                }
                        )
                    })
                    || (!input.pointer.primary_down()
                        && !input.events.iter().any(|e| {
                            matches!(
                                e,
                                Event::PointerButton {
                                    button: PointerButton::Primary,
                                    pressed: false,
                                    ..
                                }
                            )
                        }))
            })
        {
            state.gesture.cancel();
        }
        state.comment_link.reconcile(model.revision);
        if state
            .text_drag
            .as_ref()
            .is_some_and(|drag| !drag.matches(model))
        {
            state.text_drag = None;
        }
        let (window_focused, pointer, overflow) = ui.input(|input| {
            let focused = input.focused && input.viewport().visible() != Some(false);
            if input.events.len() > MAX_PLATFORM_EVENTS {
                return (focused, Vec::new(), true);
            }
            let mut down = state.gesture.dragging() || state.captures_pointer(model);
            let mut hits = Vec::new();
            for event in &input.events {
                let (pos, kind) = match *event {
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        ..
                    } => {
                        let was_down = down;
                        down = pressed;
                        if pressed {
                            (pos, PointerKind::Press)
                        } else if was_down {
                            (pos, PointerKind::Release)
                        } else {
                            continue;
                        }
                    }
                    Event::PointerMoved(pos) if down => (pos, PointerKind::Move),
                    _ => continue,
                };
                if document_rect.contains(pos) || kind != PointerKind::Press {
                    hits.push(PointerHit {
                        pos,
                        target_pos: if kind == PointerKind::Press {
                            pos
                        } else {
                            bounded_pointer(pos, document_rect, viewport_rect)
                        },
                        kind,
                        target: None,
                        selected_text: false,
                        task: false,
                        drop_target: None,
                        link: None,
                    });
                }
            }
            if down
                && state.text_drag.is_some()
                && let Some(pos) = input.pointer.latest_pos()
            {
                hits.push(PointerHit {
                    pos,
                    target_pos: pos,
                    kind: PointerKind::Hover,
                    target: None,
                    selected_text: false,
                    task: false,
                    drop_target: None,
                    link: None,
                });
            }
            (focused, hits, false)
        });
        let enabled =
            ui.is_enabled() && window_focused && !eframe::egui::Popup::is_any_open(ui.ctx());
        let focused = enabled
            && editor_active
            && !field_focus
            && (state.editing_focus
                || !state.logical_focus
                || ui.memory(|memory| memory.has_focus(owner)));
        state.logical_focus = editor_active;
        let primary_paste = (enabled
            && active.editable
            && !overflow
            && !state.gesture.dragging()
            && !state.captures_pointer(model))
        .then(|| primary_paste::Paste::from_input(ui, viewport_rect))
        .flatten();
        if !focused || overflow {
            state.vertical_goal = None;
            state.cancel_composition();
            state.gesture.cancel();
            state.text_drag = None;
            state.comment_link.cancel();
            if !enabled || overflow {
                state.task_press = None;
            }
        }
        let timer_reveal = expected_reveal == Some((model.revision, model.primary, viewport_rect))
            && focused
            && state.gesture.dragging();
        let can_compose = super::color_preview::can_compose(ui.ctx(), active);
        if !can_compose {
            state.cancel_composition();
        }
        let previous_projection = state.projected;
        let mut preview = state.preedit.clone();
        if focused && active.editable && !overflow && can_compose {
            ui.input(|input| {
                // Только чистый пакет preedit можно показать сразу. При
                // Commit/click оставляем прежнюю проекцию до применения
                // команды Workspace, не мигая исходным содержимым.
                if input.events.iter().all(|event| {
                    matches!(
                        event,
                        Event::Ime(ImeEvent::Preedit { .. })
                            | Event::ModifiersChanged(_)
                            | Event::PointerMoved(_)
                            | Event::WindowFocused(true)
                            | Event::Key { pressed: false, .. }
                    )
                }) {
                    for event in &input.events {
                        if let Event::Ime(ImeEvent::Preedit {
                            text,
                            active_range_chars,
                        }) = event
                            && !matches!(text.as_str(), "\n" | "\r")
                        {
                            preview.update(text, active_range_chars.clone());
                        }
                    }
                }
            });
        }
        let projection_changed = std::mem::take(&mut state.projection_dirty)
            || preview != state.preedit
            || previous_projection != Some((model.revision, model.primary));
        let preview_rendered = (!preview.is_empty()).then(|| preview.clone());
        let projection = (focused && active.editable && !overflow && can_compose)
            .then(|| {
                composition_projection::Projection::new(&active.document, model.primary, preview)
            })
            .flatten();
        let projecting = projection.is_some();
        let projection_started = projecting && previous_projection.is_none();
        let restore_projection = previous_projection.is_some() && !projecting;
        if projecting {
            state.discard_projection_wheel = false;
        } else if restore_projection {
            state.discard_projection_wheel = true;
        }
        let reveal_projection_exit = restore_projection
            && previous_projection.is_some_and(|stamp| stamp != (model.revision, model.primary));
        state.projected = projecting.then_some((model.revision, model.primary));
        let old_caret = state.caret;
        let revision_changed = state.revision != model.revision;
        state.revision = model.revision;
        let frame = ui.ctx().cumulative_frame_nr();
        let prepaint = ui.ctx().data(|data| {
            data.get_temp::<(Id, u64, bool)>(Id::unique("editor-prepaint-activity"))
                .filter(|(id, at, _)| *id == owner && *at == frame)
        });
        let prepainted = prepaint.is_some();
        let skip_reveal = std::mem::take(&mut state.skip_reveal) && !prepainted;
        if let Some((_, _, reset_goal)) = prepaint {
            // Копирование не прерывает вертикальную серию: даже если
            // каретка зажата короткой строкой, оставляем исходный X.
            if reset_goal {
                state.vertical_goal = None;
            }
            // Клавиатурная навигация завершает старую серию щелчков,
            // даже если текст и его ревизия остались прежними.
            state.gesture.cancel();
        }
        state.caret = caret;
        state.frame = ui.ctx().cumulative_frame_nr();
        Some(Self {
            active,
            typography: super::typography::Typography::from_context(ui.ctx()),
            state,
            old_caret,
            skip_reveal,
            timer_reveal,
            scroll_bounds: None,
            hover_selected: false,
            pointer,
            primary_paste,
            fills: Vec::new(),
            markdown: None,
            task_toggle: None,
            markdown_geometry: None,
            caret_rect: None,
            completion_anchor: None,
            focused_overlays: [None, None],
            composition_row: None,
            projection,
            preview_rendered,
            projecting,
            projection_changed,
            projection_started,
            restore_projection,
            reveal_projection_exit,
            projection_cursor: None,
            enabled,
            focused,
            viewport_rect,
            sticky_bottom: None,
            previous_owner,
            prepaint_activity: prepaint.is_some_and(|(_, _, activity)| activity),
            revision_changed,
            overflow,
            interrupt_previous,
        })
    }

    pub(super) fn has_focus(&self) -> bool {
        self.focused
    }

    pub(super) fn draws_current_caret(&self) -> bool {
        self.focused
            && !self.projecting
            && !self.state.owns_composition
            && !self
                .state
                .text_drag
                .as_ref()
                .is_some_and(text_drag::Drag::moving)
    }

    /// Верхний плавающий индикатор принадлежит UI, а не тексту под ним.
    pub(super) fn exclude_control_presses(&mut self, bounds: Rect) {
        self.pointer
            .retain(|hit| hit.kind != PointerKind::Press || !bounds.contains(hit.pos));
        if self
            .primary_paste
            .as_ref()
            .is_some_and(|paste| paste.contains_in(bounds))
        {
            self.primary_paste = None;
        }
    }

    /// Нефокусируемый lookup связан с редактором: его мышь не является
    /// кликом по документу или уходом фокуса. События остаются для списка.
    pub(super) fn preserve_focus_for_overlay(&mut self, bounds: Rect) {
        self.exclude_control_presses(bounds);
        if let Some(slot) = self.focused_overlays.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(bounds);
        }
    }

    pub(super) fn composing(&self) -> bool {
        self.projecting || self.state.owns_composition
    }

    pub(super) fn take_projection(&mut self) -> Option<composition_projection::Projection> {
        self.projection.take()
    }

    pub(super) fn discard_projection_wheel(&mut self, ui: &Ui) {
        if self.state.discard_projection_wheel && !self.projecting {
            // egui продолжает выдавать сглаженную часть предыдущего
            // wheel и после смены ScrollArea. Она принадлежала временному
            // виду, пока не поступит новое физическое движение колеса.
            ui.input_mut(|input| {
                if input
                    .events
                    .iter()
                    .any(|event| matches!(event, Event::MouseWheel { .. }))
                {
                    self.state.discard_projection_wheel = false;
                } else {
                    input.smooth_scroll_delta = Vec2::ZERO;
                }
            });
        }
    }

    pub(super) fn update_projection_viewport(&mut self, rect: Rect) {
        self.viewport_rect = rect;
    }

    pub(super) fn projection_changed(&self) -> bool {
        self.projection_changed
    }

    pub(super) fn projection_started(&self) -> bool {
        self.projection_started
    }

    pub(super) fn restore_projection(&self) -> bool {
        self.restore_projection
    }

    pub(super) fn reveal_projection_exit(&self) -> bool {
        self.reveal_projection_exit
    }

    pub(super) fn set_projection_cursor(&mut self, rect: Rect) {
        self.projection_cursor = Some(rect);
    }

    pub(super) fn set_projection_cursor_if_missing(&mut self, rect: Rect) {
        self.projection_cursor.get_or_insert(rect);
    }

    pub(super) fn links_current(&self) -> bool {
        self.enabled && !self.composing() && self.active.document.analysis().is_some()
    }

    pub(super) fn needs_reveal(&self) -> bool {
        self.focused
            && self.state.caret != self.old_caret
            && self.state.text_drag.is_none()
            && (self.timer_reveal || !self.state.gesture.dragging() && !self.skip_reveal)
    }

    pub(super) fn reveal_offset(&self, x: f32, visual_row: usize, old: Vec2) -> Vec2 {
        let y = f32::from(CONTENT_TOP) + visual_row as f32 * self.typography.line_height();
        vec2(
            ensure_visible(x, old.x, self.viewport_rect.width(), 8.),
            ensure_visible(
                y,
                old.y,
                self.viewport_rect.height(),
                self.typography.line_height()
                    + caret_bottom_clearance(self.viewport_rect.height(), self.typography),
            ),
        )
    }

    pub(super) fn set_markdown(
        &mut self,
        view: Option<markdown::View>,
        geometry: Option<std::sync::Arc<std::sync::Mutex<markdown::Geometry>>>,
    ) {
        self.markdown = view;
        self.markdown_geometry = geometry;
    }
    fn max_scroll_y(&self) -> f32 {
        let rows_height = self.markdown_geometry.as_ref().map_or_else(
            || {
                (if self.projecting {
                    self.active.document.line_count()
                } else {
                    super::folding::row_count(self.active)
                }) as f32
                    * self.typography.line_height()
            },
            |g| g.lock().unwrap().total(),
        );
        max_scroll_y(rows_height, self.viewport_rect.height(), self.typography)
    }
    pub(super) fn reveal_line_offset(
        &self,
        x: f32,
        index: usize,
        visual: &VisualLine,
        old: Vec2,
        cell_width: f32,
    ) -> Vec2 {
        if self.timer_reveal {
            let (top, height) = if let Some(geometry) = &self.markdown_geometry {
                let mut g = geometry.lock().unwrap();
                g.set(index, visual.height());
                let local = visual.local_rect(self.state.caret);
                let height = local.map_or(self.typography.line_height(), |r| r.height());
                (
                    g.top(index) + f32::from(CONTENT_TOP) + visual.caret_y(self.state.caret)
                        - height * 0.5,
                    height,
                )
            } else {
                (
                    f32::from(CONTENT_TOP) + index as f32 * self.typography.line_height(),
                    self.typography.line_height(),
                )
            };
            return vec2(
                timed_selection::relative(
                    x,
                    metrics::EDITOR_CARET_WIDTH,
                    old.x,
                    self.viewport_rect.width(),
                    3. * cell_width,
                ),
                timed_selection::relative(top, height, old.y, self.viewport_rect.height(), height)
                    .min(self.max_scroll_y()),
            );
        }
        if let Some(geometry) = &self.markdown_geometry {
            let mut g = geometry.lock().unwrap();
            g.set(index, visual.height());
            let local = visual.local_rect(self.state.caret);
            let y = g.top(index) + f32::from(CONTENT_TOP) + visual.caret_y(self.state.caret)
                - local.map_or(0., |r| r.height() * 0.5);
            vec2(
                ensure_visible(x, old.x, self.viewport_rect.width(), 8.),
                ensure_visible(
                    y,
                    old.y,
                    self.viewport_rect.height(),
                    local.map_or(self.typography.line_height(), |r| r.height())
                        + caret_bottom_clearance(self.viewport_rect.height(), self.typography),
                ),
            )
        } else {
            self.reveal_offset(x, index, old)
        }
    }
    pub(super) fn task_widget(
        &mut self,
        ui: &Ui,
        visual: &VisualLine,
        origin: Pos2,
        row: &Response,
    ) {
        if !self.enabled || !self.active.editable || self.composing() {
            return;
        }
        let Some((rect, at, ch)) = visual.task_rect(origin) else {
            return;
        };
        let revision = self.active.editor_buffer.as_ref().unwrap().revision;
        let rect = rect.intersect(ui.clip_rect());
        let response = ui.interact(
            rect,
            self.state.owner.with(("markdown-task", revision, at)),
            eframe::egui::Sense::click(),
        );
        if response.hovered() {
            ui.ctx()
                .set_cursor_icon(eframe::egui::CursorIcon::PointingHand);
        }
        let owns = |r: &Response| {
            r.is_pointer_button_down_on()
                || r.clicked_by(PointerButton::Primary)
                || r.drag_started_by(PointerButton::Primary)
        };
        let clean = ui.input(|input| {
            input.modifiers.is_none()
                && input.raw.events.iter().all(|event| {
                    matches!(
                        event,
                        Event::PointerButton {
                            button: PointerButton::Primary,
                            ..
                        } | Event::PointerMoved(_)
                            | Event::MouseMoved(_)
                            | Event::ModifiersChanged(_)
                            | Event::Key { pressed: false, .. }
                            | Event::WindowFocused(true)
                    )
                })
        });
        let distance = ui
            .ctx()
            .options(|options| options.input_options.max_click_dist);
        for hit in &mut self.pointer {
            if hit.kind == PointerKind::Press
                && rect.contains(hit.pos)
                && clean
                && (owns(&response) || owns(row))
            {
                self.state.task_press = Some(TaskPress {
                    revision,
                    at,
                    expected: ch,
                    position: hit.pos,
                });
                hit.task = true;
            } else if let Some(press) = self
                .state
                .task_press
                .filter(|p| p.at == at && p.expected == ch && p.revision == revision)
            {
                match hit.kind {
                    PointerKind::Move | PointerKind::Release => {
                        hit.task = true;
                        if !clean
                            || press.position.distance(hit.pos) > distance
                            || hit.kind == PointerKind::Release
                        {
                            self.state.task_press = None;
                            if clean
                                && hit.kind == PointerKind::Release
                                && rect.contains(hit.pos)
                                && press.position.distance(hit.pos) <= distance
                            {
                                self.task_toggle = Some((at, ch));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Закреплённые заголовки — отдельная навигационная поверхность.
    /// Новое нажатие не может попасть в скрытую строку; уже начатое
    /// выделение продолжает работать от первой незакрытой строки.
    pub(super) fn sticky_occlusion(&mut self, covered: Rect) {
        self.sticky_bottom = Some(covered.bottom());
        if self
            .primary_paste
            .as_ref()
            .is_some_and(|paste| paste.contains_in(covered))
        {
            self.primary_paste = None;
        }
        for hit in &mut self.pointer {
            if covered.contains(hit.pos) {
                if hit.kind == PointerKind::Press {
                    hit.task = true;
                    hit.target = None;
                } else {
                    hit.target_pos.y = hit.target_pos.y.max(covered.bottom() + 0.01);
                }
            }
        }
    }

    /// Folding controls own their own click, never an editor selection or drag.
    pub(super) fn fold_control(&mut self, response: &Response) {
        if response.clicked_by(PointerButton::Primary) || response.is_pointer_button_down_on() {
            for hit in &mut self.pointer {
                if response.rect.contains(hit.pos) {
                    hit.task = true;
                }
            }
            self.state.gesture.cancel();
            self.state.text_drag = None;
            self.state.vertical_goal = None;
        }
    }

    pub(super) fn collect_row_hits(
        &mut self,
        ui: &Ui,
        visual: &VisualLine,
        origin: Pos2,
        row: &Response,
        number: &Response,
        (index, cell_width): (usize, f32),
    ) {
        if self.enabled {
            if self.active.editable
                && (index..=visual.last_source_row(index)).contains(
                    &self.active.document.line_index(
                        self.active
                            .editor_buffer
                            .as_ref()
                            .unwrap()
                            .primary
                            .range()
                            .start,
                    ),
                )
            {
                self.composition_row = Some(composition::Row {
                    index: self.active.document.line_index(
                        self.active
                            .editor_buffer
                            .as_ref()
                            .unwrap()
                            .primary
                            .range()
                            .start,
                    ),
                    rect: row.rect,
                    origin,
                });
            }
            if let Some(paste) = &mut self.primary_paste {
                paste.hit_row(ui, visual, &self.active.document, row, origin, index);
            }
            let links_current = self.links_current();
            let owns_press = |response: &Response| {
                response.is_pointer_button_down_on()
                    || response.clicked_by(PointerButton::Primary)
                    || response.drag_started_by(PointerButton::Primary)
            };
            let text_area = row.rect.intersect(ui.clip_rect());
            if self.active.editable
                && row.hovered()
                && let Some(pos) = row.hover_pos()
                && ui.input(|input| !input.pointer.primary_down() && !input.pointer.middle_down())
            {
                let selected = self.active.editor_buffer.as_ref().unwrap().primary.range();
                // IDEA uses the ordinary arrow on an already selected span;
                // that pointer can begin the separate text-moving gesture.
                self.hover_selected = selected.contains(&visual.hit(pos, origin).0);
            }
            for hit in &mut self.pointer {
                if hit.task {
                    continue;
                }
                if text_area.contains(hit.target_pos)
                    && (hit.kind != PointerKind::Press || owns_press(row))
                {
                    let target = Hit::from_visual(
                        &self.active.document,
                        visual,
                        origin,
                        row.rect,
                        hit.target_pos,
                        index,
                        false,
                    );
                    if self.active.editable && !self.projecting {
                        if hit.kind == PointerKind::Press {
                            let chosen = self
                                .active
                                .editor_buffer
                                .as_ref()
                                .expect("virtual document");
                            hit.selected_text = selection_rows::contains(
                                &self.active.document,
                                &chosen.primary.range(),
                                visual,
                                (origin, row.rect),
                                index,
                                cell_width,
                                hit.pos,
                            );
                        } else {
                            hit.record_drop(
                                &target,
                                visual,
                                origin,
                                row.rect,
                                text_area.intersect(self.viewport_rect),
                            );
                        }
                    }
                    if links_current
                        && matches!(hit.kind, PointerKind::Press | PointerKind::Release)
                    {
                        hit.link = super::folding::link_hit(
                            visual,
                            self.active.document.links(),
                            origin,
                            text_area,
                            hit.pos,
                        )
                        .map(|hit| hit.range.clone());
                    }
                    hit.target = Some(target);
                } else if number.rect.contains(hit.target_pos)
                    && (hit.kind != PointerKind::Press || owns_press(number))
                {
                    hit.target = Some(Hit::from_visual(
                        &self.active.document,
                        visual,
                        origin,
                        row.rect,
                        hit.target_pos,
                        index,
                        true,
                    ));
                } else if hit.kind != PointerKind::Press && hit.target.is_none() {
                    let before_first = index == 0 && hit.target_pos.y < row.rect.top();
                    let last = visual.last_source_row(index);
                    let after_last = last + 1 == self.active.document.line_count()
                        && hit.target_pos.y >= row.rect.bottom();
                    if before_first || after_last {
                        // Между концом короткого файла и низом редактора нет
                        // галлеи, но уже захваченный drag продолжается до EOF.
                        let target = Hit::boundary(
                            &self.active.document,
                            if after_last { last } else { index },
                            after_last,
                        );
                        if self.active.editable && !self.projecting {
                            hit.record_drop(
                                &target,
                                visual,
                                origin,
                                row.rect,
                                ui.clip_rect().intersect(self.viewport_rect),
                            );
                        }
                        hit.target = Some(target);
                    }
                }
            }
        }
    }

    pub(super) fn collect_projected_hits(
        &mut self,
        ui: &Ui,
        line: &composition_projection::ProjectedLine,
        (body, number): (&Response, &Response),
        origin: Pos2,
        (index, count): (usize, usize),
    ) {
        let doc = &self.active.document;
        if let Some(paste) = &mut self.primary_paste {
            paste.hit_mapped(
                ui,
                body,
                (index == 0, index + 1 == count),
                doc.text.len(),
                |at| Hit::from_projected(doc, line.source_hit(doc, at, origin), false).byte,
            );
        }
        let owns = |response: &Response| {
            response.is_pointer_button_down_on()
                || response.clicked_by(PointerButton::Primary)
                || response.drag_started_by(PointerButton::Primary)
        };
        for hit in &mut self.pointer {
            let at = hit.target_pos;
            let may_hit = |response: &Response| hit.kind != PointerKind::Press || owns(response);
            if body.rect.intersect(ui.clip_rect()).contains(at) && may_hit(body) {
                hit.target = Some(Hit::from_projected(
                    doc,
                    line.source_hit(doc, at, origin),
                    false,
                ));
            } else if number.rect.contains(at) && may_hit(number) {
                hit.target = Some(Hit::from_projected(doc, line.source_boundary(), true));
            } else if hit.kind != PointerKind::Press && hit.target.is_none() {
                if index == 0 && at.y < body.rect.top() {
                    hit.target = Some(Hit::boundary(doc, 0, false));
                } else if index + 1 == count && at.y >= body.rect.bottom() {
                    hit.target = Some(Hit::boundary(doc, doc.line_count() - 1, true));
                }
            }
        }
    }

    /// Новый primary press в видимой пустой текстовой области ниже EOF.
    /// Регистрируем отдельный hit target без выделения места в layout.
    /// Существующий drag/drop по строкам и его boundary fallback не меняем.
    pub(super) fn collect_eof_press(&mut self, ui: &Ui, tail: Option<Rect>) -> Option<Pos2> {
        let tail =
            tail.filter(|_| self.enabled || super::context_menu::owns(ui.ctx(), self.state.owner))?;
        let response = ui.interact(
            tail,
            self.state.owner.with("editor-eof-tail"),
            eframe::egui::Sense::click_and_drag(),
        );
        let owns_press = response.is_pointer_button_down_on()
            || response.clicked_by(PointerButton::Primary)
            || response.drag_started_by(PointerButton::Primary);
        if self.enabled && owns_press {
            for hit in &mut self.pointer {
                // Полуоткрытая правая/нижняя граница не принадлежит полосам.
                if hit.kind == PointerKind::Press
                    && hit.target.is_none()
                    && !hit.task
                    && tail.contains(hit.pos)
                    && hit.pos.x < tail.right()
                    && hit.pos.y < tail.bottom()
                {
                    hit.target = Some(Hit::eof(&self.active.document));
                }
            }
        }
        response
            .secondary_clicked()
            .then(|| response.interact_pointer_pos())
            .flatten()
    }

    pub(super) fn can_open_context_menu(&self, ui: &Ui) -> bool {
        (self.enabled || super::context_menu::owns(ui.ctx(), self.state.owner))
            && !self.composing()
            && !self.state.gesture.dragging()
            && self
                .active
                .editor_buffer
                .as_ref()
                .is_some_and(|buffer| !self.state.captures_pointer(buffer))
    }

    pub(super) fn context_point(
        &self,
        line: &VisualLine,
        (origin, row): (Pos2, Rect),
        position: Pos2,
        logical_row: usize,
        cell_width: f32,
    ) -> (usize, bool) {
        let document = &self.active.document;
        let byte = Hit::from_visual(document, line, origin, row, position, logical_row, false).byte;
        let selection = self.active.editor_buffer.as_ref().unwrap().primary.range();
        let geometry = (origin, row);
        // Положение вставки на правой половине последнего выбранного
        // глифа уже равно концу диапазона. Проверяем видимую геометрию.
        let inside = selection_rows::contains(
            document,
            &selection,
            line,
            geometry,
            logical_row,
            cell_width,
            position,
        );
        (byte, inside)
    }

    pub(super) fn configure_scroll(
        &mut self,
        ui: &Ui,
        scroll: &eframe::egui::scroll_area::ScrollAreaOutput<()>,
        cell_width: f32,
    ) {
        let rect = scroll.inner_rect.intersect(self.viewport_rect);
        let vertical_start = super::inspection::scrollbar_track(
            self.viewport_rect,
            self.active.document.syntax_format().is_some(),
        )
        .map_or(rect.top(), |track| track.top());
        if let Some(paste) = &mut self.primary_paste {
            paste.exclude_scrollbar(scroll, vertical_start);
        }
        let maximum = (scroll.content_size - rect.size()).max(Vec2::ZERO);
        let strip = metrics::SCROLLBAR_WIDTH + metrics::SCROLLBAR_EDGE_INSET;
        for hit in &mut self.pointer {
            if hit.kind == PointerKind::Press
                && rect.contains(hit.pos)
                && ((maximum.y > 0.
                    && hit.pos.y >= vertical_start
                    && hit.pos.x >= rect.right() - strip)
                    || (maximum.x > 0. && hit.pos.y >= rect.bottom() - strip))
            {
                hit.target = None;
                hit.selected_text = false;
                hit.link = None;
                hit.task = false;
                self.task_toggle = None;
                self.state.task_press = None;
            }
        }
        text_cursor(
            ui,
            self.sticky_bottom
                .map_or(rect, |y| rect.with_min_y(rect.top().max(y))),
            maximum,
            vertical_start,
            self.enabled && self.active.editable && !self.hover_selected,
        );
        self.state.gesture.set_viewport(rect);
        self.scroll_bounds = Some(SelectionBounds {
            viewport: rect,
            offset: scroll.state.clamped_offset(),
            maximum,
            cell_width,
        });
    }

    pub(super) fn paint_selection(
        &mut self,
        ui: &Ui,
        visual: &VisualLine,
        geometry: (Pos2, Rect),
        index: usize,
        cell_width: f32,
    ) {
        let selected = self
            .active
            .editor_buffer
            .as_ref()
            .expect("virtual document")
            .primary
            .range();
        if visual.is_mapped() || super::folding::projection(self.active).is_some() {
            let color = color(
                if self.focused || super::context_menu::owns(ui.ctx(), self.state.owner) {
                    crate::theme::ISLAND_DARK.editor.selection
                } else {
                    crate::theme::ISLAND_DARK.editor.inactive_selection
                },
            );
            if visual.is_mapped() {
                for r in selection_rows::mapped_bounds(
                    &self.active.document,
                    &selected,
                    visual,
                    geometry.0,
                    index,
                    cell_width,
                ) {
                    ui.painter().rect_filled(r, 2., color);
                }
            } else if let Some(r) = selection_rows::bounds(
                &self.active.document,
                &selected,
                visual,
                geometry,
                index,
                cell_width,
            ) {
                ui.painter().rect_filled(r, 2., color);
            }
            return;
        }
        if let Some(fill) = selection_rows::Fill::reserve(
            ui,
            &self.active.document,
            &selected,
            visual,
            geometry,
            index,
            cell_width,
        ) {
            self.fills.push(fill);
        }
    }

    pub(super) fn finish_selection(&self, ui: &Ui, cell_width: f32, palette: &EditorPalette) {
        let selected = self
            .active
            .editor_buffer
            .as_ref()
            .expect("virtual document")
            .primary
            .range();
        let rgb = if self.focused || super::context_menu::owns(ui.ctx(), self.state.owner) {
            palette.selection
        } else {
            palette.inactive_selection
        };
        selection_rows::Fill::draw(
            &self.fills,
            ui,
            &self.active.document,
            &selected,
            cell_width,
            palette,
            color(rgb),
        );
    }

    pub(super) fn auto_scroll(&self, ui: &Ui) {
        if self.focused
            && self
                .state
                .text_drag
                .as_ref()
                .is_some_and(text_drag::Drag::moving)
        {
            let [x, y] = self
                .active
                .scroll
                .unwrap_or_default()
                .map(|offset| offset as f32);
            text_drag::auto_scroll(ui, self.viewport_rect, vec2(x, y), self.max_scroll_y());
        }
    }

    pub(super) fn set_caret_rect(&mut self, visual: &VisualLine, origin: Pos2, row: Rect) {
        self.caret_rect = visual.local_rect(self.state.caret).map(|local| {
            let (y, height) = if visual.is_markdown() {
                (origin.y + local.top(), local.height().max(13.))
            } else {
                (row.top(), self.typography.line_height())
            };
            (
                Rect::from_min_size(
                    pos2(origin.x + local.left(), y),
                    vec2(metrics::EDITOR_CARET_WIDTH, height),
                ),
                origin.x,
            )
        });
    }

    pub(super) fn set_completion_anchor(
        &mut self,
        visual: &VisualLine,
        origin: Pos2,
        row: Rect,
        start: usize,
    ) {
        self.completion_anchor = visual.local_x(start).map(|x| {
            Rect::from_min_size(
                pos2(origin.x + x, row.top()),
                vec2(metrics::EDITOR_CARET_WIDTH, row.height()),
            )
        });
    }

    fn claim_focus(&self, ui: &Ui, actions: &mut Vec<Action>) {
        request_editor_focus(ui.ctx(), self.state.owner);
        if !self.state.logical_focus {
            // Подтверждённое попадание в редактор меняет владельца ввода,
            // даже если клик оставил прежнюю каретку и буфер не изменился.
            actions.push(Action::FocusEditor);
        }
    }

    pub(super) fn finish(
        mut self,
        ui: &Ui,
        palette: &EditorPalette,
        actions: &mut Vec<Action>,
    ) -> Option<Result<EditorBatch, Label>> {
        if let Some((at, expected)) = self.task_toggle {
            self.state.task_press = None;
            self.state.gesture.cancel();
            self.state.editing_focus = true;
            self.state.owned_last_frame = true;
            self.claim_focus(ui, actions);
            self.state.text_drag = None;
            self.state.vertical_goal = None;
            self.state.skip_reveal = true;
            self.state.store(ui.ctx());
            return Some(Ok(EditorBatch {
                id: self.active.id,
                epoch: self.active.epoch,
                generation: self.active.generation,
                revision: self.active.editor_buffer.as_ref().unwrap().revision,
                commands: vec![EditorInput::ToggleMarkdownTask { at, expected }],
            }));
        }
        if !self.enabled || ui.input(|input| !input.pointer.primary_down()) {
            self.state.task_press = None;
        }
        let paint_viewport = self.sticky_bottom.map_or(self.viewport_rect, |y| {
            self.viewport_rect
                .with_min_y(self.viewport_rect.top().max(y))
        });
        let mut focused = self.focused;
        let mut interrupt_ime = self.interrupt_previous;
        let mut commands = Vec::new();
        if self.previous_owner && !self.focused && self.enabled {
            commands.push(EditorInput::EndTyping);
        }
        if self.focused && self.overflow {
            caret::clear(ui.ctx());
            self.state.owned_last_frame = false;
            self.state.store(ui.ctx());
            return Some(Err(Label::EditorInputInterrupted));
        }
        let mut stale_commit = false;
        let mut composition_activity = false;
        let mut publish = false;
        let os = ui.ctx().os();
        let (delay, distance) = ui.ctx().options(|options| {
            (
                options.input_options.max_double_click_delay,
                options.input_options.max_click_dist,
            )
        });
        let time = ui.input(|input| input.time);
        let model = self
            .active
            .editor_buffer
            .as_ref()
            .expect("virtual document");
        let primary = self
            .primary_paste
            .take()
            .and_then(|paste| paste.command(ui, model.primary));
        let drag = (primary.is_none()
            && self.focused
            && !self.projecting
            && self.active.editable
            && !self.state.owns_composition
            && !self.state.comment_link.held(model.revision))
        .then(|| {
            text_drag::route(
                ui,
                &mut self.state.text_drag,
                &mut self.state.gesture,
                model,
                &self.pointer,
                (delay, distance),
            )
        })
        .flatten();
        if let Some(primary) = primary {
            focused = true;
            interrupt_ime |= self.state.cancel_composition();
            self.state.gesture.cancel();
            self.state.comment_link.cancel();
            self.state.vertical_goal = None;
            self.state.skip_reveal = false;
            commands.clear();
            commands.push(primary);
        } else if let Some(drag) = drag {
            self.state.vertical_goal = None;
            drag.paint(ui, paint_viewport, color(palette.caret));
            self.state.skip_reveal = true;
            if drag.interrupt_ime {
                self.state.invalid_ime_commit = true;
                interrupt_ime = true;
            }
            commands.extend(drag.command);
        } else if self.links_current()
            && let Some(link) = self.state.comment_link.route(
                ui,
                model.revision,
                &self.pointer,
                distance,
                self.active.editable,
            )
        {
            // Один явный переход не меняет диапазон и не делит пакет
            // с вводом, который мог попасть в этот же кадр.
            focused = true;
            self.state.vertical_goal = None;
            self.state.gesture.cancel();
            self.state.skip_reveal = true;
            if let comment_link::Outcome::Open(range) = link {
                commands.clear();
                commands.push(EditorInput::OpenCommentLink { range });
            }
        } else if self.enabled {
            if !self.links_current() {
                self.state.comment_link.cancel();
            }
            let height = self.viewport_rect.height();
            let plan = (focused && !self.state.owns_composition)
                .then(|| {
                    vertical::Plan::build(
                        ui,
                        self.active,
                        height,
                        self.state.vertical_goal,
                        palette,
                        self.markdown,
                        self.markdown_geometry.as_deref(),
                    )
                })
                .flatten();
            let mut surrounding_blocked = false;
            let (surrounding_packet, preserve_commit) = ui.input(|input| {
                (
                    composition::surrounding_packet(&input.events),
                    // При неоднозначном middle + Commit не вставляем PRIMARY,
                    // но и не уничтожаем подтверждение действующей IME.
                    self.state.owns_composition
                        && input.events.iter().any(|event| matches!(event, Event::MiddleClickPaste{..}))
                        && input.events.iter().any(|event| matches!(event, Event::Ime(ImeEvent::Commit(text)) if !text.is_empty())),
                )
            });
            let timer_input = ui.input(|input| {
                !input
                    .raw
                    .events
                    .iter()
                    .any(|e| selection_event_is_ambiguous(e, self.state.owns_composition))
            });
            ui.input_mut(|input| {
                input.events.retain_mut(|event| {
                    let hit = |pos, kind| {
                        self.pointer
                            .iter()
                            .find(|hit| hit.pos == pos && hit.kind == kind)
                            .and_then(|hit| hit.target.as_ref())
                    };
                    let command = match event {
                        Event::PointerButton { pos, .. }
                            if self
                                .focused_overlays
                                .iter()
                                .flatten()
                                .any(|bounds| bounds.contains(*pos)) =>
                        {
                            return true;
                        }
                        Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed: true,
                            modifiers,
                            ..
                        } => {
                            if self
                                .pointer
                                .iter()
                                .any(|h| h.pos == *pos && h.kind == PointerKind::Press && h.task)
                            {
                                focused = true;
                                interrupt_ime |= self.state.cancel_composition();
                                self.state.gesture.cancel();
                                return true;
                            }
                            let target = hit(*pos, PointerKind::Press);
                            let was_focused = focused;
                            focused = target.is_some();
                            interrupt_ime |= self.state.cancel_composition();
                            if let Some(target) = target {
                                let command = self.state.gesture.press(
                                    target,
                                    *pos,
                                    time,
                                    (delay, distance),
                                    modifiers.shift,
                                    modifiers.is_none(),
                                );
                                if let Some(bounds) = self.scroll_bounds {
                                    self.state.gesture.set_viewport(bounds.viewport);
                                }
                                Some(command)
                            } else {
                                self.state.gesture.cancel();
                                was_focused.then_some(EditorInput::EndTyping)
                            }
                        }
                        Event::PointerMoved(pos)
                            if self.state.gesture.has_drag_movement(*pos, distance) =>
                        {
                            let scrolling = timer_input
                                && self.scroll_bounds.is_some_and(|bounds| {
                                    self.state.gesture.scroll_moved(
                                        *pos,
                                        bounds.viewport,
                                        bounds.offset,
                                        bounds.maximum,
                                        time,
                                    )
                                });
                            if scrolling {
                                None
                            } else {
                                hit(*pos, PointerKind::Move).and_then(|target| {
                                    self.state.gesture.move_to(target, *pos, distance)
                                })
                            }
                        }
                        Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed: false,
                            ..
                        } => {
                            let preserve = self.scroll_bounds.is_some_and(|bounds| {
                                self.state
                                    .gesture
                                    .preserve_timed_release(*pos, bounds.viewport)
                            });
                            let command = hit(*pos, PointerKind::Release)
                                .filter(|_| {
                                    !preserve
                                        && self.state.gesture.has_drag_movement(*pos, distance)
                                })
                                .and_then(|target| {
                                    self.state.gesture.move_to(target, *pos, distance)
                                });
                            publish |= self.state.gesture.release(*pos, time, distance);
                            command
                        }
                        Event::PointerButton {
                            pressed: true,
                            button: PointerButton::Middle,
                            ..
                        } if preserve_commit => None,
                        Event::PointerButton { pressed: true, .. } if focused => {
                            interrupt_ime |= self.state.cancel_composition();
                            Some(EditorInput::EndTyping)
                        }
                        Event::WindowFocused(false) => {
                            let was_focused = focused;
                            focused = false;
                            self.state.gesture.cancel();
                            interrupt_ime |= self.state.cancel_composition();
                            was_focused.then_some(EditorInput::EndTyping)
                        }
                        Event::WindowFocused(true) => {
                            focused = self.focused;
                            None
                        }
                        _ if !focused => None,
                        Event::Ime(_) if !self.active.editable => return false,
                        Event::Ime(ImeEvent::Preedit { text, .. } | ImeEvent::Commit(text))
                            if matches!(text.as_str(), "\n" | "\r") =>
                        {
                            return false;
                        }
                        Event::Ime(ImeEvent::Preedit {
                            text,
                            active_range_chars,
                        }) => {
                            if surrounding_blocked {
                                return false;
                            }
                            // Wayland подтверждает даже пустое состояние IME
                            // после обновления позиции каретки. Без видимого
                            // изменения это не активность пользователя и не
                            // повод запускать следующий кадр.
                            if text.is_empty()
                                && self.state.preedit.is_empty()
                                && !self.state.preedit_active
                            {
                                return false;
                            }
                            let mut next = composition::Preview::default();
                            next.update(text, active_range_chars.clone());
                            composition_activity |= next != self.state.preedit;
                            self.state.preedit_active = !text.is_empty();
                            if self.state.preedit_active {
                                self.state.vertical_goal = None;
                                if !self.state.owns_composition {
                                    commands.push(EditorInput::EndTyping);
                                    composition_activity = true;
                                }
                                self.state.invalid_ime_commit = false;
                                self.state.owns_composition = true;
                                self.state.composition_revision = Some(model.revision);
                            }
                            self.state.preedit = next;
                            self.state.projection_dirty = self.preview_rendered.as_ref()
                                != (!self.state.preedit.is_empty()).then_some(&self.state.preedit);
                            return false;
                        }
                        Event::Ime(ImeEvent::DeleteSurrounding {
                            before_chars,
                            after_chars,
                        }) => {
                            let valid_owner = !self.state.invalid_ime_commit
                                && (self.previous_owner || self.state.owns_composition);
                            if !valid_owner
                                || !surrounding_packet
                                || commands
                                    .iter()
                                    .any(|cmd| !matches!(cmd, EditorInput::EndTyping))
                            {
                                interrupt_ime |= self.state.cancel_composition();
                                self.state.invalid_ime_commit = true;
                                surrounding_blocked = true;
                                composition_activity = true;
                                return false;
                            }
                            composition_activity = true;
                            Some(EditorInput::DeleteSurrounding {
                                source: model.primary,
                                before_chars: *before_chars,
                                after_chars: *after_chars,
                            })
                        }
                        Event::Ime(ImeEvent::Commit(text)) => {
                            if text.is_empty()
                                && !self.state.owns_composition
                                && self.state.preedit.is_empty()
                            {
                                return false;
                            }
                            composition_activity = true;
                            let valid_owner = !self.state.invalid_ime_commit
                                && (self.previous_owner || self.state.owns_composition);
                            let had_composition = self.state.owns_composition;
                            self.state.preedit.clear();
                            self.state.owns_composition = false;
                            self.state.composition_revision = None;
                            self.state.preedit_active = false;
                            if !valid_owner && text.is_empty() {
                                return false;
                            }
                            self.state.invalid_ime_commit = false;
                            if !valid_owner && !text.is_empty() {
                                stale_commit = true;
                                return false;
                            }
                            if !text.is_empty() && !had_composition {
                                // Некоторые IME сразу подтверждают текст без
                                // Preedit; это тоже завершение серии автопар.
                                commands.push(EditorInput::EndTyping);
                            }
                            (!text.is_empty()).then(|| EditorInput::ImeCommit(std::mem::take(text)))
                        }
                        Event::Key {
                            key: Key::Escape,
                            pressed: true,
                            ..
                        } if self.state.owns_composition => {
                            interrupt_ime |= self.state.cancel_composition();
                            return false;
                        }
                        Event::Text(_) | Event::Key { .. } if self.state.preedit_active => {
                            return false;
                        }
                        Event::Cut if self.state.preedit_active => None,
                        _ => {
                            let command =
                                if let Some(motion) = vertical::Motion::from_event(
                                    event,
                                    height,
                                    self.typography.line_height(),
                                ) {
                                    let exact = plan.as_ref().filter(|plan| plan.motion == motion);
                                    self.state.vertical_goal = exact.map(|plan| plan.goal);
                                    Some(exact.map_or_else(
                                        || motion.command(None),
                                        |plan| plan.command(),
                                    ))
                                } else {
                                    keyboard_event(event, os)
                                };
                            if command.is_some() && self.state.owns_composition {
                                // Вставка из буфера обмена или новая команда
                                // после пустого preview отменяет старую IME.
                                interrupt_ime |= self.state.cancel_composition();
                            }
                            command
                        }
                    };
                    let Some(mut command) = command else {
                        return true;
                    };
                    if commands.is_empty()
                        && let EditorInput::Move { direction, extend } = command
                    {
                        // Plain horizontal navigation treats a folded placeholder as one atom.
                        let delta = match direction {
                            EditorMove::Left => -1,
                            EditorMove::Right => 1,
                            _ => 0,
                        };
                        if delta != 0
                            && (extend || model.primary.head == model.primary.anchor)
                            && let Some(byte) = super::folding::adjacent_boundary(
                                self.active,
                                model.primary.head,
                                delta,
                            )
                        {
                            command = EditorInput::SetCaret { byte, extend };
                            publish |= extend;
                        }
                    }
                    if !self.active.editable && !command.permitted_read_only() {
                        return false;
                    }
                    if !matches!(
                        command,
                        EditorInput::MoveVertical { .. }
                            | EditorInput::ScrollRows(_)
                            | EditorInput::Copy
                    ) {
                        self.state.vertical_goal = None;
                    }
                    self.state.skip_reveal =
                        matches!(event, Event::PointerButton { .. } | Event::PointerMoved(_));
                    if !self.state.skip_reveal {
                        self.state.gesture.cancel();
                    }
                    if publishes_keyboard_selection(&command) && !self.state.gesture.dragging() {
                        publish = true;
                    }
                    commands.push(command);
                    // Физические события мыши видны самим egui-контролам;
                    // события ввода принадлежат только этой поверхности.
                    matches!(event, Event::PointerButton { .. } | Event::PointerMoved(_))
                });
            });
            if focused
                && self.state.gesture.timer_active()
                && let Some(bounds) = self.scroll_bounds
                && let Some(pos) = ui.input(|input| {
                    input
                        .pointer
                        .latest_pos()
                        .filter(|_| input.pointer.primary_down())
                })
                && let Some(lead) = self.state.gesture.lead()
            {
                let doc = &self.active.document;
                let row = super::folding::visual(self.active, doc.line_index(lead));
                let range = super::folding::row_range(self.active, row)
                    .unwrap_or_else(|| doc.line_range(doc.line_index(lead)));
                // No timed wake once no real text position lies ahead.
                let dx = self.state.gesture.timer_direction(0);
                let dy = self.state.gesture.timer_direction(1);
                if (dx < 0 && lead <= range.start) || (dx > 0 && lead >= range.end) {
                    self.state.gesture.stop_scroll_axis(0);
                }
                if (dy < 0 && lead == 0) || (dy > 0 && lead == doc.text.len()) {
                    self.state.gesture.stop_scroll_axis(1);
                }
                let step = self.state.gesture.tick(time, commands.is_empty());
                if step.x != 0 || step.y != 0 {
                    match timed_selection::target(
                        ui,
                        self.active,
                        palette,
                        self.markdown,
                        lead,
                        [step.x, step.y],
                        bounds.cell_width,
                    ) {
                        Some(hit) if hit.byte != lead => {
                            if let Some(command) = self.state.gesture.move_timed(
                                &hit,
                                pos,
                                distance,
                                if step.y != 0 { step.y } else { step.x },
                            ) {
                                let expected = match &command {
                                    EditorInput::SetCaret { byte, extend: true } => {
                                        msstudio::editor_engine::Selection {
                                            anchor: model.primary.anchor,
                                            head: *byte,
                                        }
                                    }
                                    EditorInput::SetSelection { anchor, head } => {
                                        msstudio::editor_engine::Selection {
                                            anchor: *anchor,
                                            head: *head,
                                        }
                                    }
                                    _ => model.primary,
                                };
                                if self.state.gesture.lead() == Some(lead) {
                                    if step.x != 0 {
                                        self.state.gesture.stop_scroll_axis(0);
                                    }
                                    if step.y != 0 {
                                        self.state.gesture.stop_scroll_axis(1);
                                    }
                                }
                                if expected != model.primary {
                                    self.state.timer_reveal =
                                        Some((model.revision, expected, self.viewport_rect));
                                    self.state.skip_reveal = false;
                                    self.state.vertical_goal = None;
                                    commands.push(command);
                                    ui.ctx().request_repaint();
                                }
                            }
                        }
                        _ => {
                            if step.x != 0 {
                                self.state.gesture.stop_scroll_axis(0);
                            }
                            if step.y != 0 {
                                self.state.gesture.stop_scroll_axis(1);
                            }
                        }
                    }
                }
                if self.state.gesture.timer_active()
                    && let Some(delay) = step.repaint
                {
                    ui.ctx().request_repaint_after(delay);
                }
            }
        }
        if self.enabled || !self.state.logical_focus {
            self.state.editing_focus = focused;
        }
        self.state.owned_last_frame = focused;
        if composition_activity || interrupt_ime || focused != self.focused {
            // Смена фактического фокуса меняет отображение цветного текста
            // даже без изменения каретки или содержимого.
            ui.ctx().request_repaint();
        }
        if focused {
            self.claim_focus(ui, actions);
            if self.projecting {
                if self.active.editable
                    && let Some(rect) = self.projection_cursor
                {
                    let global = ui
                        .ctx()
                        .layer_transform_to_global(ui.layer_id())
                        .unwrap_or_default();
                    ui.output_mut(|output| {
                        output.ime = Some(IMEOutput {
                            purpose: IMEPurpose::Normal,
                            rect: global * self.viewport_rect,
                            cursor_rect: global * rect,
                            should_interrupt_composition: interrupt_ime,
                        })
                    });
                }
            } else if let Some((rect, left)) = self.caret_rect {
                let mut ime_rect = rect;
                if !self
                    .state
                    .text_drag
                    .as_ref()
                    .is_some_and(text_drag::Drag::moving)
                {
                    if self.state.preedit.is_empty() {
                        caret::paint_virtual(
                            ui,
                            self.state.owner,
                            self.state.caret,
                            (rect, left),
                            paint_viewport,
                            composition_activity
                                || interrupt_ime
                                || !self.previous_owner
                                || self.revision_changed
                                || self.prepaint_activity
                                || commands.iter().any(wakes_caret)
                                || self.pointer.iter().any(|hit| {
                                    hit.kind == PointerKind::Press && hit.target.is_some()
                                }),
                            color(palette.caret),
                        );
                    } else {
                        ime_rect = self.state.preedit.paint(
                            ui,
                            composition::Target {
                                document: &self.active.document,
                                selection: model.primary,
                                row: self.composition_row,
                                caret: rect,
                                clip: paint_viewport,
                                owner: self.state.owner,
                                restart: composition_activity,
                            },
                            palette,
                        );
                    }
                }
                if self.active.editable {
                    let global = ui
                        .ctx()
                        .layer_transform_to_global(ui.layer_id())
                        .unwrap_or_default();
                    if self.state.preedit.is_empty() && paint_viewport.intersects(rect) {
                        super::completion::remember_anchor(
                            ui.ctx(),
                            self.state.owner,
                            global * self.completion_anchor.unwrap_or(rect),
                        );
                    }
                    ui.output_mut(|output| {
                        output.ime = Some(IMEOutput {
                            purpose: IMEPurpose::Normal,
                            rect: global * self.viewport_rect,
                            cursor_rect: global * ime_rect,
                            should_interrupt_composition: interrupt_ime,
                        });
                    });
                }
            }
        } else {
            caret::clear(ui.ctx());
            if ui.is_enabled() {
                ui.memory_mut(|memory| memory.surrender_focus(self.state.owner));
            }
        }
        self.state.store(ui.ctx());
        if stale_commit {
            return Some(Err(Label::EditorInputInterrupted));
        }
        if publish {
            commands.push(EditorInput::PublishSelection);
        }
        if commands.len() > MAX_PLATFORM_EVENTS {
            return Some(Err(Label::EditorInputInterrupted));
        }
        if commands.is_empty() {
            return None;
        }
        let revision = self
            .active
            .editor_buffer
            .as_ref()
            .expect("virtual document")
            .revision;
        Some(Ok(EditorBatch {
            id: self.active.id,
            epoch: self.active.epoch,
            generation: self.active.generation,
            revision,
            commands,
        }))
    }
}

/// Default editable text cursor. Preserve explicit row controls, links,
/// resize or DnD cursors; only the real text viewport owns this default.
fn text_cursor(ui: &Ui, mut rect: Rect, maximum: Vec2, vertical_start: f32, enabled: bool) {
    if !enabled || ui.ctx().output(|o| o.cursor_icon != CursorIcon::Default) {
        return;
    }
    let strip = metrics::SCROLLBAR_WIDTH + metrics::SCROLLBAR_EDGE_INSET;
    if maximum.y > 0.
        && ui.input(|input| {
            input
                .pointer
                .hover_pos()
                .is_some_and(|pos| pos.y >= vertical_start)
        })
    {
        rect.max.x -= strip;
    }
    if maximum.x > 0. {
        rect.max.y -= strip;
    }
    if rect.is_positive() && ui.rect_contains_pointer(rect) {
        ui.ctx().set_cursor_icon(CursorIcon::Text);
    }
}

fn bounded_pointer(pos: Pos2, document: Rect, viewport: Rect) -> Pos2 {
    pos2(
        pos.x.clamp(
            document.left(),
            (document.right() - 1.).max(document.left()),
        ),
        pos.y.clamp(
            viewport.top() + f32::from(CONTENT_TOP),
            (viewport.bottom() - 1.).max(viewport.top() + f32::from(CONTENT_TOP)),
        ),
    )
}

/// Скролл меняется только при выходе каретки за viewport, а не
/// после каждой клавиши или при обычной ручной прокрутке.
fn ensure_visible(coordinate: f32, scroll: f32, viewport: f32, extent: f32) -> f32 {
    if coordinate < scroll {
        coordinate.max(0.)
    } else {
        scroll.max(coordinate + extent - viewport)
    }
}

fn keyboard_event(event: &mut Event, os: eframe::egui::os::OperatingSystem) -> Option<EditorInput> {
    match event {
        Event::Text(text) if !text.is_empty() && !matches!(text.as_str(), "\n" | "\r") => {
            Some(EditorInput::Type(std::mem::take(text)))
        }
        Event::Paste(text) if !text.is_empty() => Some(EditorInput::Insert(std::mem::take(text))),
        Event::Copy => Some(EditorInput::Copy),
        Event::Cut => Some(EditorInput::Cut),
        Event::Key {
            key,
            physical_key,
            pressed: true,
            modifiers,
            ..
        } => key_command(*key, *physical_key, *modifiers, os),
        _ => None,
    }
}

/// Эти команды обслуживают состояние, буфер обмена или прокрутку,
/// но не перемещают каретку и не редактируют документ.
fn wakes_caret(command: &EditorInput) -> bool {
    !matches!(
        command,
        EditorInput::EndTyping
            | EditorInput::PublishSelection
            | EditorInput::Copy
            | EditorInput::ScrollRows(_)
    )
}

fn publishes_keyboard_selection(command: &EditorInput) -> bool {
    matches!(
        command,
        EditorInput::SelectAll
            | EditorInput::Move { extend: true, .. }
            | EditorInput::MoveVertical { extend: true, .. }
            | EditorInput::Operation(_)
            | EditorInput::ExpandSelection { .. }
            | EditorInput::Undo
            | EditorInput::Redo
    )
}

#[cfg(test)]
mod tests {
    use crate::{presentation::EditorMove, ui::test_support::HeadlessContextExt};
    use std::path::Path;

    use eframe::egui::{Modifiers, RawInput, UiBuilder};
    use msstudio::editor_engine::{EditorBuffer, Selection, TextLimit};

    use crate::{
        presentation::BufferView,
        theme::ISLAND_DARK,
        workspace::{FileId, PreviewText},
    };

    use super::*;

    fn fixture() -> EditorDocument {
        let buffer = EditorBuffer::new("x = 'Ж'\n".into(), TextLimit::default()).unwrap();
        EditorDocument {
            folding: None,
            nbt_edit: None,
            epoch: 1,
            id: FileId::Live(7),
            generation: 1,
            editable: true,
            editor_buffer: Some(BufferView {
                revision: buffer.revision(),
                caret_count: 1,
                primary: Selection::caret(0),
                displayed_caret: 0,
            }),
            document: PreviewText::for_path(buffer.text().to_owned(), Path::new("test.toml")),
            caret: (1, 1),
            scroll: None,
            restore_scroll: false,
            reveal_caret: false,
        }
    }

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn comment_shortcut_uses_physical_slash_independent_of_logical_layout() {
        use crate::presentation::EditorOperation;
        use eframe::egui::os::OperatingSystem;

        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        let cmd = Modifiers::MAC_CMD | Modifiers::COMMAND;
        let event = |logical, physical, modifiers, pressed, os| {
            keyboard_event(
                &mut Event::Key {
                    key: logical,
                    physical_key: physical,
                    pressed,
                    repeat: false,
                    modifiers,
                },
                os,
            )
        };
        for (os, primary) in [
            (OperatingSystem::Nix, ctrl),
            (OperatingSystem::Windows, ctrl),
            (OperatingSystem::Mac, cmd),
        ] {
            for (logical, physical) in [
                (Key::Slash, Some(Key::Slash)),
                (Key::Slash, None),
                (Key::Slash, Some(Key::Num7)),
                (Key::Period, Some(Key::Slash)),
                (Key::A, Some(Key::Slash)),
            ] {
                assert!(matches!(
                    event(logical, physical, primary, true, os),
                    Some(EditorInput::Operation(EditorOperation::ToggleComment))
                ));
                assert!(is_prepaint_event(
                    &Event::Key {
                        key: logical,
                        physical_key: physical,
                        pressed: true,
                        repeat: false,
                        modifiers: primary,
                    },
                    os
                ));
            }
            for (physical, mods, pressed) in [
                (Some(Key::Period), primary, true),
                (None, primary, true),
                (Some(Key::Slash), Modifiers::NONE, true),
                (Some(Key::Slash), primary | Modifiers::SHIFT, true),
                (Some(Key::Slash), primary | Modifiers::ALT, true),
                (Some(Key::Slash), primary, false),
            ] {
                assert!(event(Key::Period, physical, mods, pressed, os).is_none());
            }
        }
        assert!(matches!(
            event(Key::A, Some(Key::A), ctrl, true, OperatingSystem::Nix),
            Some(EditorInput::SelectAll)
        ));
        let mut text = Event::Text(".".into());
        assert!(matches!(
            keyboard_event(&mut text, OperatingSystem::Nix),
            Some(EditorInput::Type(value)) if value == "."
        ));
    }

    fn route(
        ctx: &Context,
        document: &EditorDocument,
        active: bool,
        frozen: bool,
        events: Vec<Event>,
    ) -> Option<Result<EditorBatch, Label>> {
        route_with_control(ctx, document, active, frozen, events, None)
    }

    fn route_with_control(
        ctx: &Context,
        document: &EditorDocument,
        active: bool,
        frozen: bool,
        events: Vec<Event>,
        control: Option<Rect>,
    ) -> Option<Result<EditorBatch, Label>> {
        let rect = Rect::from_min_size(pos2(40., 70.), vec2(400., 260.));
        let mut batch = None;
        ctx.run_headless_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 480.))),
                events,
                ..Default::default()
            },
            |ui| {
                let disable = if frozen {
                    UiBuilder::new().disabled()
                } else {
                    UiBuilder::new()
                };
                ui.scope_builder(disable, |child| {
                    let owner = widget_id(document.epoch, document.id, document.generation);
                    let mut surface =
                        Surface::new(child, document, owner, rect, rect, active, false).unwrap();
                    // Имитируем уже подтверждённое попадание после виртуальной
                    // раскладки; сами границы проверяются тестами viewport.
                    if let Some(paste) = &mut surface.primary_paste {
                        paste.set_test_target(2);
                    }
                    for hit in &mut surface.pointer {
                        hit.target = Some(Hit::test_at(2));
                        hit.selected_text = true;
                        hit.link = (hit.pos.x <= 120.)
                            .then(|| document.document.links().first().cloned())
                            .flatten();
                        hit.drop_target = rect.contains(hit.pos).then_some(text_drag::Target {
                            byte: 2,
                            caret: Rect::from_min_size(hit.pos, vec2(0., 20.)),
                        });
                    }
                    if let Some(bounds) = control {
                        surface.exclude_control_presses(bounds);
                    }
                    batch = surface.finish(child, &ISLAND_DARK.editor, &mut Vec::new());
                });
            },
        )
        .drop_without_applying_deltas();
        batch
    }

    #[test]
    fn editable_cursor_only_owns_text_and_never_overrides_an_explicit_cursor() {
        let ctx = Context::default();
        let rect = Rect::from_min_size(pos2(40., 70.), vec2(400., 260.));
        let frame = |pos, enabled, previous| {
            ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 480.))),
                    events: vec![Event::PointerMoved(pos)],
                    ..Default::default()
                },
                |ui| {
                    ui.ctx().set_cursor_icon(previous);
                    text_cursor(ui, rect, vec2(500., 2000.), rect.top(), enabled);
                },
            )
            .platform_output
            .cursor_icon
        };
        assert_eq!(
            frame(rect.center(), true, CursorIcon::Default),
            CursorIcon::Text
        );
        for at in [
            pos2(30., 80.),
            rect.right_center() - vec2(1., 0.),
            rect.center_bottom() - vec2(0., 1.),
        ] {
            assert_eq!(frame(at, true, CursorIcon::Default), CursorIcon::Default);
        }
        assert_eq!(
            frame(rect.center(), false, CursorIcon::Default),
            CursorIcon::Default
        );
        assert_eq!(
            frame(rect.center(), true, CursorIcon::PointingHand),
            CursorIcon::PointingHand
        );
        assert_eq!(
            frame(rect.center(), true, CursorIcon::Move),
            CursorIcon::Move
        );
    }

    #[test]
    fn stationary_outside_selection_uses_timer_and_release_keeps_accepted_lead() {
        use super::super::test_fixture;
        let ctx = Context::default();
        let _studio = crate::ui::Studio::demo(
            &ctx,
            crate::localization::Localization::russian(),
            false,
            false,
            false,
        );
        let source = "0123456789\n".repeat(100);
        let (mut workspace, mut document) = test_fixture::editor(&source, "a.txt", true);
        let rect = Rect::from_min_size(pos2(40., 70.), vec2(400., 260.));
        let press = pos2(100., 110.);
        let outside = pos2(100., 370.);
        let event = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut frame = |time, events, active, expected_reveal| {
            let mut batch = None;
            ctx.run_headless_ui(
                RawInput {
                    time: Some(time),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 480.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let owner = widget_id(document.epoch, document.id, document.generation);
                    let mut surface =
                        Surface::new(ui, &document, owner, rect, rect, active, false).unwrap();
                    assert_eq!(surface.needs_reveal(), expected_reveal);
                    surface.state.gesture.set_viewport(rect);
                    surface.scroll_bounds = Some(SelectionBounds {
                        viewport: rect,
                        offset: Vec2::ZERO,
                        maximum: vec2(500., 2000.),
                        cell_width: 8.,
                    });
                    for hit in &mut surface.pointer {
                        hit.target = Some(Hit::test_at(if hit.kind == PointerKind::Press {
                            2
                        } else {
                            source.len()
                        }));
                    }
                    batch = surface.finish(ui, &ISLAND_DARK.editor, &mut Vec::new());
                },
            )
            .drop_without_applying_deltas();
            test_fixture::apply(&ctx, &mut workspace, &mut document, batch, vec![]);
            document.editor_buffer.as_ref().unwrap().primary
        };
        assert_eq!(
            frame(
                1.,
                vec![Event::PointerMoved(press), event(press, true)],
                true,
                false
            ),
            Selection::caret(2)
        );
        assert_eq!(
            frame(1.01, vec![Event::PointerMoved(outside)], true, false),
            Selection::caret(2)
        );
        assert_eq!(frame(1.05, vec![], true, false), Selection::caret(2));
        let selected = frame(1.111, vec![], true, false);
        assert_eq!(selected.anchor, 2);
        assert_eq!(selected.head / 11, 3);
        assert_eq!(
            frame(
                1.12,
                vec![Event::Ime(ImeEvent::Preedit {
                    text: String::new(),
                    active_range_chars: None
                })],
                true,
                true
            ),
            selected
        );
        let later = frame(1.211, vec![], true, false);
        assert!(later.head > selected.head);
        assert_eq!(frame(1.22, vec![event(outside, false)], true, true), later);
        assert_eq!(frame(2., vec![], true, false), later);
        // A later independent capture cannot keep ticking after losing its owner.
        frame(
            3.,
            vec![Event::PointerMoved(press), event(press, true)],
            true,
            false,
        );
        frame(3.01, vec![Event::PointerMoved(outside)], true, false);
        let lost = frame(3.02, vec![Event::WindowFocused(false)], false, false);
        assert_eq!(frame(4., vec![], false, false), lost);
    }

    #[test]
    fn vertical_keys_preserve_shaped_x_through_a_short_row_with_shift() {
        let ctx = Context::default();
        let source = "a\tБx\nq\n0123456789\n";
        let mut document = fixture();
        document.document = PreviewText::for_path(source.into(), Path::new("x.txt"));
        let start = Selection::caret(2);
        let short_end = source.find("q\n").unwrap() + 1;
        document.editor_buffer.as_mut().unwrap().primary = start;
        let first = route(
            &ctx,
            &document,
            true,
            false,
            vec![key(Key::ArrowDown, Modifiers::NONE)],
        )
        .and_then(Result::ok)
        .expect("команды вертикальной навигации");
        assert!(
            matches!(first.commands.as_slice(), [EditorInput::MoveVertical {
            rows: 1, page_scroll: false, extend: false, exact: Some((from, to))
        }] if *from == start && *to == short_end)
        );

        let short = Selection::caret(short_end);
        document.editor_buffer.as_mut().unwrap().primary = short;
        let model = document.editor_buffer.as_ref().unwrap();
        let mut target = Some(EditorBatch {
            id: document.id,
            epoch: document.epoch,
            generation: document.generation,
            revision: model.revision,
            commands: Vec::new(),
        });
        ctx.run_headless_ui(
            RawInput {
                events: vec![Event::Copy],
                ..Default::default()
            },
            |ui| {
                let input = take_prepaint_input(ui.ctx(), target.take().unwrap())
                    .expect("copy uses the prepaint route");
                assert!(matches!(input.commands.as_slice(), [EditorInput::Copy]));
                let owner = widget_id(document.epoch, document.id, document.generation);
                let rect = Rect::from_min_size(pos2(40., 70.), vec2(400., 260.));
                let surface = Surface::new(ui, &document, owner, rect, rect, true, false).unwrap();
                assert!(surface.state.vertical_goal.is_some());
                assert!(
                    surface
                        .finish(ui, &ISLAND_DARK.editor, &mut Vec::new())
                        .is_none()
                );
            },
        )
        .drop_without_applying_deltas();
        let shift = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        let second = route(
            &ctx,
            &document,
            true,
            false,
            vec![key(Key::ShiftLeft, shift), key(Key::ArrowDown, shift)],
        )
        .and_then(Result::ok)
        .expect("команды вертикальной навигации");
        // После tab визуальный X дальше двух колонок; короткая строка
        // не сбрасывает его до своей единственной колонки.
        let long = short_end + 1;
        let destination = match second.commands.as_slice() {
            [
                EditorInput::MoveVertical {
                    rows: 1,
                    page_scroll: false,
                    extend: true,
                    exact: Some((from, to)),
                },
                EditorInput::PublishSelection,
            ] if *from == short && (*to > long + 2 && *to < long + 10) => *to,
            _ => panic!("неожиданный пакет вертикальной навигации"),
        };

        // Горизонтальная команда завершает серию вертикальных движений.
        document.editor_buffer.as_mut().unwrap().primary = Selection {
            anchor: short_end,
            head: destination,
        };
        let _ = route(
            &ctx,
            &document,
            true,
            false,
            vec![key(Key::End, Modifiers::NONE)],
        );
        assert!(Interaction::previous(&ctx).unwrap().vertical_goal.is_none());
    }

    #[test]
    fn mixed_page_uses_domain_order_and_plain_page_waits_for_the_viewport() {
        let ctx = Context::default();
        let document = fixture();
        let os = eframe::egui::os::OperatingSystem::Nix;
        assert!(!is_prepaint_event(&key(Key::PageDown, Modifiers::NONE), os));
        assert!(!is_prepaint_event(&key(Key::ArrowUp, Modifiers::NONE), os));

        let eof = document.document.text.len();
        let page = route(
            &ctx,
            &document,
            true,
            false,
            vec![key(Key::PageDown, Modifiers::NONE)],
        )
        .and_then(Result::ok)
        .expect("команды вертикальной навигации");
        assert!(
            matches!(page.commands.as_slice(), [EditorInput::MoveVertical {
            rows: 11, page_scroll: true, extend: false, exact: Some((from, to))
        }] if *from == Selection::caret(0) && *to == eof)
        );
        assert!(!has_document_input(&page));

        let batch = route(
            &ctx,
            &document,
            true,
            false,
            vec![
                Event::Text("Ж".into()),
                key(Key::PageUp, Modifiers::NONE),
                key(Key::ArrowDown, Modifiers::NONE),
            ],
        )
        .and_then(Result::ok)
        .expect("команды вертикальной навигации");
        assert!(matches!(batch.commands.as_slice(), [
            EditorInput::Type(ch),
            EditorInput::MoveVertical { rows: -11, page_scroll: true, exact: None, .. },
            EditorInput::MoveVertical { rows: 1, page_scroll: false, exact: None, .. }
        ] if ch == "Ж"));
    }

    #[test]
    fn strict_vertical_arrows_use_document_edges_and_control_only_scrolls_viewport() {
        let ctx = Context::default();
        let mut document = selected_fixture(1, 1);
        let source = "012\nabcdef";
        document.document = PreviewText::for_path(source.into(), Path::new("x.txt"));
        let up = route(
            &ctx,
            &document,
            true,
            false,
            vec![key(Key::ArrowUp, Modifiers::NONE)],
        )
        .and_then(Result::ok)
        .expect("up");
        assert!(
            matches!(up.commands.as_slice(), [EditorInput::MoveVertical {
            exact: Some((from, 0)), rows: -1, page_scroll: false, ..
        }] if *from == Selection::caret(1))
        );
        assert!(Interaction::previous(&ctx).unwrap().vertical_goal.is_some());

        document.editor_buffer.as_mut().unwrap().primary = Selection::caret(0);
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        let event = key(Key::ArrowDown, ctrl);
        for os in [
            eframe::egui::os::OperatingSystem::Nix,
            eframe::egui::os::OperatingSystem::Windows,
        ] {
            ctx.set_os(os);
            assert!(!is_prepaint_event(&event, os));
            let scroll = route(&ctx, &document, true, false, vec![event.clone()])
                .and_then(Result::ok)
                .expect("scroll");
            assert!(matches!(
                scroll.commands.as_slice(),
                [EditorInput::ScrollRows(1)]
            ));
            assert!(Interaction::previous(&ctx).unwrap().vertical_goal.is_some());
        }

        document.editor_buffer.as_mut().unwrap().primary = Selection::caret(5);
        let down = route(
            &ctx,
            &document,
            true,
            false,
            vec![key(Key::ArrowDown, Modifiers::NONE)],
        )
        .and_then(Result::ok)
        .expect("down");
        assert!(
            matches!(down.commands.as_slice(), [EditorInput::MoveVertical {
            exact: Some((from, to)), rows: 1, page_scroll: false, ..
        }] if *from == Selection::caret(5) && *to == source.len())
        );
    }

    #[test]
    fn page_displacement_is_single_use_and_stamped_to_owner_revision_and_frame() {
        let ctx = Context::default();
        let document = fixture();
        let revision = document.editor_buffer.as_ref().unwrap().revision;
        let owner = Id::unique("page-owner");
        let run = |callback: &mut dyn FnMut()| {
            ctx.run_headless_ui(RawInput::default(), |_| callback())
                .drop_without_applying_deltas()
        };

        run(&mut || vertical::remember_page(&ctx, owner, 2, revision));
        run(&mut || {
            assert_eq!(vertical::take_page(&ctx, owner, Some(revision)), Some(44.));
            assert_eq!(vertical::take_page(&ctx, owner, Some(revision)), None);
            vertical::remember_page(&ctx, owner, 2, revision);
        });
        run(&mut || {
            assert_eq!(
                vertical::take_page(&ctx, owner.with("other file"), Some(revision)),
                None
            );
            assert_eq!(vertical::take_page(&ctx, owner, Some(revision)), None);
            vertical::remember_page(&ctx, owner, 2, revision);
        });
        run(&mut || {
            assert_eq!(vertical::take_page(&ctx, owner, None), None);
            vertical::remember_page(&ctx, owner, 2, revision);
        });
        run(&mut || {});
        run(&mut || assert_eq!(vertical::take_page(&ctx, owner, Some(revision)), None));
    }

    fn selected_fixture(anchor: usize, head: usize) -> EditorDocument {
        let mut doc = fixture();
        doc.editor_buffer.as_mut().unwrap().primary = Selection { anchor, head };
        doc
    }

    fn primary(at: Pos2, pressed: bool, modifiers: Modifiers) -> Event {
        Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        }
    }

    #[test]
    fn selected_text_drag_owns_the_pointer_and_emits_one_revision_bound_drop() {
        let ctx = Context::default();
        let doc = selected_fixture(7, 5);
        let source = pos2(100., 110.);
        let target = pos2(140., 145.);
        assert!(
            route(
                &ctx,
                &doc,
                true,
                false,
                vec![primary(source, true, Modifiers::NONE)]
            )
            .is_none()
        );
        assert!(pointer_captured(&ctx, &doc));
        assert!(route(&ctx, &doc, true, false, vec![Event::PointerMoved(target)]).is_none());
        let release = route(
            &ctx,
            &doc,
            true,
            false,
            vec![primary(target, false, Modifiers::CTRL)],
        )
        .unwrap()
        .ok()
        .unwrap();
        assert_eq!(
            release.revision,
            doc.editor_buffer.as_ref().unwrap().revision
        );
        assert!(matches!(
            release.commands.as_slice(),
            [EditorInput::DropSelection {
                source: Selection { anchor: 7, head: 5 },
                target: 2,
                copy: true,
            }]
        ));
        assert!(!pointer_captured(&ctx, &doc));
        assert!(
            route(
                &ctx,
                &doc,
                true,
                false,
                vec![primary(target, false, Modifiers::NONE)]
            )
            .is_none()
        );
    }

    #[test]
    fn held_selection_stays_until_release_and_repeated_click_uses_regular_selection() {
        let ctx = Context::default();
        let doc = selected_fixture(7, 5);
        let at = pos2(100., 110.);
        assert!(
            route(
                &ctx,
                &doc,
                true,
                false,
                vec![primary(at, true, Modifiers::NONE)]
            )
            .is_none()
        );
        let click = route(
            &ctx,
            &doc,
            true,
            false,
            vec![primary(at, false, Modifiers::NONE)],
        )
        .unwrap()
        .ok()
        .unwrap();
        assert!(matches!(
            click.commands.as_slice(),
            [EditorInput::SetCaret {
                byte: 2,
                extend: false
            }]
        ));
        let repeated = route(
            &ctx,
            &doc,
            true,
            false,
            vec![primary(at, true, Modifiers::NONE)],
        )
        .unwrap()
        .ok()
        .unwrap();
        assert!(matches!(
            repeated.commands.as_slice(),
            [EditorInput::SetSelection { .. }]
        ));
        assert!(!pointer_captured(&ctx, &doc));
    }

    #[test]
    fn drop_never_mutates_on_ambiguous_cancelled_stale_or_outside_pointer() {
        let source = pos2(100., 110.);
        let target = pos2(140., 145.);
        for conflict in [
            key(Key::Escape, Modifiers::NONE),
            Event::Text("x".into()),
            Event::Ime(ImeEvent::Preedit {
                text: "入力".into(),
                active_range_chars: None,
            }),
            Event::Ime(ImeEvent::DeleteSurrounding {
                before_chars: 1,
                after_chars: 0,
            }),
            primary(source, true, Modifiers::NONE),
        ] {
            let ctx = Context::default();
            let doc = selected_fixture(7, 5);
            assert!(
                route(
                    &ctx,
                    &doc,
                    true,
                    false,
                    vec![primary(source, true, Modifiers::NONE)]
                )
                .is_none()
            );
            assert!(
                route(
                    &ctx,
                    &doc,
                    true,
                    false,
                    vec![
                        Event::PointerMoved(target),
                        primary(target, false, Modifiers::NONE),
                        conflict
                    ]
                )
                .is_none()
            );
        }
        let ctx = Context::default();
        let doc = selected_fixture(7, 5);
        let combined = route(
            &ctx,
            &doc,
            true,
            false,
            vec![
                primary(source, true, Modifiers::NONE),
                Event::PointerMoved(target),
                primary(target, false, Modifiers::NONE),
            ],
        )
        .unwrap()
        .ok()
        .unwrap();
        assert!(
            combined
                .commands
                .iter()
                .all(|command| !matches!(command, EditorInput::DropSelection { .. }))
        );

        for variant in 0..5 {
            let ctx = Context::default();
            let mut doc = if variant == 0 {
                selected_fixture(1, 3)
            } else {
                selected_fixture(7, 5)
            };
            assert!(
                route(
                    &ctx,
                    &doc,
                    true,
                    false,
                    vec![primary(source, true, Modifiers::NONE)]
                )
                .is_none()
            );
            let mut at = target;
            let mut frozen = false;
            let mut active = true;
            match variant {
                1 => doc.generation += 1,
                2 => frozen = true,
                3 => at = pos2(550., 155.),
                4 => active = false,
                _ => {}
            }
            let release = route(
                &ctx,
                &doc,
                active,
                frozen,
                vec![primary(at, false, Modifiers::NONE)],
            );
            if variant == 4 {
                // Возврат provenance клавиатуры не является правкой.
                assert!(
                    matches!(release, Some(Ok(input)) if matches!(input.commands.as_slice(), [EditorInput::EndTyping]))
                );
            } else {
                assert!(release.is_none(), "unexpected drop for variant {variant}");
            }
        }
    }

    fn linked_fixture() -> EditorDocument {
        let mut document = selected_fixture(18, 5);
        document.document = PreviewText::for_path(
            "# https://example.invalid/a\nkey: true\n".into(),
            Path::new("config.yml"),
        );
        document
    }

    #[test]
    fn ctrl_link_uses_both_ends_of_the_click_preserves_selection_and_does_not_open_in_renderer() {
        let doc = linked_fixture();
        let pointer = pos2(100., 110.);
        let range = doc.document.links()[0].clone();
        for (start, end, outcome) in [
            (Modifiers::CTRL, Modifiers::CTRL, true),
            (Modifiers::CTRL, Modifiers::NONE, false),
        ] {
            let context = Context::default();
            let press = route(
                &context,
                &doc,
                true,
                false,
                vec![primary(pointer, true, start)],
            );
            assert!(press.is_none());
            assert!(pointer_captured(&context, &doc));
            let release = route(
                &context,
                &doc,
                true,
                false,
                vec![primary(pointer, false, end)],
            );
            if outcome {
                let input = release.unwrap().ok().unwrap();
                assert!(
                    matches!(input.commands.as_slice(), [EditorInput::OpenCommentLink { range: hit }] if hit == &range)
                );
                assert_eq!(input.revision, doc.editor_buffer.as_ref().unwrap().revision);
            } else {
                assert!(release.is_none());
            }
            assert!(!pointer_captured(&context, &doc));
        }
        let context = Context::default();
        let plain = route(
            &context,
            &doc,
            true,
            false,
            vec![
                primary(pointer, true, Modifiers::NONE),
                primary(pointer, false, Modifiers::NONE),
            ],
        )
        .unwrap()
        .ok()
        .unwrap();
        assert!(matches!(
            plain.commands.as_slice(),
            [EditorInput::SetCaret { .. }, EditorInput::PublishSelection]
        ));
    }

    #[test]
    fn read_only_surface_routes_selection_copy_diagnostic_and_motion_but_not_edits() {
        let ctx = Context::default();
        let mut document = selected_fixture(0, 1);
        document.editable = false;
        let shift = Modifiers::SHIFT;
        let ordinary = Modifiers::NONE;
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        let result = route(
            &ctx,
            &document,
            true,
            false,
            vec![
                Event::Copy,
                Event::Cut,
                Event::Paste("mutation".into()),
                Event::Text("Ж".into()),
                key(Key::Backspace, ordinary),
                key(Key::Enter, ordinary),
                key(Key::Z, ctrl),
                Event::Ime(ImeEvent::Preedit {
                    text: "ф".into(),
                    active_range_chars: None,
                }),
                Event::Ime(ImeEvent::Commit("фи".into())),
                key(Key::ArrowRight, shift),
                key(Key::F2, ordinary),
            ],
        )
        .and_then(Result::ok)
        .expect("reader navigation");
        assert!(matches!(
            result.commands.as_slice(),
            [
                EditorInput::Copy,
                EditorInput::Move {
                    direction: EditorMove::Right,
                    extend: true
                },
                EditorInput::Diagnostic(_),
                EditorInput::PublishSelection
            ]
        ));
        assert!(
            Interaction::previous(&ctx)
                .is_some_and(|state| !state.owns_composition && state.preedit.is_empty())
        );
    }

    #[test]
    fn read_only_comment_link_accepts_plain_click_and_cancels_when_capability_changes() {
        let ctx = Context::default();
        let mut document = linked_fixture();
        let link = document.document.links().first().unwrap().clone();
        let inside = pos2(100., 110.);
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        // Изменение режима между press/release не продолжает старый захват.
        assert!(
            route(
                &ctx,
                &document,
                true,
                false,
                vec![primary(inside, true, ctrl)]
            )
            .is_none()
        );
        document.editable = false;
        assert!(
            route(
                &ctx,
                &document,
                true,
                false,
                vec![primary(inside, false, Modifiers::NONE)]
            )
            .is_none()
        );
        // В режиме только-чтение обычный клик по ссылке не меняет выделение.
        assert!(
            route(
                &ctx,
                &document,
                true,
                false,
                vec![primary(inside, true, Modifiers::NONE)]
            )
            .is_none()
        );
        let release = route(
            &ctx,
            &document,
            true,
            false,
            vec![primary(inside, false, Modifiers::NONE)],
        )
        .and_then(Result::ok)
        .expect("reader comment link");
        assert!(
            matches!(release.commands.as_slice(), [EditorInput::OpenCommentLink {range}] if *range == link)
        );
    }

    #[test]
    fn link_capture_cancels_on_pointer_drag_modal_or_changed_revision() {
        let pointer = pos2(100., 110.);
        for variant in 0..4 {
            let context = Context::default();
            let mut doc = linked_fixture();
            assert!(
                route(
                    &context,
                    &doc,
                    true,
                    false,
                    vec![primary(pointer, true, Modifiers::CTRL),]
                )
                .is_none()
            );
            let mut events = Vec::new();
            if variant == 0 {
                events.push(Event::PointerMoved(pos2(200., 110.)));
            } else if variant == 1 {
                events.push(key(Key::Escape, Modifiers::NONE));
            } else if variant == 2 {
                let other = EditorBuffer::new("new".into(), TextLimit::default()).unwrap();
                doc.editor_buffer.as_mut().unwrap().revision = other.revision();
            }
            events.push(primary(pointer, false, Modifiers::CTRL));
            assert!(route(&context, &doc, true, variant == 3, events).is_none());
        }
    }

    #[test]
    fn visual_focus_is_owned_by_candidate_body_not_find_or_frozen_workbench() {
        let context = Context::default();
        let doc = fixture();
        let rect = Rect::from_min_size(pos2(40., 70.), vec2(400., 260.));
        let owner = widget_id(doc.epoch, doc.id, doc.generation);
        for (active, find, frozen, expected) in [
            (true, false, false, true),
            (true, true, false, false),
            (true, false, true, false),
            (false, false, false, false),
        ] {
            context
                .run_headless_ui(RawInput::default(), |ui| {
                    ui.scope_builder(
                        if frozen {
                            UiBuilder::new().disabled()
                        } else {
                            UiBuilder::new()
                        },
                        |ui| {
                            let surface =
                                Surface::new(ui, &doc, owner, rect, rect, active, find).unwrap();
                            assert_eq!(surface.has_focus(), expected);
                            assert_eq!(surface.draws_current_caret(), expected);
                        },
                    );
                })
                .drop_without_applying_deltas();
        }
    }

    #[test]
    fn keeps_click_keys_unicode_paste_and_clipboard_in_order() {
        let ctx = Context::default();
        ctx.set_os(eframe::egui::os::OperatingSystem::Windows);
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        let doc = fixture();
        let click = Event::PointerButton {
            pos: pos2(100., 110.),
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        };
        let batch = route(
            &ctx,
            &doc,
            false,
            false,
            vec![
                Event::Text("не редактору".into()),
                click,
                Event::Text("Ж".into()),
                key(Key::ArrowLeft, Modifiers::SHIFT),
                Event::Copy,
                Event::Paste("🚀".into()),
                key(Key::Z, ctrl),
                key(Key::Z, ctrl | Modifiers::SHIFT),
                key(Key::Home, ctrl),
                key(Key::End, ctrl | Modifiers::SHIFT),
            ],
        )
        .unwrap()
        .ok()
        .unwrap();
        assert_eq!(batch.id, doc.id);
        assert_eq!(batch.revision, doc.editor_buffer.as_ref().unwrap().revision);
        assert!(matches!(batch.commands.as_slice(), [
            EditorInput::SetCaret { byte: 2, extend: false },
            EditorInput::Type(first),
            EditorInput::Move { direction: EditorMove::Left, extend: true },
            EditorInput::Copy,
            EditorInput::Insert(paste),
            EditorInput::Undo,
            EditorInput::Redo,
            EditorInput::Move { direction: EditorMove::DocumentStart, extend: false },
            EditorInput::Move { direction: EditorMove::DocumentEnd, extend: true },
            EditorInput::PublishSelection,
        ] if first == "Ж" && paste == "🚀"));
    }

    fn middle_press(at: Pos2) -> Event {
        Event::PointerButton {
            pos: at,
            button: PointerButton::Middle,
            pressed: true,
            modifiers: Modifiers::NONE,
        }
    }

    fn primary_text(at: Pos2) -> Event {
        Event::MiddleClickPaste {
            pos: at,
            text: "Ж\r\n".into(),
        }
    }

    #[test]
    fn primary_requires_single_owning_middle_press_and_pastes_at_hit_without_selection_mutation() {
        let ctx = Context::default();
        let doc = selected_fixture(4, 1);
        let source = doc.editor_buffer.as_ref().unwrap().primary;
        let inside = pos2(100., 120.);
        let outside = pos2(15., 25.);
        let result = route(
            &ctx,
            &doc,
            true,
            false,
            vec![middle_press(inside), primary_text(inside)],
        )
        .and_then(Result::ok)
        .expect("paired PRIMARY");
        assert!(
            matches!(result.commands.as_slice(), [EditorInput::PastePrimaryAt {
            source: original, target: 2, text
        }] if *original == source && text == "Ж\r\n")
        );
        assert!(has_document_input(&result));

        for events in [
            vec![middle_press(outside), primary_text(outside)],
            vec![primary_text(inside)],
            vec![
                middle_press(inside),
                primary_text(inside),
                primary_text(inside),
            ],
            vec![middle_press(inside), primary_text(outside)],
            vec![
                middle_press(inside),
                primary_text(inside),
                Event::PointerMoved(outside),
            ],
        ] {
            let batch = route(&Context::default(), &doc, true, false, events);
            assert!(batch.and_then(Result::ok).is_none_or(|input| {
                input
                    .commands
                    .iter()
                    .all(|cmd| !matches!(cmd, EditorInput::PastePrimaryAt { .. }))
            }));
        }
    }

    #[test]
    fn floating_control_owns_primary_press_and_linux_primary_paste() {
        let doc = fixture();
        let bounds = Rect::from_min_size(pos2(360., 70.), vec2(78., 26.));
        let at = bounds.center();
        let outside = pos2(100., 120.);
        for events in [
            vec![
                primary(at, true, Modifiers::NONE),
                primary(at, false, Modifiers::NONE),
            ],
            vec![middle_press(at), primary_text(at)],
        ] {
            let input =
                route_with_control(&Context::default(), &doc, true, false, events, Some(bounds));
            assert!(input.and_then(Result::ok).is_none_or(|batch| {
                batch.commands.iter().all(|command| {
                    !matches!(
                        command,
                        EditorInput::SetSelection { .. } | EditorInput::PastePrimaryAt { .. }
                    )
                })
            }));
        }
        let input = route_with_control(
            &Context::default(),
            &doc,
            true,
            false,
            vec![middle_press(outside), primary_text(outside)],
            Some(bounds),
        )
        .and_then(Result::ok)
        .expect("ordinary text retains PRIMARY");
        assert!(matches!(
            input.commands.as_slice(),
            [EditorInput::PastePrimaryAt { .. }]
        ));
    }

    #[test]
    fn primary_can_focus_a_previously_inactive_body() {
        let ctx = Context::default();
        let doc = fixture();
        let at = pos2(100., 120.);
        let paste = route(
            &ctx,
            &doc,
            false,
            false,
            vec![middle_press(at), primary_text(at)],
        )
        .and_then(Result::ok)
        .expect("body clicked from foreign focus");
        assert!(matches!(
            paste.commands.as_slice(),
            [EditorInput::PastePrimaryAt { .. }]
        ));
        assert!(Interaction::previous(&ctx).unwrap().owned_last_frame);
        // Presentation promotes FocusTarget::Editor after accepted insertion.
        let typed = route(&ctx, &doc, true, false, vec![Event::Text("x".into())])
            .and_then(Result::ok)
            .expect("typing owns editor");
        assert!(matches!(typed.commands.as_slice(),[EditorInput::Type(text)] if text=="x"));
    }

    #[test]
    fn primary_never_competes_with_ordinary_input_or_remains_active_in_reader_and_modal() {
        let inside = pos2(100., 120.);
        let mut doc = selected_fixture(4, 1);
        let events = || vec![middle_press(inside), primary_text(inside)];
        let ctx = Context::default();
        let mut mixed = events();
        mixed.push(Event::Text("x".into()));
        let typed = route(&ctx, &doc, true, false, mixed)
            .and_then(Result::ok)
            .expect("ordinary input remains");
        assert!(
            matches!(typed.commands.as_slice(), [EditorInput::EndTyping,EditorInput::Type(text)] if text == "x")
        );
        for (editable, frozen) in [(false, false), (true, true)] {
            doc.editable = editable;
            let batch = route(&Context::default(), &doc, true, frozen, events());
            assert!(batch.and_then(Result::ok).is_none_or(|input| {
                input
                    .commands
                    .iter()
                    .all(|cmd| !matches!(cmd, EditorInput::PastePrimaryAt { .. }))
            }));
        }
    }

    #[test]
    fn primary_interrupts_preedit_and_delayed_commit_cannot_modify_previous_selection() {
        let ctx = Context::default();
        let doc = selected_fixture(4, 1);
        let inside = pos2(100., 120.);
        let _ = route(
            &ctx,
            &doc,
            true,
            false,
            vec![Event::Ime(ImeEvent::Preedit {
                text: "入力".into(),
                active_range_chars: Some(0..1),
            })],
        );
        let result = route(
            &ctx,
            &doc,
            true,
            false,
            vec![middle_press(inside), primary_text(inside)],
        )
        .and_then(Result::ok)
        .expect("PRIMARY interrupts IME");
        assert!(matches!(
            result.commands.as_slice(),
            [EditorInput::PastePrimaryAt { .. }]
        ));
        assert!(matches!(
            route(
                &ctx,
                &doc,
                true,
                false,
                vec![Event::Ime(ImeEvent::Commit("完成".into()))]
            ),
            Some(Err(Label::EditorInputInterrupted))
        ));
    }

    #[test]
    fn actual_ime_delete_requires_owner_and_only_allows_a_following_ime_commit() {
        let ctx = Context::default();
        let doc = selected_fixture(4, 1);
        let source = doc.editor_buffer.as_ref().unwrap().primary;
        let preedit = || {
            Event::Ime(ImeEvent::Preedit {
                text: "入力".into(),
                active_range_chars: Some(1..2),
            })
        };
        let delete = || {
            Event::Ime(ImeEvent::DeleteSurrounding {
                before_chars: 1,
                after_chars: 2,
            })
        };
        let commit = || Event::Ime(ImeEvent::Commit("完成".into()));

        let _ = route(&ctx, &doc, true, false, vec![preedit()]);
        let deletion = route(&ctx, &doc, true, false, vec![delete()])
            .and_then(Result::ok)
            .expect("IME DeleteSurrounding");
        assert!(
            matches!(deletion.commands.as_slice(),[EditorInput::DeleteSurrounding{
            source: original,before_chars:1,after_chars:2
        }] if *original == source)
        );
        assert!(Interaction::previous(&ctx).unwrap().owns_composition);

        let _ = route(&ctx, &doc, true, false, vec![preedit()]);
        let both = route(&ctx, &doc, true, false, vec![delete(), commit()])
            .and_then(Result::ok)
            .expect("ordered IME deletion and commit");
        assert!(matches!(both.commands.as_slice(),[
            EditorInput::DeleteSurrounding{..},EditorInput::ImeCommit(text)
        ] if text == "完成"));

        let _ = route(&ctx, &doc, true, false, vec![preedit()]);
        let paste = route(
            &ctx,
            &doc,
            true,
            false,
            vec![delete(), Event::Paste("ordinary".into())],
        )
        .and_then(Result::ok)
        .expect("ordinary paste remains");
        assert!(
            matches!(paste.commands.as_slice(),[EditorInput::Insert(text)] if text == "ordinary")
        );

        let _ = route(&ctx, &doc, true, false, vec![preedit()]);
        assert!(matches!(
            route(
                &ctx,
                &doc,
                true,
                false,
                vec![delete(), delete(), preedit(), commit()]
            ),
            Some(Err(Label::EditorInputInterrupted))
        ));
        let _ = route(&ctx, &doc, true, false, vec![preedit()]);
        let owner = Interaction::previous(&ctx).unwrap().owner;
        invalidate_composition(&ctx, owner);
        assert!(matches!(
            route(&ctx, &doc, true, false, vec![commit()]),
            Some(Err(Label::EditorInputInterrupted))
        ));
    }

    #[test]
    fn projected_composition_revision_can_only_advance_after_accepted_surrounding() {
        let ctx = Context::default();
        let mut doc = fixture();
        let preedit = || {
            Event::Ime(ImeEvent::Preedit {
                text: "one\ntwo".into(),
                active_range_chars: Some(4..4),
            })
        };
        let _ = route(&ctx, &doc, true, false, vec![preedit()]);
        let owner = Interaction::previous(&ctx).unwrap().owner;
        let mut buffer = EditorBuffer::new("x".into(), TextLimit::default()).unwrap();
        let current = buffer.revision();
        buffer
            .apply_guarded(
                current,
                &[msstudio::editor_engine::Replacement {
                    range: 0..1,
                    text: "y",
                }],
                &[Selection::caret(1)],
                0,
                |_| true,
            )
            .unwrap();
        let next = buffer.revision();
        assert_ne!(doc.editor_buffer.as_ref().unwrap().revision, next);
        doc.editor_buffer.as_mut().unwrap().revision = next;
        // An external revision without an accepted surrounding callback must
        // invalidate the previously composed text.
        assert!(matches!(
            route(
                &ctx,
                &doc,
                true,
                false,
                vec![Event::Ime(ImeEvent::Commit("stale".into()))]
            ),
            Some(Err(Label::EditorInputInterrupted))
        ));
        let _ = route(&ctx, &doc, true, false, vec![preedit()]);
        advance_composition(&ctx, owner, current);
        doc.editor_buffer.as_mut().unwrap().revision = current;
        let accepted = route(
            &ctx,
            &doc,
            true,
            false,
            vec![Event::Ime(ImeEvent::Commit("confirmed".into()))],
        )
        .and_then(Result::ok)
        .expect("guarded surrounding advances composition");
        assert!(
            matches!(accepted.commands.as_slice(),[EditorInput::ImeCommit(text)] if text=="confirmed")
        );
    }

    #[test]
    fn ambiguous_primary_and_ime_commit_preserves_committed_composition_only() {
        let ctx = Context::default();
        let doc = selected_fixture(4, 1);
        let at = pos2(100., 120.);
        let _ = route(
            &ctx,
            &doc,
            true,
            false,
            vec![Event::Ime(ImeEvent::Preedit {
                text: "入力".into(),
                active_range_chars: Some(1..2),
            })],
        );
        let committed = route(
            &ctx,
            &doc,
            true,
            false,
            vec![
                middle_press(at),
                primary_text(at),
                Event::Ime(ImeEvent::Commit("完成".into())),
            ],
        )
        .and_then(Result::ok)
        .expect("commit is not a PRIMARY paste");
        assert!(
            matches!(committed.commands.as_slice(),[EditorInput::ImeCommit(text)] if text == "完成")
        );
    }

    #[test]
    fn pure_ime_return_is_not_a_second_enter_but_multiline_commit_is_retained() {
        let ctx = Context::default();
        let doc = fixture();
        let enter = route(
            &ctx,
            &doc,
            true,
            false,
            vec![
                Event::Ime(ImeEvent::Preedit {
                    text: "\r".into(),
                    active_range_chars: None,
                }),
                Event::Ime(ImeEvent::Commit("\n".into())),
                key(Key::Enter, Modifiers::NONE),
            ],
        )
        .and_then(Result::ok)
        .expect("one keyboard Enter");
        assert!(matches!(
            enter.commands.as_slice(),
            [EditorInput::Operation(_), EditorInput::PublishSelection]
        ));
        let _ = route(
            &ctx,
            &doc,
            true,
            false,
            vec![Event::Ime(ImeEvent::Preedit {
                text: "入力".into(),
                active_range_chars: Some(1..2),
            })],
        );
        assert!(
            route(
                &ctx,
                &doc,
                true,
                false,
                vec![
                    Event::Ime(ImeEvent::Preedit {
                        text: "\n".into(),
                        active_range_chars: None
                    }),
                    Event::Ime(ImeEvent::Commit("\r".into()))
                ]
            )
            .is_none()
        );
        assert!(
            Interaction::previous(&ctx)
                .is_some_and(|state| state.owns_composition && !state.preedit.is_empty())
        );
        let committed = route(
            &ctx,
            &doc,
            true,
            false,
            vec![Event::Ime(ImeEvent::Commit("完成\n继续".into()))],
        )
        .and_then(Result::ok)
        .expect("multiline IME commit");
        assert!(
            matches!(committed.commands.as_slice(),[EditorInput::ImeCommit(text)] if text=="完成\n继续")
        );
    }

    #[test]
    fn ime_preedit_cancel_and_modal_do_not_mutate_or_route_stale_commit() {
        let ctx = Context::default();
        let mut doc = fixture();
        let preedit = || {
            Event::Ime(ImeEvent::Preedit {
                text: "入力".into(),
                active_range_chars: None,
            })
        };
        let commit = || Event::Ime(ImeEvent::Commit("完成".into()));
        assert!(matches!(
            route(&ctx, &doc, true, false, vec![preedit()])
                .unwrap()
                .ok()
                .unwrap()
                .commands
                .as_slice(),
            [EditorInput::EndTyping]
        ));
        assert!(
            route(
                &ctx,
                &doc,
                true,
                false,
                vec![key(Key::Escape, Modifiers::NONE)]
            )
            .is_none()
        );
        assert!(matches!(
            route(&ctx, &doc, true, false, vec![commit()]),
            Some(Err(Label::EditorInputInterrupted))
        ));
        let applied = route(&ctx, &doc, true, false, vec![preedit(), commit()])
            .unwrap()
            .ok()
            .unwrap();
        assert!(
            matches!(applied.commands.as_slice(), [EditorInput::EndTyping, EditorInput::ImeCommit(text)] if text == "完成")
        );
        assert!(matches!(
            route(&ctx, &doc, true, false, vec![preedit()])
                .unwrap()
                .ok()
                .unwrap()
                .commands
                .as_slice(),
            [EditorInput::EndTyping]
        ));
        assert!(
            route(
                &ctx,
                &doc,
                true,
                true,
                vec![commit(), Event::Text("x".into())]
            )
            .is_none()
        );
        doc.generation += 1;
        assert!(route(&ctx, &doc, true, false, vec![]).is_none());
        assert!(matches!(
            route(&ctx, &doc, true, false, vec![commit()]),
            Some(Err(Label::EditorInputInterrupted))
        ));
    }

    #[test]
    fn commit_without_preedit_ends_pair_provenance_before_insertion() {
        let ctx = Context::default();
        let doc = fixture();
        assert!(route(&ctx, &doc, true, false, vec![]).is_none());
        let batch = route(
            &ctx,
            &doc,
            true,
            false,
            vec![Event::Ime(ImeEvent::Commit("完成".into()))],
        )
        .unwrap()
        .ok()
        .unwrap();
        assert!(
            matches!(batch.commands.as_slice(), [EditorInput::EndTyping, EditorInput::ImeCommit(text)] if text == "完成")
        );
    }

    #[test]
    fn paste_after_empty_preedit_cancels_the_old_commit_without_losing_paste() {
        let ctx = Context::default();
        let doc = fixture();
        let preedit = |text: &str| {
            Event::Ime(ImeEvent::Preedit {
                text: text.into(),
                active_range_chars: None,
            })
        };
        assert!(
            route(
                &ctx,
                &doc,
                true,
                false,
                vec![preedit("\n入力"), preedit("")]
            )
            .unwrap()
            .ok()
            .is_some_and(|batch| matches!(batch.commands.as_slice(), [EditorInput::EndTyping]))
        );
        let paste = route(
            &ctx,
            &doc,
            true,
            false,
            vec![Event::Paste("новый текст".into())],
        )
        .unwrap()
        .ok()
        .unwrap();
        assert!(
            matches!(paste.commands.as_slice(), [EditorInput::Insert(text)] if text == "новый текст")
        );
        assert!(matches!(
            route(
                &ctx,
                &doc,
                true,
                false,
                vec![Event::Ime(ImeEvent::Commit("старый".into()))]
            ),
            Some(Err(Label::EditorInputInterrupted))
        ));
    }

    #[test]
    fn platform_text_from_alt_layout_is_preserved_in_normal_event_path() {
        let ctx = Context::default();
        let doc = fixture();
        let input = route(
            &ctx,
            &doc,
            true,
            false,
            vec![
                Event::ModifiersChanged(Modifiers::ALT),
                Event::Text("€".into()),
            ],
        )
        .unwrap()
        .ok()
        .unwrap();
        assert!(matches!(input.commands.as_slice(), [EditorInput::Type(text)] if text == "€"));
    }

    #[test]
    fn enter_does_not_duplicate_a_platform_newline() {
        let ctx = Context::default();
        let doc = fixture();
        let input = route(
            &ctx,
            &doc,
            true,
            false,
            vec![key(Key::Enter, Modifiers::NONE), Event::Text("\n".into())],
        )
        .unwrap()
        .ok()
        .unwrap();
        assert!(matches!(
            input.commands.as_slice(),
            [
                EditorInput::Operation(crate::workspace::editor_commands::Operation::Enter),
                EditorInput::PublishSelection
            ]
        ));
    }

    #[test]
    fn owned_blank_tail_press_enters_existing_selection_path_and_not_scrollbars() {
        let doc = fixture();
        let document = Rect::from_min_max(pos2(20., 35.), pos2(400., 280.));
        let viewport = document.with_min_x(80.);
        let tail = super::super::viewport::eof_tail(Some(80.), viewport, vec2(600., 45.), viewport);
        let owner = widget_id(doc.epoch, doc.id, doc.generation);
        for (at, expected) in [
            (pos2(91., 180.), true),
            (pos2(350., 150.), true),
            (pos2(44., 180.), false),
            (pos2(200., 279.), false),
        ] {
            let ctx = Context::default();
            let mut result = None;
            for events in [
                vec![],
                vec![
                    Event::PointerMoved(at),
                    Event::PointerButton {
                        pos: at,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                ],
            ] {
                ctx.run_headless_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_max(Pos2::ZERO, pos2(800., 480.))),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        let mut surface =
                            Surface::new(ui, &doc, owner, document, viewport, true, false).unwrap();
                        let _ = surface.collect_eof_press(ui, tail);
                        result = surface.finish(ui, &ISLAND_DARK.editor, &mut Vec::new());
                    },
                )
                .drop_without_applying_deltas();
            }
            let pressed = result.and_then(Result::ok).is_some_and(|batch| batch.commands.iter().any(|command| {
                matches!(command, EditorInput::SetCaret { byte, extend: false } if *byte == doc.document.text.len())
            }));
            assert_eq!(pressed, expected, "{at:?}");
        }
    }

    #[test]
    fn drag_into_blank_area_below_short_file_reaches_eof() {
        let ctx = Context::default();
        let doc = fixture();
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(400., 260.));
        let owner = widget_id(doc.epoch, doc.id, doc.generation);
        ctx.run_headless_ui(RawInput::default(), |ui| {
            let mut surface = Surface::new(ui, &doc, owner, rect, rect, true, false).unwrap();
            let at = pos2(100., 180.);
            surface.pointer.push(PointerHit {
                pos: at,
                target_pos: at,
                kind: PointerKind::Release,
                target: None,
                selected_text: false,
                task: false,
                drop_target: None,
                link: None,
            });
            surface.pointer.push(PointerHit {
                pos: pos2(450., 180.),
                target_pos: at,
                kind: PointerKind::Release,
                target: None,
                selected_text: false,
                task: false,
                drop_target: None,
                link: None,
            });
            let index = doc.document.line_count() - 1;
            let visual = VisualLine::layout(
                ui.painter(),
                &doc.document,
                index,
                None,
                &ISLAND_DARK.editor,
                false,
            );
            let row_rect = Rect::from_min_size(pos2(50., 50.), vec2(340., 22.));
            let row = ui.interact(
                row_rect,
                owner.with("test-row"),
                eframe::egui::Sense::click_and_drag(),
            );
            let number = ui.interact(
                row_rect.with_min_x(0.).with_max_x(45.),
                owner.with("test-number"),
                eframe::egui::Sense::click_and_drag(),
            );
            surface.collect_row_hits(
                ui,
                &visual,
                visual.origin(row_rect, 8.),
                &row,
                &number,
                (index, 8.),
            );
            assert_eq!(
                surface.pointer[0].target.as_ref().map(|hit| hit.byte),
                Some(doc.document.text.len())
            );
            assert_eq!(
                surface.pointer[0].drop_target.map(|hit| hit.byte),
                Some(doc.document.text.len())
            );
            assert!(surface.pointer[1].drop_target.is_none());
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn structural_selection_caret_uses_origin_not_directed_range_head() {
        let ctx = Context::default();
        let mut doc = fixture();
        let model = doc.editor_buffer.as_mut().unwrap();
        model.primary = Selection { anchor: 4, head: 8 };
        model.displayed_caret = 5;
        let owner = widget_id(doc.epoch, doc.id, doc.generation);
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(400., 260.));
        ctx.run_headless_ui(RawInput::default(), |ui| {
            let mut surface = Surface::new(ui, &doc, owner, rect, rect, true, false).unwrap();
            let visual = VisualLine::layout(
                ui.painter(),
                &doc.document,
                0,
                None,
                &ISLAND_DARK.editor,
                false,
            );
            let row = Rect::from_min_size(pos2(40., 20.), vec2(340., 22.));
            let origin = visual.origin(row, 8.);
            surface.set_caret_rect(&visual, origin, row);
            assert_eq!(surface.state.caret, 5);
            let (caret, _) = surface.caret_rect.unwrap();
            assert_eq!(caret.left(), origin.x + visual.local_x(5).unwrap());
            assert_ne!(caret.left(), origin.x + visual.local_x(8).unwrap());
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn ctrl_w_and_shift_ctrl_w_route_structural_selection_and_primary_only() {
        let ctx = Context::default();
        ctx.set_os(eframe::egui::os::OperatingSystem::Windows);
        let doc = fixture();
        let batch = route(
            &ctx,
            &doc,
            true,
            false,
            vec![
                key(Key::W, Modifiers::CTRL),
                key(Key::W, Modifiers::CTRL | Modifiers::SHIFT),
            ],
        )
        .unwrap()
        .ok()
        .unwrap();
        assert!(matches!(
            batch.commands.as_slice(),
            [
                EditorInput::ExpandSelection { shrink: false },
                EditorInput::ExpandSelection { shrink: true },
                EditorInput::PublishSelection,
            ]
        ));
        assert!(!has_document_input(&batch));
        assert!(
            key_command(
                Key::W,
                None,
                Modifiers::CTRL | Modifiers::ALT,
                eframe::egui::os::OperatingSystem::Nix
            )
            .is_none()
        );
    }

    #[test]
    fn prepaint_keyboard_after_pointer_selection_can_reveal_a_distant_caret() {
        let ctx = Context::default();
        let mut doc = fixture();
        let text = "line\n".repeat(200);
        let buffer = EditorBuffer::new(text.clone(), TextLimit::default()).unwrap();
        doc.document = PreviewText::for_path(text, Path::new("x.txt"));
        doc.editor_buffer = Some(BufferView {
            revision: buffer.revision(),
            caret_count: 1,
            primary: Selection::caret(0),
            displayed_caret: 0,
        });
        let owner = widget_id(doc.epoch, doc.id, doc.generation);
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(400., 260.));
        ctx.run_headless_ui(RawInput::default(), |ui| {
            let mut surface = Surface::new(ui, &doc, owner, rect, rect, true, false).unwrap();
            surface.state.skip_reveal = true;
            surface.state.owned_last_frame = true;
            surface.state.store(ui.ctx());
        })
        .drop_without_applying_deltas();
        let view = doc.editor_buffer.as_mut().unwrap();
        view.primary = Selection::caret(buffer.text().len());
        view.displayed_caret = buffer.text().len();
        ctx.run_headless_ui(RawInput::default(), |ui| {
            let frame = ui.ctx().cumulative_frame_nr();
            ui.ctx().data_mut(|data| {
                data.insert_temp(Id::unique("editor-prepaint-activity"), (owner, frame, true))
            });
            let surface = Surface::new(ui, &doc, owner, rect, rect, true, false).unwrap();
            assert!(surface.needs_reveal());
            assert!(
                surface
                    .reveal_offset(0., doc.document.line_count() - 1, Vec2::ZERO)
                    .y
                    > 2000.
            );
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn oversized_event_batch_is_explicitly_refused_and_outside_click_loses_keyboard() {
        let ctx = Context::default();
        let doc = fixture();
        let click = Event::PointerButton {
            pos: pos2(20., 25.),
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        };
        assert!(matches!(
            route(
                &ctx,
                &doc,
                true,
                false,
                vec![Event::Text("x".into()); MAX_PLATFORM_EVENTS + 1]
            ),
            Some(Err(Label::EditorInputInterrupted))
        ));
        let batch = route(
            &ctx,
            &doc,
            true,
            false,
            vec![click, Event::Text("x".into())],
        )
        .unwrap()
        .ok()
        .unwrap();
        assert!(matches!(
            batch.commands.as_slice(),
            [EditorInput::EndTyping]
        ));
        assert!(route(&ctx, &doc, true, false, vec![Event::Text("x".into())]).is_none());
    }
}
