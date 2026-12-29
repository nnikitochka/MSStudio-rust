use eframe::egui::{CursorIcon, Id, PointerButton, Rect, Response, Sense, Ui, Vec2, pos2, vec2};
use msstudio::session::MAX_SIDE_WIDTH;

use crate::{
    presentation::{Action, PanelId, WorkbenchModel},
    theme::metrics,
};

use super::Studio;

/// Геометрия и обработка divider принадлежат только egui-представлению.
/// Боковые панели сохраняют предпочтительную логическую ширину,
/// нижняя — долю высоты. Фактическое сжатие остаётся в представлении.
pub(super) struct WorkbenchLayout {
    pub window: Rect,
    pub toolbar: Rect,
    pub left_rail: Rect,
    pub right_rail: Rect,
    pub project: Option<Rect>,
    pub configuration: Option<Rect>,
    pub resources: Option<Rect>,
    pub logs: Option<Rect>,
    pub notifications: Option<Rect>,
    pub editor: Rect,
    pub terminal: Option<Rect>,
    pub colors: Option<Rect>,
    pub server: Option<Rect>,
    pub problems: Option<Rect>,
    pub status: Rect,
    dividers: Vec<PanelDivider>,
}

#[derive(Clone, Copy)]
struct PanelDivider {
    panel: PanelId,
    hit: Rect,
    current_size: f32,
    total_size: f32,
    max_size: f32,
}

impl PanelDivider {
    fn new(panel: PanelId, gap: Rect, current_size: f32, total_size: f32, max_size: f32) -> Self {
        let size = if panel.is_bottom() {
            vec2(gap.width(), metrics::SPLITTER_MOUSE_ZONE)
        } else {
            vec2(metrics::SPLITTER_MOUSE_ZONE, gap.height())
        };
        let hit = Rect::from_center_size(gap.center(), size);
        Self {
            panel,
            hit,
            current_size,
            total_size,
            max_size,
        }
    }

    fn direction(self) -> CursorIcon {
        if self.panel.is_bottom() {
            CursorIcon::ResizeVertical
        } else {
            CursorIcon::ResizeHorizontal
        }
    }

    fn interact(self, ui: &mut Ui) -> Option<Action> {
        let id = ui.make_persistent_id(("panel-divider", self.panel));
        let response = ui
            .interact(self.hit, id, Sense::drag())
            .on_hover_and_drag_cursor(self.direction());

        if self.panel.is_bottom() {
            // Нижняя панель по-прежнему хранит долю, обновляем её покадрово.
            return (response.dragged_by(PointerButton::Primary) && !response.drag_started())
                .then(|| self.action(self.current_size, response.drag_delta()))
                .flatten();
        }

        horizontal_drag(ui, id, &response, self.current_size, self.total_size)
            .and_then(|(start, delta)| self.action(start, delta))
    }

    fn action(self, start: f32, delta: Vec2) -> Option<Action> {
        let change = match self.panel {
            PanelId::Project | PanelId::Plugins => delta.x,
            PanelId::Configuration
            | PanelId::Resources
            | PanelId::Logs
            | PanelId::Notifications => -delta.x,
            PanelId::Terminal | PanelId::Problems | PanelId::Server | PanelId::Colors => -delta.y,
        };
        let maximum = self.max_size.max(0.);
        let minimum = if self.panel == PanelId::Server {
            super::server_panel::MIN_HEIGHT.min(maximum)
        } else {
            metrics::SPLITTER_MIN.min(maximum)
        };
        let size = (start + change).clamp(minimum, maximum);
        if self.panel.is_bottom() {
            if change == 0.
                || (self.panel == PanelId::Server && size.round() == self.current_size.round())
            {
                return None;
            }
            let ratio = ((size / self.total_size) * 10_000.0)
                .round()
                .clamp(0.0, 10_000.0) as u16;
            return Some(Action::ResizePanel(self.panel, ratio));
        }

        let width = size.round().clamp(0., f32::from(MAX_SIDE_WIDTH)) as u16;
        // Попытка выйти за границу временного сжатия не должна забывать
        // сохранённую ширину, если разделитель практически не сдвинулся.
        if size.round() == self.current_size.round() {
            return None;
        }
        Some(Action::ResizePanel(self.panel, width))
    }
}

#[derive(Clone, Copy)]
struct HorizontalDragOrigin {
    size: f32,
    extent: f32,
}

/// Оба горизонтальных разделителя используют полное перемещение от начала
/// захвата; промежуточное округление и изменение размера окна не портят
/// предпочтительную ширину/долю.
pub(super) fn horizontal_drag(
    ui: &Ui,
    id: Id,
    response: &Response,
    current_size: f32,
    extent: f32,
) -> Option<(f32, Vec2)> {
    let start_id = id.with("horizontal-drag-origin");
    if response.drag_started_by(PointerButton::Primary) {
        ui.ctx().data_mut(|data| {
            data.insert_temp(
                start_id,
                HorizontalDragOrigin {
                    size: current_size,
                    extent,
                },
            )
        });
        return None;
    }
    if response.drag_stopped_by(PointerButton::Primary) {
        ui.ctx()
            .data_mut(|data| data.remove::<HorizontalDragOrigin>(start_id));
        return None;
    }
    if !response.dragged_by(PointerButton::Primary) || response.drag_delta().x == 0. {
        return None;
    }
    let start = ui
        .ctx()
        .data(|data| data.get_temp::<HorizontalDragOrigin>(start_id))?;
    if (start.extent - extent).abs() > f32::EPSILON {
        ui.ctx()
            .data_mut(|data| data.remove::<HorizontalDragOrigin>(start_id));
        return None;
    }
    Some((start.size, response.total_drag_delta()?))
}

impl WorkbenchLayout {
    pub fn new(window: Rect, model: &WorkbenchModel) -> Self {
        let toolbar = Rect::from_min_max(
            window.min,
            pos2(window.right(), window.top() + metrics::HEADER_HEIGHT),
        );
        let status = Rect::from_min_max(
            pos2(window.left(), window.bottom() - metrics::STATUS_HEIGHT),
            window.max,
        );
        let workbench = Rect::from_min_max(
            pos2(window.left() + metrics::RAIL_WIDTH, toolbar.bottom()),
            pos2(window.right() - metrics::RAIL_WIDTH, status.top()),
        );
        let left_rail = Rect::from_min_max(
            pos2(window.left(), workbench.top()),
            pos2(workbench.left(), workbench.bottom()),
        );
        let right_rail = Rect::from_min_max(
            pos2(workbench.right(), workbench.top()),
            pos2(window.right(), workbench.bottom()),
        );
        let workbench = Rect::from_min_max(
            workbench.min + vec2(metrics::ISLAND_INSET, 0.),
            workbench.max - Vec2::splat(metrics::ISLAND_INSET),
        );
        let mut editor = workbench;
        let mut dividers = Vec::with_capacity(3);
        let gap = metrics::ISLAND_GAP;
        let minimum = metrics::SPLITTER_MIN;
        let maxed = model.maximized_panel;

        // Bottom stripe spans the whole workspace in the default (non-widescreen) layout.
        let bottom_panel = if model.colors.is_some() {
            Some((PanelId::Colors, model.sizes.colors_ratio))
        } else if model.server.is_some() {
            Some((PanelId::Server, model.sizes.server_ratio))
        } else if model.problems.is_some() {
            Some((PanelId::Problems, model.sizes.problems_ratio))
        } else if model.terminal.is_some() {
            Some((PanelId::Terminal, model.sizes.terminal_ratio))
        } else {
            None
        };
        let bottom = bottom_panel.map(|(id, ratio)| {
            let maximum = (workbench.height() - gap - metrics::PANE_HEADER_HEIGHT).max(minimum);
            let height = if maxed == Some(id) {
                maximum
            } else {
                let preferred = fraction_size(workbench.height(), ratio, maximum);
                if id == PanelId::Server {
                    preferred.max(super::server_panel::MIN_HEIGHT.min(maximum))
                } else {
                    preferred
                }
            };
            let panel = Rect::from_min_max(
                pos2(workbench.left(), workbench.bottom() - height),
                workbench.max,
            );
            editor.max.y = panel.top() - gap;
            dividers.push(PanelDivider::new(
                id,
                Rect::from_min_max(
                    pos2(panel.left(), editor.bottom()),
                    pos2(panel.right(), panel.top()),
                ),
                height,
                workbench.height(),
                maximum,
            ));
            panel
        });

        let total_width = workbench.width().max(0.);
        let left_panel = if model.plugins.is_some() {
            PanelId::Plugins
        } else {
            PanelId::Project
        };
        let has_left = model.project.is_some() || model.plugins.is_some();
        let right_panel = if model.configuration.is_some() {
            PanelId::Configuration
        } else if model.resources.is_some() {
            PanelId::Resources
        } else if model.notifications.is_some() {
            PanelId::Notifications
        } else {
            PanelId::Logs
        };
        let has_right = model.configuration.is_some()
            || model.resources.is_some()
            || model.logs.is_some()
            || model.notifications.is_some();
        let side_count = u8::from(has_left) + u8::from(has_right);
        let side_gap = if side_count == 0 {
            0.
        } else {
            gap.min((total_width - minimum).max(0.) / f32::from(side_count))
        };
        // Keep the editor usable during compression without changing saved panel widths.
        // Explicitly maximizing a side panel still uses the original splitter minimum.
        let editor_min = if maxed == Some(left_panel) || maxed == Some(right_panel) {
            minimum
        } else {
            (total_width * 0.55).clamp(minimum, 160.)
        };
        let available = (total_width - side_gap * f32::from(side_count) - editor_min).max(0.);
        let side_min = if side_count == 0 {
            0.
        } else {
            minimum.min(available / f32::from(side_count))
        };
        let preferred_left = if has_left {
            f32::from(if left_panel == PanelId::Plugins {
                model.sizes.plugins_width
            } else {
                model.sizes.project_width
            })
            .clamp(side_min, available.max(side_min))
        } else {
            0.
        };
        let preferred_right = if has_right {
            f32::from(match right_panel {
                PanelId::Configuration => model.sizes.configuration_width,
                PanelId::Resources => model.sizes.resources_width,
                PanelId::Notifications => model.sizes.notifications_width,
                _ => model.sizes.logs_width,
            })
            .clamp(side_min, available.max(side_min))
        } else {
            0.
        };
        let (left, right) = if has_left && has_right {
            if maxed == Some(left_panel) {
                (available - side_min, side_min)
            } else if maxed == Some(right_panel) {
                (side_min, available - side_min)
            } else if preferred_left + preferred_right > available {
                let extras = ((preferred_left - side_min) + (preferred_right - side_min)).max(1.);
                let left = side_min
                    + (available - 2. * side_min).max(0.) * (preferred_left - side_min) / extras;
                (left, available - left)
            } else {
                (preferred_left, preferred_right)
            }
        } else if has_left {
            (
                if maxed == Some(left_panel) {
                    available
                } else {
                    preferred_left
                },
                0.,
            )
        } else if has_right {
            (
                0.,
                if maxed == Some(right_panel) {
                    available
                } else {
                    preferred_right
                },
            )
        } else {
            (0., 0.)
        };

        let project = has_left.then(|| {
            let panel = Rect::from_min_max(editor.min, pos2(editor.left() + left, editor.bottom()));
            editor.min.x = panel.right() + side_gap;
            dividers.push(PanelDivider::new(
                left_panel,
                Rect::from_min_max(
                    pos2(panel.right(), panel.top()),
                    pos2(editor.left(), panel.bottom()),
                ),
                left,
                total_width,
                (available - right).max(0.),
            ));
            panel
        });
        let right_rect = has_right.then(|| {
            let panel = Rect::from_min_max(pos2(editor.right() - right, editor.top()), editor.max);
            editor.max.x = panel.left() - side_gap;
            dividers.push(PanelDivider::new(
                right_panel,
                Rect::from_min_max(
                    pos2(editor.right(), panel.top()),
                    pos2(panel.left(), panel.bottom()),
                ),
                right,
                total_width,
                (available - left).max(0.),
            ));
            panel
        });

        Self {
            window,
            toolbar,
            left_rail,
            right_rail,
            project,
            configuration: right_rect.filter(|_| right_panel == PanelId::Configuration),
            resources: right_rect.filter(|_| right_panel == PanelId::Resources),
            logs: right_rect.filter(|_| right_panel == PanelId::Logs),
            notifications: right_rect.filter(|_| right_panel == PanelId::Notifications),
            editor,
            terminal: bottom.filter(|_| model.terminal.is_some()),
            colors: bottom.filter(|_| model.colors.is_some()),
            server: bottom.filter(|_| model.server.is_some()),
            problems: bottom.filter(|_| model.problems.is_some()),
            status,
            dividers,
        }
    }

    pub(super) fn island_surfaces(&self) -> impl Iterator<Item = Rect> {
        let bottom = self
            .terminal
            .or(self.problems)
            .or(self.server)
            .or(self.colors);
        let between = |mut rect: Rect, right: bool| {
            // Закрашиваем только внутренние стыки, оставляя наружные отступы,
            // клип содержимого и зону перетаскивания на прежних местах.
            if right {
                rect.max.x += metrics::ISLAND_TRAILING_EDGE;
            }
            if bottom.is_some() {
                rect.max.y += metrics::ISLAND_TRAILING_EDGE;
            }
            rect
        };
        [
            self.project.map(|rect| between(rect, true)),
            Some(between(
                self.editor,
                self.configuration.is_some()
                    || self.resources.is_some()
                    || self.logs.is_some()
                    || self.notifications.is_some(),
            )),
            self.configuration
                .or(self.resources)
                .or(self.logs)
                .or(self.notifications)
                .map(|rect| between(rect, false)),
            bottom,
        ]
        .into_iter()
        .flatten()
    }
}

fn fraction_size(extent: f32, basis_points: u16, max: f32) -> f32 {
    (extent * f32::from(basis_points) / 10_000.0)
        .clamp(metrics::SPLITTER_MIN, max.max(metrics::SPLITTER_MIN))
}

impl Studio {
    pub(super) fn panel_dividers(
        &self,
        ui: &mut Ui,
        layout: &WorkbenchLayout,
        actions: &mut Vec<Action>,
    ) {
        actions.extend(
            layout
                .dividers
                .iter()
                .filter_map(|divider| divider.interact(ui)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::Presentation;
    use crate::ui::test_support::HeadlessContextExt;
    use crate::{theme::ISLAND_DARK, ui::widgets::island};
    use eframe::egui::{Context, Event, Modifiers, RawInput, Shape, Stroke};

    fn window() -> Rect {
        Rect::from_min_size(pos2(0., 0.), vec2(680., 420.))
    }

    #[test]
    fn server_bottom_uses_its_own_ratio_and_shared_divider() {
        let mut state = Presentation::default();
        state.dispatch(Action::ResizePanel(PanelId::Terminal, 2000));
        state.dispatch(Action::ResizePanel(PanelId::Server, 5800));
        let terminal = WorkbenchLayout::new(window(), &state.model())
            .terminal
            .unwrap();
        state.dispatch(Action::ActivatePanel(PanelId::Server));
        let layout = WorkbenchLayout::new(window(), &state.model());
        let server = layout.server.unwrap();
        assert!(layout.terminal.is_none() && layout.problems.is_none());
        assert!(server.height() > terminal.height());
        assert!((server.top() - layout.editor.bottom() - metrics::ISLAND_GAP).abs() < 0.01);
        assert!(layout.dividers.iter().any(|d| d.panel == PanelId::Server));
        assert!(layout.island_surfaces().any(|r| r == server));
    }

    #[test]
    fn compact_server_panel_reserves_metrics_without_overwriting_preference() {
        let mut state = Presentation::default();
        state.dispatch(Action::ActivatePanel(PanelId::Server));
        let ratio = state.model().sizes.server_ratio;
        let window = Rect::from_min_size(pos2(0., 0.), vec2(640. / 1.5, 420. / 1.5));
        let layout = WorkbenchLayout::new(window, &state.model());
        let server = layout.server.unwrap();
        assert!(server.height() >= super::super::server_panel::MIN_HEIGHT - 0.01);
        assert!(layout.editor.height() > 0. && window.contains_rect(server));
        let divider = layout
            .dividers
            .iter()
            .find(|d| d.panel == PanelId::Server)
            .unwrap();
        assert!(divider.action(server.height(), vec2(0., 50.)).is_none());
        assert_eq!(state.model().sizes.server_ratio, ratio);
    }

    #[test]
    fn toolbar_ends_at_the_visible_workspace_boundary() {
        let state = Presentation::default();
        let layout = WorkbenchLayout::new(window(), &state.model());
        let boundary = layout.toolbar.bottom();
        assert_eq!(boundary, layout.editor.top());
        assert_eq!(boundary, layout.project.unwrap().top());
        assert_eq!(boundary, layout.left_rail.top());
        assert_eq!(boundary, layout.right_rail.top());
    }

    #[test]
    fn all_panels_fit_minimum_window_with_island_gaps() {
        let state = Presentation::default();
        let layout = WorkbenchLayout::new(window(), &state.model());
        let project = layout.project.unwrap();
        let terminal = layout.terminal.unwrap();
        assert!(layout.editor.width() >= metrics::SPLITTER_MIN);
        assert!(layout.editor.height() > 0.);
        assert!((layout.editor.left() - project.right() - metrics::ISLAND_GAP).abs() < 0.01);
        assert!((terminal.top() - layout.editor.bottom() - metrics::ISLAND_GAP).abs() < 0.01);
        assert_eq!(metrics::ISLAND_GAP, 6.);
        for divider in &layout.dividers {
            let thickness = if divider.panel == PanelId::Terminal {
                divider.hit.height()
            } else {
                divider.hit.width()
            };
            assert!((thickness - 6.).abs() < 0.01);
        }
        for rect in [project, layout.editor, terminal, layout.status] {
            assert!(layout.window.contains_rect(rect));
        }
    }

    #[test]
    fn compact_zoom_keeps_editor_usable_without_changing_saved_width() {
        let mut state = Presentation::default();
        let before = state.model().sizes;
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(640. / 1.5, 420. / 1.5));
        let layout = WorkbenchLayout::new(rect, &state.model());
        assert!(layout.editor.width() >= 160. - 0.01);
        assert_eq!(state.model().sizes, before);
        state.dispatch(Action::TogglePanel(PanelId::Logs));
        let layout = WorkbenchLayout::new(rect, &state.model());
        assert!(layout.editor.width() >= 160. - 0.01);
    }

    #[test]
    fn maximized_right_panels_use_same_editor_minimum() {
        let mut state = Presentation::default();
        for panel in [
            PanelId::Configuration,
            PanelId::Logs,
            PanelId::Notifications,
        ] {
            state.dispatch(Action::ActivatePanel(panel));
            state.dispatch(Action::TogglePanelMaximized(panel));
            let model = state.model();
            assert!(model.maximized_panel == Some(panel));
            let layout = WorkbenchLayout::new(window(), &model);
            assert!(
                (layout.editor.width() - metrics::SPLITTER_MIN).abs() < 0.01,
                "maximized {:?}: editor width {}",
                panel,
                layout.editor.width()
            );
            state.dispatch(Action::TogglePanelMaximized(panel));
            state.dispatch(Action::HidePanel(panel));
        }
    }

    #[test]
    fn island_fill_reaches_layout_edges_without_extra_border() {
        let ctx = Context::default();
        let layout = WorkbenchLayout::new(window(), &Presentation::default().model());
        let islands: Vec<_> = layout.island_surfaces().collect();
        assert_eq!(islands.len(), 3);
        assert!((islands[1].left() - islands[0].right() - 5.).abs() < 0.01);
        assert!((islands[2].top() - islands[1].bottom() - 5.).abs() < 0.01);
        assert_eq!(islands[2], layout.terminal.unwrap());
        let output = ctx.run_headless_ui(RawInput::default(), |ui| {
            for &rect in &islands {
                island(ui, rect, &ISLAND_DARK);
            }
        });
        let backgrounds: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Rect(rect) if islands.contains(&rect.rect) => Some(rect),
                _ => None,
            })
            .collect();
        assert_eq!(backgrounds.len(), islands.len());
        for shape in backgrounds {
            assert_eq!(shape.stroke, Stroke::NONE);
        }
    }

    #[test]
    fn divider_drag_keeps_native_resize_cursor_and_moves_both_axes() {
        for (panel, movement, cursor) in [
            (
                PanelId::Project,
                vec2(20., 0.),
                CursorIcon::ResizeHorizontal,
            ),
            (
                PanelId::Terminal,
                vec2(0., -20.),
                CursorIcon::ResizeVertical,
            ),
        ] {
            let ctx = Context::default();
            let mut state = Presentation::default();
            let old = WorkbenchLayout::new(window(), &state.model());
            let start = old
                .dividers
                .iter()
                .find(|d| d.panel == panel)
                .unwrap()
                .hit
                .center();
            let original_size = if panel == PanelId::Terminal {
                old.terminal.unwrap().height()
            } else {
                old.project.unwrap().width()
            };
            let mut frame = |events: Vec<Event>| {
                let mut actions = Vec::new();
                let output = ctx.run_headless_ui(
                    RawInput {
                        screen_rect: Some(window()),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        let layout = WorkbenchLayout::new(window(), &state.model());
                        actions.extend(
                            layout
                                .dividers
                                .iter()
                                .filter_map(|divider| divider.interact(ui)),
                        );
                    },
                );
                for action in actions {
                    state.dispatch(action);
                }
                output.platform_output.cursor_icon
            };
            frame(vec![]);
            assert_eq!(frame(vec![Event::PointerMoved(start)]), cursor);
            frame(vec![Event::PointerButton {
                pos: start,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }]);
            assert_eq!(frame(vec![Event::PointerMoved(start + movement)]), cursor);
            let after = WorkbenchLayout::new(window(), &state.model());
            let new_size = if panel == PanelId::Terminal {
                after.terminal.unwrap().height()
            } else {
                after.project.unwrap().width()
            };
            assert!((new_size - original_size - 20.).abs() < 0.1);
        }
    }

    #[test]
    fn side_widths_survive_window_resize_temporary_clamp_and_panel_visibility() {
        let mut state = Presentation::default();
        state.dispatch(Action::ResizePanel(PanelId::Project, 620));
        let desired = state.model().sizes;
        let wide = Rect::from_min_size(pos2(0., 0.), vec2(1500., 900.));
        let medium = Rect::from_min_size(pos2(30., 25.), vec2(1050., 650.));
        let narrow = window();
        let initial_revision = state.session_revision();

        for rect in [wide, medium, wide] {
            let layout = WorkbenchLayout::new(rect, &state.model());
            assert_eq!(layout.project.unwrap().width(), 620.);
            assert!(layout.editor.width() >= metrics::SPLITTER_MIN);
        }
        let clamped = WorkbenchLayout::new(narrow, &state.model());
        assert!(clamped.project.unwrap().width() < 620.);
        assert!(clamped.editor.width() >= metrics::SPLITTER_MIN - 0.01);
        let divider = clamped
            .dividers
            .iter()
            .find(|d| d.panel == PanelId::Project)
            .unwrap();
        // Не перезаписываем желаемую ширину при попытке выйти за текущую границу.
        assert!(
            divider
                .action(divider.current_size, vec2(300., 0.))
                .is_none()
        );
        assert_eq!(state.model().sizes, desired);
        assert_eq!(state.session_revision(), initial_revision);

        // Даже синтетическое окно, которое меньше нативного минимума,
        // оставляет конечную неотрицательную геометрию.
        let tiny = Rect::from_min_size(pos2(0., 0.), vec2(140., 420.));
        let layout = WorkbenchLayout::new(tiny, &state.model());
        assert!(layout.editor.width() >= metrics::SPLITTER_MIN - 0.01);
        assert!(layout.project.unwrap().width() >= 0.);

        // Скрытие и максимизация не изменяют предпочтительную ширину.
        state.dispatch(Action::HidePanel(PanelId::Project));
        assert!(
            WorkbenchLayout::new(narrow, &state.model())
                .project
                .is_none()
        );
        state.dispatch(Action::TogglePanel(PanelId::Project));
        state.dispatch(Action::TogglePanelMaximized(PanelId::Project));
        assert!(
            WorkbenchLayout::new(wide, &state.model())
                .project
                .unwrap()
                .width()
                > 620.
        );
        assert!(
            WorkbenchLayout::new(narrow, &state.model()).editor.width()
                >= metrics::SPLITTER_MIN - 0.01
        );
        state.dispatch(Action::TogglePanelMaximized(PanelId::Project));
        state.dispatch(Action::ToggleAllPanels);
        state.dispatch(Action::ToggleAllPanels);
        let restored = WorkbenchLayout::new(wide, &state.model());
        assert_eq!(restored.project.unwrap().width(), 620.);
        assert_eq!(state.model().sizes, desired);
        assert!(restored.terminal.unwrap().height() > clamped.terminal.unwrap().height());
    }

    #[test]
    fn side_splitter_uses_total_logical_movement_at_fractional_dpi() {
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(1180., 760.));
        {
            let panel = PanelId::Project;
            let ctx = Context::default();
            let mut state = Presentation::default();
            let original = WorkbenchLayout::new(rect, &state.model());
            let start = original
                .dividers
                .iter()
                .find(|d| d.panel == panel)
                .unwrap()
                .hit
                .center();
            let width = |state: &Presentation| {
                let layout = WorkbenchLayout::new(rect, &state.model());
                layout.project.unwrap().width()
            };
            let original_width = width(&state);
            let mut time = 0.;
            let mut frame = |state: &mut Presentation, events: Vec<Event>| {
                let mut raw = RawInput {
                    screen_rect: Some(rect),
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                raw.viewports
                    .get_mut(&raw.viewport_id)
                    .unwrap()
                    .native_pixels_per_point = Some(1.25);
                time += 0.05;
                let output = ctx.run_headless_ui(raw, |ui| {
                    let layout = WorkbenchLayout::new(rect, &state.model());
                    for action in layout
                        .dividers
                        .iter()
                        .filter_map(|divider| divider.interact(ui))
                    {
                        state.dispatch(action);
                    }
                });
                output.drop_without_applying_deltas();
            };
            frame(&mut state, vec![]);
            frame(&mut state, vec![Event::PointerMoved(start)]);
            frame(
                &mut state,
                vec![Event::PointerButton {
                    pos: start,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                }],
            );
            // Десять физических px на 125% — восемь логических, не десять.
            for step in 1..=10 {
                frame(
                    &mut state,
                    vec![Event::PointerMoved(start + vec2(step as f32 * 0.8, 0.))],
                );
            }
            assert_eq!(width(&state), original_width + 8.);
            frame(&mut state, vec![Event::PointerMoved(start)]);
            assert_eq!(width(&state), original_width);
            frame(
                &mut state,
                vec![Event::PointerButton {
                    pos: start,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                }],
            );
            assert_eq!(width(&state), original_width);
        }
    }

    #[test]
    fn resizing_and_maximizing_preserve_saved_width_and_minimum_editor() {
        let mut state = Presentation::default();
        state.dispatch(Action::ResizePanel(PanelId::Project, 400));
        let layout = WorkbenchLayout::new(window(), &state.model());
        let width = layout.project.unwrap().width();
        let divider = layout
            .dividers
            .iter()
            .find(|d| d.panel == PanelId::Project)
            .unwrap();
        let action = divider.action(width, vec2(12., 0.)).unwrap();
        state.dispatch(action);
        let new_width = WorkbenchLayout::new(window(), &state.model())
            .project
            .unwrap()
            .width();
        assert!((new_width - width - 12.).abs() < 0.1);
        state.dispatch(Action::TogglePanelMaximized(PanelId::Project));
        let maxed = WorkbenchLayout::new(window(), &state.model());
        assert!(maxed.project.unwrap().width() > new_width);
        assert!(maxed.editor.width() >= metrics::SPLITTER_MIN - 0.01);
        state.dispatch(Action::TogglePanelMaximized(PanelId::Project));
        assert_eq!(
            WorkbenchLayout::new(window(), &state.model())
                .project
                .unwrap()
                .width(),
            new_width
        );
    }
}

#[cfg(test)]
mod logs_layout_tests {
    use super::*;
    use crate::presentation::Presentation;
    #[test]
    fn resource_divider_uses_its_own_width_and_keeps_shared_island_gap() {
        let mut state = Presentation::default();
        state.dispatch(Action::ActivatePanel(PanelId::Resources));
        state.dispatch(Action::ResizePanel(PanelId::Resources, 420));
        state.dispatch(Action::ResizePanel(PanelId::Configuration, 300));
        let wide = Rect::from_min_size(pos2(0., 0.), vec2(1280., 700.));
        let full = WorkbenchLayout::new(wide, &state.model());
        let resources = full.resources.unwrap();
        assert_eq!(resources.width(), 420.);
        assert!(
            full.configuration.is_none() && full.logs.is_none() && full.notifications.is_none()
        );
        assert_eq!(resources.left() - full.editor.right(), metrics::ISLAND_GAP);
        let divider = full
            .dividers
            .iter()
            .find(|d| d.panel == PanelId::Resources)
            .unwrap();
        assert_eq!(
            divider.action(resources.width(), vec2(-20., 0.)),
            Some(Action::ResizePanel(PanelId::Resources, 440))
        );
        let narrow = WorkbenchLayout::new(
            Rect::from_min_size(pos2(0., 0.), vec2(680., 420.)),
            &state.model(),
        );
        assert!(narrow.resources.unwrap().width() < 420.);
        assert!(narrow.editor.right() <= narrow.resources.unwrap().left());
        assert_eq!(state.model().sizes.resources_width, 420);
        state.dispatch(Action::ActivatePanel(PanelId::Configuration));
        assert_eq!(
            WorkbenchLayout::new(wide, &state.model())
                .configuration
                .unwrap()
                .width(),
            300.
        );
        state.dispatch(Action::ActivatePanel(PanelId::Resources));
        assert_eq!(
            WorkbenchLayout::new(wide, &state.model())
                .resources
                .unwrap()
                .width(),
            420.
        );
    }

    #[test]
    fn configuration_divider_and_compression_preserve_its_independent_width() {
        let mut state = Presentation::default();
        state.dispatch(Action::ResizePanel(PanelId::Project, 310));
        state.dispatch(Action::ResizePanel(PanelId::Logs, 280));
        state.dispatch(Action::ActivatePanel(PanelId::Configuration));
        state.dispatch(Action::ResizePanel(PanelId::Configuration, 410));
        let model = state.model();
        let full =
            WorkbenchLayout::new(Rect::from_min_size(pos2(0., 0.), vec2(1280., 760.)), &model);
        let configuration = full.configuration.unwrap();
        assert_eq!(configuration.width(), 410.);
        assert!(full.logs.is_none() && full.notifications.is_none());
        let divider = full
            .dividers
            .iter()
            .find(|d| d.panel == PanelId::Configuration)
            .unwrap();
        assert_eq!(
            divider.action(410., vec2(-20., 0.)),
            Some(Action::ResizePanel(PanelId::Configuration, 430))
        );
        let narrow =
            WorkbenchLayout::new(Rect::from_min_size(pos2(0., 0.), vec2(640., 480.)), &model);
        assert!(narrow.configuration.unwrap().width() < 410.);
        assert!(narrow.editor.right() <= narrow.configuration.unwrap().left());
        assert_eq!(state.model().sizes.configuration_width, 410);
        assert_eq!(state.model().sizes.logs_width, 280);
    }

    #[test]
    fn simultaneous_right_and_left_panels_keep_preferred_sizes_on_compression() {
        let mut state = Presentation::default();
        state.dispatch(Action::ResizePanel(PanelId::Project, 360));
        state.dispatch(Action::TogglePanel(PanelId::Logs));
        state.dispatch(Action::ResizePanel(PanelId::Logs, 330));
        let model = state.model();
        let full =
            WorkbenchLayout::new(Rect::from_min_size(pos2(0., 0.), vec2(1280., 760.)), &model);
        assert_eq!(full.logs.unwrap().width(), 330.);
        assert_eq!(full.project.unwrap().width(), 360.);
        let narrow =
            WorkbenchLayout::new(Rect::from_min_size(pos2(0., 0.), vec2(640., 480.)), &model);
        assert!(narrow.project.unwrap().right() <= narrow.editor.left());
        assert!(narrow.editor.right() <= narrow.logs.unwrap().left());
        assert!(narrow.editor.width() > 0.);
        assert_eq!(model.sizes.logs_width, 330);
        let right = full
            .dividers
            .iter()
            .find(|d| d.panel == PanelId::Logs)
            .unwrap();
        assert_eq!(
            right.action(330., vec2(-20., 0.)),
            Some(Action::ResizePanel(PanelId::Logs, 350))
        );
    }
}
