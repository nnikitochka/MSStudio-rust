//! Один непрерывный контур из подложек доказанных элементов списка.

use eframe::egui::{
    Color32, CornerRadius, Rect, Shape,
    epaint::{BandPoint, BandShape, RectShape},
};

const INSET: f32 = 2.;
const RADIUS: u8 = 4;
pub(in crate::ui::editor) const CAP_HEIGHT: f32 = INSET + RADIUS as f32;

pub(in crate::ui::editor) fn inset(mark: Rect, row: Rect) -> Rect {
    mark.with_min_y(row.top() + INSET)
        .with_max_y(row.bottom() - INSET)
}

pub(in crate::ui::editor) fn tint() -> Color32 {
    let palette = crate::theme::ISLAND_DARK;
    let (background, foreground) = (
        crate::ui::widgets::color(palette.island),
        crate::ui::widgets::color(palette.editor.text),
    );
    let mix = |a: u8, b: u8| (f32::from(a) * 0.92 + f32::from(b) * 0.08).round() as u8;
    Color32::from_rgb(
        mix(background.r(), foreground.r()),
        mix(background.g(), foreground.g()),
        mix(background.b(), foreground.b()),
    )
}

pub(in crate::ui::editor) fn pill(rect: Rect, tint: Color32) -> Shape {
    RectShape::filled(rect, CornerRadius::same(RADIUS), tint).into()
}

#[derive(Clone, Copy)]
struct Mark {
    line: usize,
    list: super::ListKey,
    row: Rect,
    rect: Rect,
}

impl Mark {
    fn joins(self, next: Self) -> bool {
        self.list.revision == next.list.revision
            && self.list.member.list_start == next.list.member.list_start
            && self.list.member.next_item_start == Some(next.list.member.item_start)
            && self.line + 1 == next.line
            && self.row.bottom() == next.row.top()
            && self.rect.left() < next.rect.right()
            && next.rect.left() < self.rect.right()
    }
}

#[derive(Default)]
pub(in crate::ui::editor) struct Backdrops {
    run: Vec<Mark>,
    shapes: Vec<Shape>,
}

impl Backdrops {
    pub(in crate::ui::editor) fn push(
        &mut self,
        line: usize,
        row: Rect,
        list: Option<(super::ListKey, Rect)>,
    ) {
        let next = list.and_then(|(list, rect)| {
            rect.is_positive().then_some(Mark {
                line,
                list,
                row,
                rect,
            })
        });
        if self
            .run
            .last()
            .is_some_and(|last| next.is_none_or(|next| !last.joins(next)))
        {
            self.close_run();
        }
        if let Some(next) = next {
            self.run.push(next);
        }
    }

    pub(in crate::ui::editor) fn finish(mut self) -> Shape {
        self.close_run();
        Shape::Vec(self.shapes)
    }

    fn close_run(&mut self) {
        match self.run.as_slice() {
            [] => return,
            [only] => self.shapes.push(pill(only.rect, tint())),
            run => self.shapes.push(band(run, tint()).into()),
        }
        self.run.clear();
    }
}

fn point(y: f32, left: f32, right: f32) -> BandPoint {
    // BandShape ориентирован по x; поворот на 90° даёт продольную ось по y.
    BandPoint::new(y, -right..=-left)
}

fn cap(points: &mut Vec<BandPoint>, rect: Rect, top: bool) {
    let radius = f32::from(RADIUS)
        .min(rect.height() / 2.)
        .min(rect.width() / 2.);
    let edge = |step: u8| {
        let angle = std::f32::consts::FRAC_PI_2 * f32::from(step) / 4.;
        let dy = radius * (1. - angle.cos());
        let dx = radius * (1. - angle.sin());
        let y = if top {
            rect.top() + dy
        } else {
            rect.bottom() - dy
        };
        point(y, rect.left() + dx, rect.right() - dx)
    };
    if top {
        points.extend((0..=4).map(edge));
    } else {
        points.extend((0..=4).rev().map(edge));
    }
}

fn band(run: &[Mark], tint: Color32) -> BandShape {
    let mut points = Vec::with_capacity(run.len() * 3 + 7);
    cap(&mut points, run[0].rect, true);
    for [above, below] in run.array_windows() {
        let a = above.rect;
        let b = below.rect;
        // Соединяем только общую ширину в прежних вертикальных полях:
        // фон длинного значения не растекается под кавычки короткого.
        points.push(point(a.bottom(), a.left(), a.right()));
        points.push(point(
            above.row.bottom(),
            a.left().max(b.left()),
            a.right().min(b.right()),
        ));
        points.push(point(b.top(), b.left(), b.right()));
    }
    cap(
        &mut points,
        run.last().expect("непустая группа").rect,
        false,
    );
    BandShape::filled(points, tint)
        .with_angle_and_pivot(std::f32::consts::FRAC_PI_2, eframe::egui::Pos2::ZERO)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;
    use msstudio::editor_engine::EditorBuffer;
    use msstudio_app::workspace::color_preview_value::ListMember;

    fn mark(line: usize, list: u32, left: f32, right: f32, gap: f32) -> Mark {
        let y = line as f32 * 20.25 + gap;
        let row = Rect::from_min_max(pos2(0., y), pos2(300., y + 20.25));
        Mark {
            line,
            list: super::super::ListKey {
                revision: EditorBuffer::new_read_only(String::new())
                    .unwrap()
                    .revision(),
                member: ListMember {
                    list_start: list,
                    item_start: line as u32 * 10,
                    next_item_start: Some((line as u32 + 1) * 10),
                },
            },
            row,
            rect: inset(
                Rect::from_min_max(pos2(left, y), pos2(right, y + 20.25)),
                row,
            ),
        }
    }

    fn backdrop(marks: &[Mark]) -> Vec<Shape> {
        let mut backdrops = Backdrops::default();
        for m in marks {
            backdrops.push(m.line, m.row, Some((m.list, m.rect)));
        }
        let Shape::Vec(shapes) = backdrops.finish() else {
            panic!("слой подложек")
        };
        shapes
    }

    #[test]
    fn list_backdrop_meets_at_shared_width_without_interior_aa_seams() {
        let a = mark(0, 7, 18., 180., 0.);
        let mut b = mark(1, 7, 32., 90., 0.);
        let mut c = mark(2, 7, 30., 210., 0.);
        b.list.revision = a.list.revision;
        c.list.revision = a.list.revision;
        let layer = backdrop(&[a, b, c]);
        let [Shape::Band(shape)] = layer.as_slice() else {
            panic!("ожидался один контур")
        };
        assert_eq!(shape.points[0].x, a.rect.top());
        assert_eq!(shape.points.last().unwrap().x, c.rect.bottom());
        assert!(shape.points.windows(2).all(|p| p[0].x < p[1].x));

        for mark in [a, b] {
            let join = shape
                .points
                .iter()
                .find(|p| p.x == mark.row.bottom())
                .unwrap();
            assert_eq!(join.y.min, -90.);
            assert_eq!(join.y.max, -32.);
        }
        let mut mesh = eframe::egui::epaint::Mesh::default();
        let mut tessellator =
            eframe::egui::epaint::Tessellator::new(1.5, Default::default(), [64, 64], Vec::new());
        tessellator.tessellate_band(shape, &mut mesh);
        assert!(mesh.is_valid() && !mesh.indices.is_empty());
        // В точке соединения есть геометрия только общего контура,
        // а не прозрачные кромки двух независимых прямоугольников.
        assert!(mesh.vertices.iter().all(|v| {
            v.color != Color32::TRANSPARENT
                || (v.pos.x - 60.).abs() > 5.
                || [a.row.bottom(), b.row.bottom()]
                    .iter()
                    .all(|y| (v.pos.y - y).abs() > 1.)
        }));
    }

    #[test]
    fn list_backdrop_splits_different_owners_revisions_or_unrendered_neighbors() {
        let a = mark(0, 7, 18., 180., 0.);
        let mut b = mark(1, 7, 32., 90., 0.);
        assert!(matches!(
            backdrop(&[a, b]).as_slice(),
            [Shape::Rect(_), Shape::Rect(_)]
        ));
        b.list.revision = a.list.revision;
        assert!(matches!(backdrop(&[a, b]).as_slice(), [Shape::Band(_)]));
        b.list.member.list_start = 8;
        assert!(matches!(
            backdrop(&[a, b]).as_slice(),
            [Shape::Rect(_), Shape::Rect(_)]
        ));
        b.list.member.list_start = 7;
        b.list.member.item_start += 1;
        assert!(matches!(
            backdrop(&[a, b]).as_slice(),
            [Shape::Rect(_), Shape::Rect(_)]
        ));
        b.list.member.item_start -= 1;
        b.line += 1;
        assert!(matches!(
            backdrop(&[a, b]).as_slice(),
            [Shape::Rect(_), Shape::Rect(_)]
        ));
        b.line -= 1;
        b.row = b.row.translate(eframe::egui::vec2(0., 4.));
        assert!(matches!(
            backdrop(&[a, b]).as_slice(),
            [Shape::Rect(_), Shape::Rect(_)]
        ));
    }
}
