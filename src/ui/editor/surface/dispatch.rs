//! Передача событий кадра в команды документа, в исходном порядке событий платформы.

use crate::ui::{clipboard, keymap};
use msstudio::keymap::ActionId;

use super::{
    Action, EditorBatch, EditorInput, EditorMove, EditorPalette, Event, IMEOutput, IMEPurpose,
    ImeEvent, Key, Label, MAX_PLATFORM_EVENTS, PointerButton, PointerKind, Surface, Ui, caret,
    color, comment_link, composition, keyboard_event, publishes_keyboard_selection,
    request_editor_focus, selection_event_is_ambiguous, text_drag, timed_selection, vertical,
    wakes_caret,
};

impl Surface<'_> {
    fn claim_focus(&self, ui: &Ui, actions: &mut Vec<Action>) {
        request_editor_focus(ui.ctx(), self.state.owner);
        if !self.state.logical_focus {
            // Подтверждённое попадание в редактор меняет владельца ввода,
            // даже если клик оставил прежнюю каретку и буфер не изменился.
            actions.push(Action::FocusEditor);
        }
    }

    pub(in crate::ui::editor) fn finish(
        mut self,
        ui: &Ui,
        palette: &EditorPalette,
        actions: &mut Vec<Action>,
        clipboard: Option<&clipboard::Reader>,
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
        let bindings = keymap::active(ui.ctx());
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
                |range| {
                    self.active.editable
                        || self.active.document.reference_declaration(range).is_some()
                        || crate::ui::editor::code_vision::ordinal(self.active, range).is_some()
                },
                |range| {
                    crate::ui::editor::code_vision::ordinal(self.active, range)
                        .and_then(|_| self.active.document.hocon_usage_lenses().map(|s| s.stamp))
                },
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
                if let Some(i) = crate::ui::editor::code_vision::ordinal(self.active, &range) {
                    let at = ui
                        .ctx()
                        .pointer_interact_pos()
                        .unwrap_or(self.viewport_rect.center());
                    crate::ui::editor::code_vision_popup::activate(
                        ui,
                        self.state.owner,
                        self.active,
                        i,
                        at,
                        actions,
                    );
                } else {
                    commands.push(
                        if self.active.document.reference_declaration(&range).is_some() {
                            EditorInput::NavigateReference { range }
                        } else {
                            EditorInput::OpenCommentLink { range }
                        },
                    );
                }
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
                let mut next_text = None;
                input.events.retain_mut(|event| {
                    if next_text
                        .take()
                        .is_some_and(|key| keymap::paired_text(key, event))
                    {
                        return false;
                    }
                    let hit = |pos, kind| {
                        self.pointer
                            .iter()
                            .find(|hit| hit.pos == pos && hit.kind == kind)
                            .and_then(|hit| hit.target.as_ref())
                    };
                    let custom_paste = matches!(event, Event::Key { pressed: true, .. })
                        && bindings.matches(ActionId::EditorPaste, event);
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
                        Event::Cut if self.state.preedit_active => return false,
                        Event::Key { key, repeat, .. } if custom_paste => {
                            next_text = Some(*key);
                            if !*repeat
                                && self.active.editable
                                && let Some(text) = clipboard.and_then(clipboard::Reader::text)
                            {
                                if self.state.owns_composition {
                                    interrupt_ime |= self.state.cancel_composition();
                                }
                                Some(EditorInput::Insert(text))
                            } else {
                                return false;
                            }
                        }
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
                                    keyboard_event(event, &bindings)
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
                        // Нативный clipboard event не становится запасной
                        // клавишей после переназначения. Не забираем ни одного
                        // события у поля поиска или другой панели.
                        return !focused
                            || !matches!(event, Event::Copy | Event::Cut | Event::Paste(_));
                    };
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
                            && let Some(byte) = crate::ui::editor::folding::adjacent_boundary(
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
                let row = crate::ui::editor::folding::visual(self.active, doc.line_index(lead));
                let range = crate::ui::editor::folding::row_range(self.active, row)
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
                        crate::ui::editor::completion::remember_anchor(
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
