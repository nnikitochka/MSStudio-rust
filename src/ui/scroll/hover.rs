//! Дискретный двухсторонний hover Animator IDEA (без кадров в покое).
use eframe::egui::Ui;

const SHOW_DELAY: f64 = 0.150;
const HIDE_DELAY: f64 = 0.300;
const FADE_DURATION: f64 = 0.125;
const FADE_STEPS: f64 = 10.;
#[derive(Clone, Copy, Default)]
pub(in crate::ui) struct HoverFade {
    shown: bool,
    start: f64,
    initial: f64,
}

impl HoverFade {
    fn frame(self, now: f64) -> f64 {
        let progress = ((now - self.start) * FADE_STEPS / FADE_DURATION)
            .floor()
            .max(0.);
        if self.shown {
            (self.initial + progress).min(FADE_STEPS)
        } else {
            (self.initial - progress).max(0.)
        }
    }

    pub(in crate::ui) fn update(&mut self, ui: &Ui, now: f64, shown: bool) -> f32 {
        let frame = self.frame(now);
        if shown != self.shown {
            self.initial = frame;
            self.shown = shown;
            self.start = now
                + if shown && frame == 0. {
                    SHOW_DELAY
                } else if !shown && frame == FADE_STEPS {
                    HIDE_DELAY
                } else {
                    0.
                };
        }
        if (shown && frame < FADE_STEPS) || (!shown && frame > 0.) {
            let step = FADE_DURATION / FADE_STEPS;
            let ticks = ((now - self.start) / step).floor().max(0.);
            let delay = (self.start + (ticks + 1.) * step - now).max(0.001);
            ui.ctx().request_repaint_after_secs(delay as f32);
        }
        (frame / FADE_STEPS) as f32
    }
}
