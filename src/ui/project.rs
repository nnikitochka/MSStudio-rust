use std::sync::Arc;

use eframe::egui::{
    Align, Align2, Color32, Context, FontFamily, FontId, Id, IdSalt, Layout, Painter, Pos2, Rect,
    ScrollArea, Ui, UiBuilder, epaint::Galley, pos2, scroll_area::State, vec2,
};

use crate::{
    localization::Key,
    presentation::{Action, FileKind, ProjectModel, ProjectRow, TreeItem, project_root_menu},
    theme::{Palette, metrics},
    workspace::{TreeId, TreeScrollRestore},
};

use super::{
    Studio,
    icons::{Icon, glyph},
    scroll::IslandScrollArea,
    widgets::{color, control_action, header_divider, interactive, text},
};

pub(super) mod clipboard;
pub(super) mod drag;
mod glyphs;
pub(super) mod menu;
mod plugins;
pub(super) use plugins::release_width as release_plugins_width;

/// Геометрия одной строки IDEA при обычной плотности. Модель передаёт только
/// глубину: видимый верхний узел соответствует глубине 1 в скрытом корне JTree.
struct RowGeometry {
    selection: Rect,
    disclosure: Rect,
    icon: Rect,
    label: Pos2,
}

impl RowGeometry {
    fn new(row: Rect, viewport: Rect, depth: usize, folder: bool, label_width: f32) -> Self {
        let control_left =
            row.left() + metrics::TREE_HORIZONTAL_INSET + depth as f32 * metrics::TREE_INDENT;
        let renderer_left = control_left + metrics::TREE_INDENT;
        let icon_left = renderer_left + metrics::TREE_RENDERER_PADDING;
        let middle = row.center().y;
        let label_left = icon_left
            + metrics::TREE_ICON_SIZE
            + metrics::TREE_ICON_TEXT_GAP
            + metrics::TREE_RENDERER_TEXT_BORDER;
        // DefaultTreeUI удерживает выделение относительно видимой области при
        // горизонтальном скролле, но позволяет ему покрывать длинное имя.
        let selection_left = (viewport.left() + metrics::TREE_HORIZONTAL_INSET).min(if folder {
            control_left
        } else {
            renderer_left
        });
        let renderer_right = label_left
            + label_width
            + metrics::TREE_RENDERER_PADDING
            + metrics::TREE_RENDERER_TEXT_BORDER;
        let selection_right = (viewport.right() - metrics::TREE_HORIZONTAL_INSET)
            .max(renderer_right + metrics::TREE_SELECTION_TEXT_OVERHANG);
        Self {
            selection: Rect::from_min_max(
                pos2(selection_left, row.top()),
                pos2(selection_right, row.bottom()),
            ),
            disclosure: Rect::from_min_size(
                pos2(control_left, row.top()),
                vec2(metrics::TREE_ICON_SIZE, row.height()),
            ),
            icon: Rect::from_min_size(
                pos2(icon_left, middle - metrics::TREE_ICON_SIZE / 2.),
                vec2(metrics::TREE_ICON_SIZE, metrics::TREE_ICON_SIZE),
            ),
            label: pos2(label_left, middle),
        }
    }

    fn width(depth: usize, text_width: f32) -> f32 {
        // SimpleColoredComponent: внутренний padding 2 и граница 1 с обеих сторон.
        metrics::TREE_HORIZONTAL_INSET * 2.
            + (depth as f32 + 1.) * metrics::TREE_INDENT
            + metrics::TREE_RENDERER_PADDING * 2.
            + metrics::TREE_ICON_SIZE
            + metrics::TREE_ICON_TEXT_GAP
            + metrics::TREE_RENDERER_TEXT_BORDER * 2.
            + text_width
    }
}

struct RowWidthKey {
    label: Arc<str>,
    depth: usize,
    bold: bool,
}

#[derive(Clone)]
struct TreeWidth {
    epoch: u64,
    scale: u32,
    rows: Arc<[RowWidthKey]>,
    width: f32,
}

impl TreeWidth {
    fn id() -> Id {
        Id::unique("project-tree-intrinsic-width")
    }

    fn measure(ui: &Ui, epoch: u64, rows: &[ProjectRow], color: Color32) -> f32 {
        let id = Self::id();
        let scale = ui.pixels_per_point().to_bits();
        let cached = ui.ctx().data(|data| data.get_temp::<Self>(id));
        if let Some(cached) = cached
            && cached.epoch == epoch
            && cached.scale == scale
            && cached.rows.len() == rows.len()
            && cached.rows.iter().zip(rows).all(|(key, row)| {
                Arc::ptr_eq(&key.label, &row.label)
                    && key.depth == row.depth
                    && key.bold == bold_label(row)
            })
        {
            return cached.width;
        }

        // Меряем раскрытое дерево, не только прорисованные строки. При
        // перетаскивании, прокрутке и выборе строки ширина переиспользуется.
        let mut width = 0_f32;
        let rows = rows
            .iter()
            .map(|row| {
                let bold = bold_label(row);
                let label = layout_label(ui.painter(), &row.label, bold, color);
                width = width.max(RowGeometry::width(row.depth, label.size().x));
                RowWidthKey {
                    label: row.label.clone(),
                    depth: row.depth,
                    bold,
                }
            })
            .collect();
        ui.ctx().data_mut(|data| {
            data.insert_temp(
                id,
                Self {
                    epoch,
                    scale,
                    rows,
                    width,
                },
            );
        });
        width
    }
}

/// Скрытая панель не пересчитывает ширину, поэтому освобождаем
/// старые Arc с именами строк при смене workspace независимо от видимости.
pub(super) fn clear_font_widths(context: &Context) {
    context.data_mut(|data| data.remove::<TreeWidth>(TreeWidth::id()));
    plugins::release_width(context, 0, false);
}

pub(super) fn release_tree_width(context: &Context, epoch: u64) {
    context.data_mut(|data| {
        let id = TreeWidth::id();
        if data
            .get_temp::<TreeWidth>(id)
            .is_some_and(|cached| cached.epoch != epoch)
        {
            data.remove::<TreeWidth>(id);
        }
    });
}

fn bold_label(row: &ProjectRow) -> bool {
    matches!(row.item, TreeItem::Folder { kind, .. } if kind.emphasized())
}

fn layout_label(painter: &Painter, label: &str, bold: bool, color: Color32) -> Arc<Galley> {
    // По IDEA модуль и Gradle source set выделяются жирным, остальные строки обычные.
    let family = if bold {
        FontFamily::Name("inter-reference-bold".into())
    } else {
        FontFamily::Proportional
    };
    painter.layout_no_wrap(
        label.to_owned(),
        FontId::new(metrics::BODY_SIZE, family),
        color,
    )
}

fn layout_version_suffix(
    painter: &Painter,
    version: Option<&str>,
    palette: &Palette,
) -> Option<Arc<Galley>> {
    version.map(|version| {
        layout_label(
            painter,
            &format!(" ({version})"),
            false,
            color(palette.muted),
        )
    })
}

/// Та же геометрия и цвета для реальных каталогов и строк без каталога.
fn paint_tree_label(
    painter: &Painter,
    at: Pos2,
    label: Arc<Galley>,
    suffix: Option<Arc<Galley>>,
    palette: &Palette,
) {
    if let Some(suffix) = suffix {
        painter.galley(
            at + vec2(label.size().x, -suffix.size().y / 2.),
            suffix,
            color(palette.muted),
        );
    }
    painter.galley(
        at - vec2(0., label.size().y / 2.),
        label,
        color(palette.primary),
    );
}

/// Статус подписки не добавляет строку над деревом: у обеих панелей
/// единая фиксированная зона, раскрытие и смещение viewport не меняются.
fn header_notice(
    ui: &mut Ui,
    header: Rect,
    hide: Rect,
    key: Option<crate::localization::Key>,
    studio: &Studio,
) -> Rect {
    let status = Rect::from_center_size(
        pos2(hide.left() - hide.width() / 2., header.center().y),
        hide.size(),
    );
    if let Some(key) = key {
        let description = studio.localization.text(key);
        let response = ui.interact(
            status,
            ui.make_persistent_id("tree-watch-status"),
            eframe::egui::Sense::hover(),
        );
        response.on_hover_text(description);
        text(
            &ui.painter().with_clip_rect(header),
            status.center(),
            Align2::CENTER_CENTER,
            "!",
            metrics::BODY_SIZE,
            studio.palette.warning,
        );
    }
    status
}

impl Studio {
    pub(super) fn project_panel(
        &self,
        ui: &mut Ui,
        rect: Rect,
        panel: &ProjectModel,
        actions: &mut Vec<Action>,
    ) {
        let header = rect.with_max_y(rect.top() + metrics::PANE_HEADER_HEIGHT);
        let painter = ui.painter().with_clip_rect(header);
        let title = self.localization.text(panel.title);
        text(
            &painter,
            header.left_center() + vec2(metrics::PROJECT_HEADER_LABEL_INSET, 0.),
            Align2::LEFT_CENTER,
            title,
            metrics::BODY_SIZE,
            self.palette.primary,
        );
        let hide = Rect::from_center_size(
            header.right_center()
                - vec2(
                    metrics::PROJECT_HEADER_TOOLBAR_INSET
                        + metrics::PROJECT_HEADER_BUTTON_SIZE / 2.,
                    0.,
                ),
            vec2(
                metrics::PROJECT_HEADER_BUTTON_SIZE,
                metrics::PROJECT_HEADER_BUTTON_SIZE,
            ),
        );
        let status = header_notice(ui, header, hide, panel.notice, self);
        let heading = interactive(
            ui,
            "project-header",
            header.with_max_x(status.left()),
            title,
        );
        if heading.double_clicked() {
            actions.push(panel.maximize_action);
        } else if heading.clicked() {
            actions.push(panel.focus_action);
        }
        actions.extend(control_action(
            ui,
            "hide-project",
            hide,
            panel.hide,
            self.localization,
            self.palette,
            metrics::TREE_ICON_SIZE,
        ));
        header_divider(ui, header.intersect(rect), self.palette);
        // Insets относятся к самому дереву, а не к острову или viewport.
        let body = rect.with_min_y(header.bottom());
        if panel.loading {
            drag::cancel(ui.ctx());
            text(
                &ui.painter().with_clip_rect(body),
                body.center(),
                Align2::CENTER_CENTER,
                self.localization.text(Key::ProjectTreeLoading),
                metrics::BODY_SIZE,
                self.palette.muted,
            );
            return;
        }

        // Состояние прокрутки принадлежит UI. Сравнение только с последней отрисованной
        // строкой позволяет прокрутить к новому выделению, не мешая обычному скроллу.
        if let Some((path, controls)) = &panel.repair {
            drag::cancel(ui.ctx());
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(body.shrink(8.))
                    .layout(Layout::top_down(Align::Min)),
            );
            child.set_clip_rect(ui.clip_rect().intersect(body));
            child.set_max_width(body.width().max(16.) - 16.);
            if let Some(key) = controls.health {
                child.label(self.localization.text(key));
            }
            child.weak(path);
            child.add_enabled_ui(controls.enabled, |ui| {
                self.root_repair_buttons(ui, *controls, actions)
            });
            return;
        }
        let enabled = ui.is_enabled();
        let selection = panel.rows.iter().find(|row| row.selected).map(|row| row.id);
        let scroll_to = if enabled {
            ui.ctx().data_mut(|data| {
                let id = Id::unique(("project-last-rendered-selection", panel.epoch, panel.root));
                let previous = data.get_temp::<Option<TreeId>>(id).flatten();
                data.insert_temp(id, selection);
                match panel.restore_scroll {
                    Some(TreeScrollRestore::Session) => None,
                    // При обычной смене сборки выделения нет. Если оно есть,
                    // переход по поиску явно запросил показ нового файла.
                    Some(TreeScrollRestore::RootSwitch) => selection,
                    None if previous != selection => selection,
                    None => None,
                }
            })
        } else {
            None
        };
        // Модальное окно добавляет свой родительский Ui. Относительный id
        // ScrollArea при этом изменился бы, а дерево прыгнуло бы к нулю.
        let normal_scope = Id::unique(("project-tree", panel.epoch, panel.root));
        let normal_id = normal_scope.with(IdSalt::new("tree-viewport"));
        let scope = if enabled {
            if panel.restore_scroll.is_some() {
                // Возврат к сборке не возобновляет старую инерцию/анимацию.
                ui.ctx().data_mut(|data| data.remove::<State>(normal_id));
            }
            normal_scope
        } else {
            normal_scope.with("frozen")
        };
        let mut child = ui.new_child(
            UiBuilder::new()
                .scope_id(scope)
                .max_rect(body)
                .layout(Layout::top_down(Align::Min)),
        );
        child.set_clip_rect(ui.clip_rect().intersect(body));
        let mut scroll = ScrollArea::both()
            .id_salt("tree-viewport")
            .auto_shrink([false, false])
            .min_scrolled_height(body.height().clamp(0., 64.));
        // Копируем только точное смещение активного viewport: перенос состояния
        // целиком принёс бы в заблокированный фон кинетическую скорость и анимацию.
        // ScrollArea сначала создаёт IdSalt, затем использует его в make_persistent_id.
        let saved_offset = || panel.scroll.map(|[x, y]| vec2(x as f32, y as f32));
        let offset = if panel.restore_scroll.is_some() {
            saved_offset()
        } else if !enabled {
            State::load(ui.ctx(), normal_id)
                .map(|state| state.clamped_offset())
                .or_else(saved_offset)
        } else {
            None
        };
        let drag_scroll = if enabled {
            drag::scroll_delta(ui.ctx(), body)
        } else {
            0.
        };
        if drag_scroll != 0.
            && let Some(state) = State::load(ui.ctx(), normal_id)
        {
            scroll =
                scroll.vertical_scroll_offset((state.clamped_offset().y + drag_scroll).max(0.));
        }
        let height = metrics::TREE_ROW_HEIGHT;
        let padding = metrics::TREE_VERTICAL_INSET;
        let bottom_inset = super::scroll::tree_bottom_inset(body.height(), height);
        let content_height = panel.rows.len() as f32 * height + padding + bottom_inset;
        if let Some(mut offset) = offset {
            offset.y = offset.y.min((content_height - body.height()).max(0.));
            scroll = scroll.scroll_offset(offset);
        }
        let content_width =
            TreeWidth::measure(ui, panel.epoch, &panel.rows, color(self.palette.primary));
        let mut drop_view = panel.root.filter(|_| enabled).map(|root| {
            super::file_drop::DropView::new(panel.epoch, root, panel.root_revision, body)
        });
        let wants_drag_rows = enabled && panel.root.is_some() && drag::wants_rows(ui.ctx());
        let mut drag_rows = Vec::new();
        let output = scroll.show_island_viewport(&mut child, |ui, viewport| {
            let origin = ui.max_rect().top();
            // Округление viewport до физпикселей не должно добавлять ложное
            // переполнение: ScrollArea сравнивает ширину с исходным размером.
            ui.set_min_width(content_width);
            ui.set_height(content_height);
            // При навигации с клавиатуры новый выбор может быть за пределами
            // видимой области; прокручиваем к нему без построения всех строк.
            if let Some(selected) = scroll_to
                && let Some(index) = panel.rows.iter().position(|row| row.id == selected)
            {
                let top = origin + padding + index as f32 * height;
                let clip = ui.clip_rect();
                // При наличии плавающей горизонтальной полосы оставляем
                // последнему выбранному ряду свободное место перед ней.
                let clearance = if content_width > body.width() + 0.5 {
                    f32::from(metrics::PANEL_BOTTOM_INSET).min(bottom_inset)
                } else {
                    0.
                };
                ui.scroll_to_rect(
                    Rect::from_min_size(
                        pos2(clip.left(), top),
                        vec2(clip.width(), height + clearance),
                    ),
                    None,
                );
            }
            // Если дерево стало короче, старый Y ещё не ограничен ScrollArea.
            // Берём последние доступные строки уже в этом кадре.
            let visible_top = viewport
                .min
                .y
                .min((content_height - viewport.height()).max(0.));
            let visible_bottom = visible_top + viewport.height();
            let first = ((visible_top - padding).max(0.) / height).floor() as usize;
            let end = (((visible_bottom - padding).max(0.) / height).ceil() as usize + 1)
                .min(panel.rows.len());
            let first = first.min(end);
            let top = origin + padding + first as f32 * height;
            let rect = ui
                .max_rect()
                .with_min_y(top)
                .with_max_y(origin + padding + end as f32 * height);
            ui.scope_builder(eframe::egui::UiBuilder::new().max_rect(rect), |ui| {
                for row in &panel.rows[first..end] {
                    let (_, row_bounds, owns_press) =
                        self.tree_row(ui, body, row, panel.active, (None, true), actions);
                    if wants_drag_rows {
                        let bounds = row_bounds.intersect(ui.clip_rect()).intersect(body);
                        if bounds.is_positive() {
                            drag_rows.push(drag::HitRow {
                                row,
                                rect: bounds,
                                owns_press,
                            });
                        }
                    }
                    if let Some(view) = &mut drop_view {
                        let folder = match row.id {
                            TreeId::Folder(folder) => Some(folder),
                            TreeId::File(_) => row.parent,
                        };
                        view.row(row_bounds, folder);
                    }
                }
            });
        });
        let mut viewport = output.inner_rect.intersect(body).intersect(ui.clip_rect());
        // Floating bars рисуются поверх content_rect. Их полоса не является
        // ни строкой файла, ни свободным местом для переноса в корень.
        let scrollbar_strip = metrics::SCROLLBAR_WIDTH + metrics::SCROLLBAR_EDGE_INSET + 1.;
        if output.content_size.y > output.inner_rect.height() + 0.5 {
            viewport.max.x = (viewport.max.x - scrollbar_strip).max(viewport.min.x);
        }
        if output.content_size.x > output.inner_rect.width() + 0.5 {
            viewport.max.y = (viewport.max.y - scrollbar_strip).max(viewport.min.y);
        }
        let mut move_actions = Vec::new();
        let visual = drag::frame(
            ui.ctx(),
            &self.presentation,
            viewport,
            &drag_rows,
            ui.layer_id(),
            enabled && panel.root.is_some(),
            &mut move_actions,
        );
        if drag::captured(ui.ctx()) {
            actions.clear();
            actions.append(&mut move_actions);
            super::file_drop::DropView::clear(ui.ctx());
        }
        if let Some(visual) = visual {
            use eframe::egui::{CursorIcon, LayerId, Order, Stroke, StrokeKind};
            if let Some(destination) = visual.destination {
                ui.painter().with_clip_rect(viewport).rect_stroke(
                    destination.shrink(1.),
                    metrics::TREE_SELECTION_RADIUS,
                    Stroke::new(1.5, color(self.palette.tab_border)),
                    StrokeKind::Inside,
                );
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            } else {
                ui.ctx().set_cursor_icon(CursorIcon::NotAllowed);
            }
            let painter = ui
                .ctx()
                .layer_painter(LayerId::new(Order::Tooltip, Id::unique("tree-drag-ghost")));
            let galley = layout_label(&painter, &visual.label, false, color(self.palette.primary));
            let bounds = Rect::from_min_size(
                visual.position + vec2(14., 12.),
                galley.size() + vec2(16., 8.),
            );
            painter.rect_filled(
                bounds,
                metrics::TREE_SELECTION_RADIUS,
                color(self.palette.popup),
            );
            painter.rect_stroke(
                bounds,
                metrics::TREE_SELECTION_RADIUS,
                Stroke::new(1., color(self.palette.outline)),
                StrokeKind::Inside,
            );
            painter.galley(
                bounds.min + vec2(8., 4.),
                galley,
                color(self.palette.primary),
            );
        }
        let drag_scroll_next = drag::scroll_delta(ui.ctx(), viewport);
        if drag_scroll_next != 0. && drag::captured(ui.ctx()) {
            let offset = output.state.clamped_offset().y;
            if (drag_scroll_next < 0. && offset > 0.)
                || (drag_scroll_next > 0.
                    && offset < (output.content_size.y - output.inner_rect.height()).max(0.))
            {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(16));
            }
        }
        if enabled
            && !drag::captured(ui.ctx())
            && let Some(entries) = project_root_menu(&self.presentation)
        {
            let content_end = output.inner_rect.top() + padding + panel.rows.len() as f32 * height
                - output.state.clamped_offset().y;
            let blank = viewport.with_min_y(content_end.max(viewport.top()));
            if blank.is_positive() {
                let response = ui.interact(
                    blank,
                    ui.make_persistent_id(("project-root-blank", panel.epoch, panel.root)),
                    eframe::egui::Sense::click(),
                );
                if response.clicked() || response.secondary_clicked() {
                    actions.push(Action::SelectTreeRoot);
                }
                self.project_blank_menu(&response, entries, actions);
            }
        }
        if let Some(view) = drop_view.filter(|_| !drag::captured(ui.ctx())) {
            view.show(ui.ctx());
            if self.file_drop_position.is_some_and(|position| {
                body.contains(position) && !eframe::egui::Popup::is_any_open(ui.ctx())
            }) {
                ui.painter().rect_stroke(
                    body,
                    metrics::TREE_SELECTION_RADIUS,
                    eframe::egui::Stroke::new(1., color(self.palette.selection)),
                    eframe::egui::StrokeKind::Inside,
                );
            }
        }
        let offset = super::scroll_offset(output.state.clamped_offset());
        if enabled
            && let Some(root) = panel.root
            && (panel.restore_scroll.is_some() || panel.scroll != Some(offset))
        {
            // Toolbar уже мог добавить SelectRoot в том же кадре. Сохраняем
            // смещение ещё видимой сборки до применения смены корня.
            actions.insert(0, Action::SetTreeScroll(root, offset[0], offset[1]));
        }
    }

    fn tree_row(
        &self,
        ui: &mut Ui,
        viewport: Rect,
        model: &ProjectRow,
        active: bool,
        (version, file_drop): (Option<&str>, bool),
        actions: &mut Vec<Action>,
    ) -> (bool, Rect, bool) {
        let label = model.label.as_ref();
        let galley = layout_label(
            ui.painter(),
            label,
            bold_label(model),
            color(self.palette.primary),
        );
        let suffix = layout_version_suffix(ui.painter(), version, self.palette);
        let label_width = galley.size().x + suffix.as_ref().map_or(0., |galley| galley.size().x);
        let (_, row) = ui.allocate_space(vec2(0., metrics::TREE_ROW_HEIGHT));
        // Пустая часть строки остаётся кликабельной, но не расширяет контент.
        let right = viewport
            .right()
            .max(row.left() + RowGeometry::width(model.depth, label_width));
        let row = row.with_max_x(right);
        let geometry = RowGeometry::new(
            row,
            viewport,
            model.depth,
            model.disclosure_action.is_some(),
            label_width,
        );
        let disclosure =
            model
                .disclosure_action
                .zip(model.disclosure_label())
                .map(|(action, label)| {
                    let rect = geometry.disclosure;
                    (
                        action,
                        rect,
                        interactive(
                            ui,
                            ("tree-disclosure", model.id),
                            rect,
                            self.localization.text(label),
                        ),
                    )
                });
        // Нажатие стрелки и нажатие строки — непересекающиеся области ввода.
        let select_rect = disclosure
            .as_ref()
            .map_or(row, |(_, rect, _)| row.with_min_x(rect.right()));
        let response =
            if matches!(model.id, TreeId::File(_)) && cfg!(any(target_os = "linux", windows)) {
                use eframe::egui::{CursorIcon, Role, Sense, WidgetInfo};
                let response = ui.interact(
                    select_rect,
                    ui.make_persistent_id(("tree-row", model.id)),
                    Sense::click_and_drag(),
                );
                response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
                response.on_hover_cursor(CursorIcon::PointingHand)
            } else {
                interactive(ui, ("tree-row", model.id), select_rect, label)
            };
        let hovered =
            response.hovered() || disclosure.as_ref().is_some_and(|(_, _, r)| r.hovered());
        let drop_hovered = file_drop
            && ui.is_enabled()
            && self.file_drop_position.is_some_and(|position| {
                row.intersect(viewport).contains(position)
                    && !eframe::egui::Popup::is_any_open(ui.ctx())
            });
        if model.selected || hovered || drop_hovered {
            ui.painter().rect_filled(
                geometry.selection,
                metrics::TREE_SELECTION_RADIUS,
                color(if model.selected {
                    if active {
                        self.palette.selection
                    } else {
                        self.palette.inactive_selection
                    }
                } else if drop_hovered {
                    self.palette.selection
                } else {
                    self.palette.row_hover
                }),
            );
        }
        let painter = ui.painter();
        if let TreeItem::Folder { expanded, .. } = model.item
            && model.disclosure_action.is_some()
        {
            glyphs::disclosure(
                painter,
                geometry.disclosure.center(),
                expanded,
                self.palette,
            );
        }
        glyphs::tree_icon(painter, model.item, geometry.icon, self.palette);
        paint_tree_label(painter, geometry.label, galley, suffix, self.palette);
        if let Some((action, _, response)) = disclosure
            && response.clicked()
        {
            actions.push(action);
        } else if response.double_clicked() {
            actions.push(model.activate_action);
        } else if response.clicked() || response.secondary_clicked() {
            actions.push(model.select_action);
        }
        if !ui.is_enabled()
            || !ui.ctx().input(|input| input.focused)
            || (!model.has_context_menu() && !self.presentation.file_tree_enabled())
            || drag::captured(ui.ctx())
        {
            return (hovered, row, response.is_pointer_button_down_on());
        }
        self.project_context_menu(&response, model, actions);
        (hovered, row, response.is_pointer_button_down_on())
    }
}

pub(super) fn file_icon(
    painter: &eframe::egui::Painter,
    kind: FileKind,
    position: eframe::egui::Pos2,
    palette: &Palette,
) {
    let (icon, rgb) = match kind {
        #[cfg(test)]
        FileKind::KotlinClass => (Icon::File, palette.language),
        FileKind::Yaml | FileKind::Properties | FileKind::Configuration => {
            (Icon::File, palette.warning)
        }
        #[cfg(test)]
        FileKind::BuildScript => (Icon::Package, palette.success),
        FileKind::Markdown | FileKind::Text => (Icon::File, palette.muted),
        FileKind::Image => (Icon::Image, palette.muted),
        FileKind::Nbt | FileKind::Other => (Icon::Package, palette.muted),
    };
    glyph(painter, icon, position, 16., rgb);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;

    #[test]
    fn tree_width_retains_current_workspace_but_releases_previous_labels() {
        let context = Context::default();
        let label: Arc<str> = "old-folder/config.yml".into();
        let weak = Arc::downgrade(&label);
        context.data_mut(|data| {
            data.insert_temp(
                TreeWidth::id(),
                TreeWidth {
                    epoch: 7,
                    scale: 1_f32.to_bits(),
                    rows: Arc::from([RowWidthKey {
                        label,
                        depth: 2,
                        bold: false,
                    }]),
                    width: 240.,
                },
            );
        });

        release_tree_width(&context, 7);
        assert!(weak.upgrade().is_some());
        assert_eq!(
            context.data(|data| data.get_temp::<TreeWidth>(TreeWidth::id()).unwrap().width),
            240.
        );

        release_tree_width(&context, 8);
        assert!(context.data(|data| data.get_temp::<TreeWidth>(TreeWidth::id()).is_none()));
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn modal_tree_copies_both_axes_without_consuming_selection_or_restore() {
        use crate::{localization::Localization, workspace::FileId};
        use eframe::egui::{Context, RawInput};

        let context = Context::default();
        let studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let mut panel = studio.presentation.model().project.unwrap();
        panel.epoch = 42;
        panel.rows = (0..220)
            .map(|id| ProjectRow {
                id: TreeId::File(FileId::Live(id)),
                label: format!("{id:03}-{}", "long-file-name-".repeat(10)).into(),
                depth: 0,
                item: TreeItem::File(FileKind::Text),
                selected: false,
                parent: None,
                select_action: Action::Unavailable,
                activate_action: Action::Unavailable,
                disclosure_action: None,
            })
            .collect();
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(300., 400.));
        let frame = |panel: &ProjectModel, disabled: bool| {
            let mut actions = Vec::new();
            context
                .run_headless_ui(
                    RawInput {
                        screen_rect: Some(rect),
                        ..Default::default()
                    },
                    |ui| {
                        if disabled {
                            ui.scope_builder(UiBuilder::new().disabled(), |ui| {
                                studio.project_panel(ui, rect, panel, &mut actions)
                            });
                        } else {
                            studio.project_panel(ui, rect, panel, &mut actions);
                        }
                    },
                )
                .drop_without_applying_deltas();
            actions
        };
        let normal_scope = Id::unique(("project-tree", panel.epoch, panel.root));
        let scroll_salt = IdSalt::new("tree-viewport");
        let normal_id = normal_scope.with(scroll_salt);
        let frozen_id = normal_scope.with("frozen").with(scroll_salt);
        let history = Id::unique(("project-last-rendered-selection", panel.epoch, panel.root));
        panel.scroll = Some([37, 1200]);
        panel.restore_scroll = Some(TreeScrollRestore::Session);
        // Восстановление могло ещё не завершиться, когда открылась модалка.
        assert!(frame(&panel, true).is_empty());
        assert!(State::load(&context, normal_id).is_none());
        assert_eq!(
            State::load(&context, frozen_id).unwrap().clamped_offset(),
            vec2(37., 1200.)
        );
        frame(&panel, false);
        let before = State::load(&context, normal_id).unwrap().clamped_offset();
        assert_eq!(before, vec2(37., 1200.));
        panel.restore_scroll = None;
        panel.scroll = Some([0, 0]); // Снимок UI имеет приоритет над моделью.
        panel.rows[180].selected = true;
        assert!(frame(&panel, true).is_empty());
        assert_eq!(
            State::load(&context, frozen_id).unwrap().clamped_offset(),
            before
        );
        assert_eq!(
            State::load(&context, normal_id).unwrap().clamped_offset(),
            before
        );
        assert_eq!(
            context.data_mut(|data| data.get_temp::<Option<TreeId>>(history)),
            Some(None)
        );
        frame(&panel, false);
        assert_eq!(
            context.data_mut(|data| data.get_temp::<Option<TreeId>>(history)),
            Some(Some(panel.rows[180].id))
        );
    }

    #[test]
    fn tree_restore_changes_both_axes_without_losing_the_outgoing_frame() {
        use crate::{localization::Localization, workspace::FileId};
        use eframe::egui::{Context, RawInput, style::ScrollAnimation};

        let context = Context::default();
        let studio = Studio::demo(&context, Localization::russian(), false, false, false);
        context.global_style_mut(|style| style.scroll_animation = ScrollAnimation::none());
        let mut panel = studio.presentation.model().project.unwrap();
        let game = serde_json::from_value(serde_json::json!(1)).unwrap();
        let proxy = serde_json::from_value(serde_json::json!(2)).unwrap();
        panel.epoch = 44;
        panel.rows = (0..220)
            .map(|id| ProjectRow {
                id: TreeId::File(FileId::Live(id)),
                label: format!("{id:03}-{}", "long-file-name-".repeat(10)).into(),
                depth: 0,
                item: TreeItem::File(FileKind::Text),
                selected: false,
                parent: None,
                select_action: Action::Unavailable,
                activate_action: Action::Unavailable,
                disclosure_action: None,
            })
            .collect();
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(300., 400.));
        let frame = |panel: &ProjectModel, mut actions: Vec<Action>| {
            context
                .run_headless_ui(
                    RawInput {
                        screen_rect: Some(rect),
                        ..Default::default()
                    },
                    |ui| studio.project_panel(ui, rect, panel, &mut actions),
                )
                .drop_without_applying_deltas();
            actions
        };
        let offset = |root| {
            let id = Id::unique(("project-tree", panel.epoch, Some(root)))
                .with(IdSalt::new("tree-viewport"));
            State::load(&context, id).unwrap().clamped_offset()
        };

        panel.root = Some(game);
        panel.scroll = Some([37, 1200]);
        panel.restore_scroll = Some(TreeScrollRestore::Session);
        panel.rows[180].selected = true;
        // Выделение из сессии не перебивает восстановленное смещение.
        let actions = frame(&panel, vec![Action::SelectRoot(proxy)]);
        assert_eq!(offset(game), vec2(37., 1200.));
        assert_eq!(
            actions,
            [
                Action::SetTreeScroll(game, 37, 1200),
                Action::SelectRoot(proxy)
            ]
        );

        panel.root = Some(proxy);
        panel.scroll = Some([72, 650]);
        panel.restore_scroll = Some(TreeScrollRestore::RootSwitch);
        panel.rows[180].selected = false;
        assert_eq!(
            frame(&panel, vec![]),
            [Action::SetTreeScroll(proxy, 72, 650)]
        );
        assert_eq!(offset(proxy), vec2(72., 650.));
        assert_eq!(offset(game), vec2(37., 1200.));

        // Явный переход к файлу в другом корне, например из поиска,
        // важнее сохранённого вертикального смещения.
        panel.root = Some(game);
        panel.scroll = Some([37, 1200]);
        panel.rows[180].selected = true;
        frame(&panel, vec![]);
        // egui применяет рассчитанную цель в следующем кадре.
        panel.restore_scroll = None;
        frame(&panel, vec![]);
        assert!(offset(game).y > 3500.);
        assert_eq!(offset(proxy), vec2(72., 650.));

        // Если дерево стало короче, Y ограничивается, а длинные строки
        // всё ещё позволяют восстановить прежнее горизонтальное смещение.
        panel.root = Some(proxy);
        panel.scroll = Some([72, 650]);
        panel.restore_scroll = Some(TreeScrollRestore::RootSwitch);
        let mut tail = panel.rows.split_off(3);
        assert_eq!(frame(&panel, vec![]), [Action::SetTreeScroll(proxy, 72, 0)]);
        assert_eq!(offset(proxy), vec2(72., 0.));

        // Если строки стали короче, ограничивается только X.
        panel.rows.append(&mut tail);
        for row in &mut panel.rows {
            row.label = "short.yml".into();
            row.selected = false;
        }
        assert_eq!(
            frame(&panel, vec![]),
            [Action::SetTreeScroll(proxy, 0, 650)]
        );
        assert_eq!(offset(proxy), vec2(0., 650.));
    }

    #[test]
    fn resizing_tree_does_not_invent_or_drop_horizontal_overflow() {
        use crate::{
            localization::Localization,
            presentation::{PanelId, Presentation},
            ui::layout::WorkbenchLayout,
            workspace::FileId,
        };
        use eframe::egui::{Color32, Context, Event, Modifiers, PointerButton, RawInput, Shape};

        for overflow in [false, true] {
            let context = Context::default();
            let studio = Studio::demo(&context, Localization::russian(), false, false, false);
            let mut state = Presentation::default();
            state.dispatch(Action::ResizePanel(PanelId::Project, 220));
            let mut panel = studio.presentation.model().project.unwrap();
            panel.epoch = 46;
            panel.root = Some(serde_json::from_value(serde_json::json!(1)).unwrap());
            panel.rows = (0..100)
                .map(|id| ProjectRow {
                    id: TreeId::File(FileId::Live(id)),
                    label: if overflow && id == 99 {
                        "long-file-name-".repeat(10).into()
                    } else {
                        "short.yml".into()
                    },
                    depth: 0,
                    item: TreeItem::File(FileKind::Text),
                    selected: false,
                    parent: None,
                    select_action: Action::Unavailable,
                    activate_action: Action::Unavailable,
                    disclosure_action: None,
                })
                .collect();
            panel.scroll = Some([if overflow { 37 } else { 0 }, 0]);
            panel.restore_scroll = Some(TreeScrollRestore::Session);
            let state_id = Id::unique(("project-tree", panel.epoch, panel.root))
                .with(IdSalt::new("tree-viewport"));
            let window = Rect::from_min_size(
                Pos2::ZERO,
                vec2(
                    1100. + 2. * (metrics::RAIL_WIDTH + metrics::ISLAND_INSET),
                    600.,
                ),
            );
            let initial = WorkbenchLayout::new(window, &state.model())
                .project
                .unwrap();
            let start = initial.right_center() + vec2(metrics::ISLAND_GAP / 2., 0.);
            let [r, g, b, a] = studio.palette.scroll_thumb.to_be_bytes();
            let scrollbar_fill = Color32::from_rgba_unmultiplied(r, g, b, a);
            let mut time = 0.;
            let mut frame = |state: &mut Presentation, panel: &ProjectModel, events| {
                let mut actions = Vec::new();
                let mut input = RawInput {
                    screen_rect: Some(window),
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                input
                    .viewports
                    .get_mut(&input.viewport_id)
                    .unwrap()
                    .native_pixels_per_point = Some(1.25);
                time += 0.25;
                let layout = WorkbenchLayout::new(window, &state.model());
                let rect = layout.project.unwrap();
                let out = context.run_headless_ui(input, |ui| {
                    studio.project_panel(ui, rect, panel, &mut actions);
                    studio.panel_dividers(ui, &layout, &mut actions);
                });
                for action in actions {
                    if matches!(action, Action::ResizePanel(..)) {
                        state.dispatch(action);
                    }
                }
                let bar = out.shapes.iter().any(|entry| {
                    matches!(&entry.shape, Shape::Rect(shape)
                        if shape.fill == scrollbar_fill && shape.rect.width() > shape.rect.height())
                });
                out.drop_without_applying_deltas();
                (rect.width(), bar)
            };
            frame(&mut state, &panel, vec![]);
            panel.restore_scroll = None;
            frame(&mut state, &panel, vec![Event::PointerMoved(start)]);
            frame(
                &mut state,
                &panel,
                vec![Event::PointerButton {
                    pos: start,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                }],
            );
            for dx in 1..=16 {
                let (width, bar) = frame(
                    &mut state,
                    &panel,
                    vec![Event::PointerMoved(start + vec2(dx as f32, 0.))],
                );
                assert_eq!(
                    bar, overflow,
                    "overflow={overflow}, width={width}, drag={dx}"
                );
                assert_eq!(
                    State::load(&context, state_id).unwrap().clamped_offset().x,
                    if overflow { 37. } else { 0. },
                );
            }
            assert!(
                WorkbenchLayout::new(window, &state.model())
                    .project
                    .unwrap()
                    .width()
                    > initial.width() + 10.
            );
            if overflow {
                // Сворачивание ветви убирает из проекции единственное длинное имя.
                panel.rows.pop();
                frame(
                    &mut state,
                    &panel,
                    vec![Event::PointerButton {
                        pos: start + vec2(16., 0.),
                        button: PointerButton::Primary,
                        pressed: false,
                        modifiers: Modifiers::NONE,
                    }],
                );
                assert!(!frame(&mut state, &panel, vec![]).1);
                assert_eq!(
                    State::load(&context, state_id).unwrap().clamped_offset().x,
                    0.
                );
            }
        }
    }

    #[test]
    fn normal_tree_geometry_matches_reference_at_each_depth() {
        let row = Rect::from_min_size(pos2(0., 4.), vec2(340., metrics::TREE_ROW_HEIGHT));
        for depth in 0..6 {
            let geometry = RowGeometry::new(row, row, depth, true, 100.);
            let step = depth as f32 * 19.;
            assert_eq!(
                geometry.selection,
                Rect::from_min_max(pos2(12., 4.), pos2(328., 28.))
            );
            assert_eq!(geometry.disclosure.left(), 12. + step);
            assert_eq!(geometry.disclosure.center(), pos2(20. + step, 16.));
            assert_eq!(
                geometry.icon,
                Rect::from_min_size(pos2(33. + step, 8.), vec2(16., 16.))
            );
            assert_eq!(geometry.label, pos2(52. + step, 16.));
            assert!(geometry.disclosure.right() < geometry.icon.left());
            let text_width = 100.;
            let minimum = RowGeometry::width(depth, text_width);
            assert_eq!(minimum, geometry.label.x + text_width + 3. + 12.);
        }
    }

    #[test]
    fn row_content_does_not_change_with_selection_or_scroll_translation() {
        let row = Rect::from_min_size(pos2(0., 0.), vec2(280., metrics::TREE_ROW_HEIGHT));
        let offset = vec2(-25., -12.);
        let original = RowGeometry::new(row, row, 3, true, 100.);
        let moved = RowGeometry::new(row.translate(offset), row, 3, true, 100.);
        // X выделения привязан к viewport, Y и содержимое — к самой строке.
        assert_eq!(
            moved.selection,
            original.selection.translate(vec2(0., offset.y))
        );
        assert_eq!(moved.disclosure, original.disclosure.translate(offset));
        assert_eq!(moved.icon, original.icon.translate(offset));
        assert_eq!(moved.label, original.label + offset);
    }

    #[test]
    fn long_label_highlight_reaches_renderer_and_preserves_leaf_alignment() {
        let row = Rect::from_min_size(pos2(0., 0.), vec2(280., metrics::TREE_ROW_HEIGHT));
        let folder = RowGeometry::new(row, row, 5, true, 170.);
        let file = RowGeometry::new(row, row, 5, false, 170.);
        assert_eq!(folder.icon, file.icon);
        assert_eq!(folder.label, file.label);
        assert_eq!(file.selection.right(), file.label.x + 170. + 3. + 4.);
        assert_eq!(file.selection.left(), 12.);
    }
}
