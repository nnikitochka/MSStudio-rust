//! Одноразовая контекстная подсказка; не обслуживает ввод и не владеет документом.
use eframe::egui::{self, Context, Event, Frame, Id, Key, Modifiers, Rect, ScrollArea};

use crate::{
    localization::Key as Label,
    presentation::{CompletionItems, CompletionOutcome, CompletionTarget, NotificationSource},
    ui::Studio,
};

#[derive(Default)]
pub(in crate::ui) struct CompletionUi {
    requested: Option<CompletionTarget>,
    popup: Option<Popup>,
}

struct Popup {
    items: CompletionItems,
    selected: usize,
    reveal: bool,
    rect: Option<Rect>,
}

impl CompletionUi {
    pub(in crate::ui) fn close(&mut self) {
        self.requested = None;
        self.popup = None;
    }
}

fn anchor_id() -> Id {
    Id::unique("editor-key-completion-anchor")
}

pub(super) fn remember_anchor(ctx: &Context, owner: Id, rect: Rect) {
    ctx.data_mut(|data| data.insert_temp(anchor_id(), (owner, rect)));
}

impl Studio {
    pub(in crate::ui) fn poll_completion(&mut self, ctx: &Context) {
        let Some((target, outcome)) = self.project_io.take_key_completion() else {
            return;
        };
        if self.completion.requested.as_ref() != Some(&target)
            || !self.presentation.completion_current(&target)
        {
            return;
        }
        match outcome {
            CompletionOutcome::NoContext => self.completion.close(),
            CompletionOutcome::Unavailable(detail) => {
                self.completion.close();
                self.presentation
                    .notify_error(NotificationSource::Extensions, detail);
            }
            CompletionOutcome::Ready(items) => {
                self.completion.popup = Some(Popup {
                    items,
                    selected: 0,
                    reveal: false,
                    rect: None,
                });
            }
        }
        ctx.request_repaint();
    }

    pub(in crate::ui) fn completion_input(&mut self, ctx: &Context) {
        ctx.data_mut(|data| data.remove::<(Id, Rect)>(anchor_id()));
        let owned = self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
            && self
                .presentation
                .editor_input_target()
                .is_some_and(|(target, editable)| {
                    editable
                        && super::surface::typing_has_owner(ctx, &target)
                        && !super::surface::composition_active(
                            ctx,
                            super::surface::widget_id(target.epoch, target.id, target.generation),
                        )
                });
        if !owned
            || self
                .completion
                .requested
                .as_ref()
                .is_some_and(|target| !self.presentation.completion_current(target))
        {
            self.completion.close();
        }
        if !owned {
            return;
        }
        if self.completion.requested.is_some() {
            if ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
                self.completion.close();
                return;
            }
            if let Some(popup) = &mut self.completion.popup {
                let outside = ctx.input(|input| {
                    input.pointer.any_pressed()
                        && input
                            .pointer
                            .interact_pos()
                            .is_some_and(|pos| !popup.rect.is_some_and(|rect| rect.contains(pos)))
                });
                if outside {
                    self.completion.close();
                    return;
                }
                if !popup.items.names.is_empty() {
                    let (up, down, accept) = ctx.input_mut(|input| {
                        (
                            input.consume_key(Modifiers::NONE, Key::ArrowUp),
                            input.consume_key(Modifiers::NONE, Key::ArrowDown),
                            input.consume_key(Modifiers::NONE, Key::Enter)
                                || input.consume_key(Modifiers::NONE, Key::Tab),
                        )
                    });
                    if up || down {
                        popup.selected = if up {
                            popup.selected.saturating_sub(1)
                        } else {
                            (popup.selected + 1).min(popup.items.names.len() - 1)
                        };
                        popup.reveal = true;
                    }
                    if accept {
                        let selected = popup.selected;
                        self.accept_completion(ctx, selected);
                        return;
                    }
                }
            }
        }
        let trigger = ctx.input_mut(|input| {
            let mut consumed = false;
            let mut paired = false;
            input.events.retain(|event| {
                let trigger = matches!(event, Event::Key { key: Key::Space, pressed: true, modifiers, .. } if modifiers.ctrl && !modifiers.shift && !modifiers.alt && !modifiers.mac_cmd);
                let text = paired && matches!(event, Event::Text(text) if text == " ");
                paired = trigger;
                consumed |= trigger;
                !trigger && !text
            });
            consumed
        });
        if trigger && !self.project_io.completion_pending() {
            self.completion.close();
            if let Some(request) = self.presentation.completion_request() {
                self.completion.requested = Some(request.target.clone());
                self.project_io
                    .submit_key_completion(&self.io_host, request);
            }
        }
    }

    fn accept_completion(&mut self, ctx: &Context, index: usize) {
        let target = self.completion.requested.take();
        let popup = self.completion.popup.take();
        if let (Some(target), Some(popup)) = (target, popup)
            && self.presentation.completion_current(&target)
            && let Some(name) = popup.items.names.get(index)
        {
            let mut text = name.clone();
            if popup.items.needs_colon {
                text.push(':');
            }
            let owner = super::surface::widget_id(target.epoch, target.id, target.generation);
            self.apply_editor_batch(ctx, target.edit(popup.items.range, text));
            ctx.memory_mut(|memory| memory.request_focus(owner));
        }
    }

    pub(in crate::ui) fn draw_completion(&mut self, ctx: &Context) {
        let Some(target) = self.completion.requested.as_ref() else {
            return;
        };
        if !self.presentation.completion_current(target) {
            self.completion.close();
            return;
        }
        let Some(popup) = &mut self.completion.popup else {
            return;
        };
        let owner = super::surface::widget_id(target.epoch, target.id, target.generation);
        let Some((anchor_owner, anchor)) =
            ctx.data_mut(|data| data.get_temp::<(Id, Rect)>(anchor_id()))
        else {
            self.completion.close();
            return;
        };
        if anchor_owner != owner {
            self.completion.close();
            return;
        }
        let screen = ctx.content_rect();
        let width = 300.0_f32.min(screen.width());
        let height =
            (popup.items.names.len().clamp(1, 10) as f32 * 23.0 + 34.0).min(screen.height());
        let x = anchor.min.x.min(screen.max.x - width).max(screen.min.x);
        let y = if anchor.max.y + height <= screen.max.y {
            anchor.max.y
        } else {
            (anchor.min.y - height).max(screen.min.y)
        };
        let mut clicked = None;
        let result = egui::Area::new(Id::unique("editor-key-completion"))
            .order(egui::Order::Foreground)
            .movable(false)
            .fixed_pos(egui::pos2(x, y))
            .show(ctx, |ui| {
                Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width((width - 16.0).max(1.0));
                    ui.label(self.localization.text(Label::MaterialsTitle));
                    if popup.items.names.is_empty() {
                        ui.label(self.localization.text(Label::MaterialsEmpty));
                    } else {
                        let mut scroll =
                            ScrollArea::vertical().max_height((height - 34.0).max(23.0));
                        if popup.reveal {
                            scroll = scroll.vertical_scroll_offset(
                                popup.selected.saturating_sub(4) as f32 * 23.0,
                            );
                            popup.reveal = false;
                        }
                        scroll.show_rows(ui, 20.0, popup.items.names.len(), |ui, rows| {
                            for index in rows {
                                if ui
                                    .selectable_label(
                                        index == popup.selected,
                                        &popup.items.names[index],
                                    )
                                    .clicked()
                                {
                                    clicked = Some(index);
                                }
                            }
                        });
                    }
                });
            });
        popup.rect = Some(result.response.rect);
        if let Some(index) = clicked {
            self.accept_completion(ctx, index);
        }
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;
    use crate::{
        localization::Localization, presentation::Action, project_io::ProjectIo,
        ui::test_support::HeadlessContextExt,
    };
    use msstudio_app::project_io::fixtures::EditingFixture;

    #[test]
    fn completion_popup_keyboard_selection_applies_one_editor_edit() {
        let source = "items:\n  dia\n";
        let mut fixture = EditingFixture::for_file("config.yml", source);
        fixture.state.dispatch(Action::SetCaret(fixture.file, 2, 6));
        let ctx = Context::default();
        let mut studio = Studio::with_state(
            &ctx,
            Localization::russian(),
            false,
            false,
            false,
            fixture.state,
            ProjectIo::new(Err(msstudio::projects::ProjectError::StorageUnavailable)),
        );
        let frame = |studio: &mut Studio, events| {
            ctx.run_headless_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1180.0, 760.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| studio.workbench(ui),
            )
            .drop_without_applying_deltas();
        };
        for _ in 0..4 {
            frame(&mut studio, vec![]);
        }
        let (batch, editable) = studio.presentation.editor_input_target().unwrap();
        assert!(editable);
        assert!(
            crate::ui::editor::surface::typing_has_owner(&ctx, &batch),
            "editor claimed input"
        );
        let target = studio.presentation.completion_target_for_test().unwrap();
        studio.completion.requested = Some(target.clone());
        studio.completion.popup = Some(Popup {
            items: CompletionItems {
                range: target.caret - 3..target.caret,
                needs_colon: true,
                names: vec!["diamond".into(), "diamond_block".into()],
            },
            selected: 0,
            reveal: false,
            rect: None,
        });
        frame(&mut studio, vec![]);
        assert!(
            studio
                .completion
                .popup
                .as_ref()
                .and_then(|popup| popup.rect)
                .is_some()
        );
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        frame(&mut studio, vec![key(Key::ArrowDown)]);
        assert_eq!(studio.completion.popup.as_ref().unwrap().selected, 1);
        frame(&mut studio, vec![key(Key::Enter)]);
        assert!(studio.completion.popup.is_none());
        assert_eq!(
            studio
                .presentation
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            "items:\n  diamond_block:\n"
        );
    }
}
