use eframe::egui;
use egui::{
    Context, Event, FullOutput, Modifiers, PointerButton, RawInput, Sense, Shape, pos2, vec2,
};

use super::*;

fn frame(ctx: &Context, kind: BarKind, time: f64, events: Vec<Event>) -> (FullOutput, Rect, Vec2) {
    let mut viewport = Rect::NOTHING;
    let mut offset = Vec2::ZERO;
    let output = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(320., 240.))),
            time: Some(time),
            events,
            ..Default::default()
        },
        |ui| {
            let style = ui.style().clone();
            let area = match kind {
                BarKind::Pane => ScrollArea::both(),
                BarKind::Tabs => ScrollArea::horizontal(),
            }
            .max_width(160.)
            .max_height(120.)
            .auto_shrink([false, false]);
            let contents = |ui: &mut Ui| {
                // Цвета кнопок и стиль вложенных областей не должны наследовать палитру бегунка.
                assert!(Arc::ptr_eq(ui.style(), &style));
                let size = match kind {
                    BarKind::Pane => vec2(640., 480.),
                    BarKind::Tabs => vec2(640., 32.),
                };
                ui.allocate_exact_size(size, Sense::hover());
            };
            let area = match kind {
                BarKind::Pane => area.show_island(ui, contents),
                BarKind::Tabs => area.show_file_tabs(ui, contents),
            };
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
fn island_bars_paint_both_axes_without_taking_space() {
    let ctx = Context::default();
    let idle = Color32::from_rgba_unmultiplied(128, 128, 128, 89);
    let hover = Color32::from_rgba_unmultiplied(128, 128, 128, 140);
    let track = Color32::from_rgba_unmultiplied(128, 128, 128, 26);
    frame(&ctx, BarKind::Pane, 0., vec![]);
    let (out, viewport, _) = frame(&ctx, BarKind::Pane, 1., vec![]);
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
        frame(&ctx, BarKind::Pane, time, vec![Event::PointerMoved(point)]);
        let (out, _, _) = frame(&ctx, BarKind::Pane, time + 1., vec![]);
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
        BarKind::Pane,
        7.,
        vec![Event::PointerButton {
            pos: handle,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
    );
    let (_, _, offset) = frame(
        &ctx,
        BarKind::Pane,
        8.,
        vec![Event::PointerMoved(handle + vec2(0., 34.))],
    );
    assert_eq!(offset.x, 0.);
    assert!(offset.y > 0.);
}

#[test]
fn tabs_have_their_own_thin_bar_and_no_idle_track() {
    let ctx = Context::default();
    let idle = Color32::from_rgb(0x43, 0x43, 0x44);
    let hover = Color32::from_rgb(0x53, 0x54, 0x55);
    frame(&ctx, BarKind::Tabs, 0., vec![]);
    let (out, viewport, _) = frame(&ctx, BarKind::Tabs, 1., vec![]);
    assert!(rectangles(&out, idle).is_empty());
    let center = viewport.center();
    frame(&ctx, BarKind::Tabs, 2., vec![Event::PointerMoved(center)]);
    let (out, _, _) = frame(&ctx, BarKind::Tabs, 3., vec![]);
    let bar = rectangles(&out, idle);
    assert_eq!(bar.len(), 1);
    assert!((bar[0].height() - 3.).abs() < 0.01);

    let handle = pos2(viewport.left() + 10., viewport.bottom() - 2.);
    frame(&ctx, BarKind::Tabs, 4., vec![Event::PointerMoved(handle)]);
    let (out, _, _) = frame(&ctx, BarKind::Tabs, 5., vec![]);
    let bar = rectangles(&out, hover);
    assert_eq!(bar.len(), 1);
    assert!((bar[0].height() - 5.).abs() < 0.01);
}
