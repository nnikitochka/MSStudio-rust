use eframe::egui::{Rect, pos2};

use crate::theme::metrics;

use crate::presentation::WorkbenchModel;

/// Все размеры рабочей области определяются геометрией окна, а не цветами темы.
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
        let terminal = model.terminal.is_some().then(|| {
            let height = metrics::TERMINAL_HEIGHT.min(workbench.height() * 0.46);
            Rect::from_min_max(
                pos2(workbench.left(), workbench.bottom() - height),
                workbench.max,
            )
        });
        let mut editor = workbench;
        if let Some(terminal) = terminal {
            editor.max.y = terminal.top() - metrics::ISLAND_GAP;
        }
        let project = model.project.is_some().then(|| {
            let width = (workbench.width() * 0.25).clamp(180.0, 300.0);
            let rect = Rect::from_min_max(editor.min, pos2(editor.left() + width, editor.bottom()));
            editor.min.x = rect.right() + metrics::ISLAND_GAP;
            rect
        });
        let details = model.details.is_some().then(|| {
            let rect = Rect::from_min_max(pos2(editor.right() - 189.0, editor.top()), editor.max);
            editor.max.x = rect.left() - metrics::ISLAND_GAP;
            rect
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::vec2;

    #[test]
    fn all_panels_fit_minimum_window_with_island_gaps() {
        let mut state = crate::presentation::Presentation::default();
        state.dispatch(crate::presentation::Action::TogglePanel(
            crate::presentation::PanelId::Details,
        ));
        let layout = WorkbenchLayout::new(
            Rect::from_min_size(pos2(0.0, 0.0), vec2(680.0, 420.0)),
            &state.model(),
        );
        let project = layout.project.unwrap();
        let details = layout.details.unwrap();
        let terminal = layout.terminal.unwrap();
        assert!(layout.editor.width() > 0.0);
        assert!(layout.editor.height() > 0.0);
        assert_eq!(layout.editor.left() - project.right(), metrics::ISLAND_GAP);
        assert_eq!(details.left() - layout.editor.right(), metrics::ISLAND_GAP);
        assert_eq!(terminal.top() - layout.editor.bottom(), metrics::ISLAND_GAP);
        for rect in [project, layout.editor, details, terminal, layout.status] {
            assert!(layout.window.contains_rect(rect));
        }
    }
}
