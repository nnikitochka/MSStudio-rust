//! Масштаб текста редактора, общий для раскладки и hit-test.
use eframe::egui::{Context, FontFamily, Id, text::LayoutJob};
use msstudio::appearance::AppearanceScale;

use crate::theme::metrics;

const COMMENT_ITALIC: &str = "editor-comment-italic";

pub(in crate::ui) fn comment_italic_family() -> FontFamily {
    FontFamily::Name(COMMENT_ITALIC.into())
}

#[derive(Clone, Copy, Debug)]
pub(in crate::ui) struct Typography {
    scale: f32,
    comment_italic: bool,
}

impl Typography {
    pub fn from_context(ctx: &Context) -> Self {
        let (scale, comment_italic) = ctx.data(|d| {
            (
                d.get_temp::<AppearanceScale>(Id::unique("editor-text-scale"))
                    .unwrap_or_default(),
                d.get_temp::<bool>(Id::unique(COMMENT_ITALIC))
                    .unwrap_or_default(),
            )
        });
        Self {
            scale: f32::from(scale.percent()) / 100.,
            comment_italic,
        }
    }

    pub fn install_comment_italic(ctx: &Context) {
        ctx.data_mut(|d| d.insert_temp(Id::unique(COMMENT_ITALIC), true));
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
            // Запасной вариант только у встраиваемого/test-сценария,
            // где графическое окружение ещё не зарегистрировало семейство.
            if !self.comment_italic
                && matches!(&section.format.font_id.family, FontFamily::Name(name) if &**name == COMMENT_ITALIC)
            {
                section.format.font_id.family = FontFamily::Monospace;
                section.format.italics = true;
            }
        }
        job
    }
}
