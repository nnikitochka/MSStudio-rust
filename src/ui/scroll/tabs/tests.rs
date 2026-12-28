use crate::ui::test_support::HeadlessContextExt;
use eframe::egui::{
    self, Align, Context, Event, FullOutput, Layout, Modifiers, RawInput, Shape, UiBuilder, pos2,
};

use super::*;

struct Strip {
    ctx: Context,
    time: f64,
    width: f32,
    start: Option<f32>,
}

impl Strip {
    fn new(width: f32, start: f32) -> Self {
        Self {
            ctx: Context::default(),
            time: 0.,
            width,
            start: Some(start),
        }
    }

    fn header() -> Rect {
        Rect::from_min_size(pos2(20., 20.), vec2(170., 38.))
    }

    fn frame(&mut self, wait: f64, events: Vec<Event>) -> (FullOutput, f32) {
        self.time += wait;
        let mut offset = 0.;
        let output = self.ctx.run_headless_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(320., 120.))),
                time: Some(self.time),
                events,
                ..Default::default()
            },
            |ui| {
                let header = Self::header();
                let viewport = header.shrink2(vec2(5., 0.));
                let mut tabs = ui.new_child(
                    UiBuilder::new()
                        .max_rect(viewport)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                tabs.set_clip_rect(viewport);
                let mut area = ScrollArea::horizontal()
                    .max_width(viewport.width())
                    .max_height(viewport.height())
                    .auto_shrink([false, false]);
                if let Some(start) = self.start.take() {
                    area = area.horizontal_scroll_offset(start);
                }
                offset = show_viewport(
                    &mut tabs,
                    area,
                    ui,
                    header,
                    Id::unique("tab-strip-test"),
                    |ui| {
                        ui.allocate_exact_size(vec2(self.width, 30.), Sense::hover());
                    },
                )
                .state
                .clamped_offset()
                .x;
            },
        );
        (output, offset)
    }

    fn idle(&mut self, wait: f64) -> (FullOutput, f32) {
        self.frame(wait, vec![])
    }

    fn point(&mut self, wait: f64, p: egui::Pos2) -> (FullOutput, f32) {
        self.frame(wait, vec![Event::PointerMoved(p)])
    }
}

fn press(pos: egui::Pos2, button: PointerButton, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn thumb(output: &FullOutput, rgb: u32) -> Option<Rect> {
    let fill = Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
    output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            Shape::Rect(shape) if shape.fill == fill => Some(shape.rect),
            _ => None,
        })
}

#[test]
fn top_thumb_stays_hidden_until_hover_and_disappears_when_tabs_fit() {
    let mut strip = Strip::new(640., 0.);
    let dark = 0x434344;
    let bright = 0x535455;
    let (out, _) = strip.idle(0.);
    assert!(thumb(&out, dark).is_none());
    strip.point(0.01, pos2(110., 50.));
    assert!(thumb(&strip.idle(0.14).0, dark).is_none());
    let rect = thumb(&strip.idle(0.14).0, dark).expect("появился после задержки и анимации");
    assert_eq!(rect, Rect::from_min_size(pos2(28., 22.), vec2(39., 3.)));

    let (out, _) = strip.point(0.01, pos2(30., 24.));
    assert_eq!(thumb(&out, bright).unwrap().height(), 5.);
    strip.point(0.01, pos2(220., 80.));
    assert!(thumb(&strip.idle(0.29).0, dark).is_some());
    assert!(thumb(&strip.idle(0.14).0, dark).is_none());

    strip.point(0.01, pos2(110., 50.));
    assert!(thumb(&strip.idle(0.30).0, dark).is_some());
    strip.width = 100.;
    assert!(thumb(&strip.idle(0.01).0, dark).is_none());
}

#[test]
fn top_track_pages_jumps_and_drags_in_both_directions() {
    let mut strip = Strip::new(640., 0.);
    let left = PointerButton::Primary;
    let middle = PointerButton::Middle;
    let end = pos2(180., 24.);
    strip.point(0., end);
    strip.idle(0.29);

    assert_eq!(
        strip.frame(0.01, vec![press(end, left, true)]).1,
        TRACK_STEP
    );
    assert_eq!(strip.idle(0.29).1, TRACK_STEP);
    assert_eq!(strip.idle(0.02).1, TRACK_STEP * 2.);
    assert_eq!(strip.idle(0.06).1, TRACK_STEP * 3.);
    assert_eq!(strip.point(0.01, pos2(115., 23.)).1, TRACK_STEP * 3.);
    assert_eq!(strip.idle(0.4).1, TRACK_STEP * 3.);
    assert_eq!(strip.point(0.01, end).1, TRACK_STEP * 3.);
    assert_eq!(strip.idle(0.29).1, TRACK_STEP * 3.);
    assert_eq!(strip.idle(0.02).1, 480.);
    strip.frame(0.001, vec![press(end, left, false)]);

    let start = pos2(30., 24.);
    let (out, offset) = strip.frame(
        0.01,
        vec![
            Event::PointerMoved(start),
            press(start, middle, true),
            press(start, middle, false),
        ],
    );
    assert_eq!(offset, 0.);
    assert_eq!(
        thumb(&out, 0x434344).unwrap().left(),
        Strip::header().left() + metrics::TAB_SCROLLBAR_EDGE_INSET
    );

    // Сохраняем захват при выходе мыши из полосы; обе крайние позиции достижимы.
    strip.idle(0.01);
    strip.frame(0.01, vec![press(start, left, true)]);
    assert_eq!(strip.point(0.01, pos2(300., 95.)).1, 480.);
    assert_eq!(strip.point(0.01, pos2(10., 95.)).1, 0.);
    strip.frame(0.01, vec![press(pos2(10., 95.), left, false)]);

    let bottom = pos2(165., 55.);
    assert_eq!(
        strip
            .frame(
                0.01,
                vec![Event::PointerMoved(bottom), press(bottom, left, true)]
            )
            .1,
        0.
    );
}

#[test]
fn thumb_is_grabbable_before_fade_and_press_does_not_round_offset() {
    let mut strip = Strip::new(40_000., 50.);
    let left = PointerButton::Primary;
    let handle = pos2(30., 24.);
    strip.idle(0.);
    let (out, offset) = strip.frame(
        0.01,
        vec![Event::PointerMoved(handle), press(handle, left, true)],
    );
    assert_eq!(offset, 50.);
    assert!(thumb(&out, 0x535455).is_none());
    assert!(strip.point(0.01, pos2(50., 24.)).1 > 4_000.);
}
