//! Правая плоская панель Logs и ограниченный выделяемый read-only просмотр.
use eframe::egui::{
    self, Align, Align2, FontId, Id, Layout, Margin, Rect, ScrollArea, Sense, TextEdit, Ui, pos2,
    vec2,
};
use msstudio::projects::{LogSeverityCounts, Severity};

use super::{
    Studio,
    editor::find,
    icons::{Icon, glyph},
    scroll::{self, IslandScrollArea},
    widgets::{color, control_response, header_divider, section, text, text_width},
};
use crate::{
    localization::Key,
    presentation::{Action, LogQueryEdit, LogViewerModel, LogsModel, PanelId},
    theme::metrics,
};

pub(super) mod selection;
pub(super) mod text;

fn duration_label(
    localization: &crate::localization::Localization,
    duration: std::time::Duration,
) -> String {
    let seconds = duration.as_secs();
    let units = [
        (Key::LogsDurationDays, seconds / 86_400),
        (Key::LogsDurationHours, seconds / 3_600 % 24),
        (Key::LogsDurationMinutes, seconds / 60 % 60),
        (Key::LogsDurationSeconds, seconds % 60),
    ];
    let mut label = String::new();
    for (unit, n) in units.into_iter().filter(|(_, n)| *n != 0).take(2) {
        if !label.is_empty() {
            label.push(' ');
        }
        label.push_str(&localization.text(unit).replace("{n}", &n.to_string()));
    }
    if label.is_empty() {
        label = localization
            .text(Key::LogsDurationSeconds)
            .replace("{n}", "0");
    }
    label
}

/// Keep the filename and sequence ahead of the optional duration. The
/// reserved right edge is already outside the independent content-hit badge.
fn duration_badge_rect(
    row: Rect,
    left: f32,
    right: f32,
    title_width: f32,
    seq_width: f32,
    duration_width: f32,
) -> Option<Rect> {
    let width = duration_width + 2. * metrics::LOG_DURATION_PADDING;
    if left + title_width + seq_width + metrics::LOG_DURATION_GAP + width > right {
        return None;
    }
    Some(Rect::from_center_size(
        pos2(right - width * 0.5, row.center().y),
        vec2(width, metrics::LOG_DURATION_HEIGHT),
    ))
}

/// Только ненулевые уровни получают подпись, место и подсказку.
fn severity_labels(counts: Option<LogSeverityCounts>) -> [Option<String>; 2] {
    let counts = counts.unwrap_or_default();
    [counts.warnings, counts.errors].map(|n| (n != 0).then(|| n.to_string()))
}

fn append_severity_hint(
    tooltip: &mut String,
    localization: &crate::localization::Localization,
    warning: Option<&str>,
    error: Option<&str>,
) {
    for (key, label) in [(Key::LogsWarningHint, warning), (Key::LogsErrorHint, error)] {
        if let Some(label) = label {
            tooltip.push('\n');
            tooltip.push_str(&localization.text(key).replace("{n}", label));
        }
    }
}

struct SeverityLayout {
    rect: Rect,
    warning_x: Option<f32>,
    error_x: Option<f32>,
}

/// Место только для ненулевых счётчиков; при тесной ширине сохраняем
/// номер и длительность, а ненулевые счётчики доступны в подсказке.
fn severity_layout(
    row: Rect,
    left: f32,
    right: f32,
    warning_width: Option<f32>,
    error_width: Option<f32>,
) -> Option<SeverityLayout> {
    if warning_width.is_none() && error_width.is_none() {
        return None;
    }
    let group_width =
        |text_width| metrics::LOG_SEVERITY_ICON + metrics::LOG_SEVERITY_ICON_GAP + text_width;
    let warning = warning_width.map(group_width);
    let error = error_width.map(group_width);
    let gap = if warning.is_some() && error.is_some() {
        metrics::LOG_SEVERITY_GROUP_GAP
    } else {
        0.
    };
    let width = warning.unwrap_or(0.) + error.unwrap_or(0.) + gap;
    if left + metrics::LOG_DURATION_GAP + width > right {
        return None;
    }
    let rect = Rect::from_center_size(
        pos2(right - width * 0.5, row.center().y),
        vec2(width, metrics::LOG_SEVERITY_ICON),
    );
    Some(SeverityLayout {
        rect,
        warning_x: warning.map(|_| rect.left()),
        error_x: error.map(|_| rect.left() + warning.unwrap_or(0.) + gap),
    })
}

/// Минималистичный контур без отдельной фоновой плашки.
fn severity_icon(painter: &egui::Painter, center: egui::Pos2, warning: bool, color: egui::Color32) {
    let r = metrics::LOG_SEVERITY_ICON * 0.5;
    let stroke = egui::Stroke::new(1.1, color);
    if warning {
        painter.add(egui::Shape::closed_line(
            vec![
                pos2(center.x, center.y - r),
                pos2(center.x + r, center.y + r - 0.5),
                pos2(center.x - r, center.y + r - 0.5),
            ],
            stroke,
        ));
    } else {
        painter.circle_stroke(center, r - 0.3, stroke);
    }
    painter.line_segment(
        [
            pos2(center.x, center.y - 2.),
            pos2(center.x, center.y + 0.7),
        ],
        stroke,
    );
    painter.circle_filled(pos2(center.x, center.y + 2.8), 0.65, color);
}

fn paint_severity_count(
    painter: &egui::Painter,
    x: f32,
    center_y: f32,
    label: &str,
    warning: bool,
    tint: egui::Color32,
) {
    severity_icon(
        painter,
        pos2(x + metrics::LOG_SEVERITY_ICON * 0.5, center_y),
        warning,
        tint,
    );
    painter.text(
        pos2(
            x + metrics::LOG_SEVERITY_ICON + metrics::LOG_SEVERITY_ICON_GAP,
            center_y,
        ),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.),
        tint,
    );
}

fn list_header_slots(header: Rect) -> (Rect, Rect) {
    let button = 26.;
    let hide = Rect::from_center_size(
        pos2(header.right() - 16., header.center().y),
        vec2(button, button),
    )
    .intersect(header);
    (header.with_max_x(hide.left()), hide)
}

impl Studio {
    pub(super) fn logs_panel(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &LogsModel,
        actions: &mut Vec<Action>,
        query_edits: &mut Vec<LogQueryEdit>,
    ) {
        let header = rect
            .with_max_y(rect.top() + metrics::PANE_HEADER_HEIGHT)
            .intersect(rect);
        let (title_rect, hide) = list_header_slots(header);
        let label = self.localization.text(Key::LogsTitle);
        if title_rect.is_positive() {
            let response = ui.interact(
                title_rect,
                ui.make_persistent_id("logs-header"),
                Sense::click(),
            );
            if response.double_clicked() {
                actions.push(Action::TogglePanelMaximized(PanelId::Logs));
            } else if response.clicked() {
                actions.push(Action::FocusPanel(PanelId::Logs));
            }
            let ink = color(if model.active {
                self.palette.primary
            } else {
                self.palette.muted
            });
            let painter = ui.painter().with_clip_rect(title_rect);
            let name = title_rect.left_center() + vec2(12., 0.);
            let width = title_rect.right() - name.x;
            let font = FontId::proportional(14.);
            // В узкой панели сначала сохраняем кнопку. Если нет места
            // даже для многоточия, полное название доступно в подсказке.
            let truncated = if width >= text_width(&painter, "…", font.size) {
                let mut job = egui::text::LayoutJob::simple(label.into(), font, ink, width);
                job.wrap.max_rows = 1;
                job.wrap.break_anywhere = true;
                let galley = painter.layout_job(job);
                let elided = galley.elided;
                painter.galley(name - vec2(0., galley.size().y / 2.), galley, ink);
                elided
            } else {
                true
            };
            if truncated {
                response.on_hover_text(label);
            }
        }
        if hide.is_positive() {
            let hide_response = control_response(
                ui,
                "logs-hide",
                hide,
                self.localization.text(Key::LogsHide),
                true,
            );
            let painter = ui.painter().with_clip_rect(hide);
            if hide_response.hovered() {
                painter.rect_filled(hide, 4., color(self.palette.hover));
            }
            glyph(
                &painter,
                Icon::HideToolWindow,
                hide.center(),
                16.,
                self.palette.icon,
            );
            if hide_response.clicked() {
                actions.push(Action::HidePanel(PanelId::Logs));
            }
        }
        header_divider(ui, header, self.palette);
        let body = rect
            .with_min_y((header.bottom() + 6.).min(rect.bottom()))
            .shrink2(vec2(5., 0.));
        let mut child = section(ui, "logs-body", body, Layout::top_down(Align::Min));
        child.spacing_mut().item_spacing.y = 4.;
        if !model.has_scope {
            child.centered_and_justified(|ui| {
                ui.weak(self.localization.text(Key::LogsNoRoot));
            });
            return;
        }
        let query_id = Id::unique("logs-filter");
        let prior = child
            .ctx()
            .data(|data| data.get_temp::<(u64, std::sync::Arc<str>)>(query_id));
        let reset = prior
            .as_ref()
            .is_none_or(|(scope, query)| *scope != model.scope_generation || query != &model.query);
        if reset {
            child.ctx().data_mut(|data| {
                data.insert_temp(query_id, (model.scope_generation, model.query.clone()))
            });
        }
        let mut query = model.query.to_string();
        let navigation: Option<isize> = if child.is_enabled()
            && model.active
            && !model.busy
            && !egui::Popup::is_any_open(child.ctx())
        {
            child.input_mut(|input| {
                let key = egui::Modifiers::NONE;
                if input.consume_key(key, egui::Key::Enter) {
                    Some(0)
                } else if input.consume_key(key, egui::Key::ArrowDown) {
                    Some(1)
                } else if input.consume_key(key, egui::Key::ArrowUp) {
                    Some(-1)
                } else {
                    None
                }
            })
        } else {
            None
        };
        let response = child.add_sized(
            vec2(child.available_width().max(0.), 24.),
            TextEdit::singleline(&mut query)
                .id(query_id.with("input"))
                .align(Align2::LEFT_CENTER)
                .hint_text(self.localization.text(Key::LogsFilter))
                .char_limit(256),
        );
        #[cfg(test)]
        super::test_support::ui_lab::observe::response(&child, "logs.search", &response);
        let query_changed = response.changed();
        if query_changed && child.is_enabled() {
            query_edits.push(LogQueryEdit {
                scope_generation: model.scope_generation,
                text: query.clone(),
            });
        }
        if response.clicked() {
            actions.push(Action::FocusPanel(PanelId::Logs));
        }
        // A newly focused rail must not leave the old editor/search field
        // owning keyboard input. Other panes and modal dialogs retain ownership.
        let focus_id = Id::unique("logs-panel-active");
        let was_active = child
            .ctx()
            .data(|data| data.get_temp::<bool>(focus_id))
            .unwrap_or(false);
        child
            .ctx()
            .data_mut(|data| data.insert_temp(focus_id, model.active));
        if child.is_enabled() && !egui::Popup::is_any_open(child.ctx()) {
            if model.active && (!was_active || reset || !child.ctx().egui_wants_keyboard_input()) {
                response.request_focus();
            } else if !model.active && response.has_focus() {
                response.surrender_focus();
            }
        }
        if let Some(key) = model.notice {
            child.colored_label(color(self.palette.danger), self.localization.text(key));
        }
        if model.watch_available == Some(false) {
            child.weak(self.localization.text(Key::LogsWatchUnavailable));
        }
        if model.search_pending && !query.is_empty() {
            child.horizontal(|ui| {
                ui.spinner();
                ui.weak(self.localization.text(Key::LogsSearchRunning));
            });
        } else if model.search_error && !query.is_empty() {
            child.weak(self.localization.text(Key::LogsSearchError));
        } else if model.search_stale && !query.is_empty() {
            child.weak(self.localization.text(Key::LogsSearchStale));
        }
        if let Some(result) = &model.content
            && (result.limited || result.failed > 0)
        {
            let label = self
                .localization
                .text(Key::LogsSearchPartial)
                .replace("{checked}", &result.searched.to_string())
                .replace("{failed}", &result.failed.to_string());
            child.weak(label);
        }
        let Some(listing) = &model.listing else {
            return;
        };
        if listing.missing {
            child.centered_and_justified(|ui| {
                ui.weak(self.localization.text(Key::LogsMissing));
            });
            return;
        }
        if listing.limited {
            child.weak(self.localization.text(Key::LogsListLimit));
        }
        let filtered = if query_changed {
            model.name_rows(&query)
        } else {
            model.filtered_rows()
        };
        let submit = matches!(navigation, Some(0))
            && (!query.is_empty())
            && (query_changed
                || model.search_stale
                || model.search_error
                || (filtered.is_empty() && (model.search_pending || model.content.is_none())));
        if submit {
            actions.push(Action::SearchLogs);
        }
        if filtered.is_empty() {
            child.centered_and_justified(|ui| {
                ui.weak(self.localization.text(if model.search_pending {
                    Key::LogsSearchRunning
                } else {
                    Key::LogsEmpty
                }));
            });
            return;
        }
        let selected: Option<usize> = model
            .selected
            .and_then(|selected| filtered.iter().position(|&i| i == selected));
        let mut scroll_target = None;
        if child.is_enabled()
            && model.active
            && !model.busy
            && !egui::Popup::is_any_open(child.ctx())
            && !query_changed
            && !submit
            && let Some(direction) = navigation
        {
            if direction == 0 {
                actions.push(Action::OpenLog(
                    model.generation,
                    filtered[selected.unwrap_or(0)],
                ));
            } else {
                let target = selected.map_or(0, |i| {
                    i.saturating_add_signed(direction).min(filtered.len() - 1)
                });
                actions.push(Action::SelectLog(model.generation, filtered[target]));
                scroll_target = Some(
                    (target as f32 * metrics::TREE_ROW_HEIGHT - child.available_height() / 2.)
                        .max(0.),
                );
            }
        }
        let height = metrics::TREE_ROW_HEIGHT;
        let bottom = scroll::tree_bottom_inset(child.available_height(), height)
            .round()
            .clamp(0., 127.) as i8;
        let mut area = ScrollArea::vertical()
            .id_salt("logs-list")
            .min_scrolled_height(child.available_height().clamp(0., 64.))
            .auto_shrink([false, false])
            .content_margin(Margin {
                top: metrics::TREE_VERTICAL_INSET.round() as i8,
                bottom,
                left: 4,
                right: 8,
            });
        if let Some(offset) = scroll_target.or(reset.then_some(0.)) {
            area = area.vertical_scroll_offset(offset);
        }
        child.spacing_mut().item_spacing.y = 0.;
        let mut duration_candidates = [0; msstudio::projects::DURATION_BATCH];
        let mut duration_count = 0;
        area.show_island_rows(&mut child, height, filtered.len(), |ui, range| {
            for position in range {
                let i = filtered[position];
                let entry = &listing.rows[i];
                if duration_count < duration_candidates.len()
                    && ui.is_enabled()
                    && !query_changed
                    && model.wants_duration(i)
                {
                    duration_candidates[duration_count] = i;
                    duration_count += 1;
                }
                let (row, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
                let row_background = if model.selected == Some(i) {
                    if model.active {
                        self.palette.selection
                    } else {
                        self.palette.inactive_selection
                    }
                } else if response.hovered() {
                    self.palette.row_hover
                } else {
                    self.palette.island
                };
                if row_background != self.palette.island {
                    ui.painter().rect_filled(row, 4., color(row_background));
                }
                let painter = ui.painter().with_clip_rect(row.intersect(ui.clip_rect()));
                glyph(
                    &painter,
                    Icon::File,
                    pos2(row.left() + 10., row.center().y),
                    16.,
                    self.palette.icon,
                );
                let label = entry.date.as_deref().unwrap_or(&entry.name);
                let hit = model.hit(i);
                let hit_label = self.localization.text(Key::LogsContentHit);
                let left = row.left() + 22.;
                let right = if hit.is_some() {
                    row.right() - 13. - text_width(&painter, hit_label, 12.)
                } else {
                    row.right() - 4.
                }
                .max(left);
                let analysis = model.analysis(i);
                let duration = analysis
                    .and_then(|analysis| analysis.duration)
                    .map(|d| duration_label(&self.localization, d));
                let [warning, error] =
                    severity_labels(analysis.and_then(|analysis| analysis.counts));
                // Name + sequence stay together on the left. The outlined
                // duration is aligned to the free right edge, only when it
                // fits without clipping either label or the content-hit badge.
                let seq_width = entry
                    .sequence
                    .as_ref()
                    .map_or(0., |s| text_width(&painter, s, 14.) + 5.);
                let galley = painter.layout_no_wrap(
                    label.to_owned(),
                    FontId::proportional(14.),
                    color(self.palette.primary),
                );
                let badge = duration.as_ref().and_then(|duration| {
                    duration_badge_rect(
                        row,
                        left,
                        right,
                        galley.size().x,
                        seq_width,
                        text_width(&painter, duration, 12.),
                    )
                });
                let labels_right =
                    badge.map_or(right, |badge| badge.left() - metrics::LOG_DURATION_GAP);
                let severity = severity_layout(
                    row,
                    left + galley.size().x + seq_width,
                    labels_right,
                    warning
                        .as_deref()
                        .map(|label| text_width(&painter, label, 12.)),
                    error
                        .as_deref()
                        .map(|label| text_width(&painter, label, 12.)),
                );
                let labels_right = severity.as_ref().map_or(labels_right, |layout| {
                    layout.rect.left() - metrics::LOG_DURATION_GAP
                });
                let name_right = (labels_right - seq_width).max(left);
                let name_painter =
                    painter.with_clip_rect(row.with_min_x(left).with_max_x(name_right));
                let x = left + galley.size().x.min(name_right - left);
                name_painter.galley(
                    pos2(left, row.center().y - galley.size().y * 0.5),
                    galley,
                    color(self.palette.primary),
                );
                if let Some(seq) = &entry.sequence {
                    let seq_painter =
                        painter.with_clip_rect(row.with_min_x(left).with_max_x(labels_right));
                    text(
                        &seq_painter,
                        pos2(x + 5., row.center().y),
                        Align2::LEFT_CENTER,
                        seq,
                        14.,
                        self.palette.muted,
                    );
                }
                if let Some(layout) = severity {
                    for (x, label, level, is_warning) in [
                        (layout.warning_x, warning.as_deref(), Severity::Warn, true),
                        (layout.error_x, error.as_deref(), Severity::Error, false),
                    ] {
                        if let (Some(x), Some(label)) = (x, label) {
                            paint_severity_count(
                                &painter,
                                x,
                                layout.rect.center().y,
                                label,
                                is_warning,
                                text::severity_indicator_color(
                                    self.palette,
                                    color(row_background),
                                    model.profile.as_deref(),
                                    level,
                                ),
                            );
                        }
                    }
                }
                if let (Some(badge), Some(duration)) = (badge, &duration) {
                    painter.rect_stroke(
                        badge,
                        metrics::LOG_DURATION_RADIUS,
                        egui::Stroke::new(1., color(self.palette.log_duration_border)),
                        egui::StrokeKind::Inside,
                    );
                    text(
                        &painter,
                        badge.center(),
                        Align2::CENTER_CENTER,
                        duration,
                        12.,
                        self.palette.muted,
                    );
                }
                let double = response.double_clicked();
                let clicked = response.clicked();
                if hit.is_some() {
                    let hit_painter = painter.with_clip_rect(row.with_min_x(right));
                    text(
                        &hit_painter,
                        pos2(row.right() - 8., row.center().y),
                        Align2::RIGHT_CENTER,
                        hit_label,
                        12.,
                        self.palette.muted,
                    );
                }
                // Full filename, duration semantics and content-hit offset
                // remain available even if a narrow row clips a label.
                if response.hovered() {
                    let mut tooltip = entry.name.to_string();
                    if let Some(hit) = hit {
                        tooltip.push_str(&format!(
                            " · {} {}",
                            hit.offset(),
                            self.localization.text(Key::LogsBytes)
                        ));
                    }
                    append_severity_hint(
                        &mut tooltip,
                        &self.localization,
                        warning.as_deref(),
                        error.as_deref(),
                    );
                    if let Some(duration) = &duration {
                        tooltip.push_str(&format!(
                            "\n{} · {}",
                            duration,
                            self.localization.text(Key::LogsDurationHint)
                        ));
                    }
                    response.on_hover_text(tooltip);
                }
                if !model.busy && !query_changed {
                    if double {
                        actions.push(Action::OpenLog(model.generation, i));
                    } else if clicked {
                        actions.push(Action::SelectLog(model.generation, i));
                    }
                }
            }
        });
        // Small visible batch, after real user actions. One cache write at most.
        if duration_count > 0 {
            actions.push(Action::MeasureLogDurations(
                model.generation,
                duration_candidates,
                duration_count,
            ));
        }
    }

    pub(in crate::ui) fn log_tab(
        &self,
        ui: &mut Ui,
        model: &LogViewerModel,
        editor_active: bool,
        actions: &mut Vec<Action>,
    ) -> Rect {
        let label_start = metrics::TAB_LABEL_INSET + metrics::TAB_LABEL_CONTENT_LEFT;
        let text_start = label_start + metrics::TAB_ICON_SIZE + metrics::TAB_ICON_TEXT_GAP;
        let width = text_start
            + text_width(ui.painter(), &model.name, metrics::BODY_SIZE).min(320.)
            + metrics::TAB_LABEL_CONTENT_RIGHT
            + metrics::TAB_ICON_SIZE
            + metrics::TAB_LABEL_INSET;
        let (rect, _) =
            ui.allocate_exact_size(vec2(width, metrics::TAB_LABEL_HEIGHT), Sense::hover());
        let card = rect.shrink2(vec2(metrics::TAB_CARD_INSET, metrics::TAB_LABEL_PADDING_Y));
        let close = Rect::from_center_size(
            rect.right_center() - vec2(metrics::TAB_LABEL_INSET + metrics::TAB_ICON_SIZE / 2., 0.),
            vec2(metrics::TAB_ICON_SIZE, metrics::TAB_ICON_SIZE),
        );
        let hit = rect.with_min_y(card.top());
        let select = ui.interact(
            hit,
            ui.make_persistent_id(("log-tab", model.id)),
            Sense::click(),
        );
        let x = control_response(
            ui,
            ("log-tab-close", model.id),
            close.with_min_y(hit.top()).with_max_y(hit.bottom()),
            &self
                .localization
                .text(Key::CloseEditorTab)
                .replace("{file}", &model.name),
            true,
        );
        let hovered = select.hovered() || x.hovered();
        let fill = match (model.active, editor_active, hovered) {
            (true, true, _) => Some(self.palette.tab),
            (_, _, true) => Some(self.palette.tab_hover),
            (true, false, false) => Some(self.palette.inactive_tab),
            _ => None,
        };
        if let Some(fill) = fill {
            ui.painter()
                .rect_filled(card, metrics::TAB_CARD_RADIUS, color(fill));
        }
        if model.active {
            ui.painter().rect_stroke(
                card,
                metrics::TAB_CARD_RADIUS,
                egui::Stroke::new(
                    1.,
                    color(if editor_active {
                        self.palette.tab_border
                    } else {
                        self.palette.inactive_tab_border
                    }),
                ),
                egui::StrokeKind::Inside,
            );
        }
        glyph(
            ui.painter(),
            Icon::File,
            rect.left_center() + vec2(label_start + metrics::TAB_ICON_SIZE / 2., 0.),
            metrics::TAB_ICON_SIZE,
            self.palette.icon,
        );
        let painter = ui.painter().with_clip_rect(
            Rect::from_min_max(
                pos2(rect.left() + text_start, rect.top()),
                pos2(close.left() - 2., rect.bottom()),
            )
            .intersect(ui.clip_rect()),
        );
        text(
            &painter,
            rect.left_center() + vec2(text_start, 0.),
            Align2::LEFT_CENTER,
            &model.name,
            metrics::BODY_SIZE,
            self.palette.primary,
        );
        if model.active || hovered {
            glyph(
                ui.painter(),
                Icon::X,
                close.center(),
                metrics::TAB_ICON_SIZE,
                self.palette.muted,
            );
        }
        if x.clicked() {
            actions.push(Action::CloseLog(model.id));
        } else if select.clicked() {
            actions.push(Action::ActivateLog(model.id));
        }
        select.on_hover_text(model.name.as_ref());
        rect
    }

    pub(in crate::ui) fn log_viewer(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &LogViewerModel,
        editor_active: bool,
        actions: &mut Vec<Action>,
    ) -> bool {
        let mut child = section(ui, "log-viewer", rect, Layout::top_down(Align::Min));
        if let Some(key) = model.notice {
            child.colored_label(color(self.palette.danger), self.localization.text(key));
        }
        let Some(page) = &model.page else {
            return false;
        };
        // Exceptional notices only; normal scrolling never adds/removes a
        // header or spinner, so passive publication cannot change geometry.
        let body = child.available_rect_before_wrap();
        let find_open = super::continuous_text::show(
            self,
            &mut child,
            body,
            super::continuous_text::View {
                owner: find::log_widget(model.id),
                target: super::continuous_text::Target::Log(model.id),
                generation: model.id,
                page: page.into(),
                active: editor_active,
                loading: model.busy,
                failed: model.notice.is_some(),
                seed: model.seed_query.as_deref(),
            },
            actions,
        );
        // Exceptional decoding/color warnings are overlay text, not a row
        // whose appearance would shift the scroll anchor during prefetch.
        let mut y = body.bottom() - 10.;
        for key in [
            page.lossy.then_some(Key::LogsLossy),
            page.limited.then_some(Key::LogsColorsLimited),
        ]
        .into_iter()
        .flatten()
        {
            let g = child.painter().layout_no_wrap(
                self.localization.text(key).to_owned(),
                FontId::proportional(metrics::BODY_SIZE),
                color(self.palette.secondary),
            );
            let rect = Rect::from_min_size(
                pos2(
                    (body.right() - 16. - g.size().x - 10.).max(body.left()),
                    y - g.size().y - 6.,
                ),
                g.size() + vec2(10., 6.),
            )
            .intersect(body);
            child
                .painter_at(rect)
                .rect_filled(rect, 4., color(self.palette.island));
            child.painter_at(rect).galley(
                rect.min + vec2(5., 3.),
                g,
                color(self.palette.secondary),
            );
            y = rect.top() - 3.;
        }
        find_open
    }
}

pub(super) struct ReadOnlyPage<'a> {
    pub widget: Id,
    pub offset: u64,
    pub end: u64,
    pub visible: &'a std::sync::Arc<str>,
    pub map: Option<&'a crate::presentation::LogByteMap>,
    pub projected: bool,
    pub editor_active: bool,
    pub busy: bool,
    pub generation: Option<u64>,
}
impl ReadOnlyPage<'_> {
    fn raw_at(&self, visible: usize) -> u64 {
        self.offset + self.map.map_or(visible, |map| map.raw_at(visible)) as u64
    }
    fn visible_at(&self, raw: u64) -> Option<usize> {
        if !(self.offset..=self.end).contains(&raw) {
            return None;
        }
        let local = (raw - self.offset) as usize;
        let visible = self.map.map_or(local, |map| map.visible_at(local));
        (self.visible.is_char_boundary(visible) && self.raw_at(visible) == raw).then_some(visible)
    }
}

#[cfg(test)]
mod duration_badge_tests {
    use super::*;

    #[test]
    fn header_reserves_hide_slot_before_title_in_all_panel_widths() {
        for width in [42., 74., 310.] {
            let outer =
                Rect::from_min_size(pos2(7., 13.), vec2(width, metrics::PANE_HEADER_HEIGHT));
            let (title, hide) = list_header_slots(outer);
            assert!(outer.contains_rect(hide));
            assert!(outer.contains_rect(title));
            assert_eq!(title.right(), hide.left());
            assert_eq!(hide.width(), 26.);
            assert_eq!(hide.center().x, outer.right() - 16.);
            assert_eq!(title.right() - title.left() - 12. < 8., width == 42.);
        }
    }

    #[test]
    fn positive_severity_groups_use_only_their_own_space() {
        let row = Rect::from_min_size(pos2(0., 0.), vec2(300., metrics::TREE_ROW_HEIGHT));
        let badge = duration_badge_rect(row, 22., 250., 74., 21., 45.).unwrap();
        let right = badge.left() - metrics::LOG_DURATION_GAP;
        let name_end = 22. + 74. + 21.;
        let group = metrics::LOG_SEVERITY_ICON + metrics::LOG_SEVERITY_ICON_GAP;
        for (warnings, errors, expected_warning, expected_error) in [
            (0, 0, None, None),
            (0, 3, None, Some("3")),
            (12, 0, Some("12"), None),
            (12, 3, Some("12"), Some("3")),
        ] {
            let [warning, error] = severity_labels(Some(LogSeverityCounts { warnings, errors }));
            assert_eq!(warning.as_deref(), expected_warning);
            assert_eq!(error.as_deref(), expected_error);
            let layout = severity_layout(
                row,
                name_end,
                right,
                warning.as_ref().map(|_| 14.),
                error.as_ref().map(|_| 7.),
            );
            if warnings == 0 && errors == 0 {
                assert!(layout.is_none());
                continue;
            }
            let layout = layout.unwrap();
            assert_eq!(layout.rect.right(), right);
            assert!(layout.rect.left() >= name_end + metrics::LOG_DURATION_GAP);
            assert!(layout.rect.height() < row.height());
            let warning_group = if warnings > 0 { group + 14. } else { 0. };
            let error_group = if errors > 0 { group + 7. } else { 0. };
            let gap = if warnings > 0 && errors > 0 {
                metrics::LOG_SEVERITY_GROUP_GAP
            } else {
                0.
            };
            assert_eq!(layout.rect.width(), warning_group + error_group + gap);
            assert_eq!(
                layout.warning_x,
                (warnings > 0).then_some(layout.rect.left())
            );
            assert_eq!(
                layout.error_x,
                (errors > 0).then_some(layout.rect.left() + warning_group + gap)
            );
        }
        assert_eq!(severity_labels(None), [None, None]);
    }

    #[test]
    fn positive_severity_hints_survive_narrow_rows_without_zero_labels() {
        let localization = crate::localization::Localization::russian();
        let row = Rect::from_min_size(pos2(0., 0.), vec2(300., metrics::TREE_ROW_HEIGHT));
        let name_end = 117.;
        // Ненулевой одиночный значок помещается там, где пара уже нет.
        assert!(severity_layout(row, name_end, 150., Some(14.), None).is_some());
        assert!(severity_layout(row, name_end, 150., None, Some(7.)).is_some());
        assert!(severity_layout(row, name_end, 150., Some(14.), Some(7.)).is_none());
        // Без длительности правая граница остаётся доступна для счётчиков.
        assert_eq!(
            severity_layout(row, name_end, 250., None, Some(7.))
                .unwrap()
                .rect
                .right(),
            250.
        );
        for (warnings, errors, expected) in [
            (0, 0, "latest.log"),
            (
                0,
                3,
                "latest.log\nРаспознанные ошибки (включая критические): 3.",
            ),
            (12, 0, "latest.log\nРаспознанные предупреждения: 12."),
            (
                12,
                3,
                "latest.log\nРаспознанные предупреждения: 12.\nРаспознанные ошибки (включая критические): 3.",
            ),
        ] {
            let [warning, error] = severity_labels(Some(LogSeverityCounts { warnings, errors }));
            assert!(
                severity_layout(
                    row,
                    name_end,
                    130.,
                    warning.as_ref().map(|_| 14.),
                    error.as_ref().map(|_| 7.),
                )
                .is_none()
            );
            let mut tooltip = "latest.log".to_owned();
            append_severity_hint(
                &mut tooltip,
                &localization,
                warning.as_deref(),
                error.as_deref(),
            );
            assert_eq!(tooltip, expected);
        }
    }

    #[test]
    fn duration_badge_is_right_aligned_after_sequence_and_yields_when_tight() {
        let row = Rect::from_min_size(pos2(0., 0.), vec2(250., metrics::TREE_ROW_HEIGHT));
        let badge = duration_badge_rect(row, 22., 246., 74., 21., 45.).unwrap();
        assert_eq!(badge.right(), 246.);
        assert_eq!(badge.center().y, row.center().y);
        assert!(badge.height() < row.height());
        assert_eq!(badge.width(), 45. + 2. * metrics::LOG_DURATION_PADDING);
        assert!(badge.left() >= 22. + 74. + 21. + metrics::LOG_DURATION_GAP);
        // Content-hit consumes the right strip; duration stays to its left.
        let hit = duration_badge_rect(row, 22., 198., 74., 21., 45.).unwrap();
        assert_eq!(hit.right(), 198.);
        assert!(duration_badge_rect(row, 22., 150., 74., 21., 45.).is_none());
        assert!(duration_badge_rect(row, 22., 246., 210., 21., 45.).is_none());
    }
}
