use eframe::egui::{Painter, Pos2, Rect, Stroke, StrokeKind, pos2};

use super::widgets::color;

pub(super) use crate::presentation::Icon;

/// Собственные контурные пиктограммы в логических координатах 20×20.
/// Растеризация выполняется общим GPU-рендерером без SVG-библиотеки и текстур.
pub(super) fn glyph(painter: &Painter, icon: Icon, center: Pos2, side: f32, rgb: u32) {
    let scale = side / 20.0;
    let point =
        |(x, y): (f32, f32)| pos2(center.x + (x - 10.0) * scale, center.y + (y - 10.0) * scale);
    let stroke = Stroke::new(1.45 * scale, color(rgb));
    let path = |points: &[(f32, f32)]| {
        painter.line(points.iter().copied().map(point).collect(), stroke);
    };
    let rect = |x1, y1, x2, y2, radius: f32| {
        painter.rect_stroke(
            Rect::from_min_max(point((x1, y1)), point((x2, y2))),
            radius * scale,
            stroke,
            StrokeKind::Middle,
        );
    };
    let circle = |x, y, radius| {
        painter.circle_stroke(point((x, y)), radius * scale, stroke);
    };

    match icon {
        Icon::Cube | Icon::Package => {
            path(&[
                (10., 2.8),
                (16.7, 6.4),
                (16.7, 13.6),
                (10., 17.2),
                (3.3, 13.6),
                (3.3, 6.4),
                (10., 2.8),
            ]);
            path(&[(3.3, 6.4), (10., 10.), (16.7, 6.4)]);
            path(&[(10., 10.), (10., 17.2)]);
            if matches!(icon, Icon::Package) {
                path(&[(6.7, 4.7), (13.3, 8.3), (13.3, 10.6)]);
            }
        }
        Icon::Plugin => {
            // expui/nodes/plugin_dark.svg: корпус вилки и два контакта.
            path(&[
                (15., 4.5),
                (8.75, 4.5),
                (6.25, 5.5),
                (4.4, 8.),
                (4.4, 12.),
                (6.25, 14.5),
                (8.75, 15.5),
                (15., 15.5),
                (15., 4.5),
            ]);
            path(&[(4.4, 8.), (1., 8.), (1., 12.), (4.4, 12.)]);
            path(&[(15., 6.9), (19., 6.9)]);
            path(&[(15., 13.1), (19., 13.1)]);
        }
        Icon::Menu => {
            for y in [5.5, 10., 14.5] {
                path(&[(4., y), (16., y)]);
            }
        }
        Icon::Plus => {
            path(&[(4., 10.), (16., 10.)]);
            path(&[(10., 4.), (10., 16.)]);
        }
        Icon::ChevronDown => path(&[(6., 8.), (10., 12.), (14., 8.)]),
        Icon::ChevronRight => path(&[(8., 6.), (12., 10.), (8., 14.)]),
        Icon::Folder | Icon::LogFolder => {
            path(&[
                (3.5, 15.5),
                (3.5, 5.3),
                (8.5, 5.3),
                (10., 7.1),
                (16.5, 7.1),
                (16.5, 15.5),
                (3.5, 15.5),
            ]);
            path(&[(3.5, 8.8), (16.5, 8.8)]);
            if matches!(icon, Icon::LogFolder) {
                for y in [10.5, 12.4, 14.3] {
                    path(&[(8., y), (14.5, y)]);
                }
            }
        }
        Icon::DependencyGraph => {
            // Геометрия пиктограммы иерархии IDEA expui/toolwindows/hierarchy_dark.svg.
            rect(6.875, 1.875, 13.125, 6.875, 0.6);
            path(&[(10., 6.875), (10., 9.375), (5.625, 9.375), (5.625, 13.125)]);
            path(&[(10., 9.375), (14.375, 9.375), (14.375, 13.125)]);
            rect(1.875, 13.125, 8.125, 18.125, 0.6);
            rect(11.875, 13.125, 18.125, 18.125, 0.6);
        }
        Icon::Related => {
            // IDEA expui/nodes/related_dark.svg: два открытых звена и перемычка.
            let curve = |points: [(f32, f32); 4]| {
                painter.add(eframe::egui::epaint::CubicBezierShape::from_points_stroke(
                    points.map(point),
                    false,
                    eframe::egui::Color32::TRANSPARENT,
                    stroke,
                ));
            };
            let link = |mirror: bool| {
                let p = |(x, y): (f32, f32)| {
                    if mirror { (20. - x, 20. - y) } else { (x, y) }
                };
                path(&[(8.4, 4.9), (10.15, 3.15)].map(p));
                curve([(10.15, 3.15), (11.85, 1.45), (14.5, 1.45), (16.15, 3.1)].map(p));
                curve([(16.15, 3.1), (17.85, 4.8), (17.85, 7.4), (16.15, 9.1)].map(p));
                path(&[(16.15, 9.1), (14.45, 10.8)].map(p));
            };
            link(false);
            link(true);
            path(&[(6.85, 13.15), (13.15, 6.85)]);
        }
        Icon::File => {
            path(&[
                (5., 3.2),
                (11., 3.2),
                (15., 7.2),
                (15., 16.8),
                (5., 16.8),
                (5., 3.2),
            ]);
            path(&[(11., 3.2), (11., 7.2), (15., 7.2)]);
            path(&[(7.5, 10.3), (12.5, 10.3)]);
            path(&[(7.5, 13.), (12.5, 13.)]);
        }
        Icon::Image => {
            rect(3., 4., 17., 16., 1.3);
            circle(12.5, 7.5, 1.3);
            path(&[
                (3.7, 14.5),
                (8., 9.5),
                (11.4, 13.),
                (13.7, 11.),
                (16.3, 14.5),
            ]);
        }
        Icon::Problems => {
            circle(10., 10., 8.25);
            painter.line_segment(
                [point((10., 6.)), point((10., 10.))],
                Stroke::new(2. * scale, color(rgb)),
            );
            painter.circle_filled(point((10., 14.)), 1.2 * scale, color(rgb));
        }
        Icon::Server => {
            rect(3., 3.8, 17., 9.1, 1.4);
            rect(3., 10.9, 17., 16.2, 1.4);
            for y in [6.45, 13.55] {
                painter.circle_filled(point((6., y)), 0.8 * scale, color(rgb));
                path(&[(9., y), (14., y)]);
            }
        }
        Icon::Colors => {
            rect(3., 4., 17., 16., 2.);
            for i in [7., 10., 13.] {
                path(&[(i, 7.), (i, 13.)]);
            }
        }
        Icon::Terminal => {
            rect(2.8, 4.4, 17.2, 15.6, 2.);
            path(&[(6.3, 7.7), (8.8, 10.), (6.3, 12.3)]);
            path(&[(10.8, 12.5), (13.8, 12.5)]);
        }
        Icon::Panel => {
            rect(3.7, 4.1, 16.3, 15.9, 1.7);
            path(&[(12., 4.4), (12., 15.6)]);
            for y in [7.6, 10.4, 13.2] {
                path(&[(6.4, y), (8.9, y)]);
            }
        }
        Icon::X => {
            path(&[(5.5, 5.5), (14.5, 14.5)]);
            path(&[(14.5, 5.5), (5.5, 14.5)]);
        }
        Icon::HideToolWindow => {
            // Отдельно от кнопки сворачивания окна: 16×16, черта по центру.
            painter.line_segment(
                [
                    center - eframe::egui::vec2(side * 0.375, 0.),
                    center + eframe::egui::vec2(side * 0.375, 0.),
                ],
                Stroke::new(side / 16., color(rgb)),
            );
        }
        Icon::Minimize => path(&[(5., 12.), (15., 12.)]),
        Icon::Maximize => rect(5.2, 5.2, 14.8, 14.8, 0.65),
        Icon::Branch => {
            circle(6., 4.3, 1.5);
            circle(6., 15.7, 1.5);
            circle(14., 5.6, 1.5);
            path(&[(6., 5.8), (6., 14.2)]);
            path(&[
                (6., 12.),
                (10., 12.),
                (12., 11.4),
                (13.3, 10.),
                (14., 8.),
                (14., 7.1),
            ]);
        }
        Icon::Restore => {
            path(&[(8., 5.), (15., 5.), (15., 12.)]);
            rect(5., 8., 12., 15., 0.6);
        }
        Icon::Stop => rect(3.125, 3.125, 16.875, 16.875, 1.5),
        Icon::Search => {
            circle(8.5, 8.5, 4.7);
            path(&[(12., 12.), (16., 16.)]);
        }
        Icon::Resources => {
            rect(3.5, 3.5, 9.0, 9.0, 0.6);
            rect(11.0, 3.5, 16.5, 9.0, 0.6);
            rect(3.5, 11.0, 9.0, 16.5, 0.6);
            rect(11.0, 11.0, 16.5, 16.5, 0.6);
        }
        Icon::Favorite => {
            let vertices: [(f32, f32); 11] = std::array::from_fn(|i| {
                let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.;
                let r = if i % 2 == 0 { 7.5 } else { 3.2 };
                (10. + r * a.cos(), 10. + r * a.sin())
            });
            path(&vertices);
        }
        Icon::Configuration => {
            for (y, x) in [(5., 8.), (10., 12.), (15., 7.)] {
                path(&[(3.5, y), (x - 1.8, y)]);
                path(&[(x + 1.8, y), (16.5, y)]);
                rect(x - 1.8, y - 2., x + 1.8, y + 2., 0.6);
            }
        }
        Icon::Settings => {
            circle(10., 10., 5.6);
            circle(10., 10., 2.2);
            for (x1, y1, x2, y2) in [
                (10., 3., 10., 4.4),
                (10., 15.6, 10., 17.),
                (3., 10., 4.4, 10.),
                (15.6, 10., 17., 10.),
                (5., 5., 6., 6.),
                (14., 14., 15., 15.),
                (5., 15., 6., 14.),
                (14., 6., 15., 5.),
            ] {
                path(&[(x1, y1), (x2, y2)]);
            }
        }
        Icon::Bell => {
            path(&[
                (5., 14.5),
                (6.6, 12.5),
                (6.6, 8.),
                (7.5, 5.5),
                (10., 4.1),
                (12.5, 5.5),
                (13.4, 8.),
                (13.4, 12.5),
                (15., 14.5),
                (5., 14.5),
            ]);
            path(&[(8.6, 16.), (10., 17.), (11.4, 16.)]);
        }
        Icon::Lock => {
            rect(5., 9., 15., 16.5, 1.);
            path(&[
                (7., 9.),
                (7., 6.3),
                (8., 4.2),
                (10., 3.4),
                (12., 4.2),
                (13., 6.3),
                (13., 9.),
            ]);
            path(&[(10., 12.), (10., 13.5)]);
        }
        Icon::Check => path(&[(4.5, 10.), (8.5, 14.), (15.5, 6.)]),
        Icon::Trash => {
            path(&[(4.2, 6.), (15.8, 6.)]);
            path(&[(7.5, 5.2), (7.5, 3.8), (12.5, 3.8), (12.5, 5.2)]);
            path(&[(5.6, 6.5), (6.6, 16.), (13.4, 16.), (14.4, 6.5)]);
            path(&[(8.6, 8.5), (9., 13.8)]);
            path(&[(11.4, 8.5), (11., 13.8)]);
        }
        Icon::Cut => {
            circle(5.5, 5.3, 2.8);
            circle(5.5, 14.7, 2.8);
            path(&[(7.9, 6.8), (17., 17.)]);
            path(&[(7.9, 13.2), (17., 3.)]);
        }
        Icon::Copy => {
            path(&[(12., 3.5), (4.5, 3.5), (4.5, 13.)]);
            rect(7.5, 6.5, 15.5, 16.5, 1.);
        }
        Icon::Paste => {
            rect(4.5, 4.5, 15.5, 16.5, 1.);
            rect(7.5, 2.8, 12.5, 6., 0.8);
            path(&[(7.5, 10.), (12.5, 10.)]);
            path(&[(7.5, 13.), (12.5, 13.)]);
        }
        Icon::More => {
            // actions/more_dark.svg: три заполненных круга 16×16, r=1.5.
            for y in [4.375, 10., 15.625] {
                painter.circle_filled(point((10., y)), 1.875 * scale, color(rgb));
            }
        }
        Icon::Rerun => {
            // Геометрия 16×16 expui/run/widget/restart_dark.svg:
            // круговая стрелка, а не второй значок запуска.
            let arc: Vec<_> = (0..=24)
                .map(|step| {
                    let angle = (-45. + -290. * step as f32 / 24.).to_radians();
                    (10. + 6.875 * angle.cos(), 10. + 6.875 * angle.sin())
                })
                .collect();
            path(&arc);
            path(&[(16.25, 1.875), (16.25, 6.875), (11.25, 6.875)]);
        }
        Icon::Run => path(&[
            (16.88, 8.92),
            (17.35, 9.40),
            (17.50, 10.),
            (17.35, 10.60),
            (16.88, 11.08),
            (5.63, 17.58),
            (4.72, 17.72),
            (4.0, 17.31),
            (3.75, 16.50),
            (3.75, 3.50),
            (4.0, 2.69),
            (4.72, 2.28),
            (5.63, 2.42),
            (16.88, 8.92),
        ]),
    }
}
