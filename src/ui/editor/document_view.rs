//! Компоновка виртуальной текстовой вкладки: редактор, прокрутка, слои и доставка ввода.

use super::viewport::Viewport;
use super::*;

impl Studio {
    pub(super) fn virtual_document(
        &self,
        ui: &mut Ui,
        rect: Rect,
        active: &EditorDocument,
        editor_active: bool,
        actions: &mut Vec<Action>,
    ) -> Option<Result<EditorBatch, crate::localization::Key>> {
        #[cfg(test)]
        crate::ui::test_support::ui_lab::observe::region(ui, "workbench.document", rect);
        let palette = self.palette;
        // Workspace возвращает визуальную координату каретки, а не
        // конец структурного выделения. Не сканируем строку повторно.
        let displayed_caret = active.caret;
        let owner = surface::widget_id(active.epoch, active.id, active.generation);
        // Владелец клавиатуры — зарегистрированный focusable widget egui.
        // Регистрируем до Find: его явный возврат фокуса после клика по
        // кнопке закрытия не должен отменяться проверкой hover в egui.
        if active.editor_buffer.is_some() {
            ui.interact(rect, owner, eframe::egui::Sense::focusable_noninteractive());
        }
        let gesture = links::gesture(ui.ctx());
        let enabled = ui.is_enabled();
        let authoritative = enabled && active.document.analysis().is_some();
        if !enabled || gesture.press.is_some() {
            links::clear_press(ui.ctx());
        }
        // Find/Replace работает с каноническим буфером собственного редактора.
        // Виртуальный preview больших файлов сохраняет прежний режим.
        let (rect, search) = if active.editor_buffer.is_some() {
            find::render(ui, rect, active, editor_active, self.localization, palette)
        } else {
            (rect, find::EditorFind::default())
        };
        let mut viewport = Viewport::new(ui, rect, active.document.line_count(), &palette.editor);
        let typography = viewport.typography;
        let mut editor_surface = surface::Surface::new(
            ui,
            active,
            owner,
            rect,
            viewport.gutter.content(),
            editor_active,
            search.field_focus,
        );
        if let Some(surface) = &mut editor_surface {
            inspection::exclude_presses(ui.ctx(), owner, surface);
            if let Some(bounds) = code_vision_popup::bounds(ui.ctx(), owner) {
                surface.preserve_focus_for_overlay(bounds);
            }
            for bounds in self.completion.bounds(owner).into_iter().flatten() {
                surface.preserve_focus_for_overlay(bounds);
            }
            if let Some(bounds) = overlay_hit::Layer::Sticky.previous(ui.ctx(), owner) {
                surface.exclude_control_presses(bounds);
            }
        }
        let projection = editor_surface
            .as_mut()
            .and_then(surface::Surface::take_projection);
        if let Some(projection) = &projection {
            if projection.row_count() != active.document.line_count() {
                viewport = Viewport::new(ui, rect, projection.row_count(), &palette.editor);
            }
            viewport.project(projection.metrics());
            if let Some(surface) = &mut editor_surface {
                surface.update_projection_viewport(viewport.gutter.content());
            }
        }
        color_preview::begin(
            ui.ctx(),
            active,
            editor_surface
                .as_ref()
                .is_some_and(surface::Surface::has_focus),
        );
        let folding_active = projection.is_none() && folding::projection(active).is_some();
        let count = if folding_active {
            folding::row_count(active)
        } else {
            active.document.line_count()
        };
        if folding_active {
            viewport.project((count, 0));
        }
        let caret_byte = active
            .editor_buffer
            .as_ref()
            .map_or(0, |model| model.displayed_caret);
        let caret_row = if folding_active {
            folding::visual(active, displayed_caret.0 - 1)
        } else {
            displayed_caret.0 - 1
        };
        let live = (active.document.is_markdown()
            && active.editor_buffer.is_some()
            && markdown::mode(ui.ctx(), owner) == markdown::Mode::Live
            && projection.is_none()
            && editor_surface.as_ref().is_none_or(|s| !s.composing()))
        .then(|| markdown::View::new(active, viewport.gutter.content().width(), editor_active));
        let lenses = self.presentation.appearance().code_vision
            && self.presentation.appearance().hocon_usage_lenses
            && projection.is_none()
            && active.editor_buffer.is_some();
        let geometry = live
            .map(|view| markdown::geometry(ui, owner, active, view))
            .or_else(|| code_vision::geometry(ui, owner, active, lenses));
        if let Some(surface) = &mut editor_surface {
            surface.set_markdown(live, geometry.clone());
        }
        let layout_line = |painter: &eframe::egui::Painter, index: usize, column: Option<usize>| {
            folding::layout(
                painter,
                active,
                index,
                column,
                live,
                &palette.editor,
                self.localization,
            )
        };
        let gutter = &viewport.gutter;
        if let Some(surface) = &mut editor_surface {
            surface.discard_projection_wheel(ui);
        }
        let matches = search.ranges(&active.document.text);
        let occurrences = selection_occurrences::prepare(
            ui.ctx(),
            active,
            owner,
            enabled
                && projection.is_none()
                && self
                    .presentation
                    .appearance()
                    .highlight_selection_occurrences
                && editor_surface
                    .as_ref()
                    .is_some_and(|surface| !surface.composing()),
            &search,
        );
        let row_marks = matches
            .map(|(ranges, current)| (ranges, current, palette.editor.find_result))
            .or_else(|| {
                occurrences.as_ref().map(|matches| {
                    (
                        matches.ranges.as_ref(),
                        None,
                        palette.editor.selection_occurrence,
                    )
                })
            });

        let cell_width = viewport.cell_width;
        if live.is_some() {
            viewport::width::clear(ui.ctx());
        }
        let extent = live.is_none().then(|| {
            let width = folding_active
                .then(|| {
                    viewport::width::measure_folded(
                        ui,
                        owner,
                        active,
                        cell_width,
                        &palette.editor,
                        self.localization,
                    )
                })
                .flatten()
                .unwrap_or_else(|| {
                    viewport::width::measure(
                        ui,
                        owner,
                        &active.document,
                        cell_width,
                        &palette.editor,
                        active.epoch == 0,
                        displayed_caret,
                    )
                });
            projection.as_ref().map_or(width, |projection| {
                width.max(projection.content_width(ui.painter(), &active.document, &palette.editor))
            })
        });
        let saved_offset = active.scroll.map(|[x, y]| vec2(x as f32, y as f32));
        // Только один временный viewport для IME. Отмена/смена вкладки
        // не сохраняют его виртуальные координаты как положение документа.
        let (role, scroll_owner) = if projection.is_some() {
            ("editor-ime-projection", Id::unique("active-editor-ime"))
        } else if live.is_some() {
            ("editor-markdown-preview", owner)
        } else {
            ("editor-preview", owner)
        };
        let (mut child, mut scroll) = viewport.scroller(ui, role, scroll_owner, saved_offset);
        let scrollbar_track = inspection::scrollbar_track(
            gutter.content(),
            active.document.syntax_format().is_some(),
        );
        if let Some(track) = scrollbar_track {
            scroll = scroll.scroll_bar_rect(track);
        }
        let mut requested_offset = None;
        let mut reveal_handled = false;
        let page_delta = enabled
            .then(|| {
                surface::vertical::take_page(
                    ui.ctx(),
                    owner,
                    active.editor_buffer.as_ref().map(|model| model.revision),
                )
            })
            .flatten()
            .filter(|_| {
                editor_surface
                    .as_ref()
                    .is_some_and(surface::Surface::has_focus)
            });

        let preview_focused = editor_active && ui.input(|input| input.focused);
        let editor_focused = editor_surface
            .as_ref()
            .map_or(preview_focused, surface::Surface::has_focus);
        let ordinary_caret = editor_surface.as_ref().map_or(
            preview_focused && enabled,
            surface::Surface::draws_current_caret,
        );
        let single_caret = active
            .editor_buffer
            .as_ref()
            .is_none_or(|model| model.primary.head == model.primary.anchor);
        let brace_paint = (ordinary_caret && single_caret)
            .then(|| {
                brace_paint::BracePaint::new(&active.document, displayed_caret, &palette.editor)
            })
            .flatten();
        let guide_caret = ordinary_caret
            || editor_focused
                && editor_surface
                    .as_ref()
                    .is_some_and(surface::Surface::composing);
        let guide_paint = indent_guides::GuidePaint::new(
            ui,
            &active.document,
            cell_width,
            guide_caret.then_some(displayed_caret),
            &palette.editor,
        );
        // До show_rows вычисляем только одну дополнительную строку,
        // если активная IME-каретка оказалась за видимой областью.
        let mut projection_caret_line = projection.as_ref().and_then(|projection| {
            projection.layout(
                ui.painter(),
                &active.document,
                projection.caret_row(),
                &palette.editor,
            )
        });
        let projection_caret_x = projection_caret_line
            .as_ref()
            .and_then(|line| line.caret_x());
        if let Some(projection) = &projection {
            if let Some(surface) = &editor_surface
                && surface.projection_changed()
                && let Some(x) = projection_caret_x
            {
                let previous = if surface.projection_started() {
                    saved_offset.unwrap_or_default()
                } else {
                    eframe::egui::scroll_area::State::load(
                        ui.ctx(),
                        scroll::state_id(role, scroll_owner),
                    )
                    .map(|state| state.clamped_offset())
                    .unwrap_or_default()
                };
                requested_offset = Some(surface.reveal_offset(x, projection.caret_row(), previous));
            }
        } else if enabled && (active.reveal_caret || markdown::take_mode_reveal(ui.ctx(), owner)) {
            // Прямой offset работает и для строки за пределами виртуализированного
            // viewport: не ждём, пока scroll_to_me увидит отрисованную строку.
            let column = displayed_caret.1;
            let visual = layout_line(ui.painter(), caret_row, Some(column));
            let x = visual
                .source_caret_x(caret_byte, column, cell_width)
                .unwrap_or(0.);
            let scroll_anchor = if overview_stripe::take_center(ui.ctx(), owner, active) {
                0.5
            } else {
                0.4
            };
            let offset = if let Some(g) = &geometry {
                let mut g = g.lock().unwrap();
                g.set(caret_row, visual.height());
                vec2(
                    (x - viewport.gutter.content().width() * 0.4).max(0.),
                    (g.text_top(caret_row)
                        + visual.caret_y(active.editor_buffer.as_ref().unwrap().displayed_caret)
                        - viewport.gutter.content().height() * scroll_anchor)
                        .clamp(
                            0.,
                            viewport::max_scroll_y(
                                g.total(),
                                viewport.gutter.content().height(),
                                typography,
                            ),
                        ),
                )
            } else {
                viewport.reveal_offset(caret_row, x, count, scroll_anchor)
            };
            requested_offset = Some(offset);
            reveal_handled = true;
        } else if (active.restore_scroll
            || editor_surface
                .as_ref()
                .is_some_and(surface::Surface::restore_projection))
            && let Some(offset) = saved_offset
        {
            requested_offset = Some(offset);
        } else if let Some(delta) = page_delta {
            let previous = saved_offset.unwrap_or_default();
            requested_offset = Some(vec2(previous.x, (previous.y + delta).max(0.)));
        } else if let Some(y) = folding::restored_y(ui, active, owner, geometry.as_deref()) {
            requested_offset = Some(vec2(saved_offset.unwrap_or_default().x, y));
        }
        if projection.is_none()
            && !active.restore_scroll
            && !active.reveal_caret
            && page_delta.is_none()
            && let Some(surface) = &editor_surface
            && (surface.needs_reveal() || surface.reveal_projection_exit())
        {
            let column = displayed_caret.1;
            let visual = layout_line(ui.painter(), caret_row, Some(column));
            if let Some(x) = visual.source_caret_x(caret_byte, column, cell_width) {
                let mut offset = surface.reveal_line_offset(
                    x,
                    caret_row,
                    &visual,
                    saved_offset.unwrap_or_default(),
                    cell_width,
                );
                if live.is_none() {
                    let measured = geometry.as_ref().map(|g| g.lock().unwrap());
                    offset.y = sticky::Layout::reveal_y(
                        active,
                        gutter.content(),
                        sticky::Coordinates(typography.line_height(), measured.as_deref()),
                        caret_row,
                        offset.y,
                    );
                }
                requested_offset = Some(offset);
            }
        }
        scroll = viewport::apply_requested_offset(
            ui,
            scroll,
            (role, scroll_owner),
            saved_offset,
            requested_offset,
            extent.map(|width| (width - gutter.content().width()).max(0.)),
        );
        if editor_surface.is_none() && enabled && editor_active {
            keyboard_commands::preview_diagnostics(ui, active.id, actions);
        }
        let mut sticky_hovered = false;
        let mut eof_bottom = None;
        let inspection_status = crate::presentation::SyntaxStatus::from_document(&active.document);
        let mut inspection_caret = None;
        let stripe_painter = ui
            .painter()
            .with_clip_rect(gutter.content().intersect(ui.clip_rect()));
        let mut stripe_layer = None;
        // Переход по ссылке в виртуальном просмотре откладываем до hit-test
        // полосы: точная отметка справа имеет приоритет над текстом под ней.
        let mut preview_link = None;
        let mut opening = false;
        let mut popup_hit = None;
        let popup_ready = editor_surface
            .as_ref()
            .is_some_and(|surface| surface.can_open_context_menu(ui));
        let mut keyboard_popup = popup_ready
            && projection.is_none()
            && editor_surface
                .as_ref()
                .is_some_and(surface::Surface::has_focus)
            && context_menu::keyboard(ui);
        let draw_rows = |content: &mut Ui, rows: Range<usize>| {
            if let Some(projection) = &projection
                && let Some(surface) = &mut editor_surface
            {
                let bounds = ime_rows::ImeRows {
                    ui,
                    owner,
                    document: &active.document,
                    viewport: &viewport,
                    palette: &palette.editor,
                    projection,
                    guides: guide_paint.as_ref(),
                }
                .paint(content, rows, surface, &mut projection_caret_line);
                eof_bottom = bounds.eof;
                inspection_caret = bounds.caret;
                return;
            }
            let original_clip = content.clip_rect();
            let sticky_layout = if live.is_none() && active.editor_buffer.is_some() {
                let measured = geometry.as_ref().map(|g| g.lock().unwrap());
                sticky::Layout::at_rows(
                    active,
                    content,
                    rect,
                    gutter,
                    &rows,
                    sticky::Coordinates(typography.line_height(), measured.as_deref()),
                    count,
                )
            } else {
                sticky::Layout::default()
            };
            let visible = sticky_layout
                .visible_rows()
                .chain(rows.start.saturating_sub(1)..rows.end)
                .map(|visual| folding::physical(active, visual));
            if !color_preview::prepare_visible(content.ctx(), active, visible) {
                // Полный размер уже зарезервирован. Не рисуем исходник и
                // не регистрируем ввод или hit-цели невидимых строк.
                opening = true;
                return;
            }
            if let Some(covered) = sticky_layout.covered() {
                content.set_clip_rect(sticky_layout.clip(original_clip));
                if let Some(surface) = &mut editor_surface {
                    surface.sticky_occlusion(covered);
                }
            }
            let column = displayed_caret.1;
            let anchors = folding::anchors(active, rows.clone());
            let sense = if editor_surface.is_some() {
                Sense::click_and_drag()
            } else {
                Sense::click()
            };
            let painter = content.painter().clone();
            // Общий фон списка проходит через несколько строк. Кладём его
            // поверх активной строки, но под поиском, выделением и текстом.
            let active_line_layer = painter.add(eframe::egui::Shape::Noop);
            let list_layer = painter.add(eframe::egui::Shape::Noop);
            let mut list_backdrops = color_preview::list_backdrop::Backdrops::default();
            let drawn = rows.clone();
            let list_clip = painter.clip_rect();
            let list_epoch = color_preview::list_epoch(content.ctx());
            let mut list_extent = |key: color_preview::ListKey| {
                use color_preview::list_backdrop::{Stamp, measure_all, measured};
                let bounds = key.bounds(&active.document);
                // Целиком видимый список уже измерен его обычными строками.
                if drawn.contains(&folding::visual(active, bounds.start))
                    && drawn.contains(&folding::visual(active, bounds.end - 1))
                {
                    return None;
                }
                let caret = active.editor_buffer.as_ref()?.primary;
                let stamp = Stamp {
                    owner,
                    revision: active.editor_buffer.as_ref()?.revision,
                    preview_epoch: list_epoch,
                    dpi: painter.ctx().pixels_per_point().to_bits(),
                    font: typography.factor().to_bits(),
                    folds: folding::projection(active)
                        .map_or(0, |projection| std::sync::Arc::as_ptr(projection) as usize),
                    reveal: (editor_focused
                        && (bounds.contains(&active.document.line_index(caret.head))
                            || bounds.contains(&active.document.line_index(caret.anchor))))
                    .then_some((caret.head, caret.anchor)),
                };
                measured(painter.ctx(), stamp, key.member.list_start, || {
                    let fallback = || {
                        let summary = color_preview::list_summary(painter.ctx(), key)?;
                        let raw_edges = |(physical, [start, end]): (usize, [u16; 2])| {
                            let line = viewport::VisualLine::layout_source(
                                &painter,
                                &active.document,
                                physical,
                                None,
                                &palette.editor,
                                false,
                                false,
                            );
                            let base = active.document.line_range(physical).start;
                            line.list_edges(
                                &active.document,
                                &(base + usize::from(start)..base + usize::from(end)),
                                cell_width,
                            )
                        };
                        use color_preview::list_backdrop::Measure;
                        Some(Measure {
                            first: folding::visual(active, summary.first),
                            last: folding::visual(active, summary.last),
                            left: raw_edges(summary.left)?.0,
                            right: raw_edges(summary.widest)?.1,
                            has_preview: summary.has_preview,
                        })
                    };
                    measure_all(
                        key,
                        &active.document,
                        |physical| {
                            let display = folding::visual(active, physical);
                            if folding::physical(active, display) != physical {
                                return None;
                            }
                            let (key, has_preview) =
                                color_preview::list_row(painter.ctx(), active, physical)?;
                            Some((key, has_preview, display))
                        },
                        |display, literal| {
                            let line = layout_line(
                                &painter,
                                display,
                                (display == caret_row).then_some(column),
                            );
                            line.list_edges(&active.document, &literal, cell_width)
                        },
                    )
                    .or_else(fallback)
                })
            };
            for index in rows {
                let physical = folding::physical(active, index);
                let visual = layout_line(
                    content.painter(),
                    index,
                    (index == caret_row).then_some(column),
                );
                if let Some(g) = &geometry {
                    g.lock().unwrap().set(index, visual.height());
                }
                let lens = geometry
                    .as_ref()
                    .and_then(|g| g.lock().unwrap().anchor(index));
                if let Some((ordinal, height)) = lens
                    && let Some(surface) = &mut editor_surface
                {
                    code_vision::paint(
                        self, content, active, owner, ordinal, height, &visual, cell_width,
                        surface, actions,
                    );
                }
                let range = visual.range();
                let galley = &visual.galley;
                let width = visual.width(cell_width);
                let (row, response) = if live.is_some() {
                    content.allocate_exact_size(
                        vec2(content.available_width().max(width), visual.height()),
                        sense,
                    )
                } else {
                    viewport::document_row(content, width, visual.height(), sense)
                };
                if index + 1 == count {
                    eof_bottom = Some(row.bottom());
                }
                let painter = content.painter();
                let active_row = editor_focused && index == caret_row;
                if active_row {
                    if !visual.is_markdown() {
                        painter.set(
                            active_line_layer,
                            eframe::egui::Shape::rect_filled(
                                row,
                                0,
                                color(palette.editor.current_line),
                            ),
                        );
                    }
                    gutter.highlight(row);
                }
                let list = (visual.last_source_row(physical) == physical)
                    .then(|| color_preview::list_row(painter.ctx(), active, physical))
                    .flatten();
                let mut literal = None;
                if let Some((key, has_preview)) = list {
                    let range = key.range(&active.document, physical);
                    if let Some(edges) = visual.list_edges(&active.document, &range, cell_width) {
                        list_backdrops.push(
                            color_preview::list_backdrop::Mark {
                                display: index,
                                list: key,
                                row,
                                edges,
                                has_preview,
                            },
                            &drawn,
                            list_clip,
                            &mut list_extent,
                        );
                        literal = Some(range);
                    }
                }
                visual.decorate(painter, row, literal.as_ref());
                gutter.number(physical + 1, row.center().y, active_row);
                let number_response = ui.interact(
                    sticky_layout.clip(gutter.hit_rect(row)),
                    owner.with(("preview-line-number", index)),
                    sense,
                );
                let origin = visual.origin(row, cell_width);
                if index == caret_row && inspection_status.is_some() {
                    inspection_caret = visual
                        .source_caret_x(caret_byte, column, cell_width)
                        .map(|x| pos2(row.left() + x, row.top()));
                }

                if popup_ready && let Some(surface) = &editor_surface {
                    if keyboard_popup && index == caret_row {
                        let x = visual
                            .source_caret_x(caret_byte, column, cell_width)
                            .unwrap_or(0.);
                        popup_hit = Some(context_menu::Hit {
                            position: pos2(row.left() + x, row.bottom()),
                            byte: caret_byte,
                            section: context_menu::section(
                                active,
                                caret_byte,
                                physical,
                                anchors.get(&index).map(|a| a.region),
                            ),
                            keyboard: true,
                            preserves_selection: true,
                        });
                        keyboard_popup = false;
                    }
                    if response.secondary_clicked()
                        && let Some(position) = response.interact_pointer_pos()
                        && painter.clip_rect().contains(position)
                    {
                        let (byte, preserves_selection) = surface.context_point(
                            &visual,
                            (origin, row),
                            position,
                            physical,
                            cell_width,
                        );
                        let source_row = active.document.line_index(byte);
                        popup_hit = Some(context_menu::Hit {
                            position,
                            byte,
                            section: context_menu::section(
                                active,
                                byte,
                                source_row,
                                anchors.get(&index).map(|a| a.region),
                            ),
                            keyboard: false,
                            preserves_selection,
                        });
                    }
                }
                if let Some(anchor) = anchors.get(&index) {
                    let label = if matches!(anchor.marker, folding::Marker::Collapsed) {
                        crate::localization::Key::FoldExpand
                    } else {
                        crate::localization::Key::FoldCollapse
                    };
                    let button = gutter.folding_marker(
                        ui,
                        row,
                        owner.with(("fold-marker", anchor.region)),
                        anchor.marker,
                        self.localization.text(label),
                        sticky_layout.clip(rect),
                    );
                    if let Some(surface) = &mut editor_surface {
                        surface.fold_control(&button);
                    }
                    if button.clicked()
                        && let Some(action) = folding::marker_action(active, anchor)
                    {
                        actions.push(action);
                    }
                }
                if let Some(map) = visual.fold_map() {
                    for (range, glyphs) in map.placeholders() {
                        for (part, mark) in folding::glyph_rects(galley, glyphs, origin)
                            .into_iter()
                            .enumerate()
                        {
                            painter.rect_filled(mark, 2., color(palette.editor.folded_background));
                            let button = content
                                .interact(
                                    mark.intersect(painter.clip_rect()),
                                    owner.with(("fold-placeholder", range.start, range.end, part)),
                                    Sense::click(),
                                )
                                .on_hover_text(
                                    self.localization.text(crate::localization::Key::FoldExpand),
                                )
                                .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                            if let Some(surface) = &mut editor_surface {
                                surface.fold_control(&button);
                            }
                            if popup_ready
                                && button.secondary_clicked()
                                && let Some(position) = button.interact_pointer_pos()
                            {
                                popup_hit = Some(context_menu::Hit {
                                    position,
                                    byte: range.start,
                                    section: Some(range.clone()),
                                    keyboard: false,
                                    preserves_selection: editor_surface.as_ref().is_some_and(|s| {
                                        s.context_point(
                                            &visual,
                                            (origin, row),
                                            position,
                                            physical,
                                            cell_width,
                                        )
                                        .1
                                    }),
                                });
                            }
                            if button.clicked()
                                && let Some(action) = folding::expand_action(active, range.clone())
                            {
                                actions.push(action);
                            }
                        }
                    }
                }
                if let Some(guides) = &guide_paint
                    && visual.first_fragment()
                    && visual
                        .fold_map()
                        .is_none_or(|map| map.placeholders().next().is_none())
                {
                    let mut shapes = Vec::new();
                    guides.row(
                        physical,
                        row.with_min_x(origin.x),
                        painter.clip_rect(),
                        &mut shapes,
                    );
                    painter.extend(shapes);
                }
                let occurrence_band = occurrences
                    .as_ref()
                    .and_then(|_| visual.unwrapped_row_band(row));
                if let Some((ranges, current, background)) = row_marks
                    && visual.is_mapped()
                {
                    let first = ranges.partition_point(|r| r.end <= range.start);
                    for (n, m) in ranges[first..]
                        .iter()
                        .take_while(|r| r.start < range.end)
                        .enumerate()
                    {
                        for mark in visual.range_rects(
                            m.start.max(range.start)..m.end.min(range.end),
                            origin,
                            0.,
                        ) {
                            let mark = occurrence_band
                                .map_or(mark, |band| Rect::from_x_y_ranges(mark.x_range(), band));
                            painter.rect_filled(mark, 0., color(background));
                            if current == Some(first + n) {
                                painter.rect_stroke(
                                    mark,
                                    2.,
                                    Stroke::new(1., color(palette.editor.caret)),
                                    StrokeKind::Inside,
                                );
                            }
                        }
                    }
                } else if let Some((ranges, current, background)) = row_marks
                    && let Some(shaped_row) = galley.rows.first()
                {
                    let mut shapes = Vec::new();
                    find::mark_row(
                        (painter.clip_rect(), occurrence_band),
                        origin,
                        shaped_row,
                        &active.document,
                        range.clone(),
                        (ranges, current),
                        (background, &palette.editor),
                        &mut shapes,
                    );
                    painter.extend(shapes);
                }
                let mut hovered_symbol = None;
                let find_link = |position| {
                    let declaration = (editor_surface.is_some() && authoritative)
                        .then(|| {
                            code_vision::definition_hit(
                                active,
                                &visual,
                                origin,
                                painter.clip_rect(),
                                position,
                            )
                        })
                        .flatten();
                    declaration.or_else(|| {
                        folding::link_hit(
                            &visual,
                            if editor_surface.is_some() && authoritative {
                                active.document.interactive_links()
                            } else {
                                active.document.links()
                            },
                            origin,
                            painter.clip_rect(),
                            position,
                        )
                    })
                };
                if enabled
                    && response.hovered()
                    && let Some(position) = response.hover_pos()
                    && let Some(hit) = find_link(position)
                {
                    let reference = active.document.reference_declaration(hit.range).is_some()
                        || code_vision::ordinal(active, hit.range).is_some();
                    let platform = crate::ui::keymap::platform(ui.ctx());
                    let ctrl = ui.input(|input| {
                        crate::ui::keymap::navigation_modifier(platform, input.modifiers)
                    });
                    let can_open = editor_surface.as_ref().map_or(authoritative, |surface| {
                        surface.links_current() && (ctrl || !active.editable && !reference)
                    });
                    if reference && can_open {
                        hovered_symbol = Some(hit.rect);
                    }
                    if !reference || can_open {
                        links::underline(painter, hit.rect, color(palette.editor.link));
                    }
                    if can_open {
                        ui.ctx()
                            .set_cursor_icon(eframe::egui::CursorIcon::PointingHand);
                    }
                }
                let primary_clicked = response.clicked_by(eframe::egui::PointerButton::Primary);
                if editor_surface.is_none()
                    && authoritative
                    && (response.is_pointer_button_down_on() || primary_clicked)
                    && let Some((position, _)) = gesture.press
                    && let Some(hit) = find_link(position)
                {
                    links::remember_press(ui.ctx(), owner, active.document.text.clone(), hit.range);
                }
                let opened = editor_surface.is_none()
                    && authoritative
                    && primary_clicked
                    && gesture
                        .release
                        .and_then(|(position, _)| find_link(position))
                        .is_some_and(|hit| {
                            if links::matching_press(
                                ui.ctx(),
                                owner,
                                &active.document.text,
                                hit.range,
                            )
                            .is_none()
                            {
                                return false;
                            }
                            let (_, column) = visual
                                .hit(response.interact_pointer_pos().unwrap_or(origin), origin);
                            preview_link = Some((hit.range.clone(), physical + 1, column));
                            true
                        });
                if let Some(surface) = &mut editor_surface {
                    surface.task_widget(content, &visual, origin, &response);
                    surface.collect_row_hits(
                        content,
                        &visual,
                        origin,
                        &response,
                        &number_response,
                        (physical, cell_width),
                    );
                    surface.paint_selection(
                        content,
                        &visual,
                        (origin, row),
                        (index, physical),
                        cell_width,
                        &palette.editor,
                    );
                    if index == caret_row {
                        surface.set_caret_rect(&visual, origin, row);
                        if let Some(start) = self.completion.anchor_start(owner) {
                            surface.set_completion_anchor(&visual, origin, row, start);
                        }
                    }
                } else if number_response.clicked() {
                    actions.push(Action::SetCaret(active.id, physical + 1, 1));
                } else if response.clicked() && !opened {
                    let (_, column) =
                        visual.hit(response.interact_pointer_pos().unwrap_or(origin), origin);
                    actions.push(Action::SetCaret(active.id, physical + 1, column));
                }
                visual.paint(painter, origin, row, &palette.editor, hovered_symbol);
                if let Some(braces) = &brace_paint {
                    if visual.fold_map().is_some() {
                        braces.folded_row(painter, &visual, origin, row, matches);
                    } else {
                        braces.preview_row(painter, galley, origin, range.clone(), row, matches);
                    }
                }
                if editor_surface.is_none()
                    && index == caret_row
                    && editor_active
                    && let Some(local_x) = visual.caret_x(column, cell_width)
                {
                    let x = row.left() + local_x;
                    painter.line_segment(
                        [pos2(x, row.top() + 2.), pos2(x, row.bottom() - 2.)],
                        Stroke::new(1., color(palette.accent)),
                    );
                }
                let combined = response.union(number_response);
                let error = if visual.fold_map().is_some() {
                    self.folded_diagnostics(painter, &combined, &active.document, &visual, origin)
                } else if !visual.is_markdown() {
                    self.syntax_diagnostics(
                        painter,
                        &combined,
                        &active.document,
                        physical,
                        (&visual, origin),
                    )
                } else {
                    false
                };
                if error {
                    gutter.diagnostic(row.center().y);
                }
            }
            content.painter().set(
                list_layer,
                list_backdrops.finish(&drawn, list_clip, &mut list_extent),
            );
            if let Some(surface) = &editor_surface {
                surface.finish_selection(
                    content,
                    cell_width,
                    &palette.editor,
                    drawn,
                    |index, above, selected| {
                        if index >= count
                            || geometry.as_ref().is_some_and(|g| {
                                // Подсказка перед нижним из двух рядов разрывает контур.
                                g.lock()
                                    .unwrap()
                                    .anchor(index + usize::from(above))
                                    .is_some()
                            })
                        {
                            return None;
                        }
                        let physical = folding::physical(active, index);
                        let source = &active.document;
                        let first = source.line_range(physical).start;
                        let next = if index + 1 == count {
                            source.text.len()
                        } else {
                            source
                                .line_range(folding::physical(active, index + 1))
                                .start
                        };
                        if selected.end <= first || selected.start >= next {
                            return None;
                        }
                        Some((
                            layout_line(
                                content.painter(),
                                index,
                                (index == caret_row).then_some(column),
                            ),
                            physical,
                        ))
                    },
                );
                surface.auto_scroll(content);
            }
            content.set_clip_rect(original_clip);
            if ui.is_enabled() {
                overlay_hit::Layer::Sticky.remember(ui.ctx(), owner, sticky_layout.covered());
            }
            // Нативный статус IDEA находится выше sticky. Учитываем
            // видимую hit-цель предыдущего кадра и фактическую новую
            // геометрию, определённую при разметке строки.
            let status_occlusion = [
                inspection::control_bounds(ui.ctx(), owner),
                inspection::candidate_bounds(
                    ui,
                    rect,
                    inspection_status.as_ref(),
                    inspection_caret,
                    editor_surface
                        .as_ref()
                        .is_some_and(surface::Surface::composing),
                ),
            ]
            .into_iter()
            .flatten()
            .reduce(|first, second| first.union(second));
            let has_overview = occurrences.is_some()
                || inspection_status
                    .as_ref()
                    .is_some_and(|status| !status.pending && status.errors > 0);
            sticky_hovered = sticky_layout.paint(
                ui,
                active,
                owner,
                gutter,
                cell_width,
                palette,
                self.localization,
                status_occlusion,
                has_overview,
                actions,
            );
            if has_overview {
                // Та же поверхность отрисовки — после строк, до бегунка ScrollArea.
                stripe_layer = Some(stripe_painter.add(eframe::egui::Shape::Noop));
            }
        };
        let output = if let Some(g) = &geometry {
            viewport.show_variable(
                ui,
                &mut child,
                scroll,
                g,
                extent.unwrap_or(viewport.gutter.content().width()),
                draw_rows,
            )
        } else {
            viewport.show(
                ui,
                &mut child,
                scroll,
                &active.document,
                extent.expect("text extent"),
                draw_rows,
            )
        };
        if gesture.release.is_some() {
            links::clear_press(ui.ctx());
        }
        if let Some(projection) = &projection
            && let Some(surface) = &mut editor_surface
            && let Some(x) = projection_caret_x
        {
            // Реальный адрес IME-каретки нужен платформе и за пределами
            // viewport, если пользователь прокрутил композицию вручную.
            let offset = output.state.clamped_offset();
            let at = output.inner_rect.min
                + vec2(
                    x - offset.x,
                    f32::from(viewport::CONTENT_TOP)
                        + projection.caret_row() as f32 * typography.line_height()
                        - offset.y,
                );
            surface.set_projection_cursor_if_missing(Rect::from_min_size(
                at,
                vec2(metrics::EDITOR_CARET_WIDTH, typography.line_height()),
            ));
        }
        if projection.is_none() && enabled {
            folding::remember_scroll(
                ui,
                active,
                owner,
                geometry.as_deref(),
                output.state.clamped_offset().y,
            );
        }
        let offset = crate::ui::scroll_offset(output.state.clamped_offset());
        if projection.is_none()
            && enabled
            && active.epoch != 0
            && (active.restore_scroll || active.scroll != Some(offset))
        {
            actions.push(Action::SetEditorScroll(active.id, offset[0], offset[1]));
        }
        if opening {
            overview_stripe::cancel_press(ui.ctx());
            surface::release_inactive_in_context(ui.ctx());
            overlay_hit::Layer::Sticky.remember(ui.ctx(), owner, None);
            return None;
        }
        if reveal_handled {
            actions.push(Action::CaretRevealHandled(active.id));
        }
        let composing = editor_surface
            .as_ref()
            .is_some_and(surface::Surface::composing);
        let candidate_inspection_bounds = inspection::candidate_bounds(
            ui,
            rect,
            inspection_status.as_ref(),
            inspection_caret,
            composing,
        );
        let overview = stripe_layer.and_then(|layer| {
            let geometry = geometry.as_ref().map(|g| g.lock().unwrap());
            overview_stripe::Layout::paint(
                (&stripe_painter, layer),
                overview_stripe::Stripe {
                    track: scrollbar_track.unwrap_or(output.inner_rect),
                    inner: output.inner_rect,
                    offset_y: output.state.clamped_offset().y,
                    content_height: output.content_size.y,
                },
                active,
                owner,
                occurrences.as_ref(),
                &palette.editor,
                |byte| {
                    let physical = active.document.line_index(byte);
                    let row = if folding_active {
                        folding::visual(active, physical)
                    } else {
                        physical
                    };
                    f32::from(viewport::CONTENT_TOP)
                        + geometry.as_ref().map_or_else(
                            || row as f32 * typography.line_height(),
                            |geometry| geometry.text_top(row),
                        )
                },
            )
        });
        if overview.is_none() || composing {
            overview_stripe::cancel_press(ui.ctx());
        }
        let obscured = |position| {
            candidate_inspection_bounds.is_some_and(|bounds| bounds.contains(position))
                || self
                    .completion
                    .bounds(owner)
                    .into_iter()
                    .flatten()
                    .any(|bounds| bounds.contains(position))
        };
        if editor_surface.is_none() {
            let target = overview
                .as_ref()
                .and_then(|layout| layout.interact(self, ui, active, obscured, None));
            if let Some(target) = target {
                // Не передаём клик одновременно строке просмотра и метке.
                actions.retain(
                    |action| !matches!(action, Action::SetCaret(id, ..) if *id == active.id),
                );
                let _ = overview_stripe::jump(ui, active, owner, target, actions);
            } else if let Some((range, line, column)) = preview_link
                && !links::open(ui.ctx(), &active.document.text, &range)
            {
                actions.push(Action::SetCaret(active.id, line, column));
            }
        }
        let update = editor_surface.and_then(|mut surface| {
            let tail_click = surface.collect_eof_press(
                ui,
                viewport::eof_tail(
                    eof_bottom,
                    output.inner_rect,
                    output.content_size,
                    gutter.content().intersect(ui.clip_rect()),
                ),
            );
            if popup_ready && let Some(position) = tail_click {
                popup_hit = Some(context_menu::Hit {
                    position,
                    byte: active.document.text.len(),
                    section: None,
                    keyboard: false,
                    preserves_selection: false,
                });
            }
            if keyboard_popup && popup_hit.is_none() {
                popup_hit = Some(context_menu::Hit {
                    position: gutter.content().left_top(),
                    byte: caret_byte,
                    section: context_menu::section(active, caret_byte, displayed_caret.0 - 1, None),
                    keyboard: true,
                    preserves_selection: true,
                });
            }
            let popup_hit = popup_hit.filter(|hit| {
                hit.keyboard
                    || (gutter.content().contains(hit.position)
                        && !candidate_inspection_bounds
                            .is_some_and(|bounds| bounds.contains(hit.position))
                        && !self
                            .completion
                            .bounds(owner)
                            .into_iter()
                            .flatten()
                            .any(|r| r.contains(hit.position))
                        && !overlay_hit::Layer::Sticky
                            .previous(ui.ctx(), owner)
                            .is_some_and(|r| r.contains(hit.position)))
            });
            if let context_menu::Outcome::Captured(update) =
                context_menu::show(self, ui, active, owner, popup_hit, actions)
            {
                overview_stripe::cancel_press(ui.ctx());
                return update;
            }
            if code_vision_popup::owns(ui.ctx(), owner) {
                return None;
            }
            surface.configure_scroll(ui, &output, cell_width);
            // Пресекаем попадание в реальный widget текущего кадра после
            // определения его геометрии, но до обработки text/PRIMARY.
            if let Some(bounds) = candidate_inspection_bounds {
                surface.exclude_control_presses(bounds);
            }
            let target = overview
                .as_ref()
                .filter(|_| !composing)
                .and_then(|layout| layout.interact(self, ui, active, obscured, Some(&mut surface)));
            let input = surface.finish(ui, &palette.editor, actions, Some(&self.clipboard));
            if let Some(target) = target
                && input.as_ref().is_none_or(|batch| {
                    batch.as_ref().is_ok_and(|batch| {
                        batch.commands.iter().all(|command| {
                            matches!(command, crate::presentation::EditorInput::EndTyping)
                        })
                    })
                })
            {
                return overview_stripe::jump(ui, active, owner, target, actions)
                    .map(Ok)
                    .or(input);
            }
            surface::find_input::merge(active, search, input)
        });
        if sticky_hovered {
            ui.ctx()
                .set_cursor_icon(eframe::egui::CursorIcon::PointingHand);
        }
        self.inspection_widget(
            ui,
            rect,
            active,
            inspection_status.as_ref(),
            owner,
            inspection_caret,
            composing,
            update.as_ref(),
            actions,
        );
        code_vision_popup::render(self, ui, owner, active, actions, inspection_caret);
        update
    }
}
