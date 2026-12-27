//! Отрисовка строк и элементов управления окна автодополнения.

use super::*;

impl Studio {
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
        let owner =
            crate::ui::editor::surface::widget_id(target.epoch, target.id, target.generation);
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
        let font = FontId::monospace(
            crate::ui::editor::typography::Typography::from_context(ctx).font_size(),
        );
        let ui_font = FontId::proportional(metrics::BODY_SIZE);
        let screen = ctx.content_rect();
        let inset = metrics::COMPLETION_BODY_INSET;
        let indent = metrics::COMPLETION_TEXT_INSET;
        let hint = self.localization.text(Label::CompletionHint);
        let row = metrics::COMPLETION_ROW_HEIGHT.max(font.size + 4.);
        popup.row_height = row;

        // Явный Ctrl+Space без результатов: в IDEA это небольшая подсказка
        // над кареткой, а не пустой список с фиктивной выбранной строкой.
        if popup.empty_hint {
            let empty = self.localization.text(Label::CompletionEmpty);
            let galley = ctx.fonts_mut(|fonts| {
                fonts.layout_no_wrap(empty.into(), ui_font, color(palette.primary))
            });
            let width = galley.size().x + 24.;
            let x = anchor
                .left()
                .clamp(screen.left(), (screen.right() - width).max(screen.left()));
            let result = egui::Area::new(Id::unique("editor-completion-empty"))
                .order(egui::Order::Foreground)
                .movable(false)
                .fixed_pos(pos2(x, (anchor.top() - 42.).max(screen.top())))
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(color(palette.popup))
                        .stroke(Stroke::new(1., color(palette.completion_border)))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::symmetric(12, 12))
                        .show(ui, |ui| {
                            ui.label(empty);
                        });
                });
            popup.rect = Some(result.response.rect);
            return;
        }

        // AWT использует целые advance (8 физических px при 13 px/100%).
        // Подравниваем только расстояние между знаками, не меняя размер букв
        // и не затрагивая типографику самого документа.
        let pixels_per_point = ctx.pixels_per_point();
        let natural_cell = ctx.fonts_mut(|fonts| fonts.glyph_width(&font, 'M'));
        let cell = (natural_cell * pixels_per_point).round() / pixels_per_point;
        let text_format = |ink| egui::TextFormat {
            extra_letter_spacing: cell - natural_cell,
            ..egui::TextFormat::simple(font.clone(), ink)
        };
        let right_galley = |candidate: &CompletionCandidate| {
            candidate
                .right_text
                .as_deref()
                .filter(|text| !text.trim().is_empty())
                .map(|text| {
                    let mut job = egui::text::LayoutJob::default();
                    job.append(text, 0., text_format(color(palette.secondary)));
                    ctx.fonts_mut(|fonts| fonts.layout_job(job))
                })
        };
        let text_offset = vec2(-1., 1.) / pixels_per_point;
        let hint_width = ctx.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(hint.into(), ui_font.clone(), color(palette.secondary))
                .size()
                .x
        });
        // Как LookupCellRenderer: ширина растёт по видимым элементам,
        // а не по произвольно длинному имени в конце каталога.
        let first = (popup.scroll_to.unwrap_or(popup.offset) / row).floor() as usize;
        let longest_row = popup
            .matches
            .iter()
            .skip(first.min(popup.matches.len().saturating_sub(1)))
            .take(metrics::COMPLETION_VISIBLE_ROWS + 2)
            .map(|&i| {
                let candidate = &popup.items.candidates[i];
                let detail = right_galley(candidate).map_or(0., |galley| galley.size().x + 12.);
                candidate.name.len() as f32 * cell + detail
            })
            .fold(0., f32::max);
        let preferred = (longest_row + indent + 12. + metrics::COMPLETION_TYPE_INSET + 2.)
            .max(hint_width + 2. * metrics::COMPLETION_FOOTER_INSET + 24.)
            .max(metrics::COMPLETION_MIN_WIDTH);
        popup.width = popup.width.max(preferred);
        let width = popup
            .width
            .min(metrics::COMPLETION_MAX_WIDTH)
            .min(screen.width());
        let rows = (popup.matches.len().max(1) as f32)
            .min(metrics::COMPLETION_VISIBLE_ROWS as f32 + metrics::COMPLETION_PARTIAL_ROW);
        let chrome =
            inset + metrics::COMPLETION_BOTTOM_INSET + metrics::COMPLETION_FOOTER_HEIGHT + 2.;
        let desired_height = rows * row + chrome;
        let space_above = (anchor.top() - screen.top()).max(0.);
        let space_below = (screen.bottom() - anchor.bottom()).max(0.);
        if !popup.above && desired_height > space_below && space_above > space_below {
            popup.above = true;
        }
        let space = if popup.above {
            space_above
        } else {
            space_below
        };
        let list_height = (rows * row).min((space - chrome).max(row));
        popup.visible_rows = (list_height / row).floor().max(1.) as usize;
        popup.viewport_height = Some(list_height);
        let height = list_height + chrome;
        let x = (anchor.left() - indent - 1.)
            .clamp(screen.left(), (screen.right() - width).max(screen.left()));
        let y = if popup.above {
            anchor.top() - height
        } else {
            anchor.bottom()
        };
        let mut accepted = None;
        let mut options_button = None;
        let result = egui::Area::new(Id::unique("editor-key-completion"))
            .order(egui::Order::Foreground)
            .movable(false)
            .fixed_pos(pos2(x, y.max(screen.top())))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(color(palette.completion_background))
                    .stroke(Stroke::new(1., color(palette.completion_border)))
                    .corner_radius(0)
                    .shadow(ui.style().visuals.popup_shadow)
                    .show(ui, |ui| {
                        ui.set_width((width - 2.).max(1.));
                        ui.spacing_mut().item_spacing.y = 0.;
                        ui.add_space(inset);
                        let mut scroll = ScrollArea::vertical()
                            .max_height(list_height)
                            .min_scrolled_height(list_height)
                            .auto_shrink([false, false])
                            .animated(false);
                        if let Some(offset) = popup.scroll_to.take() {
                            scroll = scroll.vertical_scroll_offset(offset);
                        }
                        popup.row_hits.clear();
                        let output = scroll.show_island_rows(
                            ui,
                            row,
                            popup.matches.len().max(1),
                            |ui, rows| {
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
                                        popup.select_row(index);
                                        crate::ui::editor::surface::request_editor_focus(
                                            ctx, owner,
                                        );
                                        if response.clicked() {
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
                                    // JList IDEA не меняет ни фон, ни выбор при простом hover.
                                    if index == popup.selected {
                                        ui.painter().rect_filled(
                                            rect.shrink2(vec2(inset, 0.)),
                                            metrics::COMPLETION_SELECTION_RADIUS,
                                            color(palette.completion_selection),
                                        );
                                    }
                                    if response.hovered() {
                                        ctx.set_cursor_icon(egui::CursorIcon::Default);
                                    }
                                    if popup.matches.is_empty() {
                                        ui.painter().text(
                                            pos2(rect.left() + indent, rect.center().y),
                                            Align2::LEFT_CENTER,
                                            self.localization.text(Label::CompletionEmpty),
                                            font.clone(),
                                            color(palette.completion_text),
                                        );
                                        continue;
                                    }
                                    let mut hit = rect.intersect(ui.clip_rect());
                                    if popup.matches.len() as f32 * row > list_height {
                                        hit.max.x -= metrics::SCROLLBAR_WIDTH
                                            + metrics::SCROLLBAR_EDGE_INSET;
                                    }
                                    let model_index = popup.matches[index];
                                    popup.row_hits.push((hit, model_index));
                                    let text = &popup
                                        .items
                                        .display_name(model_index)
                                        .expect("matching index belongs to the catalog");
                                    let label = color(palette.completion_text);
                                    let mut job = egui::text::LayoutJob::default();
                                    let mut previous = 0;
                                    for matched in popup.items.matching_fragments(model_index) {
                                        job.append(
                                            &text[previous..matched.start],
                                            0.,
                                            text_format(label),
                                        );
                                        job.append(
                                            &text[matched.clone()],
                                            0.,
                                            text_format(color(palette.completion_match)),
                                        );
                                        previous = matched.end;
                                    }
                                    job.append(&text[previous..], 0., text_format(label));
                                    let galley = ui.painter().layout_job(job);
                                    let painter =
                                        ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                                    property_icon(
                                        &painter,
                                        pos2(
                                            rect.left() + metrics::COMPLETION_ICON_CENTER,
                                            rect.center().y - 0.5 / pixels_per_point,
                                        ),
                                        palette,
                                    );
                                    let right = rect.right() - metrics::COMPLETION_TYPE_INSET;
                                    let left = rect.left() + indent;
                                    let detail = right_galley(&popup.items.candidates[model_index]);
                                    // Имя первично: если ширины экрана не хватает, обрезаем
                                    // необязательную подпись, не вытесняя имя или пиктограмму.
                                    let detail_width = detail.as_ref().map_or(0., |detail| {
                                        detail
                                            .size()
                                            .x
                                            .min((right - left - galley.size().x - 12.).max(0.))
                                    });
                                    let right_extent = if detail_width > 0. {
                                        detail_width + 12.
                                    } else {
                                        0.
                                    };
                                    let text_clip = Rect::from_min_max(
                                        pos2(left, rect.top()),
                                        pos2((right - right_extent).max(left), rect.bottom()),
                                    );
                                    let text_pos =
                                        pos2(left, rect.center().y - galley.size().y / 2.)
                                            + text_offset;
                                    painter
                                        .with_clip_rect(text_clip.intersect(painter.clip_rect()))
                                        .galley(text_pos, galley, label);
                                    if let Some(detail) = detail
                                        && detail_width > 0.
                                    {
                                        let detail_clip = Rect::from_min_max(
                                            pos2(right - detail_width, rect.top()),
                                            pos2(right, rect.bottom()),
                                        );
                                        painter
                                            .with_clip_rect(
                                                detail_clip.intersect(painter.clip_rect()),
                                            )
                                            .galley(
                                                Align2::RIGHT_CENTER
                                                    .anchor_size(
                                                        pos2(
                                                            right,
                                                            rect.center().y + text_offset.y,
                                                        ),
                                                        detail.size(),
                                                    )
                                                    .min,
                                                detail,
                                                color(palette.secondary),
                                            );
                                    }
                                }
                            },
                        );
                        popup.offset = output.state.clamped_offset().y;
                        ui.add_space(metrics::COMPLETION_BOTTOM_INSET);
                        let (footer, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), metrics::COMPLETION_FOOTER_HEIGHT),
                            Sense::hover(),
                        );
                        ui.painter().rect_filled(footer, 0, color(palette.popup));
                        let button = Rect::from_center_size(
                            pos2(footer.right() - 21., footer.center().y),
                            vec2(20., 20.),
                        );
                        let label_rect =
                            Rect::from_min_max(footer.min, pos2(button.left(), footer.bottom()));
                        ui.painter().with_clip_rect(label_rect).text(
                            pos2(
                                footer.left() + metrics::COMPLETION_FOOTER_INSET,
                                footer.center().y,
                            ) + text_offset,
                            Align2::LEFT_CENTER,
                            hint,
                            ui_font.clone(),
                            color(palette.secondary),
                        );
                        let response = ui.interact(
                            button,
                            ui.make_persistent_id("lookup-options"),
                            Sense::click(),
                        );
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                true,
                                self.localization.text(Label::CompletionOptions),
                            )
                        });
                        if response.hovered() || popup.options_open {
                            ui.painter()
                                .rect_filled(button, 4, color(palette.toolbar_hover));
                        }
                        lookup_more_icon(ui.painter(), button.center(), palette);
                        if response.clicked() {
                            popup.options_open = !popup.options_open;
                            crate::ui::editor::surface::request_editor_focus(ctx, owner);
                        }
                        options_button = Some(button);
                    });
            });
        popup.rect = Some(result.response.rect);
        popup.options_rect = None;
        if popup.options_open
            && let Some(button) = options_button
        {
            let option_width = 249.0_f32.min(screen.width());
            let option_height = 30.;
            let menu_x = button.left().clamp(
                screen.left(),
                (screen.right() - option_width).max(screen.left()),
            );
            let menu_y = if button.bottom() + option_height + 2. <= screen.bottom() {
                button.bottom() + 2.
            } else {
                button.top() - option_height - 2.
            };
            let menu = egui::Area::new(Id::unique("editor-completion-options"))
                .order(egui::Order::Foreground)
                .movable(false)
                .fixed_pos(pos2(menu_x, menu_y.max(screen.top())))
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(color(palette.popup))
                        .stroke(Stroke::new(1., color(palette.completion_border)))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::same(3))
                        .show(ui, |ui| {
                            let (rect, response) = ui.allocate_exact_size(
                                vec2((option_width - 8.).max(1.), 24.),
                                Sense::click(),
                            );
                            ui.painter().rect_filled(rect, 4, color(palette.selection));
                            if popup.sort_by_name {
                                glyph(
                                    ui.painter(),
                                    Icon::Check,
                                    pos2(rect.left() + 12., rect.center().y),
                                    14.,
                                    palette.icon,
                                );
                            }
                            ui.painter().text(
                                pos2(rect.left() + 26., rect.center().y),
                                Align2::LEFT_CENTER,
                                self.localization.text(Label::CompletionSortByName),
                                ui_font,
                                color(palette.primary),
                            );
                            if response.clicked() {
                                self.completion.sort_by_name = popup.toggle_sort();
                                crate::ui::editor::surface::request_editor_focus(ctx, owner);
                            }
                        });
                });
            if popup.options_open {
                popup.options_rect = Some(menu.response.rect);
            }
        }

        if let Some(index) = accepted {
            self.accept_completion(ctx, index, false);
        }
    }
}
/// Символ свойства: ключ mapping, не Java-метод и не тип значения YAML.
fn property_icon(painter: &egui::Painter, center: egui::Pos2, palette: &crate::theme::Palette) {
    let ink = color(palette.completion_property);
    let stroke = Stroke::new(1., ink);
    painter.circle(
        center,
        6.5,
        color(palette.completion_property_background),
        stroke,
    );
    let p = |x, y| center + vec2(x, y);
    painter.line_segment([p(-1.75, -2.75), p(-1.75, 4.)], stroke);
    painter.add(egui::Shape::closed_line(
        (0..12)
            .map(|i| {
                let angle = std::f32::consts::TAU * i as f32 / 12.;
                p(0.5 + 2.25 * angle.cos(), -0.25 + 2.4 * angle.sin())
            })
            .collect(),
        stroke,
    ));
}

fn lookup_more_icon(painter: &egui::Painter, center: egui::Pos2, palette: &crate::theme::Palette) {
    for y in [-5., 0., 5.] {
        painter.rect_filled(
            Rect::from_center_size(center + vec2(-1., y), vec2(2., 2.)),
            0,
            color(palette.completion_more),
        );
    }
}
