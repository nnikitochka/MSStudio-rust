//! Меню контекстных подсказок. Редактор остаётся владельцем ввода и документа.
use eframe::egui::{
    self, Context, Event, FontId, Frame, Id, Key, Modifiers, Rect, ScrollArea, Sense, Stroke, pos2,
    vec2,
};

use crate::{
    localization::Key as Label,
    presentation::{
        CompletionItems, CompletionOutcome, CompletionTarget, EditorBatch, EditorInput, EditorMove,
        NotificationSource,
    },
    theme::metrics,
    ui::{Studio, scroll::IslandScrollArea, widgets::color},
    workspace::TextSource,
};

#[derive(Default)]
pub(in crate::ui) struct CompletionUi {
    requested: Option<CompletionTarget>,
    popup: Option<Popup>,
}

struct Popup {
    items: CompletionItems,
    matches: Vec<usize>,
    selected: usize,
    last_clicked: Option<usize>,
    offset: f32,
    visible_rows: usize,
    row_height: f32,
    scroll_to: Option<f32>,
    width: f32,
    above: bool,
    rect: Option<Rect>,
}

#[derive(Clone, Copy)]
enum Navigation {
    Up,
    Down,
    PageUp,
    PageDown,
}

impl Popup {
    fn new(items: CompletionItems) -> Self {
        let matches = items.matching_indices();
        Self {
            items,
            matches,
            selected: 0,
            last_clicked: None,
            offset: 0.,
            visible_rows: metrics::COMPLETION_VISIBLE_ROWS,
            row_height: metrics::COMPLETION_ROW_HEIGHT,
            scroll_to: Some(0.),
            width: 0.,
            above: false,
            rect: None,
        }
    }

    fn selected_index(&self) -> Option<usize> {
        self.matches.get(self.selected).copied()
    }

    /// Список IDEA циклический, прокрутка сохраняет две соседние строки
    /// только у соответствующей границы, а не центрирует каждое выделение.
    fn navigate(&mut self, movement: Navigation) {
        let count = self.matches.len();
        if count == 0 {
            return;
        }
        let page = self.visible_rows.saturating_sub(1).max(1);
        let mut offset = self.scroll_to.unwrap_or(self.offset);
        let last = count - 1;
        let down = matches!(movement, Navigation::Down | Navigation::PageDown);
        self.selected = match movement {
            Navigation::Up => self.selected.checked_sub(1).unwrap_or(last),
            Navigation::Down => (self.selected + 1) % count,
            Navigation::PageUp => self.selected.saturating_sub(page),
            Navigation::PageDown => self.selected.saturating_add(page).min(last),
        };
        let row = self.row_height;
        let height = self.visible_rows as f32 * row;
        if matches!(movement, Navigation::PageUp | Navigation::PageDown) {
            offset += if down {
                page as f32 * row
            } else {
                -(page as f32 * row)
            };
        }
        let top = self.selected.saturating_sub(if down { 0 } else { 2 }) as f32 * row;
        let bottom = (self.selected + if down { 3 } else { 1 }).min(count) as f32 * row;
        if top < offset {
            offset = top;
        } else if bottom > offset + height {
            offset = bottom - height;
        }
        self.scroll_to = Some(offset.clamp(0., (count as f32 * row - height).max(0.)));
    }

    fn refilter(&mut self) {
        self.last_clicked = None;
        let previous = self.selected_index();
        self.matches = self.items.matching_indices();
        self.selected = previous
            .and_then(|index| self.matches.iter().position(|&i| i == index))
            .unwrap_or(0);
        self.offset = 0.;
        self.scroll_to = Some(self.selected.saturating_sub(1) as f32 * self.row_height);
    }
}

impl CompletionUi {
    pub(in crate::ui) fn close(&mut self) {
        self.requested = None;
        self.popup = None;
    }

    pub(super) fn anchor_start(&self, owner: Id) -> Option<usize> {
        let target = self.requested.as_ref()?;
        if super::surface::widget_id(target.epoch, target.id, target.generation) != owner {
            return None;
        }
        Some(self.popup.as_ref()?.items.range.start)
    }

    pub(super) fn bounds(&self, owner: Id) -> Option<Rect> {
        self.anchor_start(owner)?;
        self.popup.as_ref()?.rect
    }
}

fn anchor_id() -> Id {
    Id::unique("editor-key-completion-anchor")
}

pub(super) fn remember_anchor(ctx: &Context, owner: Id, rect: Rect) {
    ctx.data_mut(|data| data.insert_temp(anchor_id(), (owner, rect)));
}

pub(in crate::ui) struct EditGuard {
    target: CompletionTarget,
    before: TextSource,
}

impl Studio {
    // Только штатные операции редактора с префиксом. Любая другая команда
    // закрывает lookup; доказательство точного диапазона выполняет модель.
    pub(in crate::ui) fn completion_before_edit(
        &mut self,
        input: &EditorBatch,
    ) -> Option<EditGuard> {
        let popup = self.completion.popup.as_ref()?;
        let target = self.completion.requested.as_ref()?;
        if input.id != target.id
            || input.epoch != target.epoch
            || input.generation != target.generation
            || input.revision != target.revision
        {
            self.completion.close();
            return None;
        }
        let allowed = input.commands.iter().all(|command| match command {
            EditorInput::Type(text) => text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            EditorInput::Backspace => target.caret > popup.items.range.start,
            EditorInput::Move {
                direction: EditorMove::Left | EditorMove::Right,
                extend: false,
            }
            | EditorInput::EndTyping
            | EditorInput::PublishSelection
            | EditorInput::Copy
            | EditorInput::ScrollRows(_) => true,
            _ => false,
        });
        if !allowed {
            self.completion.close();
            return None;
        }
        let before = self.presentation.completion_snapshot(target)?;
        Some(EditGuard {
            target: target.clone(),
            before,
        })
    }

    pub(in crate::ui) fn completion_after_edit(&mut self, guard: EditGuard) {
        let Some(popup) = &mut self.completion.popup else {
            return;
        };
        let old_prefix = popup.items.prefix.clone();
        let Some(target) =
            self.presentation
                .refresh_completion(&guard.target, &guard.before, &mut popup.items)
        else {
            self.completion.close();
            return;
        };
        if popup.items.prefix != old_prefix {
            popup.refilter();
            if popup.matches.is_empty() {
                self.completion.close();
                return;
            }
        }
        self.completion.requested = Some(target);
    }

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
            CompletionOutcome::Ready(items) => self.completion.popup = Some(Popup::new(items)),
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
            if self.completion.popup.as_ref().is_some_and(|popup| {
                ctx.input(|input| {
                    input.pointer.any_pressed()
                        && input
                            .pointer
                            .interact_pos()
                            .is_some_and(|pos| !popup.rect.is_some_and(|rect| rect.contains(pos)))
                })
            }) {
                self.completion.close();
                return;
            }
            self.handle_lookup_keys(ctx);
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
        if trigger && self.completion.popup.is_none() && !self.project_io.completion_pending() {
            self.completion.close();
            if let Some(request) = self.presentation.completion_request() {
                self.completion.requested = Some(request.target.clone());
                self.project_io
                    .submit_key_completion(&self.io_host, request);
            }
        }
    }

    fn handle_lookup_keys(&mut self, ctx: &Context) {
        while self.completion.requested.is_some() {
            let has_items = self
                .completion
                .popup
                .as_ref()
                .is_some_and(|popup| !popup.matches.is_empty());
            let next = ctx.input(|input| {
                input.events.iter().enumerate().find_map(|(index, event)| {
                    let Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = event
                    else {
                        return None;
                    };
                    if *modifiers != Modifiers::NONE {
                        return None;
                    }
                    (matches!(key, Key::Escape)
                        || has_items
                            && matches!(
                                key,
                                Key::ArrowUp
                                    | Key::ArrowDown
                                    | Key::PageUp
                                    | Key::PageDown
                                    | Key::Enter
                                    | Key::Tab
                            ))
                    .then_some((index, *key))
                })
            });
            let Some((index, key)) = next else {
                return;
            };

            // В одном кадре могут прийти буква, Backspace и затем Enter.
            // Сначала редактируем сам префикс через обычную транзакцию.
            let os = ctx.os();
            let prefix_has_input = ctx.input(|input| {
                super::surface::completion_prefix_has_input(&input.events[..index], os)
            });
            if prefix_has_input {
                let Some((target, true)) = self.presentation.editor_input_target() else {
                    self.completion.close();
                    return;
                };
                if let Some(batch) = super::surface::take_prepaint_prefix(ctx, target, index) {
                    self.apply_editor_batch(ctx, batch);
                    continue;
                }
                // Мышь, IME и смена владельца требуют штатного порядка.
                // Не принимаем устаревшую подсказку в смешанном кадре.
                self.completion.close();
                return;
            }
            ctx.input_mut(|input| {
                input.events.remove(index);
                if key == Key::Tab
                    && matches!(input.events.get(index), Some(Event::Text(text)) if text == "\t")
                {
                    input.events.remove(index);
                }
            });
            if key == Key::Escape {
                self.completion.close();
                return;
            }
            let Some(popup) = &mut self.completion.popup else {
                return;
            };
            match key {
                Key::ArrowUp => popup.navigate(Navigation::Up),
                Key::ArrowDown => popup.navigate(Navigation::Down),
                Key::PageUp => popup.navigate(Navigation::PageUp),
                Key::PageDown => popup.navigate(Navigation::PageDown),
                Key::Enter | Key::Tab => {
                    let selected = popup.selected;
                    self.accept_completion(ctx, selected);
                    return;
                }
                _ => unreachable!(),
            }
        }
    }

    fn accept_completion(&mut self, ctx: &Context, index: usize) {
        let target = self.completion.requested.take();
        let popup = self.completion.popup.take();
        if let (Some(target), Some(popup)) = (target, popup)
            && self.presentation.completion_current(&target)
            && let Some(name) = popup
                .matches
                .get(index)
                .and_then(|&i| popup.items.names.get(i))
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
            ctx.data(|data| data.get_temp::<(Id, Rect)>(anchor_id()))
        else {
            self.completion.close();
            return;
        };
        if anchor_owner != owner {
            self.completion.close();
            return;
        }

        let palette = self.palette;
        let font = FontId::monospace(super::typography::Typography::from_context(ctx).font_size());
        let cell = ctx.fonts_mut(|fonts| fonts.glyph_width(&font, 'M'));
        let row = metrics::COMPLETION_ROW_HEIGHT.max(font.size + 4.);
        popup.row_height = row;
        let screen = ctx.content_rect();
        let inset = metrics::COMPLETION_BODY_INSET;
        let indent = metrics::COMPLETION_TEXT_INSET;
        let longest = popup
            .matches
            .iter()
            .map(|&i| popup.items.names[i].len())
            .max()
            .unwrap_or(0);
        let empty = self.localization.text(Label::MaterialsEmpty);
        let preferred = if longest == 0 {
            ctx.fonts_mut(|fonts| {
                fonts
                    .layout_no_wrap(empty.into(), font.clone(), color(palette.completion_text))
                    .size()
                    .x
            })
        } else {
            longest as f32 * cell
        };
        popup.width = popup
            .width
            .max(preferred + indent * 2. + metrics::SCROLLBAR_WIDTH + 2.);
        let width = popup
            .width
            .min(metrics::COMPLETION_MAX_WIDTH)
            .min(screen.width());
        let desired_rows = popup
            .matches
            .len()
            .clamp(1, metrics::COMPLETION_VISIBLE_ROWS);
        let desired_height = desired_rows as f32 * row + 2. * inset + 2.;
        let space_above = (anchor.top() - screen.top()).max(0.);
        let space_below = (screen.bottom() - anchor.bottom()).max(0.);
        // Как LookupUi: после выбора верхней стороны не прыгаем обратно
        // при уменьшении количества совпадений.
        if !popup.above && desired_height > space_below && space_above > space_below {
            popup.above = true;
        }
        let space = if popup.above {
            space_above
        } else {
            space_below
        };
        let available_rows = ((space - 2. * inset - 2.) / row).floor().max(1.) as usize;
        popup.visible_rows = available_rows.min(desired_rows);
        let height = popup.visible_rows as f32 * row + 2. * inset + 2.;
        let x = (anchor.left() - indent - 1.)
            .clamp(screen.left(), (screen.right() - width).max(screen.left()));
        let y = if popup.above {
            anchor.top() - height
        } else {
            anchor.bottom()
        };
        let mut accepted = None;
        let result = egui::Area::new(Id::unique("editor-key-completion"))
            .order(egui::Order::Foreground)
            .movable(false)
            .fixed_pos(pos2(x, y.max(screen.top())))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(color(palette.completion_background))
                    .stroke(Stroke::new(1., color(palette.outline)))
                    .corner_radius(8)
                    .shadow(ui.style().visuals.popup_shadow)
                    .inner_margin(egui::Margin::symmetric(0, inset as i8))
                    .show(ui, |ui| {
                        ui.set_width((width - 2.).max(1.));
                        ui.spacing_mut().item_spacing.y = 0.;
                        let list_height = row * popup.visible_rows as f32;
                        let mut scroll = ScrollArea::vertical()
                            .max_height(list_height)
                            .min_scrolled_height(list_height.min(64.))
                            .auto_shrink([false, true])
                            .animated(false);
                        if let Some(offset) = popup.scroll_to.take() {
                            scroll = scroll.vertical_scroll_offset(offset);
                        }
                        let count = popup.matches.len().max(1);
                        let output = scroll.show_island_rows(ui, row, count, |ui, rows| {
                            for index in rows {
                                let (rect, response) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), row),
                                    Sense::CLICK,
                                );
                                if !popup.matches.is_empty()
                                    && (response.clicked()
                                        || response.is_pointer_button_down_on()
                                            && ctx.input(|input| input.pointer.primary_down()))
                                {
                                    popup.selected = index;
                                    ctx.memory_mut(|memory| memory.request_focus(owner));
                                    if response.clicked() {
                                        // egui считает серии кликов всего окна, а lookup —
                                        // только клики по своей строке текущего сеанса.
                                        let same_row = popup.last_clicked == Some(index);
                                        if same_row
                                            && (response.double_clicked()
                                                || response.triple_clicked())
                                        {
                                            accepted = Some(index);
                                        }
                                        popup.last_clicked = Some(index);
                                    }
                                }
                                let selected = index == popup.selected && !popup.matches.is_empty();
                                if selected || response.hovered() && !popup.matches.is_empty() {
                                    let highlight = rect.shrink2(vec2(inset, 0.));
                                    let fill = if selected {
                                        color(palette.completion_selection)
                                    } else {
                                        color(palette.completion_hover)
                                    };
                                    ui.painter().rect_filled(
                                        highlight,
                                        metrics::COMPLETION_SELECTION_RADIUS,
                                        fill,
                                    );
                                }
                                if response.hovered() {
                                    ctx.set_cursor_icon(egui::CursorIcon::Default);
                                }
                                let text = popup
                                    .matches
                                    .get(index)
                                    .map(|&i| popup.items.names[i].as_str())
                                    .unwrap_or(empty);
                                let label = if popup.matches.is_empty() {
                                    color(palette.muted)
                                } else {
                                    color(palette.completion_text)
                                };
                                let mut job = egui::text::LayoutJob::default();
                                let matched = if popup.matches.is_empty() {
                                    0
                                } else {
                                    popup.items.prefix.len()
                                };
                                let (prefix, rest) = text.split_at(matched);
                                job.append(
                                    prefix,
                                    0.,
                                    egui::TextFormat::simple(
                                        font.clone(),
                                        color(palette.completion_match),
                                    ),
                                );
                                job.append(rest, 0., egui::TextFormat::simple(font.clone(), label));
                                let galley = ui.painter().layout_job(job);
                                let text_pos = pos2(
                                    rect.left() + indent,
                                    rect.center().y - galley.size().y / 2.,
                                );
                                ui.painter()
                                    .with_clip_rect(rect.intersect(ui.clip_rect()))
                                    .galley(text_pos, galley, label);
                            }
                        });
                        popup.offset = output.state.clamped_offset().y;
                    });
            });
        popup.rect = Some(result.response.rect);
        if let Some(index) = accepted {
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
        studio.completion.popup = Some(Popup::new(CompletionItems {
            range: target.caret - 3..target.caret,
            needs_colon: true,
            names: vec!["diamond".into(), "diamond_block".into(), "stone".into()],
            prefix: "dia".into(),
        }));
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
        let initial_rect = studio.completion.popup.as_ref().unwrap().rect;
        frame(&mut studio, vec![key(Key::ArrowUp)]);
        assert_eq!(studio.completion.popup.as_ref().unwrap().selected, 1);
        assert_eq!(studio.completion.popup.as_ref().unwrap().rect, initial_rect);
        frame(&mut studio, vec![key(Key::ArrowDown)]);
        assert_eq!(studio.completion.popup.as_ref().unwrap().selected, 0);
        let rect = initial_rect.unwrap();
        let pointer = pos2(
            rect.right() - 12.,
            rect.top() + metrics::COMPLETION_BODY_INSET + 1. + metrics::COMPLETION_ROW_HEIGHT * 1.5,
        );
        let button = |pressed| Event::PointerButton {
            pos: pointer,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(&mut studio, vec![Event::PointerMoved(pointer)]);
        assert_eq!(
            studio.completion.popup.as_ref().unwrap().selected,
            0,
            "hover does not select"
        );
        frame(&mut studio, vec![button(true)]);
        frame(&mut studio, vec![button(false)]);
        assert_eq!(
            studio.completion.popup.as_ref().unwrap().selected,
            1,
            "single click on the far edge selects the entire row"
        );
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
            source,
            "single click never inserts"
        );
        frame(&mut studio, vec![Event::Text("mond_".into())]);
        let popup = studio
            .completion
            .popup
            .as_ref()
            .expect("typing keeps lookup");
        assert_eq!(popup.items.prefix, "diamond_");
        assert_eq!(popup.matches, [1]);
        frame(&mut studio, vec![key(Key::Backspace)]);
        let popup = studio
            .completion
            .popup
            .as_ref()
            .expect("backspace keeps lookup");
        assert_eq!(popup.items.prefix, "diamond");
        assert_eq!(popup.matches, [0, 1]);
        assert_eq!(popup.selected, 1);
        frame(&mut studio, vec![key(Key::ArrowLeft)]);
        assert_eq!(
            studio.completion.popup.as_ref().unwrap().items.prefix,
            "diamon"
        );
        frame(&mut studio, vec![key(Key::ArrowRight)]);
        assert_eq!(
            studio.completion.popup.as_ref().unwrap().items.prefix,
            "diamond"
        );
        // Ввод и принятие в одном кадре: сначала фильтрация, затем Enter.
        frame(&mut studio, vec![Event::Text("_".into()), key(Key::Enter)]);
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

        // Новый сеанс: длинный список и колесо не меняют каретку или выбор.
        studio
            .presentation
            .dispatch(Action::SetCaret(fixture.file, 2, 3));
        frame(&mut studio, vec![]);
        let target = studio.presentation.completion_target_for_test().unwrap();
        studio.completion.requested = Some(target.clone());
        studio.completion.popup = Some(Popup::new(CompletionItems {
            range: target.caret..target.caret + "diamond_block".len(),
            needs_colon: false,
            names: (0..30).map(|i| format!("item_{i:02}")).collect(),
            prefix: String::new(),
        }));
        frame(&mut studio, vec![]);
        let rect = studio.completion.popup.as_ref().unwrap().rect.unwrap();
        frame(&mut studio, vec![Event::PointerMoved(rect.center())]);
        frame(
            &mut studio,
            vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., -96.),
                modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            }],
        );
        let popup = studio.completion.popup.as_ref().unwrap();
        assert!(popup.offset > 0., "wheel scrolls lookup");
        assert_eq!(popup.selected, 0, "wheel never changes selection");
        assert!(studio.presentation.completion_current(&target));
        frame(&mut studio, vec![key(Key::Escape)]);
        assert!(studio.completion.popup.is_none());
        assert!(studio.presentation.completion_current(&target));

        // Двойной клик принимает, одиночный выбор и Escape не меняют файл.
        studio.completion.requested = Some(target.clone());
        studio.completion.popup = Some(Popup::new(CompletionItems {
            range: target.caret..target.caret + "diamond_block".len(),
            needs_colon: false,
            names: vec!["stone".into(), "stone_bricks".into()],
            prefix: String::new(),
        }));
        frame(&mut studio, vec![]);
        let rect = studio.completion.popup.as_ref().unwrap().rect.unwrap();
        let pointer = pos2(
            rect.center().x,
            rect.top() + metrics::COMPLETION_BODY_INSET + 1. + metrics::COMPLETION_ROW_HEIGHT * 0.5,
        );
        let button = |pressed| Event::PointerButton {
            pos: pointer,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(&mut studio, vec![Event::PointerMoved(pointer)]);
        frame(&mut studio, vec![button(true)]);
        frame(&mut studio, vec![button(false)]);
        assert!(studio.completion.popup.is_some());
        frame(&mut studio, vec![button(true)]);
        frame(&mut studio, vec![button(false)]);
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
            "items:\n  stone:\n"
        );
    }
    #[test]
    fn lookup_navigation_preserves_viewport_and_wraps_with_two_row_padding() {
        let mut popup = Popup::new(CompletionItems {
            range: 0..0,
            needs_colon: true,
            prefix: String::new(),
            names: (0..30).map(|i| format!("item_{i:02}")).collect(),
        });
        popup.visible_rows = 5;
        popup.row_height = 24.;
        popup.navigate(Navigation::Down);
        assert_eq!((popup.selected, popup.scroll_to), (1, Some(0.)));
        popup.navigate(Navigation::Down);
        assert_eq!((popup.selected, popup.scroll_to), (2, Some(0.)));
        popup.navigate(Navigation::Down);
        assert_eq!((popup.selected, popup.scroll_to), (3, Some(24.)));
        popup.navigate(Navigation::Up);
        assert_eq!((popup.selected, popup.scroll_to), (2, Some(0.)));
        popup.navigate(Navigation::PageDown);
        assert_eq!((popup.selected, popup.scroll_to), (6, Some(96.)));
        popup.navigate(Navigation::PageUp);
        assert_eq!((popup.selected, popup.scroll_to), (2, Some(0.)));
        popup.selected = 0;
        popup.navigate(Navigation::Up);
        assert_eq!((popup.selected, popup.scroll_to), (29, Some(600.)));
        popup.navigate(Navigation::Down);
        assert_eq!((popup.selected, popup.scroll_to), (0, Some(0.)));
    }
}
