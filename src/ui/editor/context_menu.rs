//! Нативное меню текста. Владельцем остаётся точная ревизия отрисованного буфера.
use std::ops::Range;

#[cfg(test)]
use eframe::egui::Modifiers;
use eframe::egui::{Context, EventFilter, Id, Popup, Pos2, SetOpenCommand, Ui};
#[cfg(test)]
use eframe::egui::{Event, Key, vec2};
use msstudio::keymap::ActionId;

use crate::{
    presentation::{
        Action, EditorDocument, EditorInput, EditorMenuEntry, EditorMenuIntent, EditorPopupOwner,
    },
    ui::{
        Studio,
        action_popup::{Entry, cursor_anchor, show_context},
        keymap,
    },
};

use super::{DocumentUpdate, surface};
pub(super) use crate::ui::action_popup::window_focused;

fn open_key() -> Id {
    Id::unique("editor-context-menu-owner")
}

fn popup_id(owner: Id) -> Id {
    owner.with("editor-context-menu")
}

#[derive(Clone)]
struct Opened {
    owner: Id,
    snapshot: EditorPopupOwner,
    position: Pos2,
    section: Option<Range<usize>>,
    moved_caret: bool,
}

impl Opened {
    fn load(ctx: &Context) -> Option<Self> {
        ctx.data(|data| data.get_temp(open_key()))
    }

    fn remove(ctx: &Context) {
        ctx.data_mut(|data| data.remove::<Self>(open_key()));
    }
}

pub(super) fn retain(ctx: &Context, active: Option<Id>) {
    if let Some(menu) = Opened::load(ctx)
        && (Some(menu.owner) != active || !Popup::is_id_open(ctx, popup_id(menu.owner)))
    {
        Popup::close_id(ctx, popup_id(menu.owner));
        Opened::remove(ctx);
    }
}

pub(super) fn owns(ctx: &Context, owner: Id) -> bool {
    Popup::is_id_open(ctx, popup_id(owner))
}

pub(super) struct Hit {
    pub position: Pos2,
    pub byte: usize,
    pub section: Option<Range<usize>>,
    pub keyboard: bool,
    pub preserves_selection: bool,
}

pub(super) fn keyboard(ui: &Ui) -> bool {
    let bindings = keymap::active(ui.ctx());
    ui.input_mut(|input| bindings.consume_once(ActionId::EditorContextMenu, input))
}

/// Позиция секции берётся из фактической вкладки и FoldView, а не из
/// визуальных номеров строк или из синтаксиса, повторно разобранного в UI.
pub(super) fn section(
    document: &EditorDocument,
    byte: usize,
    source_row: usize,
    visible_marker: Option<usize>,
) -> Option<Range<usize>> {
    let view = document.folding.as_ref()?;
    if let Some(collapsed) = view.projection.hidden_at(byte) {
        return Some(collapsed.range());
    }
    let regions = view.index.regions();
    if let Some(region) = visible_marker.and_then(|id| regions.get(id)) {
        return Some(region.range());
    }
    if !view.current {
        return None;
    }
    let start = document.document.line_range(source_row).start;
    let end = document.document.line_range(source_row).end;
    let first = regions.partition_point(|region| region.range().start < start);
    // Вне ключа, но на строке заголовка, IDEA сначала находит сам
    // заголовок; иначе выбираем ближайший открытый охватывающий блок.
    let header = regions[first..]
        .iter()
        .take_while(|r| r.range().start <= end)
        .filter(|r| view.projection.hidden_at(r.range().start + 1).is_none());
    header
        .last()
        .or_else(|| {
            regions[..first].iter().rev().find(|region| {
                let range = region.range();
                range.contains(&byte) && view.projection.hidden_at(range.start + 1).is_none()
            })
        })
        .map(|region| region.range())
}

pub(super) enum Outcome {
    Normal,
    Captured(Option<DocumentUpdate>),
}

pub(super) fn show(
    studio: &Studio,
    ui: &Ui,
    active: &EditorDocument,
    owner: Id,
    hit: Option<Hit>,
    actions: &mut Vec<Action>,
) -> Outcome {
    let ctx = ui.ctx();
    let popup = popup_id(owner);
    let previously_open = Popup::is_id_open(ctx, popup);
    let Some(snapshot) = EditorPopupOwner::from_document(active) else {
        return Outcome::Normal;
    };
    let mut batch = None;
    let opening = hit.is_some();
    let opened = if let Some(hit) = hit {
        if !ui.is_enabled() || (!previously_open && Popup::is_any_open(ctx)) {
            return Outcome::Normal;
        }
        let moves = !hit.keyboard && !hit.preserves_selection;
        let mut commands = vec![EditorInput::EndTyping];
        if moves {
            commands.push(EditorInput::SetCaret {
                byte: hit.byte,
                extend: false,
            });
        }
        batch = Some(Ok(snapshot.batch(commands)));
        actions.push(Action::FocusEditor);
        surface::release_inactive_in_context(ctx);
        ctx.memory_mut(|mem| {
            mem.request_focus(owner);
            mem.set_focus_lock_filter(owner, EventFilter::default());
        });
        Opened {
            owner,
            snapshot,
            position: if hit.keyboard {
                hit.position
            } else {
                cursor_anchor(hit.position)
            },
            section: hit.section,
            moved_caret: moves,
        }
    } else if let Some(menu) = Opened::load(ctx).filter(|menu| {
        previously_open
            && menu.owner == owner
            && menu.snapshot == snapshot
            && ui.is_enabled()
            && window_focused(ctx)
    }) {
        menu
    } else if previously_open {
        Popup::close_id(ctx, popup);
        Opened::remove(ctx);
        return Outcome::Captured(None);
    } else {
        return Outcome::Normal;
    };
    let entries = studio.presentation.editor_popup_entries(
        active,
        snapshot,
        opened.moved_caret,
        opened.section.as_ref(),
    );
    if entries.is_empty() {
        Popup::close_id(ctx, popup);
        Opened::remove(ctx);
        if opening {
            surface::request_editor_focus(ctx, owner);
        }
        return Outcome::Captured(batch);
    }
    let popup_view = Popup::new(popup, ctx.clone(), opened.position, ui.layer_id())
        .anchor_widget(owner)
        .open_memory(opening.then_some(SetOpenCommand::Bool(true)));
    let result = show_context(popup_view, ctx, studio.palette, opening, || {
        let bindings = keymap::active(ctx);
        menu_entries(studio.localization, &bindings, entries)
    });
    if let Some(intent) = result.action {
        Popup::close_id(ctx, popup);
        surface::request_editor_focus(ctx, owner);
        actions.push(Action::FocusEditor);
        let input = match intent {
            EditorMenuIntent::Cut => Some(EditorInput::Cut),
            EditorMenuIntent::Copy => Some(EditorInput::Copy),
            EditorMenuIntent::Paste => studio.clipboard.text().map(EditorInput::Insert),
            EditorMenuIntent::Dispatch(action) => {
                actions.push(action);
                None
            }
        };
        if let Some(input) = input {
            batch = Some(Ok(snapshot.batch(vec![input])));
        }
    } else if result.escape {
        surface::request_editor_focus(ctx, owner);
    }
    if Popup::is_id_open(ctx, popup) {
        ctx.data_mut(|data| data.insert_temp(open_key(), opened));
    } else {
        Opened::remove(ctx);
    }
    Outcome::Captured(batch)
}

fn shortcut(
    bindings: &keymap::Bindings,
    intent: EditorMenuIntent,
    label: crate::localization::Key,
) -> Option<String> {
    use crate::localization::Key;
    let action = match (intent, label) {
        (EditorMenuIntent::Cut, Key::EditorMenuCut) => ActionId::EditorCut,
        (EditorMenuIntent::Copy, Key::EditorMenuCopy) => ActionId::EditorCopy,
        (EditorMenuIntent::Paste, Key::EditorMenuPaste) => ActionId::EditorPaste,
        _ => return None,
    };
    let value = bindings.label(action);
    (!value.is_empty()).then_some(value)
}

fn menu_entries(
    localization: crate::localization::Localization,
    bindings: &keymap::Bindings,
    entries: Vec<EditorMenuEntry>,
) -> Vec<Entry<'static, EditorMenuIntent>> {
    entries
        .into_iter()
        .map(|entry| match entry {
            EditorMenuEntry::Command {
                label,
                icon,
                intent,
                enabled,
            } => Entry::Command {
                label: localization.text(label),
                icon,
                enabled,
                shortcut: shortcut(bindings, intent, label),
                action: intent,
            },
            EditorMenuEntry::Submenu(label, children) => Entry::Submenu {
                label: localization.text(label),
                enabled: true,
                entries: menu_entries(localization, bindings, children),
            },
            EditorMenuEntry::Separator => Entry::Separator,
        })
        .collect()
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;
    use crate::{localization::Localization, presentation::Presentation, theme::ISLAND_DARK};
    use eframe::egui::{PointerButton, RawInput, Rect, pos2};

    #[test]
    fn editor_popup_consumes_its_keys_and_caret_follows_secondary_hit() {
        let context = Context::default();
        let studio = Studio::with_state(
            &context,
            Localization::russian(),
            false,
            false,
            false,
            Presentation::editable_demo(Localization::russian()),
            crate::project_io::ProjectIo::new(Err(
                msstudio::projects::ProjectError::StorageUnavailable,
            )),
        );
        let region = Rect::from_min_size(Pos2::ZERO, vec2(680., 420.));
        let rendered = studio.presentation.model();
        let active = rendered.editor.document.as_ref().unwrap();
        let owner = surface::widget_id(active.epoch, active.id, active.generation);
        let point = pos2(100., 44.);
        let frame = |events: Vec<Event>| {
            let mut change = None;
            let evidence = context.run_ui(
                RawInput {
                    screen_rect: Some(region),
                    events,
                    ..Default::default()
                },
                |ui| {
                    change = studio.virtual_document(ui, region, active, true, &mut Vec::new());
                },
            );
            fn popup_background(shape: &eframe::egui::Shape) -> bool {
                match shape {
                    eframe::egui::Shape::Rect(rect) => {
                        rect.fill == crate::ui::widgets::color(ISLAND_DARK.popup)
                            && rect.corner_radius == eframe::egui::CornerRadius::same(8)
                            && rect.rect.width() > 60.
                            && rect.rect.height() > 25.
                    }
                    eframe::egui::Shape::Vec(parts) => parts.iter().any(popup_background),
                    _ => false,
                }
            }
            let has_popup = evidence
                .shapes
                .iter()
                .any(|clip| popup_background(&clip.shape));
            evidence.drop_without_applying_deltas();
            (change, has_popup)
        };
        let button = |pressed| Event::PointerButton {
            pos: point,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(point)]);
        frame(vec![button(true)]);
        let (update, _) = frame(vec![button(false)]);
        assert!(
            update
                .and_then(Result::ok)
                .unwrap()
                .commands
                .iter()
                .any(|event| matches!(
                    event, EditorInput::SetCaret { byte, extend: false } if *byte > 0
                ))
        );
        assert!(owns(&context, owner));
        let (update, visible) = frame(vec![Event::Text("не попадёт в редактор".into())]);
        assert!(visible);
        assert!(update.is_none());
        frame(vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        assert!(!owns(&context, owner));
    }
}
