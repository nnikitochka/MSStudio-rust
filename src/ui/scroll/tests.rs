use crate::ui::test_support::HeadlessContextExt;
use eframe::egui;
use egui::{
    Context, Event, FullOutput, Modifiers, PointerButton, RawInput, Sense, Shape, pos2, vec2,
};

use super::*;

fn frame(ctx: &Context, time: f64, events: Vec<Event>) -> (FullOutput, Rect, Vec2) {
    let mut viewport = Rect::NOTHING;
    let mut offset = Vec2::ZERO;
    let output = ctx.run_headless_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(320., 240.))),
            time: Some(time),
            events,
            ..Default::default()
        },
        |ui| {
            let style = ui.style().clone();
            let area = ScrollArea::both()
                .max_width(160.)
                .max_height(120.)
                .auto_shrink([false, false])
                .show_island(ui, |ui| {
                    // Стиль вложенных областей не должен наследовать палитру бегунка.
                    assert!(Arc::ptr_eq(ui.style(), &style));
                    ui.allocate_exact_size(vec2(640., 480.), Sense::hover());
                });
            assert!(Arc::ptr_eq(ui.style(), &style));
            viewport = area.inner_rect;
            offset = area.state.clamped_offset();
        },
    );
    (output, viewport, offset)
}

fn rectangles(output: &FullOutput, fill: Color32) -> Vec<Rect> {
    output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            Shape::Rect(shape) if shape.fill == fill => Some(shape.rect),
            _ => None,
        })
        .collect()
}

fn thickness(rect: Rect) -> f32 {
    rect.width().min(rect.height())
}

#[test]
fn per_panel_bottom_insets_follow_reference_and_short_viewports() {
    assert_eq!(super::editor_bottom_inset(500.), 110);
    assert_eq!(super::editor_bottom_inset(64.), 42);
    assert_eq!(super::editor_bottom_inset(15.), 0);
    assert_eq!(super::tree_bottom_inset(500., 24.), 28.);
    assert_eq!(super::tree_bottom_inset(35., 24.), 11.);
    assert_eq!(super::tree_bottom_inset(20., 24.), 0.);
    assert_eq!(super::panel_bottom_margin().bottom, 12);
}

#[test]
fn island_bars_paint_both_axes_without_taking_space() {
    let ctx = Context::default();
    let idle = Color32::from_rgba_unmultiplied(128, 128, 128, 89);
    let hover = Color32::from_rgba_unmultiplied(128, 128, 128, 140);
    let track = Color32::from_rgba_unmultiplied(128, 128, 128, 26);
    frame(&ctx, 0., vec![]);
    let (out, viewport, _) = frame(&ctx, 1., vec![]);
    assert_eq!(viewport.size(), vec2(160., 120.));
    let bars = rectangles(&out, idle);
    assert_eq!(bars.len(), 2);
    assert!(bars.iter().all(|&bar| (thickness(bar) - 7.).abs() < 0.01));
    assert!(bars.iter().any(|bar| bar.width() > bar.height()));
    assert!(bars.iter().any(|bar| bar.height() > bar.width()));
    assert!(rectangles(&out, track).is_empty());

    for (time, point, horizontal) in [
        (
            2.,
            pos2(viewport.left() + 10., viewport.bottom() - 3.),
            true,
        ),
        (5., pos2(viewport.right() - 3., viewport.top() + 10.), false),
    ] {
        frame(&ctx, time, vec![Event::PointerMoved(point)]);
        let (out, _, _) = frame(&ctx, time + 1., vec![]);
        let hot = rectangles(&out, hover);
        assert_eq!(hot.len(), 1);
        assert_eq!(hot[0].width() > hot[0].height(), horizontal);
        assert!((thickness(hot[0]) - 7.).abs() < 0.01);
        assert_eq!(rectangles(&out, track).len(), 1);
    }

    // Перетаскивание вертикального бегунка не сдвигает горизонтальную ось.
    let handle = pos2(viewport.right() - 3., viewport.top() + 10.);
    frame(
        &ctx,
        7.,
        vec![Event::PointerButton {
            pos: handle,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
    );
    let (_, _, offset) = frame(&ctx, 8., vec![Event::PointerMoved(handle + vec2(0., 34.))]);
    assert_eq!(offset.x, 0.);
    assert!(offset.y > 0.);
}

#[test]
fn popup_reserves_fourteen_points_for_an_island_thumb_only_if_overflowing() {
    let ctx = Context::default();
    let idle = Color32::from_rgba_unmultiplied(128, 128, 128, 89);
    let frame = |time, content_height| {
        let mut viewport = Rect::NOTHING;
        let output = ctx.run_headless_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(400., 300.))),
                time: Some(time),
                ..Default::default()
            },
            |ui| {
                let outer_style = ui.style().clone();
                viewport = ScrollArea::vertical()
                    .max_width(300.)
                    .max_height(100.)
                    .auto_shrink([false, false])
                    .show_island_reserved(ui, 14., |ui| {
                        assert!(Arc::ptr_eq(ui.style(), &outer_style));
                        ui.allocate_exact_size(vec2(1., content_height), Sense::hover());
                    })
                    .inner_rect;
                assert!(Arc::ptr_eq(ui.style(), &outer_style));
            },
        );
        (viewport, rectangles(&output, idle))
    };
    frame(0., 75.);
    let (one, bars) = frame(1., 75.);
    assert!(bars.is_empty());
    assert_eq!(one.width(), 300.);
    frame(2., 185.);
    let (two, bars) = frame(3., 185.);
    assert_eq!(one.width() - two.width(), 14.);
    assert_eq!(bars.len(), 1);
    assert_eq!(bars[0].width(), 7.);
    assert_eq!(bars[0].left() - two.right(), 5.);
    assert_eq!(one.right() - bars[0].right(), 2.);
}
