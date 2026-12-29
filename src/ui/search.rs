mod content;

use eframe::egui::{
    Align2, Area, Color32, Event, FontId, Frame, Galley, Id, Key, Layout, Modal, Modifiers, Order,
    Pos2, Rect, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, pos2, style::ScrollAnimation,
    vec2,
};

use crate::{
    presentation::{SearchAction, SearchEntry, SearchIcon, SearchModel, SearchTab},
    theme::metrics,
};

use super::{
    Studio,
    icons::{Icon, glyph},
    project::file_icon,
    scroll::IslandScrollArea,
    widgets::{color, interactive, section, text, text_width},
};

// Размеры frontend Search Everywhere и отступы Islands Dark. Панель не зависит от дерева.
const WIDTH: f32 = 700.;
const HEADER: f32 = 43.;
const FIELD: f32 = 36.;
const ROW: f32 = 24.;
const SECTION: f32 = 22.;
const FOOTER: f32 = 32.;
const SUMMARY: f32 = 24.;
const FOOTER_INSET_X: f32 = 12.;
const FOOTER_INSET_Y: f32 = 5.;
const INSET: f32 = 4.;
const SAFE_AREA: f32 = 8.;

fn popup_position(window: Rect, width: f32, minimum_height: f32) -> Pos2 {
    let top = window.top() + SAFE_AREA;
    let last_top = (window.bottom() - SAFE_AREA - minimum_height).max(top);
    pos2(
        window.center().x - width * 0.5,
        (window.top() + window.height() * 0.25 - (HEADER + FIELD) * 0.5).clamp(top, last_top),
    )
}

struct FooterLine {
    galley: std::sync::Arc<Galley>,
    height: f32,
    ink: Color32,
}

impl FooterLine {
    fn new(ui: &Ui, value: String, width: f32, minimum_height: f32, ink: Color32) -> Self {
        let galley = ui.painter().layout(
            value,
            FontId::proportional(metrics::SMALL_SIZE),
            ink,
            (width - 2. * FOOTER_INSET_X).max(1.),
        );
        Self {
            height: minimum_height.max(galley.size().y.ceil() + 2. * FOOTER_INSET_Y),
            galley,
            ink,
        }
    }

    fn paint(self, ui: &Ui, rect: Rect) {
        let position = rect.left_center() + vec2(FOOTER_INSET_X, -self.galley.size().y * 0.5);
        ui.painter()
            .with_clip_rect(rect)
            .galley(position, self.galley, self.ink);
    }
}

impl Studio {
    pub(super) fn search_popup(
        &self,
        ui: &mut Ui,
        window: Rect,
        model: SearchModel<'_>,
    ) -> Vec<SearchAction> {
        let keyboard = search_keys(ui);
        let popup_id = Id::unique("workspace-search");
        let input_id = popup_id.with("input");
        let scroll_id = popup_id.with("selected");
        let width = WIDTH.min((window.width() - 2. * SAFE_AREA).max(0.));
        let summary = model.content_summary.map(|summary| {
            FooterLine::new(
                ui,
                content::summary_text(summary, self.localization),
                width,
                SUMMARY,
                color(if summary.partial() {
                    self.palette.warning
                } else {
                    self.palette.muted
                }),
            )
        });
        let shortcuts = FooterLine::new(
            ui,
            self.localization.text(model.footer).into(),
            width,
            FOOTER,
            color(self.palette.muted),
        );
        let shortcuts_height = shortcuts.height;
        let footer = shortcuts_height + summary.as_ref().map_or(0., |line| line.height);
        let row_height = if model.tab == SearchTab::Text {
            content::ROW_HEIGHT
        } else {
            ROW
        };
        // Резервируем измеренную высоту статуса до расчёта области результатов.
        let position = popup_position(
            window,
            width,
            HEADER + FIELD + 2. * INSET + row_height + footer,
        );
        let remaining = window.bottom() - position.y - SAFE_AREA - HEADER - FIELD - footer;
        let mut actions = Vec::new();

        ui.ctx().memory_mut(|memory| {
            if !memory.has_focus(input_id) {
                memory.request_focus(input_id);
            }
        });
        let follow_selection = ui.ctx().data_mut(|data| {
            let previous = data.get_temp::<usize>(scroll_id);
            data.insert_temp(scroll_id, model.selection_revision);
            previous != Some(model.selection_revision)
        });
        let popup = Modal::new(popup_id)
            .area(
                Area::new(popup_id)
                    .order(Order::Foreground)
                    .fixed_pos(position)
                    .fade_in(false)
                    .sense(Sense::hover()),
            )
            .backdrop_color(Color32::TRANSPARENT)
            .frame(Frame::NONE)
            .show(ui.ctx(), |ui| {
                let heading = model.heading.map_or(0., |_| SECTION);
                let body = (model.rows.len().max(1) as f32 * row_height + heading + 2. * INSET)
                    .min(remaining.clamp(0., 600.));
                let (bounds, _) = ui.allocate_exact_size(
                    vec2(width, HEADER + FIELD + body + footer),
                    Sense::hover(),
                );
                #[cfg(test)]
                crate::ui::test_support::ui_lab::observe::region(ui, "workbench.search", bounds);
                self.paint_search_frame(ui, bounds, footer);
                self.search_tabs(ui, bounds, model.tab, &mut actions);
                self.search_field(ui, bounds, input_id, &model, &mut actions);
                let list = Rect::from_min_size(
                    bounds.left_top() + vec2(INSET, HEADER + FIELD + INSET),
                    vec2(width - 2. * INSET, body - 2. * INSET),
                );
                if list.is_positive() {
                    self.search_results(ui, list, &model, follow_selection, &mut actions);
                }
                let shortcut_rect = bounds.with_min_y(bounds.bottom() - shortcuts_height);
                if let Some(summary) = summary {
                    summary.paint(
                        ui,
                        bounds
                            .with_max_y(shortcut_rect.top())
                            .with_min_y(bounds.bottom() - footer),
                    );
                }
                shortcuts.paint(ui, shortcut_rect);
            });
        if popup.backdrop_response.clicked()
            || !ui.input(|input| input.focused)
            || keyboard
                .iter()
                .any(|key| matches!(key, SearchAction::Dismiss))
        {
            actions.clear();
            actions.push(SearchAction::Dismiss);
        } else {
            // В одном пакете могут прийти ввод и Enter: сперва применяем новую строку.
            actions.extend(keyboard);
        }
        if actions.iter().any(|action| {
            matches!(
                action,
                SearchAction::Dismiss | SearchAction::Choose(_) | SearchAction::Confirm
            )
        }) {
            ui.ctx().data_mut(|data| data.remove::<usize>(scroll_id));
        }
        actions
    }

    fn paint_search_frame(&self, ui: &Ui, bounds: Rect, footer: f32) {
        let palette = self.palette;
        ui.painter()
            .rect_filled(bounds, metrics::ISLAND_RADIUS, color(palette.popup));
        ui.painter().rect_stroke(
            bounds,
            metrics::ISLAND_RADIUS,
            Stroke::new(1., color(palette.outline)),
            StrokeKind::Inside,
        );
        for y in [
            bounds.top() + HEADER,
            bounds.top() + HEADER + FIELD,
            bounds.bottom() - footer,
        ] {
            ui.painter().hline(
                bounds.left() + 1. ..=bounds.right() - 1.,
                y,
                Stroke::new(1., color(palette.outline)),
            );
        }
    }

    fn search_tabs(
        &self,
        ui: &mut Ui,
        bounds: Rect,
        current: SearchTab,
        actions: &mut Vec<SearchAction>,
    ) {
        let mut x = bounds.left() + INSET;
        for tab in SearchTab::ALL {
            let label = self.localization.text(tab.label());
            let width = text_width(ui.painter(), label, metrics::BODY_SIZE) + 24.;
            let tab_rect =
                Rect::from_min_size(pos2(x, bounds.top() + 6.), vec2(width, HEADER - 10.));
            x += width + 2.;
            let response = interactive(ui, ("search-tab", label), tab_rect, label);
            ui.painter().rect_filled(
                tab_rect,
                metrics::CONTROL_RADIUS,
                if tab == current {
                    color(self.palette.tab)
                } else if response.hovered() {
                    color(self.palette.toolbar_hover)
                } else {
                    Color32::TRANSPARENT
                },
            );
            text(
                ui.painter(),
                tab_rect.center(),
                Align2::CENTER_CENTER,
                label,
                metrics::BODY_SIZE,
                if tab == current {
                    self.palette.on_accent
                } else {
                    self.palette.primary
                },
            );
            if response.clicked() {
                actions.push(SearchAction::SetTab(tab));
            }
        }
    }

    fn search_field(
        &self,
        ui: &mut Ui,
        bounds: Rect,
        id: Id,
        model: &SearchModel<'_>,
        actions: &mut Vec<SearchAction>,
    ) {
        let field = Rect::from_min_size(
            bounds.left_top() + vec2(12., HEADER + 1.),
            vec2(bounds.width() - 24., FIELD - 2.),
        );
        glyph(
            ui.painter(),
            Icon::Search,
            field.left_center() + vec2(8., 0.),
            16.,
            self.palette.icon,
        );
        let input = Rect::from_min_max(field.left_top() + vec2(22., 0.), field.right_bottom());
        let mut query = model.query.to_owned();
        // Не будим приложение по таймеру мигания курсора.
        let mut field_ui = section(
            ui,
            "search-text",
            input,
            Layout::top_down(eframe::egui::Align::Min),
        );
        field_ui.visuals_mut().text_cursor.blink = false;
        let edit = field_ui.put(
            input,
            TextEdit::singleline(&mut query)
                .id(id)
                .margin(0)
                .frame(Frame::NONE)
                .hint_text(self.localization.text(model.hint))
                .font(FontId::proportional(14.))
                .align(Align2::LEFT_CENTER)
                .desired_width(input.width())
                .char_limit(msstudio::config_search::MAX_QUERY_CHARS),
        );
        if edit.changed() {
            actions.push(SearchAction::EditQuery(query));
        }
    }

    fn search_results(
        &self,
        ui: &mut Ui,
        bounds: Rect,
        model: &SearchModel<'_>,
        follow_selection: bool,
        actions: &mut Vec<SearchAction>,
    ) {
        let mut list = section(
            ui,
            "search-results",
            bounds,
            Layout::top_down(eframe::egui::Align::Min),
        );
        if model.rows.is_empty() {
            text(
                list.painter(),
                bounds.left_center() + vec2(8., 0.),
                Align2::LEFT_CENTER,
                self.localization.text(model.empty),
                metrics::BODY_SIZE,
                self.palette.muted,
            );
            return;
        }
        let row_height = if model.tab == SearchTab::Text {
            content::ROW_HEIGHT
        } else {
            ROW
        };
        ScrollArea::vertical()
            .content_margin(super::scroll::panel_bottom_margin())
            .animated(false)
            .auto_shrink([false, false])
            .max_height(bounds.height())
            .show_island_viewport(&mut list, |ui, viewport| {
                let heading_height = if model.heading.is_some() { SECTION } else { 0. };
                let origin = ui.max_rect().top();
                ui.set_height(heading_height + model.rows.len() as f32 * row_height);
                if follow_selection {
                    let top = origin + heading_height + model.selected as f32 * row_height;
                    let clip = ui.clip_rect();
                    ui.scroll_to_rect_animation(
                        Rect::from_min_size(pos2(clip.left(), top), vec2(clip.width(), row_height)),
                        None,
                        ScrollAnimation::none(),
                    );
                }
                if let Some(heading) = model.heading
                    && viewport.min.y < heading_height
                {
                    let rect = Rect::from_min_size(
                        pos2(ui.max_rect().left(), origin),
                        vec2(ui.available_width(), heading_height),
                    );
                    text(
                        ui.painter(),
                        rect.left_center() + vec2(8., 0.),
                        Align2::LEFT_CENTER,
                        self.localization.text(heading),
                        metrics::SMALL_SIZE,
                        self.palette.muted,
                    );
                }
                let first =
                    ((viewport.min.y - heading_height).max(0.) / row_height).floor() as usize;
                let end =
                    (((viewport.max.y - heading_height).max(0.) / row_height).ceil() as usize + 1)
                        .min(model.rows.len());
                let first = first.min(end);
                let top = origin + heading_height + first as f32 * row_height;
                let rect = ui
                    .max_rect()
                    .with_min_y(top)
                    .with_max_y(origin + heading_height + end as f32 * row_height);
                ui.scope_builder(eframe::egui::UiBuilder::new().max_rect(rect), |ui| {
                    for (offset, row) in model.rows[first..end].iter().enumerate() {
                        let response = self.search_row(ui, row, first + offset == model.selected);
                        if response.clicked() {
                            actions.push(SearchAction::Choose(row.action));
                        }
                    }
                });
            });
    }

    fn search_row(&self, ui: &mut Ui, row: &SearchEntry, selected: bool) -> eframe::egui::Response {
        let row_height = if row.content.is_some() {
            content::ROW_HEIGHT
        } else {
            ROW
        };
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), row_height), Sense::hover());
        let response = interactive(ui, ("search-row", row.action), rect, &row.name);
        let palette = self.palette;
        if selected || response.hovered() {
            ui.painter().rect_filled(
                rect,
                metrics::CONTROL_RADIUS,
                color(if selected {
                    palette.selection
                } else {
                    palette.toolbar_hover
                }),
            );
        }
        let y = if row.content.is_some() {
            rect.top() + 12.
        } else {
            rect.center().y
        };
        let icon_position = pos2(rect.left() + 16., y);
        match row.icon {
            SearchIcon::File(kind) => file_icon(ui.painter(), kind, icon_position, palette),
            SearchIcon::Command(icon) => {
                glyph(ui.painter(), icon, icon_position, 16., palette.icon)
            }
        }

        let name_position = pos2(rect.left() + 31., y);
        let shortcut = row
            .shortcut
            .map(|id| super::keymap::label(ui.ctx(), id))
            .unwrap_or_default();
        let shortcut_width = text_width(ui.painter(), &shortcut, metrics::SMALL_SIZE);
        let show_shortcut =
            !shortcut.is_empty() && shortcut_width + 16. <= (rect.right() - name_position.x) * 0.6;
        let right = if row.content.is_some() {
            rect.right() - 88.
        } else if show_shortcut {
            rect.right() - (shortcut_width + 18.).max(88.)
        } else {
            rect.right() - 8.
        };
        let name_painter = ui.painter().with_clip_rect(
            Rect::from_min_max(
                pos2(name_position.x, rect.top()),
                pos2(right.max(name_position.x), rect.bottom()),
            )
            .intersect(ui.clip_rect()),
        );
        text(
            &name_painter,
            name_position,
            Align2::LEFT_CENTER,
            &row.name,
            metrics::BODY_SIZE,
            palette.primary,
        );
        if !row.directory.is_empty() {
            let name_width = text_width(&name_painter, &row.name, metrics::BODY_SIZE);
            text(
                &name_painter,
                name_position + vec2(name_width + 10., 0.),
                Align2::LEFT_CENTER,
                &row.directory.join("/"),
                metrics::SMALL_SIZE,
                palette.muted,
            );
        }
        if let Some(found) = &row.content {
            content::paint_match(ui, rect, found, palette);
            response.on_hover_text(format!(
                "{}/{}:{}:{}",
                row.directory.join("/"),
                row.name,
                found.line,
                found.column
            ))
        } else {
            if show_shortcut {
                text(
                    ui.painter(),
                    rect.right_center() - vec2(10., 0.),
                    Align2::RIGHT_CENTER,
                    &shortcut,
                    metrics::SMALL_SIZE,
                    palette.muted,
                );
            }
            if !shortcut.is_empty() && !show_shortcut {
                response.on_hover_text(format!("{} ({shortcut})", row.name))
            } else {
                response
            }
        }
    }
}

fn search_keys(ui: &Ui) -> Vec<SearchAction> {
    let mut actions = Vec::new();
    ui.input_mut(|input| {
        input.events.retain(|event| {
            let Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            let action = match (key, *modifiers) {
                (Key::Escape, _) => SearchAction::Dismiss,
                (Key::Tab, Modifiers::SHIFT) => SearchAction::MoveTab { forward: false },
                (Key::Tab, Modifiers::NONE) => SearchAction::MoveTab { forward: true },
                (Key::ArrowUp, Modifiers::NONE) => SearchAction::MoveSelection { forward: false },
                (Key::ArrowDown, Modifiers::NONE) => SearchAction::MoveSelection { forward: true },
                (Key::Enter, Modifiers::NONE) => SearchAction::Confirm,
                _ => return true,
            };
            actions.push(action);
            false
        });
    });
    actions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        localization::Localization, presentation::ContentSummary,
        ui::test_support::HeadlessContextExt,
    };

    #[test]
    fn partial_summary_wraps_inside_small_search_popup_without_eliding_reasons() {
        let window = Rect::from_min_size(pos2(0., 0.), vec2(680. / 1.5, 420. / 1.5));
        let width = WIDTH.min(window.width() - 2. * SAFE_AREA);
        let _ = eframe::egui::Context::default().run_headless_ui(
            eframe::egui::RawInput::default(),
            |ui| {
                let l = Localization::russian();
                let summary = ContentSummary {
                    found: 200,
                    skipped_files: 1,
                    incomplete_roots: 1,
                    limited: true,
                };
                let expected = content::summary_text(summary, l);
                let footer = FooterLine::new(ui, expected.clone(), width, SUMMARY, Color32::BLUE);
                assert!(footer.galley.rows.len() > 1);
                assert!(!footer.galley.elided);
                assert_eq!(footer.galley.text(), expected);
                assert!(footer.galley.size().x <= width - 2. * FOOTER_INSET_X + 1.);
                assert!(footer.height >= footer.galley.size().y + 2. * FOOTER_INSET_Y);
                let minimum =
                    HEADER + FIELD + 2. * INSET + content::ROW_HEIGHT + FOOTER + footer.height;
                let pos = popup_position(window, width, minimum);
                assert!(pos.y + minimum <= window.bottom() - SAFE_AREA + f32::EPSILON);
            },
        );
    }
}
