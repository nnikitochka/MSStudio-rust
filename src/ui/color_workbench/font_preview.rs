//! Один игровой растр для цветовой панели; использует уже загруженный набор шрифтов.
use std::{
    borrow::Cow,
    sync::{
        Arc, Weak,
        mpsc::{self, Receiver, TryRecvError},
    },
};

use eframe::egui::{self, TextureHandle, TextureOptions};
use msstudio::minecraft_fonts::{
    FontBundle,
    render::{RasterPreview, rasterize_preview},
};
use msstudio_app::color_workbench::{GradientResult, Mode, Model, Scene};
use msstudio_editor::text_colors::{Span, StyledText};

use super::scene::{bounded_text, gradient_style};

#[derive(Clone)]
struct Identity {
    result: Weak<GradientResult>,
    bundle: Weak<FontBundle>,
    default_rgb: [u8; 3],
}

impl Identity {
    fn new(result: &Arc<GradientResult>, bundle: &Arc<FontBundle>, default_rgb: [u8; 3]) -> Self {
        Self {
            result: Arc::downgrade(result),
            bundle: Arc::downgrade(bundle),
            default_rgb,
        }
    }

    fn matches(&self, other: &Self) -> bool {
        self.result.ptr_eq(&other.result)
            && self.bundle.ptr_eq(&other.bundle)
            && self.default_rgb == other.default_rgb
    }
}

struct Pending {
    identity: Identity,
    result: Receiver<Option<RasterPreview>>,
}

pub(in crate::ui) struct FontPreviewImage {
    pub(super) texture: TextureHandle,
    pub(super) truncated: bool,
}

#[derive(Default)]
pub(in crate::ui) struct FontPreview {
    // Не повторяем безрезультатную декодировку одного и того же снимка в кадрах.
    attempted: Option<Identity>,
    pending: Option<Pending>,
    ready: Option<FontPreviewImage>,
}

impl FontPreview {
    pub(in crate::ui) fn sync(
        &mut self,
        ctx: &egui::Context,
        model: Option<&Model>,
        bundle: Option<&Arc<FontBundle>>,
    ) {
        let candidate = model
            .filter(|model| model.mode == Mode::Gradient && model.scene == Scene::Plain)
            .and_then(|model| model.gradient_result.as_ref())
            .filter(|result| !result.styled.text.is_empty())
            .zip(bundle)
            .map(|(result, bundle)| {
                let [r, g, b, _] = ctx.global_style().visuals.text_color().to_array();
                Identity::new(result, bundle, [r, g, b])
            });

        let current = |old: &Identity| candidate.as_ref().is_some_and(|new| old.matches(new));
        if !self.attempted.as_ref().is_some_and(current) {
            self.attempted = None;
            // Скрытая панель освобождает текстуру сразу. Изменённый снимок
            // не показывает растр предыдущего текста или других цветов.
            self.ready = None;
        }
        if let Some(done) = self
            .pending
            .as_ref()
            .and_then(|job| match job.result.try_recv() {
                Ok(value) => Some(value),
                Err(TryRecvError::Disconnected) => Some(None),
                Err(TryRecvError::Empty) => None,
            })
        {
            let job = self.pending.take().expect("завершённая задача");
            if current(&job.identity) {
                self.attempted = Some(job.identity);
                self.ready = done.map(|image| FontPreviewImage {
                    texture: ctx.load_texture(
                        "color-workbench-minecraft",
                        egui::ColorImage::from_rgba_unmultiplied(
                            [image.width as usize, image.height as usize],
                            &image.rgba,
                        ),
                        TextureOptions::NEAREST,
                    ),
                    truncated: image.truncated,
                });
            }
        }
        if self.pending.is_some() || self.attempted.is_some() {
            return;
        }
        let Some(identity) = candidate else {
            return;
        };
        self.attempted = Some(identity.clone());
        let worker_identity = identity.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        let wake = ctx.clone();
        if std::thread::Builder::new()
            .name("msstudio-color-workbench-font".to_owned())
            .spawn(move || {
                // Weak не продлевает жизнь набора, ещё не принятого worker.
                // Уже начатый ограниченный проход завершается перед новым.
                let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let result = worker_identity.result.upgrade()?;
                    let bundle = worker_identity.bundle.upgrade()?;
                    prepare(&result, &bundle, worker_identity.default_rgb)
                }))
                .unwrap_or(None);
                let _ = sender.send(image);
                drop(sender);
                wake.request_repaint();
            })
            .is_ok()
        {
            self.pending = Some(Pending {
                identity,
                result: receiver,
            });
        }
    }

    pub(in crate::ui) fn ready(&self) -> Option<&FontPreviewImage> {
        self.ready.as_ref()
    }
}

fn prepare(
    result: &GradientResult,
    bundle: &FontBundle,
    default_rgb: [u8; 3],
) -> Option<RasterPreview> {
    let (visible, truncated) = bounded_text(&result.styled.text);
    if visible.is_empty()
        || visible
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
    {
        return None;
    }
    let mut spans = Vec::new();
    for run in result
        .styled
        .runs
        .iter()
        .take_while(|run| run.range.start < visible.len())
    {
        let style = gradient_style(run);
        // В игровом renderer obfuscated хранится только как метаданные;
        // используем целиком статический маскированный вариант IDE вместо выдачи исходника.
        if style.obfuscated {
            return None;
        }
        spans.push(Span {
            range: run.range.start..run.range.end.min(visible.len()),
            style,
        });
    }
    let styled = StyledText {
        text: Cow::Borrowed(visible),
        spans,
        limited: truncated,
    };
    let image = rasterize_preview(bundle, &styled, default_rgb).ok()?;
    // Без примеси глифов IDE: неполный набор допустим только тогда,
    // когда именно отображаемые символы нашлись в реальных провайдерах.
    (image.fallbacks.is_empty() && image.width > 0 && image.height > 0).then_some(image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use msstudio_editor::color_workbench::{GradientText, PREVIEW_SAMPLES};

    fn result(text: &str) -> Arc<GradientResult> {
        Arc::new(GradientResult {
            styled: GradientText {
                text: text.into(),
                runs: Vec::new(),
            },
            output: None,
            bar: [[0; 3]; PREVIEW_SAMPLES],
        })
    }

    fn empty_bundle() -> Arc<FontBundle> {
        Arc::new(FontBundle {
            version: "fixture".into(),
            providers: Vec::new(),
            partial: true,
        })
    }

    #[test]
    fn changed_gradient_or_font_invalidates_raster_even_at_same_source() {
        let old = result("A");
        let fonts = empty_bundle();
        let identity = Identity::new(&old, &fonts, [1; 3]);
        assert!(identity.matches(&Identity::new(&old.clone(), &fonts.clone(), [1; 3])));
        assert!(!identity.matches(&Identity::new(&result("A"), &fonts, [1; 3])));
        assert!(!identity.matches(&Identity::new(&old, &empty_bundle(), [1; 3])));
        assert!(!identity.matches(&Identity::new(&old, &fonts, [2; 3])));
        drop(old);
        drop(fonts);
        assert!(identity.result.upgrade().is_none());
        assert!(identity.bundle.upgrade().is_none());
    }

    #[test]
    fn missing_game_glyph_is_not_labelled_as_minecraft_font() {
        assert!(prepare(&result("Ж"), &empty_bundle(), [255; 3]).is_none());
    }
}
