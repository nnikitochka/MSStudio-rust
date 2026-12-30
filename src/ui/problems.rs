//! Нижняя панель Problems: отрисовка готового списка, без повторного анализа.
use eframe::egui::{
    Align, Align2, Layout, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};

use super::{
    Studio,
    project::file_icon,
    scroll::{self, IslandScrollArea},
    tool_windows::Heading,
    widgets::{color, control_response, header_divider, section, text, text_width},
};
use crate::{
    localization::Key,
    presentation::{Action, ProblemsModel},
    theme::metrics,
};

impl Studio {
    pub(super) fn problems_panel(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &ProblemsModel,
        syntax_current: bool,
        actions: &mut Vec<Action>,
    ) {
        let mut ui = section(ui, "problems-pane", rect, Layout::top_down(Align::Min));
        let heading = self.tool_window_heading(
            &mut ui,
            rect,
            Heading {
                title: self.localization.text(model.title),
                hide: model.hide,
                focus: model.focus_action,
                maximize: model.maximize_action,
                active: model.active,
                title_width: Some(metrics::PROBLEMS_CAPTION_WIDTH),
            },
            actions,
        );
        let rows = model
            .file
            .as_ref()
            .map(|file| file.rows.as_slice())
            .unwrap_or_default();
        let count = if syntax_current { rows.len() } else { 0 };
        let title = self.localization.text(Key::ProblemsFileTab);
        let count_text = (count > 0).then(|| count.to_string());
        let count_width = count_text.as_ref().map_or(0., |count| {
            8. + text_width(ui.painter(), count, metrics::BODY_SIZE)
        });
        let title_width = text_width(ui.painter(), title, metrics::BODY_SIZE);
        let tab = Rect::from_min_size(
            pos2(
                heading.left() + metrics::PROBLEMS_CAPTION_WIDTH,
                heading.center().y - metrics::TAB_HEIGHT * 0.5,
            ),
            vec2(20. + title_width + count_width, metrics::TAB_HEIGHT),
        )
        .intersect(heading.with_max_x(heading.right() - 64.));
        if tab.is_positive() {
            let response = control_response(&mut ui, "file-tab", tab, title, true);
            let (fill, border) = if model.active || response.hovered() {
                (self.palette.tab, self.palette.tab_border)
            } else {
                (self.palette.inactive_tab, self.palette.inactive_tab_border)
            };
            ui.painter()
                .rect_filled(tab, metrics::TAB_CARD_RADIUS, color(fill));
            ui.painter().rect_stroke(
                tab,
                metrics::TAB_CARD_RADIUS,
                Stroke::new(1., color(border)),
                StrokeKind::Inside,
            );
            let painter = ui.painter().with_clip_rect(tab);
            text(
                &painter,
                pos2(tab.left() + 10., tab.center().y),
                Align2::LEFT_CENTER,
                title,
                metrics::BODY_SIZE,
                self.palette.primary,
            );
            if let Some(count) = &count_text {
                text(
                    &painter,
                    pos2(tab.left() + 18. + title_width, tab.center().y),
                    Align2::LEFT_CENTER,
                    count,
                    metrics::BODY_SIZE,
                    self.palette.secondary,
                );
            }
            if response.clicked() && !model.active {
                actions.push(model.focus_action);
            }
        }
        header_divider(&ui, heading, self.palette);
        let body = rect.with_min_y(heading.bottom());
        if !body.is_positive() {
            return;
        }
        if ui
            .interact(body, ui.make_persistent_id("body-focus"), Sense::click())
            .clicked()
            && !model.active
        {
            actions.push(model.focus_action);
        }
        let Some(file) = &model.file else {
            text(
                ui.painter(),
                body.center(),
                Align2::CENTER_CENTER,
                self.localization.text(Key::ProblemsNoFile),
                metrics::BODY_SIZE,
                self.palette.secondary,
            );
            return;
        };
        let notice = if syntax_current {
            file.notice
        } else {
            Some(Key::ProblemsChecking)
        };
        let total = 1 + count + usize::from(notice.is_some());
        // Вхождение в новый файл не порождает новый постоянный Id прокрутки.
        let id = ui.make_persistent_id("displayed-file");
        let changed_file = ui.is_enabled()
            && ui.ctx().data_mut(|data| {
                let changed = data.get_temp::<crate::workspace::FileId>(id) != Some(file.id);
                data.insert_temp(id, file.id);
                changed
            });
        let mut area = ScrollArea::both().auto_shrink([false, false]);
        if changed_file {
            area = area.scroll_offset(vec2(0., 0.));
        }
        let (mut child, area) = scroll::section(
            &mut ui,
            "problems-list",
            (),
            body,
            Layout::top_down(Align::Min),
            area,
            None,
        );
        let count_label = file.count_label.filter(|_| syntax_current).map(|key| {
            self.localization
                .text(key)
                .replace("{count}", &count.to_string())
        });
        let width = if syntax_current {
            rows.iter()
                .map(|row| {
                    metrics::PROBLEMS_ROW_TEXT
                        + text_width(
                            child.painter(),
                            row.text(self.localization).as_ref(),
                            metrics::BODY_SIZE,
                        )
                        + text_width(
                            child.painter(),
                            &format!(":{}", row.line),
                            metrics::BODY_SIZE,
                        )
                        + 10.
                })
                .fold(body.width(), f32::max)
        } else {
            body.width()
        };
        let path_width = metrics::PROBLEMS_FILE_TEXT
            + text_width(child.painter(), &file.name, metrics::BODY_SIZE)
            + text_width(child.painter(), &file.directory, metrics::BODY_SIZE)
            + count_label.as_ref().map_or(0., |label| {
                text_width(child.painter(), label, metrics::BODY_SIZE)
            })
            + 28.;
        let notice_width = notice.map_or(0., |key| {
            metrics::PROBLEMS_ROW_TEXT
                + text_width(
                    child.painter(),
                    self.localization.text(key),
                    metrics::BODY_SIZE,
                )
                + 10.
        });
        let width = width.max(path_width).max(notice_width);
        area.show_island_rows(
            &mut child,
            metrics::TREE_ROW_HEIGHT,
            total,
            |ui, visible| {
                for index in visible {
                    let (row, _) = ui
                        .allocate_exact_size(vec2(width, metrics::TREE_ROW_HEIGHT), Sense::hover());
                    let mid = row.center().y;
                    if index == 0 {
                        file_icon(
                            ui.painter(),
                            file.kind,
                            pos2(row.left() + metrics::PROBLEMS_FILE_TEXT - 12., mid),
                            self.palette,
                        );
                        let x = row.left() + metrics::PROBLEMS_FILE_TEXT;
                        text(
                            ui.painter(),
                            pos2(x, mid),
                            Align2::LEFT_CENTER,
                            &file.name,
                            metrics::BODY_SIZE,
                            self.palette.primary,
                        );
                        let path_x =
                            x + text_width(ui.painter(), &file.name, metrics::BODY_SIZE) + 8.;
                        text(
                            ui.painter(),
                            pos2(path_x, mid),
                            Align2::LEFT_CENTER,
                            &file.directory,
                            metrics::BODY_SIZE,
                            self.palette.secondary,
                        );
                        if let Some(count_label) = &count_label {
                            text(
                                ui.painter(),
                                pos2(
                                    path_x
                                        + text_width(
                                            ui.painter(),
                                            &file.directory,
                                            metrics::BODY_SIZE,
                                        )
                                        + 8.,
                                    mid,
                                ),
                                Align2::LEFT_CENTER,
                                count_label,
                                metrics::BODY_SIZE,
                                self.palette.secondary,
                            );
                        }
                    } else if index <= count {
                        let problem = &rows[index - 1];
                        let message = problem.text(self.localization);
                        let hit = row
                            .with_min_x(row.left() + metrics::PROBLEMS_FILE_TEXT - 12.)
                            .intersect(ui.clip_rect());
                        let response = control_response(
                            ui,
                            ("problem", index, problem.action),
                            hit,
                            message.as_ref(),
                            problem.action.is_some(),
                        );
                        if response.hovered() || response.is_pointer_button_down_on() {
                            let rgb = if response.is_pointer_button_down_on() {
                                self.palette.selection
                            } else {
                                self.palette.row_hover
                            };
                            ui.painter()
                                .rect_filled(hit, metrics::CONTROL_RADIUS, color(rgb));
                        }
                        let icon = pos2(row.left() + metrics::PROBLEMS_ROW_TEXT - 12., mid);
                        let painter = ui.painter();
                        painter.circle_filled(
                            icon,
                            6.,
                            color(if problem.warning {
                                self.palette.editor.inspection_warning
                            } else {
                                self.palette.editor.inspection_error
                            }),
                        );
                        painter.line_segment(
                            [icon - vec2(0., 3.), icon],
                            Stroke::new(1.5, color(self.palette.island)),
                        );
                        painter.circle_filled(
                            icon + vec2(0., 2.5),
                            0.8,
                            color(self.palette.island),
                        );
                        let x = row.left() + metrics::PROBLEMS_ROW_TEXT;
                        text(
                            painter,
                            pos2(x, mid),
                            Align2::LEFT_CENTER,
                            message.as_ref(),
                            metrics::BODY_SIZE,
                            self.palette.primary,
                        );
                        text(
                            painter,
                            pos2(
                                x + text_width(painter, message.as_ref(), metrics::BODY_SIZE) + 4.,
                                mid,
                            ),
                            Align2::LEFT_CENTER,
                            &format!(":{}", problem.line),
                            metrics::BODY_SIZE,
                            self.palette.secondary,
                        );
                        if response.clicked()
                            && let Some(action) = problem.action
                        {
                            actions.push(action);
                        }
                    } else if let Some(notice) = notice {
                        text(
                            ui.painter(),
                            pos2(row.left() + metrics::PROBLEMS_ROW_TEXT, mid),
                            Align2::LEFT_CENTER,
                            self.localization.text(notice),
                            metrics::BODY_SIZE,
                            self.palette.secondary,
                        );
                    }
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        localization::Localization, presentation::fixture_with_problem,
        ui::test_support::HeadlessContextExt,
    };
    use eframe::egui::{Context, Event, Modifiers, PointerButton, RawInput};

    #[test]
    fn actual_problem_row_click_emits_only_the_current_navigation_action() {
        let context = Context::default();
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        studio.presentation = fixture_with_problem();
        let model = studio.presentation.model().problems.unwrap();
        let target = model.file.as_ref().unwrap().rows[0].action.unwrap();
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(640., 240.));
        let point = pos2(
            140.,
            metrics::PANE_HEADER_HEIGHT + metrics::TREE_ROW_HEIGHT * 1.5,
        );
        let button = |pressed| Event::PointerButton {
            pos: point,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let run = |events, current| {
            let mut actions = Vec::new();
            context
                .run_headless_ui(
                    RawInput {
                        screen_rect: Some(rect),
                        events,
                        focused: true,
                        ..Default::default()
                    },
                    |ui| {
                        studio.problems_panel(ui, rect, &model, current, &mut actions);
                    },
                )
                .drop_without_applying_deltas();
            actions
        };
        run(vec![], true);
        run(vec![Event::PointerMoved(point), button(true)], true);
        assert_eq!(run(vec![button(false)], true), vec![target]);
        run(vec![Event::PointerMoved(point), button(true)], true);
        assert!(!run(vec![button(false)], false).contains(&target));
    }
}
