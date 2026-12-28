//! Заголовок параметров запуска с плашкой текущей сборки.
use eframe::egui::{
    self, Align, FontFamily, FontId, Label, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
    pos2, vec2,
};

use crate::{
    theme::{Palette, metrics},
    ui::widgets::{color, section},
};

fn title_font() -> FontId {
    FontId::new(15., FontFamily::Name("inter-reference-bold".into()))
}

fn badge_font() -> FontId {
    FontId::proportional(12.)
}

fn header_rects(row: Rect, title: f32, badge: f32, ellipsis: f32) -> (Rect, Rect) {
    let width = row.width().max(0.);
    let gap = metrics::LOG_DURATION_GAP.min(width);
    let badge_min = (ellipsis + 2. * metrics::LOG_DURATION_PADDING)
        .min(badge)
        .min((width - gap) * 0.5);
    // В обычном окне заголовок сохраняет естественную ширину. При
    // нехватке места оставляем рядом хотя бы многоточие названия сборки.
    let title_width = title.min((width - gap - badge_min).max(0.));
    let badge_width = badge.min((width - title_width - gap).max(0.));
    let title_rect = row.with_max_x(row.left() + title_width);
    let badge_rect = Rect::from_min_size(
        pos2(
            title_rect.right() + gap,
            row.center().y - metrics::LOG_DURATION_HEIGHT * 0.5,
        ),
        vec2(badge_width, metrics::LOG_DURATION_HEIGHT),
    );
    (title_rect, badge_rect)
}

pub(super) fn title_with_build(
    ui: &mut Ui,
    title: &str,
    build: &str,
    palette: &Palette,
) -> Option<Rect> {
    let visible_build = build.replace(['\r', '\n', '\t'], " ");
    let title_size = ui
        .painter()
        .layout_no_wrap(title.to_owned(), title_font(), color(palette.primary))
        .size();
    let badge_size = ui
        .painter()
        .layout_no_wrap(visible_build.clone(), badge_font(), color(palette.muted))
        .size();
    let ellipsis = ui
        .painter()
        .layout_no_wrap("…".to_owned(), badge_font(), color(palette.muted))
        .size()
        .x;
    let height = title_size.y.max(metrics::LOG_DURATION_HEIGHT);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let (title_rect, badge_rect) = header_rects(
        row,
        title_size.x.ceil(),
        badge_size.x.ceil() + 2. * metrics::LOG_DURATION_PADDING,
        ellipsis.ceil(),
    );

    let title_response = section(
        ui,
        "run-title",
        title_rect,
        Layout::left_to_right(Align::Center),
    )
    .add(Label::new(RichText::new(title).font(title_font())).truncate())
    .on_hover_text(title);
    #[cfg(test)]
    crate::ui::test_support::ui_lab::observe::scroll_response(
        ui,
        "run.header.title",
        &title_response,
    );
    let _ = title_response;

    // Рамка, отступы, шрифт и цвет плашки такие же, как у времени в логах.
    // Возвращаем фактический прямоугольник плашки: подсказку показывает
    // владелец захвата заголовка, доступное имя сохраняет исходное название.
    if badge_rect.width() > 2. * metrics::LOG_DURATION_PADDING {
        ui.painter().rect_stroke(
            badge_rect,
            metrics::LOG_DURATION_RADIUS,
            Stroke::new(1., color(palette.log_duration_border)),
            StrokeKind::Inside,
        );
        let badge_response = ui.interact(
            badge_rect,
            ui.make_persistent_id("run-build-badge"),
            Sense::hover(),
        );
        let label = section(
            ui,
            "run-build-name",
            badge_rect.shrink2(vec2(metrics::LOG_DURATION_PADDING, 0.)),
            Layout::left_to_right(Align::Center),
        )
        .add(
            Label::new(
                RichText::new(visible_build)
                    .font(badge_font())
                    .color(color(palette.muted)),
            )
            .truncate(),
        );
        label.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, build));
        let badge_response = badge_response.union(label);
        #[cfg(test)]
        crate::ui::test_support::ui_lab::observe::scroll_response(
            ui,
            "run.header.build",
            &badge_response,
        );
        let _ = badge_response;
        Some(badge_rect)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{theme::ISLAND_DARK, ui::test_support::HeadlessContextExt};
    use eframe::egui::{Context, Pos2, RawInput};

    #[test]
    fn long_build_badge_cannot_overlay_title_or_next_row() {
        for width in [560., 280., 120.] {
            let ctx = Context::default();
            crate::ui::widgets::configure_theme(&ctx, &ISLAND_DARK);
            let name = "Очень длинная сборка сервера с конфигурацией".repeat(50);
            ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 420.))),
                    ..Default::default()
                },
                |ui| {
                    let available = ui.available_rect_before_wrap();
                    let _ = title_with_build(ui, "Параметры запуска", &name, &ISLAND_DARK);
                    let next = ui.label("Дальше");
                    assert!(next.rect.top() > available.top());
                    assert!(
                        next.rect.top() - available.top() < 2. * metrics::DIALOG_CONTROL_HEIGHT
                    );
                },
            )
            .drop_without_applying_deltas();
            // Даже когда строковое измерение существенно шире окна,
            // геометрия выделенной под него области ограничена справа.
            let row = Rect::from_min_size(Pos2::ZERO, vec2(width, 24.));
            let (title, badge) = header_rects(row, 150., 5500., 10.);
            assert!(row.contains_rect(title));
            assert!(row.contains_rect(badge));
            assert!(title.right() < badge.left());
            assert!(badge.width() >= 10. + 2. * metrics::LOG_DURATION_PADDING);
        }
    }
}
