//! Hit testing, выделение и геометрия взаимодействия в отрисованных строках.

use super::{
    EditorPalette, Event, Hit, PointerButton, PointerKind, Pos2, Rect, Response, SelectionBounds,
    Surface, TaskPress, Ui, Vec2, VisualLine, color, composition, composition_projection, metrics,
    pos2, selection_rows, text_cursor, text_drag, vec2,
};

impl Surface<'_> {
    pub(in crate::ui::editor) fn task_widget(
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
    pub(in crate::ui::editor) fn sticky_occlusion(&mut self, covered: Rect) {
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
    pub(in crate::ui::editor) fn fold_control(&mut self, response: &Response) {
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

    pub(in crate::ui::editor) fn collect_row_hits(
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
                        hit.link = crate::ui::editor::code_vision::definition_hit(
                            self.active,
                            visual,
                            origin,
                            text_area,
                            hit.pos,
                        )
                        .or_else(|| {
                            crate::ui::editor::folding::link_hit(
                                visual,
                                self.active.document.interactive_links(),
                                origin,
                                text_area,
                                hit.pos,
                            )
                        })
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

    pub(in crate::ui::editor) fn collect_projected_hits(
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
    pub(in crate::ui::editor) fn collect_eof_press(
        &mut self,
        ui: &Ui,
        tail: Option<Rect>,
    ) -> Option<Pos2> {
        let tail = tail.filter(|_| {
            self.enabled || crate::ui::editor::context_menu::owns(ui.ctx(), self.state.owner)
        })?;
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

    pub(in crate::ui::editor) fn can_open_context_menu(&self, ui: &Ui) -> bool {
        (self.enabled || crate::ui::editor::context_menu::owns(ui.ctx(), self.state.owner))
            && !self.composing()
            && !self.state.gesture.dragging()
            && self
                .active
                .editor_buffer
                .as_ref()
                .is_some_and(|buffer| !self.state.captures_pointer(buffer))
    }

    pub(in crate::ui::editor) fn context_point(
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

    pub(in crate::ui::editor) fn configure_scroll(
        &mut self,
        ui: &Ui,
        scroll: &eframe::egui::scroll_area::ScrollAreaOutput<()>,
        cell_width: f32,
    ) {
        let rect = scroll.inner_rect.intersect(self.viewport_rect);
        let vertical_start = crate::ui::editor::inspection::scrollbar_track(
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

    pub(in crate::ui::editor) fn paint_selection(
        &mut self,
        ui: &Ui,
        visual: &VisualLine,
        (origin, row): (Pos2, Rect),
        (index, physical): (usize, usize),
        cell_width: f32,
        palette: &EditorPalette,
    ) {
        let selected = self
            .active
            .editor_buffer
            .as_ref()
            .expect("virtual document")
            .primary
            .range();
        if selected.is_empty() {
            return;
        }
        let document = &self.active.document;
        if visual.is_markdown() {
            // Перенесённый Markdown сохраняет собственную геометрию строк
            // и поля блока; его галлея не равна одной полосе исходника.
            let color = self.selection_color(ui, palette);
            for rect in selection_rows::mapped_bounds(
                document, &selected, visual, origin, physical, cell_width,
            ) {
                ui.painter().rect_filled(rect, 2., color);
            }
        } else if let Some(rect) = selection_rows::band(
            document,
            &selected,
            visual,
            (origin, row),
            physical,
            cell_width,
        ) {
            self.fills
                .push(selection_rows::Fill::reserve(ui, index, rect, row.left()));
        }
    }

    pub(in crate::ui::editor) fn finish_selection(
        &self,
        ui: &Ui,
        cell_width: f32,
        palette: &EditorPalette,
        drawn: std::ops::Range<usize>,
        outside: impl Fn(usize, bool, &std::ops::Range<usize>) -> Option<(VisualLine, usize)>,
    ) {
        let selected = self
            .active
            .editor_buffer
            .as_ref()
            .expect("virtual document")
            .primary
            .range();
        selection_rows::Fill::draw(
            &self.fills,
            ui,
            self.selection_color(ui, palette),
            |index, adjacent, above| {
                if drawn.contains(&index) {
                    return None;
                }
                let (visual, physical) = outside(index, above, &selected)?;
                let row = if above {
                    adjacent
                        .with_min_y(adjacent.top() - visual.height())
                        .with_max_y(adjacent.top())
                } else {
                    adjacent
                        .with_min_y(adjacent.bottom())
                        .with_max_y(adjacent.bottom() + visual.height())
                };
                let origin = visual.origin(row, cell_width);
                selection_rows::band(
                    &self.active.document,
                    &selected,
                    &visual,
                    (origin, row),
                    physical,
                    cell_width,
                )
            },
        );
    }

    fn selection_color(&self, ui: &Ui, palette: &EditorPalette) -> eframe::egui::Color32 {
        color(
            if self.focused || crate::ui::editor::context_menu::owns(ui.ctx(), self.state.owner) {
                palette.selection
            } else {
                palette.inactive_selection
            },
        )
    }

    pub(in crate::ui::editor) fn auto_scroll(&self, ui: &Ui) {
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

    pub(in crate::ui::editor) fn set_caret_rect(
        &mut self,
        visual: &VisualLine,
        origin: Pos2,
        row: Rect,
    ) {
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

    pub(in crate::ui::editor) fn set_completion_anchor(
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
}
