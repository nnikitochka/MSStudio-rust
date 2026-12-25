//! Правая плоская панель Logs и ограниченный выделяемый read-only просмотр.
use eframe::egui::{
    self, Align, Align2, FontId, Id, Layout, Margin, Rect, ScrollArea, Sense, TextEdit, TextFormat,
    Ui, pos2, text::LayoutJob, vec2,
};

use super::{
    Studio,
    icons::{Icon, glyph},
    scroll::{self, IslandScrollArea},
    widgets::{color, control_response, header_divider, section, text, text_width},
};
use crate::{
    localization::Key,
    presentation::{Action, LogViewerModel, LogsModel, PanelId},
    theme::metrics,
};

impl Studio {
    pub(super) fn logs_panel(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &LogsModel,
        actions: &mut Vec<Action>,
    ) {
        let header = rect
            .with_max_y(rect.top() + metrics::PANE_HEADER_HEIGHT)
            .intersect(rect);
        let button = 26.;
        let hide = Rect::from_center_size(
            pos2(header.right() - 16., header.center().y),
            vec2(button, button),
        );
        let more = hide.translate(vec2(-button, 0.));
        let title_rect = header.with_max_x(more.left());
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
        let menu = control_response(
            ui,
            "logs-more",
            more,
            self.localization.text(Key::ToolbarMore),
            model.has_scope,
        );
        if menu.hovered() {
            ui.painter()
                .rect_filled(more, 4., color(self.palette.hover));
        }
        glyph(
            ui.painter(),
            Icon::More,
            more.center(),
            16.,
            self.palette.icon,
        );
        if model.has_scope {
            egui::Popup::menu(&menu).show(|ui| {
                if ui
                    .add_enabled(
                        !model.busy,
                        egui::Button::new(self.localization.text(Key::LogsRefresh)),
                    )
                    .clicked()
                {
                    actions.push(Action::RefreshLogs);
                    ui.close();
                }
            });
        }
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
        let body = rect.with_min_y(header.bottom());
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
            .data(|data| data.get_temp::<(u64, String)>(query_id));
        let reset = prior
            .as_ref()
            .is_none_or(|(generation, _)| *generation != model.generation);
        let mut query = prior
            .filter(|(generation, _)| *generation == model.generation)
            .map(|(_, value)| value)
            .unwrap_or_default();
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
        if response.changed() || reset {
            child
                .ctx()
                .data_mut(|data| data.insert_temp(query_id, (model.generation, query.clone())));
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
        let lower = query.to_lowercase();
        let filtered: Vec<_> = listing
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| lower.is_empty() || r.name.to_lowercase().contains(&lower))
            .map(|(i, _)| i)
            .collect();
        if filtered.is_empty() {
            child.centered_and_justified(|ui| {
                ui.weak(self.localization.text(Key::LogsEmpty));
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
        area.show_island_rows(&mut child, height, filtered.len(), |ui, range| {
            for position in range {
                let i = filtered[position];
                let entry = &listing.rows[i];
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
                let galley = painter.layout_no_wrap(
                    label.to_owned(),
                    FontId::proportional(14.),
                    color(self.palette.primary),
                );
                let x = row.left() + 22.;
                painter.galley(
                    pos2(x, row.center().y - galley.size().y * 0.5),
                    galley.clone(),
                    color(self.palette.primary),
                );
                if let Some(seq) = &entry.sequence {
                    text(
                        &painter,
                        pos2(x + galley.size().x + 5., row.center().y),
                        Align2::LEFT_CENTER,
                        seq,
                        14.,
                        self.palette.muted,
                    );
                }
                let double = response.double_clicked();
                let clicked = response.clicked();
                response.on_hover_text(entry.name.as_ref());
                if !model.busy {
                    if double {
                        actions.push(Action::OpenLog(model.generation, i));
                    } else if clicked {
                        actions.push(Action::SelectLog(model.generation, i));
                    }
                }
            }
        });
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
        child.label(self.localization.text(Key::LogsReadOnly));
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
        let query_id = Id::unique("log-page-query");
        let prior = child.ctx().data(|d| d.get_temp::<(u64, String)>(query_id));
        let mut query = prior
            .filter(|(id, _)| *id == model.id)
            .map(|(_, q)| q)
            .unwrap_or_default();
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
        let search = child.add_sized(
            vec2(child.available_width(), 24.),
            TextEdit::singleline(&mut query)
                .hint_text(self.localization.text(Key::LogsPageFilter))
                .id(query_id.with("input"))
                .char_limit(256),
        );
        if search.changed() {
            child
                .ctx()
                .data_mut(|d| d.insert_temp(query_id, (model.id, query.clone())));
        }
        if child.is_enabled()
            && editor_active
            && child.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F))
        {
            search.request_focus();
        }
        if child.is_enabled() && !editor_active && search.has_focus() {
            search.surrender_focus();
        }
        let cache_id = Id::unique("log-page-galley");
        let ppp = child.pixels_per_point().to_bits();
        let cached = child
            .ctx()
            .data(|data| data.get_temp::<PageGalley>(cache_id))
            .filter(|cache| {
                cache.id == model.id
                    && cache.offset == page.offset
                    && cache.query == query
                    && cache.ppp == ppp
            });
        let cached = cached.unwrap_or_else(|| {
            let format = TextFormat {
                font_id: FontId::monospace(14.),
                line_height: Some(metrics::EDITOR_LINE_HEIGHT),
                color: color(self.palette.primary),
                ..Default::default()
            };
            let mut job = LayoutJob::default();
            let mut count = 0usize;
            if !query.is_empty() {
                let mut last = 0;
                for (index, matched) in page.text.match_indices(&query) {
                    count += 1;
                    if count > 1024 {
                        continue;
                    }
                    if last != index {
                        job.append(&page.text[last..index], 0., format.clone());
                    }
                    let mut hit = format.clone();
                    hit.background = color(self.palette.selection);
                    job.append(matched, 0., hit);
                    last = index + matched.len();
                }
                job.append(&page.text[last..], 0., format);
            } else {
                job.append(page.text.as_ref(), 0., format);
            }
            job.wrap.max_width = f32::INFINITY;
            let galley = child.fonts_mut(|fonts| fonts.layout_job(job));
            let cached = PageGalley {
                id: model.id,
                offset: page.offset,
                query: query.clone(),
                ppp,
                count,
                galley,
            };
            child
                .ctx()
                .data_mut(|data| data.insert_temp(cache_id, cached.clone()));
            cached
        });
        if !query.is_empty() {
            child.weak(format!(
                "{} {}",
                self.localization.text(Key::LogsMatches),
                cached.count
            ));
        }
        // Пять визуальных строк воздуха как в IDEA, не добавляем фиктивных
        // строк в выделяемый текст. Страница/selection ограничены 64 KiB.
        let scroll_id = Id::unique("log-visible-page");
        let page_id = (model.id, page.offset);
        let reset_scroll =
            child.ctx().data(|d| d.get_temp::<(u64, u64)>(scroll_id)) != Some(page_id);
        child.ctx().data_mut(|d| d.insert_temp(scroll_id, page_id));
        let mut area = ScrollArea::both()
            .id_salt("log-text")
            .min_scrolled_height(child.available_height().clamp(0., 64.))
            .auto_shrink([false, false])
            .content_margin(Margin {
                top: 4,
                bottom: scroll::editor_bottom_inset(child.available_height()),
                left: 8,
                right: 12,
            });
        if reset_scroll {
            area = area.vertical_scroll_offset(0.).horizontal_scroll_offset(0.);
        }
        area.show_island(&mut child, |ui| {
            ui.add(
                egui::Label::new(cached.galley)
                    .wrap_mode(egui::TextWrapMode::Extend)
                    .selectable(true),
            );
        });
    }
}

#[derive(Clone)]
struct PageGalley {
    id: u64,
    offset: u64,
    query: String,
    ppp: u32,
    count: usize,
    galley: std::sync::Arc<egui::Galley>,
}

pub(super) fn clear_viewer_cache(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove::<PageGalley>(Id::unique("log-page-galley")));
}
