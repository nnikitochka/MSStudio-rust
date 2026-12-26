//! Верхняя плавающая полоса файловых вкладок, независимо от полос остальных панелей.

use eframe::egui::{
    Color32, Id, PointerButton, Rect, Role, ScrollArea, Sense, Ui, WidgetInfo,
    scroll_area::{ScrollAreaOutput, ScrollBarVisibility},
    style::ScrollAnimation,
    util::IdTypeMap,
    vec2,
};

use crate::theme::{ISLAND_DARK, metrics};

use super::hover::HoverFade;

const TRACK_REPEAT_DELAY: f64 = 0.300;
const TRACK_REPEAT_PERIOD: f64 = 0.060;
const TRACK_STEP: f32 = 10. * metrics::BODY_SIZE;

#[derive(Clone, Copy)]
enum TrackPress {
    Thumb {
        button: PointerButton,
        x: f32,
        offset: f32,
    },
    Page {
        direction: f32,
        next: Option<f64>,
    },
}

#[derive(Clone, Copy, Default)]
struct Interaction {
    fade: HoverFade,
    press: Option<TrackPress>,
}

#[derive(Clone, Copy)]
struct Bar {
    track: Rect,
    length: f32,
    max_offset: f32,
}

impl Bar {
    fn new(header: Rect, viewport: f32, content: f32) -> Option<Self> {
        let thickness = metrics::TAB_SCROLLBAR_HOVER_WIDTH;
        // В Swing размер бегунка округляется и ограничен двумя толщинами полосы.
        let safe_width = header.width() - 2. * metrics::TAB_SCROLLBAR_EDGE_INSET;
        if content <= viewport || safe_width <= 2. * thickness {
            return None;
        }
        let length = (safe_width * (viewport / content))
            .round()
            .max(2. * thickness);
        (length < safe_width).then_some(Self {
            track: Rect::from_min_size(
                header.min
                    + vec2(
                        metrics::TAB_SCROLLBAR_EDGE_INSET,
                        metrics::TAB_SCROLLBAR_TRACK_TOP,
                    ),
                vec2(safe_width, thickness),
            ),
            length,
            max_offset: content - viewport,
        })
    }

    fn thumb(self, offset: f32) -> Rect {
        let fraction = offset.clamp(0., self.max_offset) / self.max_offset;
        let left = self.track.left() + (fraction * self.travel()).round().min(self.travel());
        self.track.with_min_x(left).with_max_x(left + self.length)
    }

    fn travel(self) -> f32 {
        self.track.width() - self.length
    }

    fn offset_at(self, x: f32, grip: f32) -> f32 {
        let fraction = ((x - grip - self.track.left()) / self.travel()).clamp(0., 1.);
        (fraction * self.max_offset).round().min(self.max_offset)
    }
}

fn state_id(epoch: u64) -> Id {
    Id::unique(("editor-tabs-bar", epoch))
}

pub(in crate::ui) fn clear(data: &mut IdTypeMap, epoch: u64) {
    data.remove::<Interaction>(state_id(epoch));
}

pub(in crate::ui) fn show<R>(
    ui: &mut Ui,
    area: ScrollArea,
    overlay: &Ui,
    header: Rect,
    epoch: u64,
    contents: impl FnOnce(&mut Ui) -> R,
) -> ScrollAreaOutput<R> {
    let id = state_id(epoch);
    let mut paint = None;
    // Штатный ScrollArea остаётся источником смещения, колеса, trackpad и раскрытия вкладки.
    // Нижняя полоса отключена вместе с её зоной ввода. Верхняя передаёт только дельту.
    let output = area
        .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden)
        .animated(false)
        .show_viewport(ui, |ui, viewport| {
            let result = contents(ui);
            if let Some(bar) = Bar::new(header, viewport.width(), ui.min_size().x)
                && ui.is_enabled()
                && overlay.is_rect_visible(header)
            {
                let offset = viewport.left();
                let thumb = bar.thumb(offset);
                let mut state = ui
                    .ctx()
                    .data_mut(|data| data.get_temp::<Interaction>(id))
                    .unwrap_or_default();
                let (
                    now,
                    latest,
                    press_origin,
                    primary_press,
                    middle_press,
                    primary_down,
                    middle_down,
                    primary_release,
                    middle_release,
                ) = ui.input(|input| {
                    let mouse = &input.pointer;
                    (
                        input.time,
                        mouse.latest_pos(),
                        mouse.press_origin(),
                        mouse.button_pressed(PointerButton::Primary),
                        mouse.button_pressed(PointerButton::Middle),
                        mouse.primary_down(),
                        mouse.middle_down(),
                        mouse.button_released(PointerButton::Primary),
                        mouse.button_released(PointerButton::Middle),
                    )
                });
                if state.press.is_some_and(|press| match press {
                    TrackPress::Thumb {
                        button: PointerButton::Middle,
                        ..
                    } => !middle_down && !middle_release,
                    TrackPress::Thumb { .. } => !primary_down && !primary_release,
                    TrackPress::Page { .. } => !primary_down,
                }) {
                    state.press = None;
                }
                let shown = overlay.rect_contains_pointer(header) || state.press.is_some();
                let opacity = state.fade.update(ui, now, shown);
                // IDEA пропускает ввод через невидимую дорожку, кроме захвата самого бегунка.
                let hit_rect = if opacity > 0. || state.press.is_some() {
                    bar.track
                } else {
                    thumb
                };
                let response = overlay.interact(hit_rect, id, Sense::click_and_drag());
                response.widget_info(|| WidgetInfo::new(Role::ScrollBar));
                let mut target = offset;
                if (response.is_pointer_button_down_on()
                    || response.clicked_by(PointerButton::Primary)
                    || response.clicked_by(PointerButton::Middle))
                    && (primary_press || middle_press)
                    && let Some(p) = press_origin.or(latest)
                    && hit_rect.contains(p)
                {
                    let button = if middle_press {
                        PointerButton::Middle
                    } else {
                        PointerButton::Primary
                    };
                    if thumb.contains(p) || middle_press {
                        // Обычный захват не округляет текущее смещение даже у очень длинного списка.
                        let origin = if thumb.contains(p) {
                            offset
                        } else {
                            bar.offset_at(p.x, bar.length * 0.5)
                        };
                        state.press = Some(TrackPress::Thumb {
                            button,
                            x: p.x,
                            offset: origin,
                        });
                    } else {
                        let direction = if p.x < thumb.left() { -1. } else { 1. };
                        target += direction * TRACK_STEP;
                        state.press = Some(TrackPress::Page {
                            direction,
                            next: Some(now + TRACK_REPEAT_DELAY),
                        });
                    }
                }
                if let Some(p) = latest {
                    match state.press {
                        Some(TrackPress::Thumb { button, x, offset }) => {
                            target = offset + ((p.x - x) * bar.max_offset / bar.travel()).round();
                            if !(if button == PointerButton::Middle {
                                middle_down
                            } else {
                                primary_down
                            }) {
                                state.press = None;
                            }
                        }
                        Some(TrackPress::Page {
                            direction,
                            mut next,
                        }) => {
                            let moved = bar.thumb(target);
                            let before = direction < 0. && p.x < moved.left() && target > 0.;
                            let after =
                                direction > 0. && p.x > moved.right() && target < bar.max_offset;
                            if before || after {
                                let timer = next.get_or_insert(now + TRACK_REPEAT_DELAY);
                                if now >= *timer {
                                    target += direction * TRACK_STEP;
                                    *timer = now + TRACK_REPEAT_PERIOD;
                                }
                                ui.ctx()
                                    .request_repaint_after_secs((*timer - now).max(0.001) as f32);
                            } else {
                                // Когда бегунок догнал указатель, таймер останавливается,
                                // но дальнейшее движение мыши может возобновить прокрутку.
                                next = None;
                            }
                            state.press =
                                primary_down.then_some(TrackPress::Page { direction, next });
                        }
                        None => {}
                    }
                }
                let delta = offset - target.clamp(0., bar.max_offset);
                if delta != 0. {
                    ui.scroll_with_delta_animation(vec2(delta, 0.), ScrollAnimation::none());
                }
                let hot = state
                    .press
                    .is_some_and(|press| matches!(press, TrackPress::Thumb { .. }))
                    || (response.contains_pointer() && latest.is_some_and(|p| thumb.contains(p)));
                if opacity > 0. {
                    paint = Some((bar, opacity, hot));
                }
                ui.ctx().data_mut(|data| data.insert_temp(id, state));
            } else {
                ui.ctx().data_mut(|data| clear(data, epoch));
            }
            result
        });
    if let Some((bar, opacity, hot)) = paint {
        let height = if hot {
            metrics::TAB_SCROLLBAR_HOVER_WIDTH
        } else {
            metrics::TAB_SCROLLBAR_IDLE_WIDTH
        };
        let thumb = bar
            .thumb(output.state.clamped_offset().x)
            .with_max_y(bar.track.top() + height);
        let [r, g, b, _] = ISLAND_DARK.tab_scroll_thumb.to_be_bytes();
        let idle = Color32::from_rgb(r, g, b);
        let color = if hot {
            let [r, g, b, _] = ISLAND_DARK.tab_scroll_thumb_hover.to_be_bytes();
            idle.lerp_to_gamma(Color32::from_rgb(r, g, b), opacity)
        } else {
            idle.gamma_multiply(opacity)
        };
        overlay
            .painter()
            .with_clip_rect(header.intersect(overlay.clip_rect()))
            .rect_filled(thumb, height * 0.5, color);
    }
    output
}

#[cfg(test)]
mod tests;
