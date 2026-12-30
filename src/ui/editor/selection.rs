//! Общая геометрия скруглённых рядов выделения IDEA.
use eframe::egui::{Color32, Rect, epaint::Mesh, pos2};
use std::ops::Range;

const EDGE_EPSILON: f32 = 0.01;

pub(super) fn rounded_row_mesh(
    rect: Rect,
    above: Option<Rect>,
    below: Option<Rect>,
    color: Color32,
    pixels_per_point: f32,
) -> Mesh {
    let device_rect = |r: Rect| {
        let scale = |x: f32| x * pixels_per_point;
        let mut r = Rect::from_min_max(
            pos2(scale(r.left()), scale(r.top()).round()),
            pos2(scale(r.right()), scale(r.bottom()).round()),
        );
        let left = r.left().round();
        let right = r.right().round();
        // Не теряем реальное выделение шириной меньше физического пикселя.
        if left < right {
            r = r.with_min_x(left).with_max_x(right);
        }
        r
    };
    let rect = device_rect(rect);
    let above = above.map(device_rect);
    let below = below.map(device_rect);
    let radius = rect.height() / 6.;
    let corners = Corners {
        upper_left: corner(rect.left(), above, true, radius, rect.width()),
        upper_right: corner(rect.right(), above, false, radius, rect.width()),
        lower_left: corner(rect.left(), below, true, radius, rect.width()),
        lower_right: corner(rect.right(), below, false, radius, rect.width()),
    };
    let mut mesh = Mesh::default();
    RowPainter::new(rect, color, pixels_per_point).paint(&mut mesh, corners, radius);
    mesh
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

/// Горизонтальная граница квадратичной дуги SelectionLinePainter:
/// x = edge + offset × (1 − √(depth / run))². Радиус по вертикали
/// сохраняется даже у узкого перепада по горизонтали.
#[derive(Clone, Copy)]
struct Boundary {
    edge: f64,
    offset: f64,
    run: f64,
}

impl Boundary {
    fn at(self, depth: f64) -> f64 {
        let t = (depth / self.run).min(1.).sqrt();
        self.edge + self.offset * (1. - t).powi(2)
    }

    /// Первообразная нормализованного отклонения дуги от прямой.
    fn primitive(self, depth: f64) -> f64 {
        let d = depth.min(self.run);
        d * (1. - (4. / 3.) * (d / self.run).sqrt() + d / (2. * self.run))
    }

    fn segment(self, a: f64, b: f64) -> BoundarySegment {
        BoundarySegment {
            boundary: self,
            a,
            b,
            first: self.at(a),
            last: self.at(b),
            integral_a: self.primitive(a),
            integral_b: self.primitive(b),
        }
    }
}

/// Повторно используем вычисления концов дуги в текущей физической
/// полосе при интегрировании покрытия соседних пикселей.
struct BoundarySegment {
    boundary: Boundary,
    a: f64,
    b: f64,
    first: f64,
    last: f64,
    integral_a: f64,
    integral_b: f64,
}

impl BoundarySegment {
    fn min(&self) -> f64 {
        self.first.min(self.last)
    }

    fn max(&self) -> f64 {
        self.first.max(self.last)
    }

    fn integral_above(&self, x: f64) -> f64 {
        if self.max() <= x {
            return 0.;
        }
        let boundary = self.boundary;
        let (mut a, mut b) = (self.a, self.b);
        let (mut integral_a, mut integral_b) = (self.integral_a, self.integral_b);
        if self.min() < x {
            // Дуга монотонна: единственное пересечение с вертикалью.
            // Интегрируем только часть, где x границы правее вертикали.
            let fraction = ((x - boundary.edge) / boundary.offset).clamp(0., 1.);
            let cross = (boundary.run * (1. - fraction.sqrt()).powi(2)).clamp(a, b);
            if self.first > self.last {
                b = cross;
                integral_b = boundary.primitive(cross);
            } else {
                a = cross;
                integral_a = boundary.primitive(cross);
            }
        }
        (boundary.edge - x) * (b - a) + boundary.offset * (integral_b - integral_a)
    }

    /// Площадь части пикселя слева от границы, включая кривую по Y.
    /// Разность интегралов отсекает площадь правее x+1.
    fn area_before(&self, x: f64) -> f64 {
        let span = self.b - self.a;
        if x >= self.max() {
            0.
        } else if x + 1. <= self.min() {
            span
        } else {
            (self.integral_above(x) - self.integral_above(x + 1.)).clamp(0., span)
        }
    }
}

/// Рисуем непрерывный контур строк непересекающимися целыми пикселями.
/// Для дуг вычисляется площадь покрытия (не только градиент поперёк X).
/// Прямые участки, включая общий шов строк, не требуют дискретизации:
/// один прямоугольник на целую полосу и не более двух дробных краёв.
struct RowPainter {
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
    scale: f64,
    color: Color32,
}

impl RowPainter {
    fn new(rect: Rect, color: Color32, scale: f32) -> Self {
        Self {
            left: f64::from(rect.left()),
            right: f64::from(rect.right()),
            top: f64::from(rect.top()),
            bottom: f64::from(rect.bottom()),
            scale: f64::from(scale),
            color,
        }
    }

    fn rect(&self, mesh: &mut Mesh, left: f64, right: f64, top: f64, bottom: f64, coverage: f64) {
        if left < right && top < bottom && coverage > 0. {
            let at = |x, y| pos2((x / self.scale) as f32, (y / self.scale) as f32);
            let fill = self.color.gamma_multiply(coverage as f32);
            if fill != Color32::TRANSPARENT {
                mesh.add_colored_rect(Rect::from_min_max(at(left, top), at(right, bottom)), fill);
            }
        }
    }

    fn span(
        &self,
        mesh: &mut Mesh,
        left: Boundary,
        right: Boundary,
        depth: Range<f64>,
        vertical: Range<f64>,
    ) {
        let a = depth.start;
        let b = depth.end;
        let top = vertical.start;
        let bottom = vertical.end;
        let left = left.segment(a, b);
        let right = right.segment(a, b);
        let min = left.min().floor();
        let max = right.max().ceil();
        let solid_start = left.max().ceil().min(max);
        let solid_end = right.min().floor().max(solid_start);
        let partial = |start: f64, end: f64, mesh: &mut Mesh| {
            let mut x = start;
            while x < end {
                let area = right.area_before(x) - left.area_before(x);
                self.rect(mesh, x, x + 1., top, bottom, (area / (b - a)).clamp(0., 1.));
                x += 1.;
            }
        };
        partial(min, solid_start, mesh);
        self.rect(mesh, solid_start, solid_end, top, bottom, 1.);
        partial(solid_end, max, mesh);
    }

    fn rounded_edge(&self, mesh: &mut Mesh, left: f32, right: f32, run: f64, upper: bool) -> f64 {
        if left == 0. && right == 0. {
            return 0.;
        }
        let left = Boundary {
            edge: self.left,
            offset: f64::from(left),
            run,
        };
        let right = Boundary {
            edge: self.right,
            offset: -f64::from(right),
            run,
        };
        let mut depth = 0.;
        while depth < run {
            let y = if upper {
                self.top + depth
            } else {
                self.bottom - depth - 1.
            };
            self.span(mesh, left, right, depth..depth + 1., y..y + 1.);
            depth += 1.;
        }
        depth
    }

    fn paint(&self, mesh: &mut Mesh, corners: Corners, radius: f32) {
        let h = self.bottom - self.top;
        if h < 1. || self.left >= self.right {
            return;
        }
        let run = f64::from(radius).min(h / 6.);
        let (top, bottom) = if run > 0. && 2. * run.ceil() <= h {
            (
                self.rounded_edge(mesh, corners.upper_left, corners.upper_right, run, true),
                self.rounded_edge(mesh, corners.lower_left, corners.lower_right, run, false),
            )
        } else {
            (0., 0.)
        };
        if top + bottom < h {
            let straight = |edge| Boundary {
                edge,
                offset: 0.,
                run: 1.,
            };
            self.span(
                mesh,
                straight(self.left),
                straight(self.right),
                0. ..1.,
                self.top + top..self.bottom - bottom,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Pos2;

    /// Все части сетки имеют постоянный цвет и не перекрываются внутри
    /// физического пикселя. Пробуем центры пикселей, как GPU-покрытие.
    fn alpha(mesh: &Mesh, x: f32, y: f32) -> u8 {
        device_alpha(mesh, x, y, 1.)
    }

    fn device_alpha(mesh: &Mesh, x: f32, y: f32, scale: f32) -> u8 {
        let p = pos2((x + 0.5) / scale, (y + 0.5) / scale);
        let (quads, tail) = mesh.vertices.as_chunks::<4>();
        assert!(tail.is_empty());
        let mut covered = quads.iter().filter_map(|quad| {
            let rect = quad.iter().fold(Rect::NOTHING, |mut out, v| {
                out.extend_with(v.pos);
                out
            });
            rect.contains(p).then_some(quad[0].color.a())
        });
        let result = covered.next().unwrap_or(0);
        assert!(covered.next().is_none(), "двойное покрытие {p:?}");
        result
    }

    #[test]
    fn quadratic_corners_have_area_coverage_on_both_axes() {
        let upper = Rect::from_min_max(Pos2::ZERO, pos2(20., 24.));
        let fill = rounded_row_mesh(upper, None, None, Color32::BLUE, 1.);
        assert_eq!(alpha(&fill, 0., 0.), 0);
        assert_eq!(alpha(&fill, 4., 0.), 255);
        assert_eq!(alpha(&fill, 0., 4.), 255);
        assert_eq!(alpha(&fill, 1., 0.), alpha(&fill, 0., 1.));
        assert_eq!(alpha(&fill, 2., 0.), alpha(&fill, 0., 2.));
        assert!((1..255).contains(&alpha(&fill, 2., 0.)));
        // Контур после преобразования к физической сетке симметричен:
        // прежний градиент только по X не выполнял это равенство.
        for y in 0..4 {
            for x in 0..4 {
                assert_eq!(
                    alpha(&fill, x as f32, y as f32),
                    alpha(&fill, y as f32, x as f32)
                );
            }
        }
    }

    #[test]
    fn narrow_idea_steps_keep_full_vertical_run_and_continuous_seam() {
        let upper = Rect::from_min_max(pos2(0., 0.), pos2(20., 24.));
        let lower = Rect::from_min_max(pos2(0., 24.), pos2(18., 48.));
        let upper = rounded_row_mesh(upper, None, Some(lower), Color32::BLUE, 1.);
        let lower = rounded_row_mesh(
            lower,
            Some(Rect::from_min_max(pos2(0., 0.), pos2(20., 24.))),
            None,
            Color32::BLUE,
            1.,
        );
        assert_eq!(alpha(&upper, 19., 19.), 255);
        assert!(alpha(&upper, 19., 23.) < 255);
        assert!(alpha(&lower, 18., 24.) > 0);
        assert_eq!(alpha(&lower, 18., 28.), 0);
        for x in 0..17 {
            assert_eq!(alpha(&upper, x as f32, 23.), 255);
            assert_eq!(alpha(&lower, x as f32, 24.), 255);
        }
    }

    #[test]
    fn fractional_scales_keep_concave_joins_and_straight_edges_opaque() {
        let upper = Rect::from_min_max(pos2(10.27, 1.31), pos2(82.65, 23.31));
        let lower = Rect::from_min_max(pos2(10.27, 23.31), pos2(40.54, 45.31));
        for scale in [1., 1.2, 1.25, 1.375, 1.5, 2.] {
            let a = rounded_row_mesh(upper, None, Some(lower), Color32::BLUE, scale);
            let b = rounded_row_mesh(lower, Some(upper), None, Color32::BLUE, scale);
            let seam = (lower.top() * scale).round();
            let left = (lower.left() * scale).round();
            let right = (lower.right() * scale).round();
            // Даже первый столбец у общей границы — полностью закрашен
            // без серой/тёмно-синей полосы и зазора в строке стыка.
            for x in [left, left + 1., right - 4.] {
                assert_eq!(device_alpha(&a, x, seam - 1., scale), 255);
                assert_eq!(device_alpha(&b, x, seam, scale), 255);
            }
            assert_eq!(device_alpha(&b, left - 1., seam, scale), 0);
            // Вогнутая дуга расширяет короткую строку прямо у стыка,
            // затем плавно уходит в настоящий правый край.
            assert!(device_alpha(&b, right + 1., seam, scale) > 0);
            assert_eq!(
                device_alpha(&b, right, seam + (22. * scale / 6.).ceil() + 1., scale),
                0
            );
        }
    }

    #[test]
    fn subpixel_selection_retains_coverage_when_both_edges_round_to_one_coordinate() {
        let row = Rect::from_min_max(pos2(10.1, 0.), pos2(10.3, 22.));
        let fill = rounded_row_mesh(row, None, None, Color32::BLUE, 1.);
        assert!((1..255).contains(&alpha(&fill, 10., 11.)));
    }

    #[test]
    fn very_wide_straight_selection_remains_one_span_per_row() {
        let row = Rect::from_min_max(pos2(0., 22.), pos2(120_000., 44.));
        let above = row.translate(eframe::egui::vec2(0., -22.));
        let below = row.translate(eframe::egui::vec2(0., 22.));
        let fill = rounded_row_mesh(row, Some(above), Some(below), Color32::BLUE, 2.);
        assert_eq!(fill.vertices.len(), 4);
        assert_eq!(fill.calc_bounds(), row);
    }
}
