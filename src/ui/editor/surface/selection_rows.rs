//! Видимая часть направленного выделения: одна геометрия скруглений
//! со старым редактором, не больше одного соседнего ряда за viewport.

use std::ops::Range;

use eframe::egui::{Color32, Pos2, Rect, Shape, Ui, layers::ShapeIdx, vec2};

use crate::{theme::EditorPalette, workspace::PreviewText};

use super::super::{selection, viewport::VisualLine};

pub(super) struct Fill {
    index: usize,
    row: Rect,
    rect: Rect,
    shape: ShapeIdx,
}

pub(super) fn bounds(
    document: &PreviewText,
    selected: &Range<usize>,
    visual: &VisualLine,
    (origin, row): (Pos2, Rect),
    index: usize,
    cell_width: f32,
) -> Option<Rect> {
    let fragment = visual.range();
    let start = selected.start.max(fragment.start);
    let end = selected.end.min(fragment.end);
    if start > end {
        return None;
    }
    let line = document.line_range(index);
    let newline = fragment.end == line.end
        && selected.start <= end
        && selected.end > end
        && index + 1 < document.line_count();
    if start == end && !newline {
        return None;
    }
    let left = visual.local_x(start)?;
    let right = visual.local_x(end)? + if newline { cell_width } else { 0. };
    (left < right).then(|| row.with_min_x(origin.x + left).with_max_x(origin.x + right))
}

pub(super) fn mapped_bounds(
    document: &PreviewText,
    selected: &Range<usize>,
    visual: &VisualLine,
    origin: Pos2,
    index: usize,
    cell_width: f32,
) -> Vec<Rect> {
    if selected.is_empty() {
        return Vec::new();
    }
    let range = visual.range();
    let start = selected.start.max(range.start);
    let end = selected.end.min(range.end);
    if start > end {
        return Vec::new();
    }
    let index = visual.last_source_row(index);
    let newline = range.end == document.line_range(index).end
        && selected.start <= end
        && selected.end > end
        && index + 1 < document.line_count();
    visual.range_rects(start..end, origin, if newline { cell_width } else { 0. })
}

pub(super) fn contains(
    document: &PreviewText,
    selected: &Range<usize>,
    visual: &VisualLine,
    (origin, row): (Pos2, Rect),
    index: usize,
    cell_width: f32,
    position: Pos2,
) -> bool {
    if !row.contains(position) {
        return false;
    }
    if visual.is_mapped() {
        mapped_bounds(document, selected, visual, origin, index, cell_width)
            .iter()
            .any(|rect| rect.contains(position))
    } else {
        bounds(document, selected, visual, (origin, row), index, cell_width)
            .is_some_and(|rect| rect.contains(position))
    }
}

impl Fill {
    pub(super) fn reserve(
        ui: &Ui,
        document: &PreviewText,
        selected: &Range<usize>,
        visual: &VisualLine,
        geometry: (Pos2, Rect),
        index: usize,
        cell_width: f32,
    ) -> Option<Self> {
        let rect = bounds(document, selected, visual, geometry, index, cell_width)?;
        Some(Self {
            index,
            row: geometry.1,
            rect,
            shape: ui.painter().add(Shape::Noop),
        })
    }

    pub(super) fn draw(
        rows: &[Self],
        ui: &Ui,
        document: &PreviewText,
        selected: &Range<usize>,
        cell_width: f32,
        palette: &EditorPalette,
        color: Color32,
    ) {
        let painter = ui.painter();
        let line_height =
            super::super::typography::Typography::from_context(ui.ctx()).line_height();
        if rows.is_empty() {
            return;
        }
        let outside = |index: usize, row: Rect| {
            if index >= document.line_count() {
                return None;
            }
            let line = document.line_range(index);
            if selected.start > line.end || selected.end <= line.start {
                return None;
            }
            let visual = VisualLine::layout(painter, document, index, None, palette, false);
            bounds(
                document,
                selected,
                &visual,
                (visual.origin(row, cell_width), row),
                index,
                cell_width,
            )
        };
        for (i, current) in rows.iter().enumerate() {
            let previous = i
                .checked_sub(1)
                .and_then(|i| rows.get(i))
                .filter(|other| other.index + 1 == current.index);
            let next = rows
                .get(i + 1)
                .filter(|other| other.index == current.index + 1);
            // У шва одна и та же абсолютная координата следующего
            // размещённого ряда; не складываем округлённые высоты.
            let rect = next.map_or(current.rect, |other| {
                current.rect.with_max_y(other.rect.top())
            });
            let above = previous
                .map(|other| other.rect.with_max_y(rect.top()))
                .or_else(|| {
                    (i == 0)
                        .then(|| current.index.checked_sub(1))
                        .flatten()
                        .and_then(|index| {
                            outside(index, current.row.translate(vec2(0., -line_height)))
                        })
                        .map(|r| r.with_max_y(rect.top()))
                });
            let below = next.map(|other| other.rect).or_else(|| {
                (i + 1 == rows.len())
                    .then(|| {
                        outside(
                            current.index + 1,
                            current.row.translate(vec2(0., line_height)),
                        )
                    })
                    .flatten()
            });
            let mesh =
                selection::rounded_row_mesh(rect, above, below, color, ui.pixels_per_point());
            painter.set(current.shape, Shape::mesh(mesh));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    use crate::{localization::Localization, theme::ISLAND_DARK, ui::Studio};
    use eframe::egui::{Context, RawInput, ViewportId, pos2, vec2};
    use std::path::Path;

    #[test]
    fn visible_rows_share_geometry_and_lf_uses_one_cell_at_125_percent() {
        let ctx = Context::default();
        let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let doc = PreviewText::for_path("long\ns\n\nlast".into(), Path::new("x.txt"));
        let selected = doc.line_range(0).end..doc.line_range(3).start;
        let mut input = RawInput::default();
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(1.25);
        let output = ctx.run_headless_ui(input, |ui| {
            let cell = 8.;
            let mut rows = Vec::new();
            for index in 0..doc.line_count() {
                let row =
                    Rect::from_min_size(pos2(15.2, 51.2 + index as f32 * 22.), vec2(500., 22.));
                let visual =
                    VisualLine::layout(ui.painter(), &doc, index, None, &ISLAND_DARK.editor, false);
                let fill = Fill::reserve(
                    ui,
                    &doc,
                    &selected,
                    &visual,
                    (visual.origin(row, cell), row),
                    index,
                    cell,
                );
                if index == 0 || index == 2 {
                    assert!((fill.as_ref().unwrap().rect.width() - cell).abs() < 0.01);
                }
                if index == 3 {
                    assert!(fill.is_none());
                }
                if let Some(fill) = fill {
                    rows.push(fill);
                }
            }
            assert_eq!(rows.len(), 3);
            Fill::draw(
                &rows,
                ui,
                &doc,
                &selected,
                cell,
                &ISLAND_DARK.editor,
                Color32::BLUE,
            );
        });
        let meshes = output
            .shapes
            .iter()
            .filter(|entry| matches!(&entry.shape,Shape::Mesh(mesh) if !mesh.is_empty()))
            .count();
        assert_eq!(meshes, 3);
        output.drop_without_applying_deltas();
    }
}
