//! Файловые пиктограммы в 16×16 логических координатах, без внешнего
//! растрирования, текстур и логотипов IDEA/Gradle.

use eframe::egui::{Painter, Pos2, Rect, Shape, Stroke, vec2};

use crate::{
    presentation::{FileKind, TreeItem},
    theme::Palette,
};

#[cfg(test)]
use crate::presentation::FolderKind;
#[cfg(test)]
use eframe::egui::StrokeKind;

use super::super::widgets::color;

pub(super) fn disclosure(painter: &Painter, center: Pos2, expanded: bool, palette: &Palette) {
    // Маленький тонкий chevron внутри 16×16, а не растянутый до размера hitbox.
    let points = if expanded {
        [vec2(-3.5, -1.75), vec2(0., 1.75), vec2(3.5, -1.75)]
    } else {
        [vec2(-2., -3.5), vec2(1.5, 0.), vec2(-2., 3.5)]
    };
    painter.line(
        points.into_iter().map(|point| center + point).collect(),
        Stroke::new(1., color(palette.tree.disclosure)),
    );
}

pub(super) fn tree_icon(painter: &Painter, item: TreeItem, canvas: Rect, palette: &Palette) {
    let painter = painter.with_clip_rect(painter.clip_rect().intersect(canvas));
    let point = |x: f32, y: f32| canvas.min + vec2(x, y);
    let bounds = |x1, y1, x2, y2| Rect::from_min_max(point(x1, y1), point(x2, y2));
    let line = |points: &[(f32, f32)], rgb| {
        painter.line(
            points.iter().map(|&(x, y)| point(x, y)).collect(),
            Stroke::new(1., color(rgb)),
        );
    };

    match item {
        #[cfg(test)]
        TreeItem::Folder {
            kind: FolderKind::SourceSet,
            ..
        } => {
            // Независимый силуэт бумажного самолёта для Gradle source set.
            let blue = color(palette.tree.source_set);
            painter.add(Shape::convex_polygon(
                vec![point(1., 8.), point(15., 1.), point(6., 11.)],
                blue,
                Stroke::NONE,
            ));
            painter.add(Shape::convex_polygon(
                vec![point(15., 1.), point(12., 15.), point(7.5, 11.)],
                blue,
                Stroke::NONE,
            ));
        }
        TreeItem::Folder { kind, .. } => {
            let (fill, stroke) = if kind.is_source_root() {
                (palette.tree.root_fill, palette.tree.root_stroke)
            } else {
                (palette.tree.folder_fill, palette.icon)
            };
            // Обычная папка: контур с выступом слева, одинаковая высота полотна.
            // Две выпуклые области заполнения исключают артефакты невыпуклого PathShape.
            painter.rect_filled(bounds(1.5, 4.5, 14.5, 13.5), 1.5, color(fill));
            painter.add(Shape::convex_polygon(
                vec![
                    point(1.5, 5.5),
                    point(1.5, 3.7),
                    point(2.5, 2.5),
                    point(6.3, 2.5),
                    point(9., 5.5),
                ],
                color(fill),
                Stroke::NONE,
            ));
            line(
                &[
                    (1.5, 3.8),
                    (2., 2.8),
                    (2.8, 2.5),
                    (6.2, 2.5),
                    (8.4, 4.5),
                    (13., 4.5),
                    (14.1, 4.9),
                    (14.5, 5.7),
                    (14.5, 12.2),
                    (14., 13.1),
                    (13.3, 13.5),
                    (2.7, 13.5),
                    (1.9, 13.1),
                    (1.5, 12.2),
                    (1.5, 3.8),
                ],
                stroke,
            );
            #[cfg(test)]
            match kind {
                FolderKind::Module => {
                    let badge = bounds(9.5, 9.5, 15.5, 15.5);
                    painter.rect_filled(badge.expand(0.75), 1.5, color(palette.tree.folder_fill));
                    painter.rect_filled(badge, 1.5, color(palette.tree.root_fill));
                    painter.rect_stroke(
                        badge,
                        1.5,
                        Stroke::new(1., color(palette.tree.root_stroke)),
                        StrokeKind::Middle,
                    );
                }
                #[cfg(test)]
                FolderKind::Package => {
                    painter.circle_stroke(point(6., 9.), 1.2, Stroke::new(1., color(stroke)));
                }
                #[cfg(test)]
                FolderKind::ResourcesRoot => {
                    painter.rect_filled(bounds(8.5, 9., 16., 15.5), 0.5, color(fill));
                    for y in [10.5, 12.5, 14.5] {
                        line(&[(9.5, y), (15.5, y)], palette.tree.resource);
                    }
                }
                _ => {}
            }
        }
        #[cfg(test)]
        TreeItem::File(FileKind::KotlinClass) => {
            // Круглая пиктограмма класса с небольшим языковым значком.
            painter.circle_filled(point(8., 8.), 6.5, color(palette.tree.root_fill));
            painter.circle_stroke(
                point(8., 8.),
                6.5,
                Stroke::new(1., color(palette.tree.root_stroke)),
            );
            line(
                &[
                    (10.5, 5.5),
                    (9., 4.9),
                    (7., 4.9),
                    (5.5, 6.3),
                    (5.5, 9.7),
                    (7., 11.1),
                    (9., 11.1),
                    (10.5, 10.5),
                ],
                palette.tree.root_stroke,
            );
            // Нейтральная K-буква, а не фирменная эмблема Kotlin.
            let badge = bounds(11., 10.5, 15.5, 15.5);
            painter.rect_filled(badge, 0.75, color(palette.tree.source_fill));
            painter.rect_stroke(
                badge,
                0.75,
                Stroke::new(1., color(palette.tree.source_stroke)),
                StrokeKind::Middle,
            );
            line(&[(12.25, 11.5), (12.25, 14.5)], palette.tree.source_stroke);
            line(
                &[(14.5, 11.5), (12.25, 13.), (14.5, 14.5)],
                palette.tree.source_stroke,
            );
        }
        #[cfg(test)]
        TreeItem::File(FileKind::BuildScript) => {
            // Нейтральная пиктограмма сценария, без Gradle/Kotlin логотипов.
            let shape = bounds(2.5, 2.5, 13.5, 13.5);
            painter.rect_filled(shape, 1.5, color(palette.tree.source_fill));
            painter.rect_stroke(
                shape,
                1.5,
                Stroke::new(1., color(palette.tree.source_stroke)),
                StrokeKind::Middle,
            );
            line(
                &[(5.5, 5.), (8.5, 8.), (5.5, 11.)],
                palette.tree.source_stroke,
            );
            line(&[(9., 11.), (11.5, 11.)], palette.tree.source_stroke);
        }
        TreeItem::File(FileKind::Yaml) => {
            painter.add(Shape::convex_polygon(
                vec![
                    point(3.5, 5.5),
                    point(7.5, 1.5),
                    point(12.5, 1.5),
                    point(12.5, 10.),
                    point(10., 14.5),
                    point(3.5, 14.5),
                ],
                color(palette.tree.yaml_fill),
                Stroke::NONE,
            ));
            line(
                &[
                    (10., 14.5),
                    (3.5, 14.5),
                    (3.5, 5.5),
                    (7.5, 1.5),
                    (11.5, 1.5),
                    (12.5, 2.5),
                    (12.5, 8.5),
                ],
                palette.tree.yaml_stroke,
            );
            line(
                &[(3.5, 5.5), (7.5, 5.5), (7.5, 1.5)],
                palette.tree.yaml_stroke,
            );
            line(&[(10.5, 10.), (13., 13.), (15.5, 10.)], palette.icon);
            line(&[(13., 13.), (13., 15.5)], palette.icon);
        }
        TreeItem::File(FileKind::Properties | FileKind::Configuration) => {
            let cx = point(8., 8.);
            let stroke = Stroke::new(1., color(palette.icon));
            painter.circle_stroke(cx, 4.5, stroke);
            painter.circle_stroke(cx, 1.75, stroke);
            for index in 0..6 {
                let angle = index as f32 * std::f32::consts::TAU / 6.;
                let ray = vec2(angle.cos(), angle.sin());
                painter.line_segment([cx + ray * 4.5, cx + ray * 6.25], stroke);
            }
        }
        TreeItem::File(FileKind::Image) => {
            super::super::icons::glyph(
                &painter,
                crate::presentation::Icon::Image,
                canvas.center(),
                16.,
                palette.icon,
            );
        }
        TreeItem::File(FileKind::Text | FileKind::Nbt | FileKind::Other) => {
            line(
                &[
                    (4., 1.5),
                    (10., 1.5),
                    (13., 4.5),
                    (13., 14.5),
                    (4., 14.5),
                    (4., 1.5),
                ],
                palette.icon,
            );
            line(&[(10., 1.5), (10., 4.5), (13., 4.5)], palette.icon);
            if matches!(item, TreeItem::File(FileKind::Text)) {
                line(&[(6., 8.), (11., 8.)], palette.icon);
                line(&[(6., 11.), (11., 11.)], palette.icon);
            }
        }
        TreeItem::File(FileKind::Markdown) => {
            line(
                &[(1.5, 11.5), (1.5, 4.5), (5., 9.), (8.5, 4.5), (8.5, 11.5)],
                palette.tree.root_stroke,
            );
            line(&[(13., 4.5), (13., 11.5)], palette.tree.root_stroke);
            line(
                &[(10.5, 9.), (13., 11.5), (15.5, 9.)],
                palette.tree.root_stroke,
            );
        }
    }
}
