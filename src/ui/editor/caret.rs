//! Геометрия и такт каретки Islands Dark; положение приходит из видимой геометрии документа.
use std::time::Duration;

use eframe::egui::{Color32, Event, Id, Pos2, Rect, Shape, Ui, pos2, vec2};

use crate::theme::metrics;

// EditorSettingsExternalizable.BLINKING_RANGE.initial в IU-262.
// Штатное мигание дискретное: 500 мс видна, 500 мс скрыта.
const HALF_PERIOD: Duration = Duration::from_millis(500);

#[derive(Clone, Copy)]
struct Blink {
    widget: Id,
    byte: usize,
    frame: u64,
    activity: f64,
}

impl Blink {
    fn observe(
        previous: Option<Self>,
        widget: Id,
        byte: usize,
        frame: u64,
        now: f64,
        activity: bool,
    ) -> Self {
        let activity = previous
            .filter(|old| {
                !activity
                    && old.widget == widget
                    && old.byte == byte
                    && frame.saturating_sub(old.frame) <= 1
                    && old.activity <= now
            })
            .map_or(now, |old| old.activity);
        Self {
            widget,
            byte,
            frame,
            activity,
        }
    }

    fn phase(self, now: f64) -> (bool, Duration) {
        let half = HALF_PERIOD.as_secs_f64();
        let phase = (now - self.activity).rem_euclid(half * 2.);
        let visible = phase < half;
        let remaining = if visible {
            half - phase
        } else {
            half * 2. - phase
        };
        (visible, Duration::from_secs_f64(remaining))
    }
}

pub(super) fn clear(ctx: &eframe::egui::Context) {
    ctx.data_mut(|data| data.remove::<Blink>(Id::unique("config-editor-caret")));
}

pub(super) fn paint_virtual(
    ui: &Ui,
    widget: Id,
    byte: usize,
    (rect, left): (Rect, f32),
    clip: Rect,
    restart: bool,
    color: Color32,
) {
    let widget = widget.with("virtual-caret");
    // Только одна текущая каретка на рабочую область. Возвращение после
    // изображения или неотрисованной вкладки начинает новый видимый такт.
    let state_id = Id::unique("config-editor-caret");
    let (now, focused, gained_focus) = ui.input(|input| {
        (
            input.time,
            input.focused && input.viewport().visible() != Some(false),
            input.events.contains(&Event::WindowFocused(true)),
        )
    });
    if !focused {
        clear(ui.ctx());
        return;
    }
    let frame = ui.ctx().cumulative_frame_nr();
    let blink = ui.ctx().data_mut(|data| {
        let blink = Blink::observe(
            data.get_temp(state_id),
            widget,
            byte,
            frame,
            now,
            restart || gained_focus,
        );
        data.insert_temp(state_id, blink);
        blink
    });

    let bar = bar_rect(
        rect.min,
        left,
        ui.pixels_per_point(),
        super::typography::Typography::from_context(ui.ctx()),
    );
    let painter = ui.painter_at(clip);
    if painter.clip_rect().intersects(bar) {
        let (visible, delay) = blink.phase(now);
        if visible {
            painter.add(bar_shape(bar, color));
        }
        // Только следующее изменение видимости, без кадрового таймера.
        ui.ctx().request_repaint_after(delay);
    }
}

fn bar_rect(
    anchor: Pos2,
    left_margin: f32,
    pixels_per_point: f32,
    typography: super::typography::Typography,
) -> Rect {
    let width = metrics::EDITOR_CARET_WIDTH;
    // IDEA-148843: закрываем один физический пиксель слева от границы
    // глифа, кроме начала строки.
    let leading = if anchor.x > left_margin {
        1. / pixels_per_point
    } else {
        0.
    };
    let inset = (typography.line_height() - typography.caret_height()) * 0.5;
    Rect::from_min_size(
        pos2(anchor.x - leading, anchor.y + inset),
        vec2(width, typography.caret_height()),
    )
}

fn bar_shape(rect: Rect, color: Color32) -> Shape {
    // EditorPainter.paintCaretBar рисует квадратичные, а не круговые углы.
    let radius = (rect.width() * 0.5).min(3.);
    let mut points = Vec::with_capacity(20);
    for (corner, entry, exit) in [
        (rect.left_top(), vec2(0., radius), vec2(radius, 0.)),
        (rect.right_top(), vec2(-radius, 0.), vec2(0., radius)),
        (rect.right_bottom(), vec2(0., -radius), vec2(-radius, 0.)),
        (rect.left_bottom(), vec2(radius, 0.), vec2(0., -radius)),
    ] {
        for step in 0..=4 {
            let t = step as f32 * 0.25;
            points.push(corner + entry * (1. - t).powi(2) + exit * t.powi(2));
        }
    }
    points.dedup();
    Shape::convex_polygon(points, color, eframe::egui::Stroke::NONE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_half_second_per_phase_without_drift() {
        let state = Blink::observe(None, Id::NULL, 0, 1, 10., false);
        assert_eq!(state.phase(10.), (true, HALF_PERIOD));
        assert_eq!(state.phase(10.25), (true, Duration::from_millis(250)));
        assert_eq!(state.phase(10.5), (false, HALF_PERIOD));
        assert_eq!(state.phase(11.), (true, HALF_PERIOD));
        assert_eq!(state.phase(72.75), (false, Duration::from_millis(250)));
    }

    #[test]
    fn movement_tab_change_or_missed_frame_restore_full_visible_phase() {
        let id = Id::unique("editor");
        let state = Blink::observe(None, id, 0, 1, 10., false);
        let same = Blink::observe(Some(state), id, 0, 2, 10.75, false);
        assert!(!same.phase(10.75).0);
        for (next_id, index, frame, restart) in [
            (id, 1, 2, false),
            (Id::unique("other"), 0, 2, false),
            (id, 0, 3, false),
            (id, 0, 2, true),
        ] {
            let next = Blink::observe(Some(state), next_id, index, frame, 10.75, restart);
            assert_eq!(next.phase(10.75), (true, HALF_PERIOD));
        }
    }

    #[test]
    fn islands_caret_uses_font_height_and_physical_horizontal_shift() {
        let start = bar_rect(
            pos2(40., 100.),
            40.,
            1.25,
            super::super::typography::Typography::from_context(&eframe::egui::Context::default()),
        );
        let in_line = bar_rect(
            pos2(50., 100.),
            40.,
            1.25,
            super::super::typography::Typography::from_context(&eframe::egui::Context::default()),
        );
        assert_eq!(start.min, pos2(40., 102.));
        assert_eq!(in_line.min, pos2(49.2, 102.));
        assert_eq!(in_line.max, pos2(51.2, 120.));
        let Shape::Path(path) = bar_shape(in_line, Color32::WHITE) else {
            panic!("Каретка должна быть замкнутым контуром");
        };
        assert_eq!(path.points[0], pos2(49.2, 103.));
        assert_eq!(path.points[2], pos2(49.45, 102.25));
        assert_eq!(path.points[4], pos2(50.2, 102.));
        assert!(path.closed);
    }
}
