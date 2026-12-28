//! Список команд и изолированное окно захвата нового сочетания.

use super::{IslandScrollArea, Key, Localization, Palette, SettingsAction, SettingsModel, color};
use crate::ui::{
    action_popup::{self, Entry, Trigger},
    keymap::{binding_label, capture_binding, platform},
};
use eframe::egui::{
    self, Align2, Context, Event, Frame, Id, Label, Modal, Modifiers, RichText, ScrollArea, Sense,
    TextEdit, Ui, Vec2,
};
use msstudio::keymap::{ActionId, Binding, Keymap, KeymapIssue, Platform, Scope};

#[derive(Clone, Default)]
struct PageState {
    query: String,
    selected: Option<ActionId>,
}

#[derive(Clone, Copy)]
struct Capture {
    action: ActionId,
    binding: Option<Binding>,
    confirm: bool,
}

fn page_id() -> Id {
    Id::unique("settings-keymap-page-data")
}

fn capture_id() -> Id {
    Id::unique("settings-keymap-capture-data")
}

fn capture_window_id() -> Id {
    Id::unique("settings-keymap-capture-modal")
}

fn start_capture(ctx: &Context, action: ActionId) {
    ctx.data_mut(|data| {
        data.insert_temp(
            capture_id(),
            Capture {
                action,
                binding: None,
                confirm: false,
            },
        );
    });
    ctx.request_repaint();
}

pub(super) fn close_capture(ctx: &Context) {
    ctx.data_mut(|data| data.remove::<Capture>(capture_id()));
}

fn escape(event: &Event) -> bool {
    matches!(
        event,
        Event::Key {
            key: egui::Key::Escape,
            pressed: true,
            modifiers: Modifiers::NONE,
            ..
        }
    )
}

fn keyboard_event(event: &Event) -> bool {
    matches!(
        event,
        Event::Key { .. }
            | Event::ModifiersChanged(_)
            | Event::Text(_)
            | Event::Copy
            | Event::Cut
            | Event::Paste(_)
            | Event::PasteImage(_)
            | Event::MiddleClickPaste { .. }
            | Event::Ime(_)
    )
}

/// Захватываем ввод до глобальных сочетаний, модального Enter и редактора.
/// Не очищаем исходный пакет ОС: его используют наблюдатели и автотесты.
pub(in crate::ui) fn take_keymap_capture(ctx: &Context, settings_open: bool) -> bool {
    if !settings_open {
        ctx.data_mut(|data| {
            data.remove::<Capture>(capture_id());
            data.remove::<PageState>(page_id());
        });
        return false;
    }
    let Some(mut capture) = ctx.data(|data| data.get_temp::<Capture>(capture_id())) else {
        return false;
    };
    let platform = platform(ctx);
    let cancel = ctx.input_mut(|input| {
        let cancel = !input.focused
            || input.events.iter().any(escape)
            || input
                .raw
                .events
                .iter()
                .any(|event| matches!(event, Event::WindowFocused(false)));
        if !cancel {
            let enter = input.events.iter().any(|event| {
                matches!(
                    event,
                    Event::Key {
                        key: egui::Key::Enter,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                        ..
                    }
                )
            });
            if capture.binding.is_some() && enter {
                capture.confirm = true;
            } else if let Some(binding) = input
                .events
                .iter()
                .find_map(|event| capture_binding(event, platform))
            {
                capture.binding = Some(binding);
            }
        }
        input.events.retain(|event| !keyboard_event(event));
        cancel
    });
    if cancel {
        close_capture(ctx);
    } else {
        ctx.data_mut(|data| data.insert_temp(capture_id(), capture));
    }
    true
}

pub(super) fn page(
    ui: &mut Ui,
    t: Localization,
    palette: &Palette,
    model: &SettingsModel<'_>,
    actions: &mut Vec<SettingsAction>,
) {
    super::modal_action::title(ui, t.text(Key::SettingsKeymap));
    ui.separator();
    let mut state = ui
        .ctx()
        .data(|data| data.get_temp::<PageState>(page_id()))
        .unwrap_or_default();
    let platform = platform(ui.ctx());
    let keymap = model.keymap_draft;
    let mut edit = None;
    // В обычном окне поиск и операции остаются над списком, как в IDEA.
    // В тесном окне весь раздел прокручивается: иначе список теряет viewport.
    let pinned = ui.available_height() >= 6. * crate::theme::metrics::TREE_ROW_HEIGHT;
    if pinned {
        tools(ui, t, model, &mut state, &mut edit, actions);
    }
    ScrollArea::vertical()
        .id_salt("keymap-scroll")
        .max_height(ui.available_height())
        .min_scrolled_height(0.)
        .auto_shrink([false, false])
        .show_island(ui, |ui| {
            if !pinned {
                tools(ui, t, model, &mut state, &mut edit, actions);
            }
            let query = state.query.trim().to_lowercase();
            let mut shown = false;
            for scope in [
                Scope::Global,
                Scope::Workbench,
                Scope::Editor,
                Scope::Find,
                Scope::Tree,
                Scope::Terminal,
                Scope::Colors,
                Scope::Nbt,
            ] {
                let mut started = false;
                for action in ActionId::ALL
                    .iter()
                    .copied()
                    .filter(|action| action.scope() == scope)
                {
                    let name = t.text(action_key(action));
                    let shortcut = keymap
                        .bindings(action, platform)
                        .iter()
                        .copied()
                        .map(binding_label)
                        .collect::<Vec<_>>()
                        .join(", ");
                    if !query.is_empty()
                        && !name.to_lowercase().contains(&query)
                        && !shortcut.to_lowercase().contains(&query)
                        && !t.text(scope_key(scope)).to_lowercase().contains(&query)
                    {
                        continue;
                    }
                    if !started {
                        started = true;
                        if shown {
                            ui.add_space(4.);
                        }
                        ui.label(RichText::new(t.text(scope_key(scope))).strong());
                    }
                    shown = true;
                    let bound = !shortcut.is_empty();
                    let shortcut = if bound {
                        shortcut.as_str()
                    } else {
                        t.text(Key::SettingsKeymapUnbound)
                    };
                    let response = action_row(
                        ui,
                        palette,
                        action,
                        name,
                        shortcut,
                        state.selected == Some(action),
                    );
                    if response.clicked() {
                        state.selected = Some(action);
                    }
                    if response.double_clicked() {
                        edit = Some(action);
                    }
                    if let Some(command) =
                        action_popup::context_menu(&response, Trigger::Widget, palette, || {
                            state.selected = Some(action);
                            BindingCommand::ALL
                                .into_iter()
                                .map(|command| Entry::Command {
                                    label: t.text(command.label()),
                                    icon: None,
                                    enabled: command.enabled(keymap, Some(action), platform),
                                    shortcut: None,
                                    action: command,
                                })
                                .collect()
                        })
                    {
                        command.apply(action, platform, &mut edit, actions);
                    }
                }
            }
            if !shown {
                ui.label(t.text(Key::SettingsNoResults));
            }
        });
    if let Some(action) = edit {
        start_capture(ui.ctx(), action);
    }
    ui.ctx().data_mut(|data| data.insert_temp(page_id(), state));
}

fn tools(
    ui: &mut Ui,
    t: Localization,
    model: &SettingsModel<'_>,
    state: &mut PageState,
    edit: &mut Option<ActionId>,
    actions: &mut Vec<SettingsAction>,
) {
    let platform = platform(ui.ctx());
    let keymap = model.keymap_draft;
    ui.add(
        TextEdit::singleline(&mut state.query)
            .hint_text(t.text(Key::SettingsKeymapSearch))
            .desired_width(ui.available_width())
            .char_limit(128),
    );
    ui.horizontal_wrapped(|ui| {
        let selected = state.selected;
        for command in BindingCommand::ALL {
            if ui
                .add_enabled(
                    command.enabled(keymap, selected, platform),
                    egui::Button::new(t.text(command.label())),
                )
                .clicked()
                && let Some(action) = selected
            {
                command.apply(action, platform, edit, actions);
            }
        }
        if ui
            .add_enabled(
                !keymap.is_default(),
                egui::Button::new(t.text(Key::SettingsKeymapResetAll)),
            )
            .clicked()
        {
            actions.push(SettingsAction::KeymapResetAll);
        }
    });
    if let Some(issue) = model.keymap_issue {
        ui.colored_label(ui.visuals().error_fg_color, issue_text(t, issue));
    }
    ui.separator();
}

#[derive(Clone, Copy)]
enum BindingCommand {
    Edit,
    Remove,
    Reset,
}

impl BindingCommand {
    const ALL: [Self; 3] = [Self::Edit, Self::Remove, Self::Reset];

    fn label(self) -> Key {
        match self {
            Self::Edit => Key::SettingsKeymapEdit,
            Self::Remove => Key::SettingsKeymapRemove,
            Self::Reset => Key::SettingsKeymapReset,
        }
    }

    fn enabled(self, keymap: &Keymap, selected: Option<ActionId>, platform: Platform) -> bool {
        selected.is_some_and(|action| match self {
            Self::Edit => true,
            Self::Remove => !keymap.bindings(action, platform).is_empty(),
            Self::Reset => keymap.is_custom(action, platform),
        })
    }

    fn apply(
        self,
        action: ActionId,
        platform: Platform,
        edit: &mut Option<ActionId>,
        actions: &mut Vec<SettingsAction>,
    ) {
        match self {
            Self::Edit => *edit = Some(action),
            Self::Remove => actions.push(SettingsAction::KeymapUnbind { action, platform }),
            Self::Reset => actions.push(SettingsAction::KeymapReset { action, platform }),
        }
    }
}

fn action_row(
    ui: &mut Ui,
    palette: &Palette,
    action: ActionId,
    name: &str,
    shortcut: &str,
    selected: bool,
) -> egui::Response {
    let width = ui.available_width().max(1.);
    let stacked = width < 255.;
    let line = crate::theme::metrics::TREE_ROW_HEIGHT;
    let (row, _) = ui.allocate_exact_size(
        Vec2::new(width, if stacked { line * 1.65 } else { line }),
        Sense::hover(),
    );
    let response = ui.interact(row, ui.scope_id().with(action), Sense::click());
    if selected || response.hovered() {
        ui.painter().rect_filled(
            row,
            crate::theme::metrics::CONTROL_RADIUS,
            color(if selected {
                palette.selection
            } else {
                palette.row_hover
            }),
        );
    }
    let inner = row.shrink2(egui::vec2(8., 0.));
    let name_rect = if stacked {
        inner.with_max_y(inner.top() + line)
    } else {
        inner.with_max_x(inner.left() + inner.width() * 0.64)
    };
    let key_rect = if stacked {
        inner.with_min_y(name_rect.bottom())
    } else {
        inner.with_min_x(name_rect.right() + 8.)
    };
    row_label(
        ui,
        name_rect,
        name,
        color(palette.primary),
        Align2::LEFT_CENTER,
    );
    let alignment = if stacked {
        Align2::LEFT_CENTER
    } else {
        Align2::RIGHT_CENTER
    };
    row_label(ui, key_rect, shortcut, color(palette.muted), alignment);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            selected,
            format!("{name}: {shortcut}"),
        )
    });
    response.on_hover_text(format!("{name}: {shortcut}"))
}

fn row_label(ui: &Ui, rect: egui::Rect, value: &str, tint: egui::Color32, alignment: Align2) {
    let galley = super::nav_label(ui, value, rect.width(), tint);
    let left = if alignment == Align2::RIGHT_CENTER {
        rect.right() - galley.size().x
    } else {
        rect.left()
    };
    ui.painter().with_clip_rect(rect).galley(
        egui::pos2(left, rect.center().y - galley.size().y / 2.),
        galley,
        tint,
    );
}

pub(super) fn capture_dialog(
    ctx: &Context,
    t: Localization,
    model: &SettingsModel<'_>,
    actions: &mut Vec<SettingsAction>,
) {
    let Some(mut capture) = ctx.data(|data| data.get_temp::<Capture>(capture_id())) else {
        return;
    };
    let modal = Modal::new(capture_window_id()).frame(Frame::popup(&ctx.style_of(ctx.theme())));
    let mut close = false;
    modal.show(ctx, |ui| {
        let width = (ctx.content_rect().width() - 48.).clamp(160., 390.);
        ui.set_width(width);
        super::modal_action::title(ui, t.text(Key::SettingsKeymapAssignTitle));
        ui.label(t.text(action_key(capture.action)));
        ui.separator();
        let value = capture
            .binding
            .map(binding_label)
            .unwrap_or_else(|| t.text(Key::SettingsKeymapPress).to_owned());
        let target = ui.add_sized(
            [width, 32.],
            Label::new(RichText::new(value).strong())
                .wrap()
                .sense(Sense::focusable_noninteractive()),
        );
        let target_id = target.id;
        if !target.has_focus() {
            target.request_focus();
        }
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                target_id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
        let platform = platform(ctx);
        let issue = capture.binding.and_then(|binding| {
            if !Keymap::accepts(capture.action, platform, binding) {
                Some(KeymapIssue::Reserved)
            } else {
                model
                    .keymap_draft
                    .conflict(capture.action, platform, binding)
                    .map(KeymapIssue::Conflict)
            }
        });
        if let Some(issue) = issue {
            ui.colored_label(ui.visuals().error_fg_color, issue_text(t, issue));
        }
        if capture.action == ActionId::SearchEverywhere
            && ui.button(t.text(Key::SettingsKeymapDoubleShift)).clicked()
        {
            capture.binding = Some(Binding::DoubleShift);
        }
        let confirm = std::mem::take(&mut capture.confirm);
        ui.horizontal_wrapped(|ui| {
            if ui.button(t.text(Key::SettingsCancel)).clicked() {
                close = true;
            }
            let can_assign = issue.is_none() && capture.binding.is_some();
            let button = ui
                .add_enabled(
                    can_assign,
                    egui::Button::new(t.text(Key::SettingsKeymapAssign)),
                )
                .on_hover_text(t.text(Key::SettingsKeymapAssignHint));
            if can_assign
                && (button.clicked() || confirm)
                && let Some(binding) = capture.binding
            {
                actions.push(SettingsAction::KeymapAssign {
                    action: capture.action,
                    binding,
                    platform,
                });
                close = true;
            }
        });
    });
    if close {
        close_capture(ctx);
    } else {
        ctx.data_mut(|data| data.insert_temp(capture_id(), capture));
    }
}

fn issue_text(t: Localization, issue: KeymapIssue) -> String {
    match issue {
        KeymapIssue::Reserved => t.text(Key::SettingsKeymapReserved).into(),
        KeymapIssue::Conflict(action) => t
            .text(Key::SettingsKeymapConflict)
            .replace("{action}", t.text(action_key(action))),
    }
}

fn scope_key(scope: Scope) -> Key {
    match scope {
        Scope::Global => Key::KeymapGroupGlobal,
        Scope::Workbench => Key::KeymapGroupWorkbench,
        Scope::Editor => Key::KeymapGroupEditor,
        Scope::Find => Key::KeymapGroupFind,
        Scope::Tree => Key::KeymapGroupTree,
        Scope::Terminal => Key::KeymapGroupTerminal,
        Scope::Colors => Key::KeymapGroupColors,
        Scope::Nbt => Key::KeymapGroupNbt,
    }
}

pub(in crate::ui) fn action_key(action: ActionId) -> Key {
    match action {
        ActionId::OpenSettings => Key::KeymapOpenSettings,
        ActionId::SearchEverywhere => Key::KeymapSearchEverywhere,
        ActionId::ToggleProject => Key::KeymapToggleProject,
        ActionId::ToggleTerminal => Key::KeymapToggleTerminal,
        ActionId::ToggleAllPanels => Key::KeymapToggleAllPanels,
        ActionId::HideActivePanel => Key::KeymapHideActivePanel,
        ActionId::SwitcherNext => Key::KeymapSwitcherNext,
        ActionId::SwitcherPrevious => Key::KeymapSwitcherPrevious,
        ActionId::CloseContent => Key::KeymapCloseContent,
        ActionId::PreviousFile => Key::KeymapPreviousFile,
        ActionId::NextFile => Key::KeymapNextFile,
        ActionId::ZoomIn => Key::KeymapZoomIn,
        ActionId::ZoomOut => Key::KeymapZoomOut,
        ActionId::ZoomReset => Key::KeymapZoomReset,
        ActionId::TreeCopy => Key::KeymapTreeCopy,
        ActionId::TreeCut => Key::KeymapTreeCut,
        ActionId::TreePaste => Key::KeymapTreePaste,
        ActionId::TreeUndo => Key::KeymapTreeUndo,
        ActionId::TreeSelectAll => Key::KeymapTreeSelectAll,
        ActionId::TreeCopyPath => Key::KeymapTreeCopyPath,
        ActionId::TreeRename => Key::KeymapTreeRename,
        ActionId::TreeDelete => Key::KeymapTreeDelete,
        ActionId::TerminalCopy => Key::KeymapTerminalCopy,
        ActionId::TerminalPaste => Key::KeymapTerminalPaste,
        ActionId::TerminalNewTab => Key::KeymapTerminalNewTab,
        ActionId::ColorsUndo => Key::KeymapColorsUndo,
        ActionId::ColorsRedo => Key::KeymapColorsRedo,
        ActionId::ToggleComment => Key::KeymapToggleComment,
        ActionId::DuplicateLine => Key::KeymapDuplicateLine,
        ActionId::DeleteLine => Key::KeymapDeleteLine,
        ActionId::MoveLineUp => Key::KeymapMoveLineUp,
        ActionId::MoveLineDown => Key::KeymapMoveLineDown,
        ActionId::ExpandSelection => Key::KeymapExpandSelection,
        ActionId::ShrinkSelection => Key::KeymapShrinkSelection,
        ActionId::Undo => Key::KeymapUndo,
        ActionId::Redo => Key::KeymapRedo,
        ActionId::EditorSelectAll => Key::KeymapEditorSelectAll,
        ActionId::EditorCopy => Key::KeymapEditorCopy,
        ActionId::EditorCut => Key::KeymapEditorCut,
        ActionId::EditorPaste => Key::KeymapEditorPaste,
        ActionId::ScrollLineUp => Key::KeymapScrollLineUp,
        ActionId::ScrollLineDown => Key::KeymapScrollLineDown,
        ActionId::DeleteWordLeft => Key::KeymapDeleteWordLeft,
        ActionId::DeleteWordRight => Key::KeymapDeleteWordRight,
        ActionId::WordLeft => Key::KeymapWordLeft,
        ActionId::WordRight => Key::KeymapWordRight,
        ActionId::ExtendWordLeft => Key::KeymapExtendWordLeft,
        ActionId::ExtendWordRight => Key::KeymapExtendWordRight,
        ActionId::LineStart => Key::KeymapLineStart,
        ActionId::LineEnd => Key::KeymapLineEnd,
        ActionId::ExtendLineStart => Key::KeymapExtendLineStart,
        ActionId::ExtendLineEnd => Key::KeymapExtendLineEnd,
        ActionId::DocumentStart => Key::KeymapDocumentStart,
        ActionId::DocumentEnd => Key::KeymapDocumentEnd,
        ActionId::ExtendDocumentStart => Key::KeymapExtendDocumentStart,
        ActionId::ExtendDocumentEnd => Key::KeymapExtendDocumentEnd,
        ActionId::NextDiagnostic => Key::KeymapNextDiagnostic,
        ActionId::PreviousDiagnostic => Key::KeymapPreviousDiagnostic,
        ActionId::Find => Key::KeymapFind,
        ActionId::Replace => Key::KeymapReplace,
        ActionId::FindNext => Key::KeymapFindNext,
        ActionId::FindPrevious => Key::KeymapFindPrevious,
        ActionId::Complete => Key::KeymapComplete,
        ActionId::EditorContextMenu => Key::KeymapEditorContextMenu,
        ActionId::SaveNbt => Key::KeymapSaveNbt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;

    fn key(key: egui::Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: Some(key),
            modifiers,
            pressed: true,
            repeat: false,
        }
    }

    #[test]
    fn shortcut_capture_prevents_editor_text_and_global_commands_from_leaking() {
        let ctx = Context::default();
        start_capture(&ctx, ActionId::ExpandSelection);
        let chord = key(egui::Key::F6, Modifiers::CTRL);
        let input = egui::RawInput {
            events: vec![
                chord.clone(),
                Event::Text("лишний ввод".into()),
                Event::Paste("не вставлять".into()),
                Event::PointerMoved(egui::pos2(5., 5.)),
            ],
            ..Default::default()
        };
        let _ = ctx.run_headless_ui(input, |_| {
            assert!(take_keymap_capture(&ctx, true));
            let capture = ctx.data(|data| data.get_temp::<Capture>(capture_id()).unwrap());
            assert_eq!(capture.action, ActionId::ExpandSelection);
            assert_eq!(capture.binding, capture_binding(&chord, platform(&ctx)));
            ctx.input(|input| {
                assert!(input.events.iter().all(|event| !keyboard_event(event)));
                assert!(input.raw.events.iter().any(|event| event == &chord));
                assert!(
                    input
                        .events
                        .iter()
                        .any(|event| matches!(event, Event::PointerMoved(_)))
                );
            });
        });
        let input = egui::RawInput {
            events: vec![key(egui::Key::Enter, Modifiers::NONE)],
            ..Default::default()
        };
        let _ = ctx.run_headless_ui(input, |_| {
            assert!(take_keymap_capture(&ctx, true));
            assert!(ctx.data(|data| data.get_temp::<Capture>(capture_id()).unwrap().confirm));
            assert!(!ctx.input(|input| input.key_pressed(egui::Key::Enter)));
        });
    }

    #[test]
    fn escape_cancels_capture_without_becoming_a_settings_close_command() {
        let ctx = Context::default();
        start_capture(&ctx, ActionId::ExpandSelection);
        let input = egui::RawInput {
            events: vec![key(egui::Key::Escape, Modifiers::NONE)],
            ..Default::default()
        };
        let _ = ctx.run_headless_ui(input, |_| {
            assert!(take_keymap_capture(&ctx, true));
            assert!(ctx.data(|data| data.get_temp::<Capture>(capture_id()).is_none()));
            assert!(!ctx.input(|input| input.key_pressed(egui::Key::Escape)));
        });
    }
}
