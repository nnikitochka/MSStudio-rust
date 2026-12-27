use std::sync::Arc;

use eframe::egui::{
    Align, Align2, Color32, Context, FontFamily, FontId, Id, IdSalt, Layout, Painter, Pos2, Rect,
    ScrollArea, Stroke, StrokeKind, Ui, UiBuilder, epaint::Galley, pos2, scroll_area::State, vec2,
};

use crate::{
    localization::Key,
    presentation::{Action, FileKind, ProjectModel, ProjectRow, TreeItem},
    theme::{Palette, metrics},
    workspace::{TreeId, TreePanel, TreeScrollRestore},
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
pub(super) mod interaction;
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
        let selection = panel.rows.iter().find(|row| row.lead).map(|row| row.id);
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
        let mut interaction = interaction::TreeInteraction::new(
            TreePanel::Files,
            panel.root,
            panel.root_revision,
            panel.epoch,
            Some(None),
        );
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
                    let (_, row_bounds, owns_press) = self.tree_row(
                        ui,
                        body,
                        row,
                        panel.active,
                        (None, interaction.scope()),
                        actions,
                    );
                    interaction.row(row, row_bounds.intersect(ui.clip_rect()), owns_press);
                }
            });
        });
        interaction.finish(
            self,
            ui,
            body,
            &output,
            padding + panel.rows.len() as f32 * height,
            actions,
        );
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
        (version, scope): (
            Option<&str>,
            Option<(
                crate::workspace::TreePanel,
                msstudio::projects::ServerRootId,
                u64,
            )>,
        ),
        actions: &mut Vec<Action>,
    ) -> (bool, Rect, bool) {
        let label = model.label.as_ref();
        let label_color = if self.presentation.tree_cut_mark(model.id) {
            self.palette.tree_cut
        } else {
            self.palette.primary
        };
        let galley = layout_label(ui.painter(), label, bold_label(model), color(label_color));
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
        let response = if cfg!(any(target_os = "linux", windows)) {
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
        if model.selected || hovered {
            ui.painter().rect_filled(
                geometry.selection,
                metrics::TREE_SELECTION_RADIUS,
                color(if model.selected {
                    if active {
                        self.palette.selection
                    } else {
                        self.palette.inactive_selection
                    }
                } else {
                    self.palette.row_hover
                }),
            );
        }
        if model.lead
            && active
            && model.selected
            && cfg!(any(target_os = "linux", windows))
            && scope.is_some_and(|(panel, _, _)| {
                self.presentation.tree_selection_group(panel, model.id)
            })
        {
            ui.painter().rect_stroke(
                geometry.selection.shrink(0.5),
                metrics::TREE_SELECTION_RADIUS,
                Stroke::new(1., color(self.palette.outline)),
                StrokeKind::Inside,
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
        } else {
            use crate::workspace::TreeSelectionMode;
            let modifiers = ui.input(|input| {
                input
                    .raw
                    .events
                    .iter()
                    .rev()
                    .find_map(|event| match event {
                        eframe::egui::Event::PointerButton {
                            pos,
                            pressed: false,
                            modifiers,
                            ..
                        } if select_rect.contains(*pos) => Some(*modifiers),
                        _ => None,
                    })
                    .unwrap_or(input.modifiers)
            });
            let mode = if response.secondary_clicked() {
                TreeSelectionMode::Context
            } else if modifiers.command && modifiers.shift {
                TreeSelectionMode::Extend
            } else if modifiers.shift {
                TreeSelectionMode::Range
            } else if modifiers.command {
                TreeSelectionMode::Toggle
            } else {
                TreeSelectionMode::Replace
            };
            if response.double_clicked() && mode == TreeSelectionMode::Replace {
                actions.push(model.activate_action);
            } else if response.clicked() || response.secondary_clicked() {
                actions.push(scope.map_or(model.select_action, |(panel, root, epoch)| {
                    Action::SelectTreeMember(panel, root, epoch, model.id, mode)
                }));
            }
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
        _ => (Icon::Package, palette.muted),
    };
    glyph(painter, icon, position, 16., rgb);
}

#[cfg(test)]
mod tests;
