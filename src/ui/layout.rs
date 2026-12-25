use eframe::egui::{CursorIcon, PointerButton, Rect, Sense, Ui, Vec2, pos2, vec2};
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
    pub editor: Rect,
    pub details: Option<Rect>,
    pub terminal: Option<Rect>,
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
        let size = if panel == PanelId::Terminal {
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
        if self.panel == PanelId::Terminal {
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

        if self.panel == PanelId::Terminal {
            // Нижняя панель по-прежнему хранит долю, обновляем её покадрово.
            return (response.dragged_by(PointerButton::Primary) && !response.drag_started())
                .then(|| self.action(self.current_size, response.drag_delta()))
                .flatten();
        }

        // Для боковых панелей округляем полное перемещение от начала
        // захвата, а не каждое дробное смещение мыши на HiDPI.
        let start_id = id.with("side-width-at-start");
        if response.drag_started_by(PointerButton::Primary) {
            ui.ctx()
                .data_mut(|data| data.insert_temp(start_id, self.current_size));
            return None;
        }
        if response.drag_stopped_by(PointerButton::Primary) {
            ui.ctx().data_mut(|data| data.remove::<f32>(start_id));
            return None;
        }
        if !response.dragged_by(PointerButton::Primary) || response.drag_delta().x == 0. {
            return None;
        }
        let start = ui.ctx().data(|data| data.get_temp::<f32>(start_id))?;
        self.action(start, response.total_drag_delta()?)
    }

    fn action(self, start: f32, delta: Vec2) -> Option<Action> {
        let change = match self.panel {
            PanelId::Project => delta.x,
            PanelId::Details => -delta.x,
            PanelId::Terminal => -delta.y,
        };
        let maximum = self.max_size.max(0.);
        let minimum = metrics::SPLITTER_MIN.min(maximum);
        let size = (start + change).clamp(minimum, maximum);
        if self.panel == PanelId::Terminal {
            if change == 0. {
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

        let workbench = workbench.shrink(metrics::ISLAND_INSET);
        let mut editor = workbench;
        let mut dividers = Vec::with_capacity(3);
        let gap = metrics::ISLAND_GAP;
        let minimum = metrics::SPLITTER_MIN;
        let maxed = model.maximized_panel;

        // Bottom stripe spans the whole workspace in the default (non-widescreen) layout.
        let terminal = model.terminal.as_ref().map(|_| {
            let maximum = (workbench.height() - gap - metrics::PANE_HEADER_HEIGHT).max(minimum);
            let height = if maxed == Some(PanelId::Terminal) {
                maximum
            } else {
                fraction_size(workbench.height(), model.sizes.terminal_ratio, maximum)
            };
            let panel = Rect::from_min_max(
                pos2(workbench.left(), workbench.bottom() - height),
                workbench.max,
            );
            editor.max.y = panel.top() - gap;
            dividers.push(PanelDivider::new(
                PanelId::Terminal,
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

        let project_visible = model.project.is_some();
        let details_visible = model.details.is_some();
        let total_width = workbench.width().max(0.);
        let side_count = f32::from(u8::from(project_visible) + u8::from(details_visible));
        // При обычных размерах зазор ровно 6; в крайних ограничениях
        // сначала оставляем место редактору, не создавая отрицательных rect.
        let side_gap = if side_count == 0. {
            gap
        } else {
            gap.min((total_width - minimum).max(0.) / side_count)
        };
        let available = (total_width - side_count * side_gap - minimum).max(0.);
        let side_min = minimum.min(available / side_count.max(1.));
        let project_max = (available - if details_visible { side_min } else { 0. }).max(side_min);
        let details_max = (available - if project_visible { side_min } else { 0. }).max(side_min);

        let mut project_width = if project_visible {
            f32::from(model.sizes.project_width).clamp(side_min, project_max)
        } else {
            0.
        };
        let mut details_width = if details_visible {
            f32::from(model.sizes.details_width).clamp(side_min, details_max)
        } else {
            0.
        };

        // При нехватке места пропорционально сжимаем только отображаемую
        // часть, не записывая в модель временные размеры.
        if project_width + details_width > available {
            let base = side_count * side_min;
            let spare = project_width + details_width - base;
            if spare > 0. {
                let ratio = ((available - base) / spare).clamp(0., 1.);
                if project_visible {
                    project_width = side_min + (project_width - side_min) * ratio;
                }
                if details_visible {
                    details_width = side_min + (details_width - side_min) * ratio;
                }
            }
        }

        // Максимизация тоже временная: выбранная панель занимает доступное
        // место, не изменяя сохранённую ширину ни одной из панелей.
        if maxed == Some(PanelId::Project) && project_visible {
            project_width = (available - details_width).max(0.);
        } else if maxed == Some(PanelId::Details) && details_visible {
            details_width = (available - project_width).max(0.);
        }

        let project = project_visible.then(|| {
            let panel = Rect::from_min_max(
                editor.min,
                pos2(editor.left() + project_width, editor.bottom()),
            );
            editor.min.x = panel.right() + side_gap;
            dividers.push(PanelDivider::new(
                PanelId::Project,
                Rect::from_min_max(
                    pos2(panel.right(), panel.top()),
                    pos2(editor.left(), panel.bottom()),
                ),
                project_width,
                total_width,
                available - details_width,
            ));
            panel
        });
        let details = details_visible.then(|| {
            let panel = Rect::from_min_max(
                pos2(editor.right() - details_width, editor.top()),
                editor.max,
            );
            editor.max.x = panel.left() - side_gap;
            dividers.push(PanelDivider::new(
                PanelId::Details,
                Rect::from_min_max(
                    pos2(editor.right(), panel.top()),
                    pos2(panel.left(), panel.bottom()),
                ),
                details_width,
                total_width,
                available - project_width,
            ));
            panel
        });

        Self {
            window,
            toolbar,
            left_rail,
            right_rail,
            project,
            editor,
            details,
            terminal,
            status,
            dividers,
        }
    }

    pub(super) fn island_surfaces(&self) -> impl Iterator<Item = Rect> {
        let above_terminal = self.terminal.is_some();
        let between = |mut rect: Rect, right: bool| {
            // Закрашиваем только внутренние стыки, оставляя наружные отступы,
            // клип содержимого и зону перетаскивания на прежних местах.
            if right {
                rect.max.x += metrics::ISLAND_TRAILING_EDGE;
            }
            if above_terminal {
                rect.max.y += metrics::ISLAND_TRAILING_EDGE;
            }
            rect
        };
        [
            self.project.map(|rect| between(rect, true)),
            Some(between(self.editor, self.details.is_some())),
            self.details.map(|rect| between(rect, false)),
            self.terminal,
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
    use crate::{theme::ISLAND_DARK, ui::widgets::island};
    use eframe::egui::{Context, Event, Modifiers, RawInput, Shape, Stroke};

    fn window() -> Rect {
        Rect::from_min_size(pos2(0., 0.), vec2(680., 420.))
    }

    #[test]
    fn all_panels_fit_minimum_window_with_island_gaps() {
        let mut state = Presentation::default();
        state.dispatch(Action::TogglePanel(PanelId::Details));
        let layout = WorkbenchLayout::new(window(), &state.model());
        let project = layout.project.unwrap();
        let details = layout.details.unwrap();
        let terminal = layout.terminal.unwrap();
        assert!(layout.editor.width() >= metrics::SPLITTER_MIN);
        assert!(layout.editor.height() > 0.);
        assert!((layout.editor.left() - project.right() - metrics::ISLAND_GAP).abs() < 0.01);
        assert!((details.left() - layout.editor.right() - metrics::ISLAND_GAP).abs() < 0.01);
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
        for rect in [project, layout.editor, details, terminal, layout.status] {
            assert!(layout.window.contains_rect(rect));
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
        let output = ctx.run_ui(RawInput::default(), |ui| {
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
                let output = ctx.run_ui(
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
        state.dispatch(Action::TogglePanel(PanelId::Details));
        state.dispatch(Action::ResizePanel(PanelId::Project, 420));
        state.dispatch(Action::ResizePanel(PanelId::Details, 340));
        let desired = state.model().sizes;
        let wide = Rect::from_min_size(pos2(0., 0.), vec2(1500., 900.));
        let medium = Rect::from_min_size(pos2(30., 25.), vec2(1050., 650.));
        let narrow = window();
        let initial_revision = state.session_revision();

        for rect in [wide, medium, wide] {
            let layout = WorkbenchLayout::new(rect, &state.model());
            assert_eq!(layout.project.unwrap().width(), 420.);
            assert_eq!(layout.details.unwrap().width(), 340.);
            assert!(layout.editor.width() >= metrics::SPLITTER_MIN);
        }
        let clamped = WorkbenchLayout::new(narrow, &state.model());
        assert!(clamped.project.unwrap().width() < 420.);
        assert!(clamped.details.unwrap().width() < 340.);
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
        assert!(layout.details.unwrap().width() >= 0.);

        // Скрытие, растягивание и восстановление меняют только фактический вид.
        state.dispatch(Action::HidePanel(PanelId::Details));
        assert_eq!(
            WorkbenchLayout::new(narrow, &state.model())
                .project
                .unwrap()
                .width(),
            420.
        );
        state.dispatch(Action::TogglePanel(PanelId::Details));
        state.dispatch(Action::TogglePanelMaximized(PanelId::Details));
        assert!(
            WorkbenchLayout::new(wide, &state.model())
                .details
                .unwrap()
                .width()
                > 340.
        );
        assert!(
            WorkbenchLayout::new(narrow, &state.model()).editor.width()
                >= metrics::SPLITTER_MIN - 0.01
        );
        state.dispatch(Action::TogglePanelMaximized(PanelId::Details));
        state.dispatch(Action::ToggleAllPanels);
        state.dispatch(Action::ToggleAllPanels);
        let restored = WorkbenchLayout::new(wide, &state.model());
        assert_eq!(restored.project.unwrap().width(), 420.);
        assert_eq!(restored.details.unwrap().width(), 340.);
        assert_eq!(state.model().sizes, desired);
        assert!(restored.terminal.unwrap().height() > clamped.terminal.unwrap().height());
    }

    #[test]
    fn side_splitter_uses_total_logical_movement_at_fractional_dpi() {
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(1180., 760.));
        for (panel, direction) in [(PanelId::Project, 1.), (PanelId::Details, -1.)] {
            let ctx = Context::default();
            let mut state = Presentation::default();
            state.dispatch(Action::TogglePanel(PanelId::Details));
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
                match panel {
                    PanelId::Project => layout.project.unwrap().width(),
                    PanelId::Details => layout.details.unwrap().width(),
                    PanelId::Terminal => unreachable!(),
                }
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
                let output = ctx.run_ui(raw, |ui| {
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
                    vec![Event::PointerMoved(
                        start + vec2(direction * step as f32 * 0.8, 0.),
                    )],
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
