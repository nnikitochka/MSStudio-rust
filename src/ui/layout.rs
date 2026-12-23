use eframe::egui::{CursorIcon, Rect, Sense, Ui, pos2};

use crate::{
    presentation::{Action, PanelId, WorkbenchModel},
    theme::metrics,
};

use super::Studio;

/// Геометрия и обработка divider принадлежат только egui-представлению.
/// Модель сохраняет долю панели в базисных пунктах, не абсолютные пиксели.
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
    fn new(panel: PanelId, hit: Rect, current_size: f32, total_size: f32, max_size: f32) -> Self {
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

    fn action(self, delta: eframe::egui::Vec2) -> Option<Action> {
        let change = match self.panel {
            PanelId::Project => delta.x,
            PanelId::Details => -delta.x,
            PanelId::Terminal => -delta.y,
        };
        if change == 0.0 {
            return None;
        }
        let size = (self.current_size + change).clamp(
            metrics::SPLITTER_MIN,
            self.max_size.max(metrics::SPLITTER_MIN),
        );
        let ratio = ((size / self.total_size) * 10_000.0)
            .round()
            .clamp(0.0, 10_000.0) as u16;
        Some(Action::ResizePanel(self.panel, ratio))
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
                fraction_size(workbench.height(), model.sizes.terminal, maximum)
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
        let total_width = workbench.width();
        let gaps = (u8::from(project_visible) + u8::from(details_visible)) as f32 * gap;
        let available = (total_width - gaps - minimum).max(0.);
        let project_max = (available - if details_visible { minimum } else { 0. }).max(minimum);
        let details_max = (available - if project_visible { minimum } else { 0. }).max(minimum);
        let mut project_width = if project_visible {
            fraction_size(total_width, model.sizes.project, project_max)
        } else {
            0.
        };
        let mut details_width = if details_visible {
            fraction_size(total_width, model.sizes.details, details_max)
        } else {
            0.
        };

        // При слишком маленьком окне сжимается доступная часть обеих панелей,
        // а сохранённые пользовательские пропорции не перезаписываются.
        if project_width + details_width > available {
            let base = (u8::from(project_visible) + u8::from(details_visible)) as f32 * minimum;
            let ratio = ((available - base) / (project_width + details_width - base)).clamp(0., 1.);
            if project_visible {
                project_width = minimum + (project_width - minimum) * ratio;
            }
            if details_visible {
                details_width = minimum + (details_width - minimum) * ratio;
            }
        }

        // IntelliJ stretch ограничивает размер панели splitter min/max,
        // не удаляет другие видимые панели и не меняет сохранённый вес.
        if maxed == Some(PanelId::Project) && project_visible {
            project_width = available - details_width;
        } else if maxed == Some(PanelId::Details) && details_visible {
            details_width = available - project_width;
        }

        let project = project_visible.then(|| {
            let panel = Rect::from_min_max(
                editor.min,
                pos2(editor.left() + project_width, editor.bottom()),
            );
            editor.min.x = panel.right() + gap;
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
            editor.max.x = panel.left() - gap;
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
        for divider in &layout.dividers {
            let response = ui
                .interact(
                    divider.hit,
                    ui.make_persistent_id(("panel-divider", divider.panel)),
                    Sense::drag(),
                )
                .on_hover_and_drag_cursor(divider.direction());
            if response.dragged_by(eframe::egui::PointerButton::Primary) && !response.drag_started()
            {
                // In egui 0.38 drag_delta is the delta of this frame (total_drag_delta is separate).
                actions.extend(divider.action(response.drag_delta()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::Presentation;
    use eframe::egui::vec2;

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
        for rect in [project, layout.editor, details, terminal, layout.status] {
            assert!(layout.window.contains_rect(rect));
        }
    }

    #[test]
    fn resizing_and_maximizing_preserve_saved_ratios_and_minimum_editor() {
        let mut state = Presentation::default();
        state.dispatch(Action::ResizePanel(PanelId::Project, 4000));
        let layout = WorkbenchLayout::new(window(), &state.model());
        let width = layout.project.unwrap().width();
        let divider = layout
            .dividers
            .iter()
            .find(|d| d.panel == PanelId::Project)
            .unwrap();
        let action = divider.action(vec2(12., 0.)).unwrap();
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
