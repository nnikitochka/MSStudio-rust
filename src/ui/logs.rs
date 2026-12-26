//! Правая плоская панель Logs и ограниченный выделяемый read-only просмотр.
use eframe::egui::{
    self, Align, Align2, FontId, Id, Layout, Margin, Rect, ScrollArea, Sense, TextEdit, Ui, pos2,
    vec2,
};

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
        let button = 26.;
        let hide = Rect::from_center_size(
            pos2(header.right() - 16., header.center().y),
            vec2(button, button),
        );
        let title_rect = header.with_max_x(hide.left());
        let title = ui.interact(
            title_rect,
            ui.make_persistent_id("logs-header"),
            Sense::click(),
        );
        if title.double_clicked() {
            actions.push(Action::TogglePanelMaximized(PanelId::Logs));
        } else if title.clicked() {
            actions.push(Action::FocusPanel(PanelId::Logs));
        }
        text(
            ui.painter(),
            pos2(title_rect.left() + 12., title_rect.center().y),
            Align2::LEFT_CENTER,
            self.localization.text(Key::LogsTitle),
            14.,
            if model.active {
                self.palette.primary
            } else {
                self.palette.muted
            },
        );
        let hide_response = control_response(
            ui,
            "logs-hide",
            hide,
            self.localization.text(Key::LogsHide),
            true,
        );
        if hide_response.hovered() {
            ui.painter()
                .rect_filled(hide, 4., color(self.palette.hover));
        }
        glyph(
            ui.painter(),
            Icon::HideToolWindow,
            hide.center(),
            16.,
            self.palette.icon,
        );
        if hide_response.clicked() {
            actions.push(Action::HidePanel(PanelId::Logs));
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
                .hint_text(self.localization.text(Key::LogsFilter))
                .char_limit(256),
        );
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
        if model.busy {
            child.horizontal(|ui| {
                ui.spinner();
                ui.weak(self.localization.text(Key::LogsLoading));
            });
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
                if model.selected == Some(i) {
                    ui.painter().rect_filled(
                        row,
                        4.,
                        color(if model.active {
                            self.palette.selection
                        } else {
                            self.palette.inactive_selection
                        }),
                    );
                } else if response.hovered() {
                    ui.painter()
                        .rect_filled(row, 4., color(self.palette.row_hover));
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
                let duration = model
                    .duration(i)
                    .map(|d| duration_label(&self.localization, d));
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
    ) {
        let mut child = section(ui, "log-viewer", rect, Layout::top_down(Align::Min));
        if let Some(key) = model.notice {
            child.colored_label(color(self.palette.danger), self.localization.text(key));
        }
        if model.busy {
            child.horizontal(|ui| {
                ui.spinner();
                ui.weak(self.localization.text(Key::LogsLoading));
            });
        }
        let Some(page) = &model.page else {
            return;
        };
        child.horizontal(|ui| {
            if ui
                .add_enabled(
                    !model.busy && model.can_previous,
                    egui::Button::new(self.localization.text(Key::LogsPrevious)),
                )
                .clicked()
            {
                actions.push(Action::PageLog(model.id, false));
            }
            if ui
                .add_enabled(
                    !model.busy && page.next.is_some(),
                    egui::Button::new(self.localization.text(Key::LogsNext)),
                )
                .clicked()
            {
                actions.push(Action::PageLog(model.id, true));
            }
            ui.weak(format!(
                "{}–{} / {} {}",
                page.offset,
                page.next.unwrap_or(page.total),
                page.total,
                self.localization.text(Key::LogsBytes)
            ));
        });
        if page.lossy {
            child.weak(self.localization.text(Key::LogsLossy));
        }
        if page.limited {
            child.weak(self.localization.text(Key::LogsColorsLimited));
        }
        self.read_only_page(
            &mut child,
            ReadOnlyPage {
                widget: find::log_widget(model.id),
                offset: page.offset,
                visible: &page.visible,
                styles: page.styles.as_ref(),
                editor_active,
                busy: model.busy,
                seed: model.seed_query.as_deref(),
                generation: None,
            },
            actions,
        );
    }

    pub(super) fn read_only_page(
        &self,
        child: &mut Ui,
        page: ReadOnlyPage<'_>,
        actions: &mut Vec<Action>,
    ) {
        let visible = page.visible;
        let body = child.available_rect_before_wrap();
        let (body, find) = find::render_log(
            child,
            body,
            find::LogFindTarget {
                widget: page.widget,
                text: visible,
                editor_active: page.editor_active,
                seed: page.seed,
                loaded_scope: false,
            },
            self.localization,
            self.palette,
        );
        let mut child = section(
            child,
            ("read-only-page", page.widget),
            body,
            Layout::top_down(Align::Min),
        );
        let cache_id = Id::unique("log-page-galley");
        let ppp = child.pixels_per_point().to_bits();
        let cached = child
            .ctx()
            .data(|data| data.get_temp::<PageGalley>(cache_id))
            .filter(|cache| {
                cache.id == page.widget
                    && cache.offset == page.offset
                    && cache.ppp == ppp
                    && std::sync::Arc::ptr_eq(&cache.visible, visible)
                    && same_styles(cache.styles.as_ref(), page.styles)
                    && same_marks(cache.marks.as_ref(), find.marks.as_ref())
            });
        let cached = cached.unwrap_or_else(|| {
            let job = text::job(
                visible,
                page.styles.map_or(&[][..], |v| v.as_ref()),
                find.marks.as_ref().map_or(&[][..], find::LogMarks::ranges),
                find.marks.as_ref().and_then(find::LogMarks::current),
                self.palette,
            );
            let galley = child.fonts_mut(|fonts| fonts.layout_job(job));
            let cached = PageGalley {
                id: page.widget,
                offset: page.offset,
                visible: visible.clone(),
                styles: page.styles.cloned(),
                marks: find.marks.clone(),
                ppp,
                galley,
            };
            child
                .ctx()
                .data_mut(|data| data.insert_temp(cache_id, cached.clone()));
            cached
        });
        // Пять визуальных строк воздуха как в IDEA, не добавляем фиктивных
        // строк в выделяемый текст. Страница/selection ограничены 64 KiB.
        let scroll_id = Id::unique("log-visible-page");
        let page_id = (page.widget, page.offset);
        let reset_scroll =
            child.ctx().data(|d| d.get_temp::<(Id, u64)>(scroll_id)) != Some(page_id);
        child.ctx().data_mut(|d| d.insert_temp(scroll_id, page_id));
        let margin = Margin {
            top: 4,
            bottom: scroll::editor_bottom_inset(child.available_height()),
            left: 8,
            right: 12,
        };
        let mut area = ScrollArea::both()
            .id_salt("log-text")
            .min_scrolled_height(child.available_height().clamp(0., 64.))
            .auto_shrink([false, false])
            .content_margin(margin);
        if reset_scroll {
            area = area.vertical_scroll_offset(0.).horizontal_scroll_offset(0.);
        }
        let jumped = find.jump.is_some();
        if let Some(range) = find.jump
            && visible.is_char_boundary(range.start)
        {
            let cursor = egui::text::CCursor::new(visible[..range.start].chars().count());
            let point = cached.galley.pos_from_cursor(cursor).center();
            area = area
                .vertical_scroll_offset((point.y - child.available_height() / 3.).max(0.))
                .horizontal_scroll_offset((point.x - child.available_width() / 3.).max(0.));
        }
        area.show_island_viewport(&mut child, |ui, viewport| {
            selection::show(ui, viewport, margin, &page, cached.galley, jumped, actions);
        });
    }
}

pub(super) struct ReadOnlyPage<'a> {
    pub widget: Id,
    pub offset: u64,
    pub visible: &'a std::sync::Arc<str>,
    pub styles: Option<&'a std::sync::Arc<[msstudio::text_colors::Span]>>,
    pub editor_active: bool,
    pub busy: bool,
    pub seed: Option<&'a str>,
    /// A verified continuous large-file stream. Logs remain page-scoped.
    pub generation: Option<u64>,
}

#[derive(Clone)]
struct PageGalley {
    id: Id,
    offset: u64,
    visible: std::sync::Arc<str>,
    styles: Option<std::sync::Arc<[msstudio::text_colors::Span]>>,
    marks: Option<find::LogMarks>,
    ppp: u32,
    galley: std::sync::Arc<egui::Galley>,
}

pub(super) fn clear_log_galley(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove::<PageGalley>(Id::unique("log-page-galley")));
}

pub(super) fn clear_viewer_cache(ctx: &egui::Context) {
    selection::clear(ctx);
    clear_log_galley(ctx);
}

fn same_marks(a: Option<&find::LogMarks>, b: Option<&find::LogMarks>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.same(b),
        _ => false,
    }
}

fn same_styles(
    a: Option<&std::sync::Arc<[msstudio::text_colors::Span]>>,
    b: Option<&std::sync::Arc<[msstudio::text_colors::Span]>>,
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
        _ => false,
    }
}

#[cfg(test)]
mod duration_badge_tests {
    use super::*;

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
