//! Масштаб текста редактора, общий для раскладки и hit-test.
use eframe::egui::{Context, Id, text::LayoutJob};
use msstudio::appearance::AppearanceScale;

use crate::theme::metrics;

#[derive(Clone, Copy, Debug)]
pub(in crate::ui) struct Typography {
    scale: f32,
}

impl Typography {
    pub fn from_context(ctx: &Context) -> Self {
        let scale = ctx
            .data(|d| d.get_temp::<AppearanceScale>(Id::unique("editor-text-scale")))
            .unwrap_or_default();
        Self {
            scale: f32::from(scale.percent()) / 100.,
        }
    }

    pub fn apply(ctx: &Context, scale: AppearanceScale) {
        ctx.data_mut(|d| d.insert_temp(Id::unique("editor-text-scale"), scale));
    }

    pub fn factor(self) -> f32 {
        self.scale
    }

    pub fn font_size(self) -> f32 {
        metrics::BODY_SIZE * self.scale
    }

    pub fn line_height(self) -> f32 {
        (metrics::EDITOR_LINE_HEIGHT * self.scale).ceil()
    }

    pub fn caret_height(self) -> f32 {
        metrics::EDITOR_CARET_HEIGHT * self.scale
    }

    pub fn bottom_inset(self, viewport_height: f32) -> i8 {
        (5. * self.line_height())
            .min((viewport_height - self.line_height()).max(0.))
            .min(f32::from(i8::MAX))
            .floor() as i8
    }

    pub fn scale_job(self, mut job: LayoutJob) -> LayoutJob {
        for section in &mut job.sections {
            section.format.font_id.size *= self.scale;
        }
        job
    }
}
