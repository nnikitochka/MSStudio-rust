//! Общий контроллер взаимодействий файловых деревьев, после отрисовки
//! их разных проекций. Промежутки никогда не означают корень по умолчанию.

use super::{Studio, color, drag, layout_label, metrics};
use crate::{
    presentation::{Action, ProjectRow, project_background_menu},
    ui::file_drop::DropView,
    workspace::{FolderId, TreeId, TreePanel},
};
use eframe::egui::{
    CursorIcon, Id, LayerId, Order, Pos2, Rect, Sense, Stroke, StrokeKind, Ui,
    scroll_area::ScrollAreaOutput, vec2,
};
use msstudio::projects::ServerRootId;

pub(in crate::ui) struct TreeDropAreas {
    pub panel: TreePanel,
    pub viewport: Rect,
    blank: Option<(Rect, Option<FolderId>)>,
    rows: Vec<(Rect, Option<FolderId>)>,
}

impl TreeDropAreas {
    pub(in crate::ui) fn new(
        panel: TreePanel,
        viewport: Rect,
        blank: Option<(Rect, Option<FolderId>)>,
    ) -> Self {
        Self {
            panel,
            viewport,
            blank: blank.and_then(|(bounds, folder)| {
                let clipped = bounds.intersect(viewport);
                clipped.is_positive().then_some((clipped, folder))
            }),
            rows: Vec::new(),
        }
    }

    pub(in crate::ui) fn row(&mut self, bounds: Rect, folder: Option<FolderId>) {
        let bounds = bounds.intersect(self.viewport);
        if bounds.is_positive() {
            self.rows.push((bounds, folder));
        }
    }

    fn regions(&self) -> impl Iterator<Item = (Rect, Option<FolderId>)> + '_ {
        self.rows.iter().copied().chain(self.blank)
    }

    pub(in crate::ui) fn at(&self, position: Pos2) -> Option<(Rect, Option<FolderId>)> {
        self.regions().find(|(rect, _)| rect.contains(position))
    }

    #[cfg(target_os = "linux")]
    pub(in crate::ui) fn surface_regions(&self) -> impl Iterator<Item = Rect> + '_ {
        self.regions().map(|(rect, _)| rect)
    }
}

pub(super) struct TreeInteraction<'a> {
    panel: TreePanel,
    root: Option<ServerRootId>,
    revision: u64,
    epoch: u64,
    background: Option<Option<FolderId>>,
    rows: Vec<drag::HitRow<'a>>,
}

impl<'a> TreeInteraction<'a> {
    pub(super) fn new(
        panel: TreePanel,
        root: Option<ServerRootId>,
        revision: u64,
        epoch: u64,
        background: Option<Option<FolderId>>,
    ) -> Self {
        Self {
            panel,
            root,
            revision,
            epoch,
            background,
            rows: Vec::new(),
        }
    }

    pub(super) fn scope(&self) -> Option<(TreePanel, ServerRootId, u64)> {
        Some((self.panel, self.root?, self.epoch))
    }

    pub(super) fn row(&mut self, row: &'a ProjectRow, rect: Rect, owns_press: bool) {
        if self.root.is_some() && rect.is_positive() {
            self.rows.push(drag::HitRow {
                row,
                rect,
                owns_press,
            });
        }
    }

    pub(super) fn finish(
        self,
        studio: &Studio,
        ui: &mut Ui,
        body: Rect,
        output: &ScrollAreaOutput<()>,
        content_end: f32,
        actions: &mut Vec<Action>,
    ) {
        let mut viewport = output.inner_rect.intersect(body).intersect(ui.clip_rect());
        // Плавающие полосы занимают полосу над содержимым, не фон/строку.
        let strip = metrics::SCROLLBAR_WIDTH + metrics::SCROLLBAR_EDGE_INSET + 1.;
        if output.content_size.y > output.inner_rect.height() + 0.5 {
            viewport.max.x = (viewport.max.x - strip).max(viewport.min.x);
        }
        if output.content_size.x > output.inner_rect.width() + 0.5 {
            viewport.max.y = (viewport.max.y - strip).max(viewport.min.y);
        }
        let blank = viewport.with_min_y(
            (output.inner_rect.top() + content_end - output.state.clamped_offset().y)
                .max(viewport.top()),
        );
        let mut areas = TreeDropAreas::new(
            self.panel,
            viewport,
            self.background
                .filter(|_| blank.is_positive())
                .map(|folder| (blank, folder)),
        );
        for hit in &self.rows {
            let folder = match hit.row.id {
                TreeId::Folder(id) => Some(id),
                TreeId::File(_) => hit.row.parent,
            };
            areas.row(hit.rect, folder);
        }
        let enabled = ui.is_enabled() && self.root.is_some();
        let mut move_actions = Vec::new();
        let visual = drag::frame(
            ui.ctx(),
            &studio.presentation,
            &areas,
            &self.rows,
            ui.layer_id(),
            enabled,
            &mut move_actions,
        );
        if drag::captured(ui.ctx()) {
            actions.clear();
            actions.append(&mut move_actions);
            DropView::clear(ui.ctx());
        }
        if let Some(visual) = visual {
            paint_drag(studio, ui, viewport, visual);
        }
        let drag_scroll = drag::scroll_delta(ui.ctx(), viewport);
        if drag_scroll != 0. && drag::captured(ui.ctx()) {
            let offset = output.state.clamped_offset().y;
            if (drag_scroll < 0. && offset > 0.)
                || (drag_scroll > 0.
                    && offset < (output.content_size.y - output.inner_rect.height()).max(0.))
            {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(16));
            }
        }
        if !enabled || drag::captured(ui.ctx()) {
            return;
        }

        if blank.is_positive()
            && let Some(root) = self.root
        {
            let response = ui.interact(
                blank,
                ui.make_persistent_id(("tree-background", self.panel, self.epoch, self.root)),
                Sense::click(),
            );
            if response.clicked() || response.secondary_clicked() {
                actions.push(Action::ClearTreeSelection(self.panel, root, self.epoch));
            }
            if let Some(folder) = self.background
                && let Some(entries) = project_background_menu(&studio.presentation, folder)
            {
                studio.project_blank_menu(&response, entries, actions);
            }
        }

        if let Some(root) = self.root
            && areas.regions().next().is_some()
        {
            if let Some(target) = studio
                .file_drop_position
                .filter(|_| !eframe::egui::Popup::is_any_open(ui.ctx()))
                .and_then(|position| areas.at(position))
            {
                ui.painter().rect_stroke(
                    target.0.shrink(1.),
                    metrics::TREE_SELECTION_RADIUS,
                    Stroke::new(1.5, color(studio.palette.tab_border)),
                    StrokeKind::Inside,
                );
            }
            DropView::new(self.epoch, root, self.revision, areas).show(ui.ctx());
        }
    }
}

fn paint_drag(studio: &Studio, ui: &Ui, viewport: Rect, visual: drag::Visual) {
    if let Some(destination) = visual.destination {
        ui.painter().with_clip_rect(viewport).rect_stroke(
            destination.shrink(1.),
            metrics::TREE_SELECTION_RADIUS,
            Stroke::new(1.5, color(studio.palette.tab_border)),
            StrokeKind::Inside,
        );
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else {
        ui.ctx().set_cursor_icon(CursorIcon::NotAllowed);
    }
    let painter = ui
        .ctx()
        .layer_painter(LayerId::new(Order::Tooltip, Id::unique("tree-drag-ghost")));
    let galley = layout_label(
        &painter,
        &visual.label,
        false,
        color(studio.palette.primary),
    );
    let bounds = Rect::from_min_size(
        visual.position + vec2(14., 12.),
        galley.size() + vec2(16., 8.),
    );
    painter.rect_filled(
        bounds,
        metrics::TREE_SELECTION_RADIUS,
        color(studio.palette.popup),
    );
    painter.rect_stroke(
        bounds,
        metrics::TREE_SELECTION_RADIUS,
        Stroke::new(1., color(studio.palette.outline)),
        StrokeKind::Inside,
    );
    painter.galley(
        bounds.min + vec2(8., 4.),
        galley,
        color(studio.palette.primary),
    );
}
