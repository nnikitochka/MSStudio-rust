//! Отображение виртуальных строк активной IME-композиции, не меняющее исходный документ.
use super::{
    color,
    indent_guides::GuidePaint,
    surface::{
        Surface,
        composition_projection::{ProjectedLine, Projection},
    },
    viewport::{self, Viewport, VisualLine},
};
use crate::{theme::EditorPalette, workspace::PreviewText};
use eframe::egui::{Id, Pos2, Sense, Ui};
use std::ops::Range;

pub(super) struct ImeRows<'a> {
    pub ui: &'a Ui,
    pub owner: Id,
    pub document: &'a PreviewText,
    pub viewport: &'a Viewport,
    pub palette: &'a EditorPalette,
    pub projection: &'a Projection,
    pub guides: Option<&'a GuidePaint<'a>>,
}

#[derive(Default)]
pub(super) struct Bounds {
    pub eof: Option<f32>,
    pub caret: Option<Pos2>,
}

impl ImeRows<'_> {
    pub(super) fn paint(
        &self,
        content: &mut Ui,
        rows: Range<usize>,
        surface: &mut Surface<'_>,
        caret_line: &mut Option<ProjectedLine>,
    ) -> Bounds {
        let mut bounds = Bounds::default();
        for index in rows {
            let is_caret = index == self.projection.caret_row();
            let sense = Sense::click_and_drag();
            if let Some(source) = self.projection.source_row(index) {
                let visual = VisualLine::layout(
                    content.painter(),
                    self.document,
                    source,
                    None,
                    self.palette,
                    false,
                );
                let (row, response) = viewport::document_row(
                    content,
                    visual.width(self.viewport.cell_width),
                    self.viewport.typography.line_height(),
                    sense,
                );
                if index + 1 == self.projection.row_count() {
                    bounds.eof = Some(row.bottom());
                }
                visual.decorate_inline_previews(content.painter(), row);
                self.viewport
                    .gutter
                    .number(index + 1, row.center().y, false);
                let number = self.ui.interact(
                    self.viewport.gutter.hit_rect(row),
                    self.owner.with(("ime-line-number", index)),
                    sense,
                );
                let origin = visual.origin(row, self.viewport.cell_width);
                surface.collect_row_hits(
                    content,
                    &visual,
                    origin,
                    &response,
                    &number,
                    (source, self.viewport.cell_width),
                );
                if let Some(guides) = self.guides
                    && visual.first_fragment()
                {
                    let mut shapes = Vec::new();
                    guides.row(
                        source,
                        row.with_min_x(origin.x),
                        content.painter().clip_rect(),
                        &mut shapes,
                    );
                    content.painter().extend(shapes);
                }
                visual.paint(content.painter(), origin, row, self.palette, None);
            } else {
                let visual = if is_caret {
                    caret_line.take()
                } else {
                    self.projection
                        .layout(content.painter(), self.document, index, self.palette)
                };
                let Some(visual) = visual else {
                    continue;
                };
                let (row, response) = viewport::document_row(
                    content,
                    visual.width(),
                    self.viewport.typography.line_height(),
                    sense,
                );
                if index + 1 == self.projection.row_count() {
                    bounds.eof = Some(row.bottom());
                }
                if is_caret {
                    content
                        .painter()
                        .rect_filled(row, 0, color(self.palette.current_line));
                    self.viewport.gutter.highlight(row);
                }
                self.viewport
                    .gutter
                    .number(index + 1, row.center().y, is_caret);
                let number = self.ui.interact(
                    self.viewport.gutter.hit_rect(row),
                    self.owner.with(("ime-line-number", index)),
                    sense,
                );
                surface.collect_projected_hits(
                    content,
                    &visual,
                    (&response, &number),
                    visual.origin(row),
                    (index, self.projection.row_count()),
                );
                if let Some(guides) = self.guides
                    && let Some(source) = self.projection.inline_source_row(index)
                {
                    let mut shapes = Vec::new();
                    guides.projected_row(
                        source,
                        visual.galley.text(),
                        row.with_min_x(visual.origin(row).x),
                        content.painter().clip_rect(),
                        &mut shapes,
                    );
                    content.painter().extend(shapes);
                }
                if let Some(caret) = visual.paint(
                    content,
                    row,
                    self.viewport.gutter.content(),
                    self.owner,
                    surface.projection_changed(),
                    self.palette,
                ) {
                    bounds.caret = Some(caret.min);
                    surface.set_projection_cursor(caret);
                }
            }
        }
        bounds
    }
}
