//! Просмотр растра: единственная текстура текущей вкладки, без файлового I/O.
use std::{
    cell::Cell,
    sync::{Arc, Weak},
};

use eframe::egui::{
    Align, Button, Color32, ColorImage, Context, Layout, Painter, Rect, ScrollArea, Sense,
    TextureFilter, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2,
};
use msstudio::image_preview::ImagePreview;

use crate::{localization::Key, presentation::EditorImage, theme::metrics};

use super::super::{
    Studio,
    widgets::{color, section},
};

#[derive(Default)]
pub(in crate::ui) struct ImageTextureCache {
    active: Option<ImageTexture>,
}

struct ImageTexture {
    // Слабая ссылка не удерживает декодированный буфер после закрытия вкладки.
    source: Weak<ImagePreview>,
    handle: Option<TextureHandle>,
    transparent: bool,
    actual_size: Cell<bool>,
}

impl ImageTextureCache {
    pub(in crate::ui) fn sync(&mut self, ctx: &Context, model: Option<&EditorImage>) {
        let Some(data) = model.and_then(|image| image.data.as_ref()) else {
            self.active = None;
            return;
        };
        let source = Arc::downgrade(data);
        if self
            .active
            .as_ref()
            .is_some_and(|texture| texture.source.ptr_eq(&source))
        {
            return;
        }
        self.active = None;
        let size = [data.width as usize, data.height as usize];
        let limit = ctx.input(|input| input.max_texture_side);
        let handle = (size[0] <= limit && size[1] <= limit).then(|| {
            ctx.load_texture(
                "active-image-preview",
                ColorImage::from_rgba_unmultiplied(size, &data.rgba),
                // Пиксельные текстуры Minecraft остаются чёткими при увеличении.
                TextureOptions {
                    magnification: TextureFilter::Nearest,
                    ..TextureOptions::LINEAR
                },
            )
        });
        self.active = Some(ImageTexture {
            source,
            handle,
            transparent: data
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] != 255),
            actual_size: Cell::new(false),
        });
    }
}

impl Studio {
    pub(super) fn image_view(&self, ui: &mut Ui, body: Rect, model: &EditorImage) {
        let Some((data, texture)) = model.data.as_ref().zip(self.image_texture.active.as_ref())
        else {
            self.image_message(ui, body, model.notice);
            return;
        };
        let Some(handle) = texture.handle.as_ref() else {
            self.image_message(ui, body, Key::ImageTextureLimit);
            return;
        };
        let header = body
            .with_max_y((body.top() + 30.).min(body.bottom()))
            .shrink2(vec2(8., 2.));
        let mut controls = section(
            ui,
            "image-view-controls",
            header,
            Layout::left_to_right(Align::Center),
        );
        for (actual, label) in [(false, Key::ImageFit), (true, Key::ImageActualSize)] {
            let response = controls.add(
                Button::new(self.localization.text(label))
                    .selected(texture.actual_size.get() == actual),
            );
            if response.clicked() {
                texture.actual_size.set(actual);
            }
            controls.add_space(6.);
        }
        let body = body.with_min_y(header.bottom() + 2.);
        if !body.is_positive() {
            return;
        }
        let original = vec2(data.width as f32, data.height as f32) / ui.ctx().pixels_per_point();
        if texture.actual_size.get() {
            let mut view = section(ui, "image-view-scroll", body, Layout::top_down(Align::Min));
            ScrollArea::both()
                .id_salt((model.epoch, model.id, "image-actual-size"))
                .auto_shrink([false, false])
                .show(&mut view, |ui| {
                    let extent = (original + vec2(16., 16.))
                        .max((body.size() - vec2(16., 16.)).max(Vec2::ZERO));
                    let (outer, _) = ui.allocate_exact_size(extent, Sense::hover());
                    let image = Rect::from_center_size(outer.center(), original);
                    paint_image(ui.painter(), handle, image, texture.transparent);
                });
        } else {
            let canvas = body.shrink(8.);
            if canvas.is_positive() {
                let size = fit_size(original, canvas.size());
                let image = Rect::from_center_size(canvas.center(), size);
                let painter = ui.painter().with_clip_rect(body);
                paint_image(&painter, handle, image, texture.transparent);
            }
        }
    }

    fn image_message(&self, ui: &Ui, rect: Rect, key: Key) {
        let painter = ui.painter().with_clip_rect(rect);
        // Сообщение об ошибке не выходит за пределы узкой панели.
        let galley = painter.layout(
            self.localization.text(key).to_owned(),
            eframe::egui::FontId::proportional(metrics::BODY_SIZE),
            color(self.palette.muted),
            (rect.width() - 24.).max(1.),
        );
        painter.galley(
            rect.center() - galley.size() / 2.,
            galley,
            color(self.palette.muted),
        );
    }
}

fn fit_size(original: Vec2, available: Vec2) -> Vec2 {
    original
        * (available.x / original.x)
            .min(available.y / original.y)
            .max(0.)
}

fn paint_image(painter: &Painter, texture: &TextureHandle, image: Rect, transparent: bool) {
    let visible = painter.clip_rect().intersect(image);
    if !visible.is_positive() {
        return;
    }
    if transparent {
        // Клетки рисуются только в видимой области — прокрутка большой
        // прозрачной картинки не создаёт геометрию тысяч невидимых клеток.
        const STEP: f32 = 12.;
        painter.rect_filled(visible, 0., Color32::from_gray(102));
        let start = (visible.min - image.min) / STEP;
        let end = (visible.max - image.min) / STEP;
        for y in start.y.floor() as i32..end.y.ceil() as i32 {
            for x in start.x.floor() as i32..end.x.ceil() as i32 {
                if (x + y) % 2 == 0 {
                    let cell = Rect::from_min_size(
                        image.min + vec2(x as f32, y as f32) * STEP,
                        Vec2::splat(STEP),
                    );
                    painter.rect_filled(cell.intersect(visible), 0., Color32::from_gray(153));
                }
            }
        }
    }
    painter.image(
        texture.id(),
        image,
        Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
        Color32::WHITE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_keeps_aspect_ratio_in_both_orientations() {
        assert_eq!(
            fit_size(vec2(400., 200.), vec2(100., 100.)),
            vec2(100., 50.)
        );
        assert_eq!(
            fit_size(vec2(200., 400.), vec2(100., 100.)),
            vec2(50., 100.)
        );
    }
}
