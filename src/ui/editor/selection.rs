//! Общая геометрия скруглённых рядов выделения IDEA.
use eframe::egui::{
    Color32, Rect,
    epaint::{Mesh, Vertex, WHITE_UV},
    pos2,
};
const EDGE_EPSILON: f32 = 0.01;
pub(super) fn rounded_row_mesh(
    rect: Rect,
    above: Option<Rect>,
    below: Option<Rect>,
    color: Color32,
    pixels_per_point: f32,
) -> Mesh {
    let mut mesh = Mesh::default();
    add_rounded_row(&mut mesh, rect, above, below, color, pixels_per_point);
    mesh
}

fn add_rounded_row(
    mesh: &mut Mesh,
    rect: Rect,
    above: Option<Rect>,
    below: Option<Rect>,
    color: Color32,
    pixels_per_point: f32,
) {
    let radius = rect.height() / 6.;
    let corners = Corners {
        upper_left: corner(rect.left(), above, true, radius, rect.width()),
        upper_right: corner(rect.right(), above, false, radius, rect.width()),
        lower_left: corner(rect.left(), below, true, radius, rect.width()),
        lower_right: corner(rect.right(), below, false, radius, rect.width()),
    };
    add_row(mesh, rect, corners, color, 0.5 / pixels_per_point);
}

struct Corners {
    upper_left: f32,
    upper_right: f32,
    lower_left: f32,
    lower_right: f32,
}

// Положительный радиус срезает внешний угол, отрицательный создаёт
// вогнутый стык. У совпадающих соседних границ стык остаётся прямым.
fn corner(edge: f32, adjacent: Option<Rect>, left: bool, radius: f32, width: f32) -> f32 {
    let radius = adjacent.map_or(radius, |adjacent| {
        let delta = if left {
            adjacent.left() - edge
        } else {
            edge - adjacent.right()
        };
        if delta.abs() < EDGE_EPSILON {
            0.
        } else if delta.abs() < radius * 2. {
            delta / 2.
        } else if adjacent.left() + EDGE_EPSILON < edge && edge < adjacent.right() - EDGE_EPSILON {
            -radius
        } else {
            radius
        }
    });
    radius.min(width / 2.)
}

/// Как в SelectionLinePainter IDEA: высота всех квадратичных дуг — H/6,
/// даже когда горизонтальный радиус на узкой ступени сокращён. Знак определяет
/// выпуклый или вогнутый угол; полосы стыкуются по общей границе без зазора.
fn add_row(mesh: &mut Mesh, rect: Rect, corners: Corners, color: Color32, feather: f32) {
    const CURVE_STEPS: usize = 8;
    let run = rect.height() / 6.;
    let offsets = (0..=CURVE_STEPS).map(|step| run * (step as f32 / CURVE_STEPS as f32).powi(2));
    let levels = offsets
        .clone()
        .chain(offsets.rev().map(|depth| rect.height() - depth));
    let bend = |offset: f32, depth: f32| offset * (1. - (depth / run).min(1.).sqrt()).powi(2);
    let mut previous = None;
    let mut previous_depth = -1.;
    for depth in levels {
        if depth <= previous_depth {
            continue;
        }
        previous_depth = depth;
        let bottom = rect.height() - depth;
        let left = rect.left() + bend(corners.upper_left, depth) + bend(corners.lower_left, bottom);
        let right =
            rect.right() - bend(corners.upper_right, depth) - bend(corners.lower_right, bottom);
        let y = if depth == rect.height() {
            rect.bottom()
        } else {
            rect.top() + depth
        };
        let index = mesh.vertices.len() as u32;
        let inner = feather.min((right - left).max(0.) / 2.);
        for (x, color) in [
            (left - feather, Color32::TRANSPARENT),
            (left + inner, color),
            (right - inner, color),
            (right + feather, Color32::TRANSPARENT),
        ] {
            mesh.vertices.push(Vertex {
                pos: pos2(x, y),
                uv: WHITE_UV,
                color,
            });
        }
        if let Some(previous) = previous {
            for i in 0..3 {
                mesh.add_triangle(previous + i, previous + i + 1, index + i);
                mesh.add_triangle(index + i, previous + i + 1, index + i + 1);
            }
        }
        previous = Some(index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn narrow_idea_steps_keep_full_vertical_run_and_continuous_seam() {
        // Малый перепад 2px даёт по 1px внешнего/внутреннего X-радиуса.
        // Высота обеих дуг такая же, как при широком внешнем угле: 4px.
        let upper = Rect::from_min_max(pos2(0., 0.), pos2(20., 24.));
        let lower = Rect::from_min_max(pos2(0., 24.), pos2(18., 48.));
        let mut mesh = Mesh::default();
        for (rect, above, below) in [(upper, None, Some(lower)), (lower, Some(upper), None)] {
            let corner_at = |edge, neighbor, left| corner(edge, neighbor, left, 4., rect.width());
            add_row(
                &mut mesh,
                rect,
                Corners {
                    upper_left: corner_at(rect.left(), above, true),
                    upper_right: corner_at(rect.right(), above, false),
                    lower_left: corner_at(rect.left(), below, true),
                    lower_right: corner_at(rect.right(), below, false),
                },
                Color32::BLUE,
                0.,
            );
        }
        let right = |y: f32| {
            mesh.vertices
                .iter()
                .filter(|vertex| (vertex.pos.y - y).abs() < 0.001 && vertex.color == Color32::BLUE)
                .map(|vertex| vertex.pos.x)
                .fold(0., f32::max)
        };
        assert_eq!(right(20.), 20.);
        assert_eq!(right(23.), 19.75);
        assert_eq!(right(24.), 19.);
        assert_eq!(right(25.), 18.25);
        assert_eq!(right(28.), 18.);
    }
}
