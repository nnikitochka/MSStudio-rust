//! Видимая часть направленного выделения: одна геометрия скруглений
//! со старым редактором, не больше одного соседнего ряда за viewport.

use std::ops::Range;

use eframe::egui::{Color32, Pos2, Rect, Shape, Ui, layers::ShapeIdx};

use crate::workspace::PreviewText;

use super::super::{selection, viewport::VisualLine};

pub(super) struct Fill {
    index: usize,
    rect: Rect,
    shape: ShapeIdx,
    row_left: f32,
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
    if visual.is_markdown() {
        mapped_bounds(document, selected, visual, origin, index, cell_width)
            .iter()
            .any(|rect| rect.contains(position))
    } else {
        band(document, selected, visual, (origin, row), index, cell_width)
            .is_some_and(|rect| rect.contains(position))
    }
}

/// В неразрывной строке проекция исходного диапазона непрерывна:
/// скрытые коды и свёрнутые фрагменты уже учтены в карте. Берём X
/// из неё, а Y из размещённой строки, включая выбранный перевод строки.
pub(super) fn band(
    document: &PreviewText,
    selected: &Range<usize>,
    visual: &VisualLine,
    (origin, row): (Pos2, Rect),
    index: usize,
    cell_width: f32,
) -> Option<Rect> {
    if visual.is_markdown() {
        return None;
    }
    if !visual.is_mapped() {
        return bounds(document, selected, visual, (origin, row), index, cell_width);
    }
    mapped_bounds(document, selected, visual, origin, index, cell_width)
        .into_iter()
        .reduce(Rect::union)
        .map(|glyphs| Rect::from_x_y_ranges(glyphs.x_range(), row.y_range()))
        .filter(Rect::is_positive)
}

impl Fill {
    pub(super) fn reserve(ui: &Ui, index: usize, rect: Rect, row_left: f32) -> Self {
        Self {
            index,
            rect,
            shape: ui.painter().add(Shape::Noop),
            row_left,
        }
    }

    pub(super) fn draw(
        rows: &[Self],
        ui: &Ui,
        color: Color32,
        outside: impl Fn(usize, Rect, bool) -> Option<Rect>,
    ) {
        let painter = ui.painter();
        let pixels_per_point = ui.pixels_per_point();
        let same_edge = |upper: Rect, lower: Rect| {
            (upper.bottom() * pixels_per_point).round() == (lower.top() * pixels_per_point).round()
        };
        for (i, current) in rows.iter().enumerate() {
            let row = || current.rect.with_min_x(current.row_left);
            let previous = i
                .checked_sub(1)
                .and_then(|i| rows.get(i))
                .filter(|other| other.index + 1 == current.index)
                .map(|other| other.rect)
                .or_else(|| {
                    (i == 0)
                        .then(|| current.index.checked_sub(1))
                        .flatten()
                        .and_then(|index| outside(index, row(), true))
                })
                .filter(|&rect| same_edge(rect, current.rect));
            let next = rows
                .get(i + 1)
                .filter(|other| other.index == current.index + 1)
                .map(|other| other.rect)
                .or_else(|| {
                    (i + 1 == rows.len())
                        .then(|| outside(current.index + 1, row(), false))
                        .flatten()
                })
                .filter(|&rect| same_edge(current.rect, rect));

            // У соседних полос одна физическая граница; не растягиваем
            // выделение через отдельный ряд подсказки или пропуск.
            let rect = next.map_or(current.rect, |other| current.rect.with_max_y(other.top()));
            let mesh = selection::rounded_row_mesh(rect, previous, next, color, pixels_per_point);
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
    fn plain_mapped_and_inlay_seams_respect_placed_rows() {
        let ctx = Context::default();
        let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let doc = PreviewText::for_path(
            r#"plain = "ключ"
amount = 1234567
next = true"#
                .into(),
            Path::new("x.conf"),
        );
        let palette = &ISLAND_DARK.editor;
        let selected = 0..doc.text.len();
        let placed =
            [51.2, 73.2, 117.2].map(|y| Rect::from_min_size(pos2(15.2, y), vec2(500., 22.)));
        let mut input = RawInput::default();
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(1.25);
        let output = ctx.run_headless_ui(input, |ui| {
            let cell = 8.;
            let painter = ui.painter();
            let raw = VisualLine::layout(painter, &doc, 1, None, palette, false);
            let projected =
                super::super::super::folding::grouped_line(painter, &doc, 1, &raw.galley.job)
                    .expect("число отображается через карту строки");
            assert!(projected.galley.text().ends_with("1,234,567"));
            let top = VisualLine::layout(painter, &doc, 0, None, palette, false);
            let bottom = VisualLine::layout(painter, &doc, 2, None, palette, false);
            let rows = [top, projected, bottom]
                .iter()
                .zip(placed)
                .enumerate()
                .map(|(index, (visual, row))| {
                    let origin = visual.origin(row, cell);
                    let rect = band(&doc, &selected, visual, (origin, row), index, cell).unwrap();
                    assert_eq!(rect.y_range(), row.y_range());
                    assert!(contains(
                        &doc,
                        &selected,
                        visual,
                        (origin, row),
                        index,
                        cell,
                        pos2(rect.center().x, row.top()),
                    ));
                    if index == 1 {
                        assert!(
                            (rect.right() - (origin.x + visual.galley.size().x + cell)).abs()
                                < 0.001
                        );
                        let lf = doc.line_range(index).end;
                        let lf_rect =
                            band(&doc, &(lf..lf + 1), visual, (origin, row), index, cell).unwrap();
                        assert!((lf_rect.width() - cell).abs() < 0.001);
                    }
                    Fill::reserve(ui, index, rect, row.left())
                })
                .collect::<Vec<_>>();
            Fill::draw(&rows, ui, Color32::BLUE, |_, _, _| None);
        });
        let meshes: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|entry| match &entry.shape {
                Shape::Mesh(mesh) if !mesh.is_empty() => Some(mesh),
                _ => None,
            })
            .collect();
        assert_eq!(meshes.len(), 3);

        // Даже на дробном масштабе шов обычной и проецируемой строк
        // делит одну непрерывную непрозрачную полосу.
        let scale = 1.25;
        let snap = |y: f32| (y * scale).round() / scale;
        let seam = snap(placed[1].top());
        let y0 = seam - 0.5 / scale;
        let y1 = seam + 0.5 / scale;
        let opaque_bounds = |i: usize, y: f32| {
            let (quads, tail) = meshes[i].vertices.as_chunks::<4>();
            assert!(tail.is_empty());
            quads
                .iter()
                .filter_map(|quad| {
                    let r = quad.iter().fold(Rect::NOTHING, |mut out, v| {
                        out.extend_with(v.pos);
                        out
                    });
                    (quad[0].color == Color32::BLUE && r.y_range().contains(y)).then_some(r)
                })
                .reduce(Rect::union)
                .expect("непрозрачная полоса")
        };
        let above = opaque_bounds(0, y0);
        let below = opaque_bounds(1, y1);
        assert_eq!(above.left(), below.left());
        assert!(above.right().min(below.right()) > above.left());

        // Виртуальная подсказка между вторым и третьим рядами не
        // становится выделенной строкой, даже когда выбор продолжается.
        assert_eq!(meshes[1].calc_bounds().bottom(), snap(placed[1].bottom()));
        assert_eq!(meshes[2].calc_bounds().top(), snap(placed[2].top()));
        assert!(opaque_bounds(1, snap(placed[1].bottom()) - 0.5 / scale).left() > below.left());
        output.drop_without_applying_deltas();
    }

    #[test]
    fn selected_lf_after_collapsed_range_belongs_to_last_source_row() {
        use super::super::super::{folding, test_fixture};
        let ctx = Context::default();
        let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let (mut workspace, mut active) =
            test_fixture::editor("items:\n  - first\n  - second\nnext: true", "x.yml", true);
        let view = workspace.editor_folding(active.id).unwrap();
        assert!(workspace.toggle_editor_fold(
            active.id,
            active.epoch,
            active.generation,
            view.revision,
            view.index.token(),
            0
        ));
        active.folding = workspace.editor_folding(active.id);
        let output = ctx.run_headless_ui(RawInput::default(), |ui| {
            let doc = &active.document;
            let visual = folding::layout(
                ui.painter(),
                &active,
                0,
                None,
                None,
                &ISLAND_DARK.editor,
                Localization::russian(),
            );
            let tail = visual.last_source_row(0);
            assert_eq!(tail, 2);
            let row = Rect::from_min_size(Pos2::ZERO, vec2(500., visual.height()));
            let cell = 8.;
            let origin = visual.origin(row, cell);
            let end = doc.line_range(tail).end;
            let rect = band(doc, &(end..end + 1), &visual, (origin, row), 0, cell).unwrap();
            assert!((rect.width() - cell).abs() < 0.001);
            assert_eq!(rect.y_range(), row.y_range());
        });
        output.drop_without_applying_deltas();
    }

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
                let fill = band(
                    &doc,
                    &selected,
                    &visual,
                    (visual.origin(row, cell), row),
                    index,
                    cell,
                )
                .map(|rect| Fill::reserve(ui, index, rect, row.left()));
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
            Fill::draw(&rows, ui, Color32::BLUE, |_, _, _| None);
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
