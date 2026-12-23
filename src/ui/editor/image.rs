//! Просмотр растра: единственная текстура текущей вкладки, без файлового I/O.
use std::{
    cell::Cell,
    sync::{Arc, Weak},
};

use eframe::egui::{
    Align, Button, Color32, ColorImage, Context, Event, Layout, MouseWheelUnit, Painter, Pos2,
    Rect, ScrollArea, Sense, TextureFilter, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2,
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
    zoom: Cell<ZoomMode>,
    rendered_image: Cell<Option<Rect>>,
}

#[derive(Clone, Copy, PartialEq)]
enum ZoomMode {
    Fit,
    Scale(f32),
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
            zoom: Cell::new(ZoomMode::Fit),
            rendered_image: Cell::new(None),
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
        let mut reset = false;
        for (mode, label) in [
            (ZoomMode::Fit, Key::ImageFit),
            (ZoomMode::Scale(1.), Key::ImageActualSize),
        ] {
            let response = controls.add(
                Button::new(self.localization.text(label)).selected(texture.zoom.get() == mode),
            );
            if response.clicked() {
                texture.zoom.set(mode);
                reset = true;
            }
            controls.add_space(6.);
        }
        if let ZoomMode::Scale(scale) = texture.zoom.get()
            && scale != 1.
        {
            controls.label(format!("{:.0} %", scale * 100.));
        }
        let body = body.with_min_y(header.bottom() + 2.);
        let canvas = body.shrink(8.);
        if !canvas.is_positive() {
            return;
        }
        // 100 % — один пиксель растра на физический пиксель дисплея.
        let original = vec2(data.width as f32, data.height as f32) / ui.ctx().pixels_per_point();
        let fit = fit_scale(original, canvas.size());
        let mut target_offset = None;
        if let Some((pointer, factor)) = ctrl_wheel(ui, body) {
            let current = match texture.zoom.get() {
                ZoomMode::Fit => fit,
                ZoomMode::Scale(scale) => scale,
            };
            let scale = zoomed_scale(current, fit, factor);
            if scale != current {
                let old = texture
                    .rendered_image
                    .get()
                    .unwrap_or_else(|| Rect::from_center_size(canvas.center(), original * current));
                target_offset = Some(anchored_offset(old, pointer, body, original * scale));
                texture.zoom.set(ZoomMode::Scale(scale));
                ui.ctx().request_repaint(); // Обновить подпись масштаба один раз.
            }
        }
        if let ZoomMode::Scale(scale) = texture.zoom.get() {
            let scaled = original * scale;
            let extent = image_extent(scaled, body.size());
            if reset && target_offset.is_none() {
                target_offset = Some(((extent - body.size()) / 2.).max(Vec2::ZERO));
            }
            let mut view = section(ui, "image-view-scroll", body, Layout::top_down(Align::Min));
            let mut scroll = ScrollArea::both()
                .id_salt((model.epoch, model.id, "image-manual-zoom"))
                .auto_shrink([false, false]);
            if let Some(offset) = target_offset {
                scroll = scroll.scroll_offset(offset);
            }
            scroll.show(&mut view, |ui| {
                let (outer, _) = ui.allocate_exact_size(extent, Sense::hover());
                let image = Rect::from_center_size(outer.center(), scaled);
                texture.rendered_image.set(Some(image));
                paint_image(ui.painter(), handle, image, texture.transparent);
            });
        } else {
            let image = Rect::from_center_size(canvas.center(), original * fit);
            texture.rendered_image.set(Some(image));
            let painter = ui.painter().with_clip_rect(body);
            paint_image(&painter, handle, image, texture.transparent);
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

fn fit_scale(original: Vec2, available: Vec2) -> f32 {
    (available.x / original.x)
        .min(available.y / original.y)
        .max(0.)
}

fn image_extent(scaled: Vec2, viewport: Vec2) -> Vec2 {
    (scaled + vec2(16., 16.)).max((viewport - vec2(16., 16.)).max(Vec2::ZERO))
}

fn zoomed_scale(current: f32, fit: f32, factor: f32) -> f32 {
    // Маленькую текстуру можно увеличить и после вписывания; очень большой
    // растр можно дополнительно уменьшить. Область и масштаб конечны.
    let minimum = 0.1_f32.min(fit * 0.25);
    let maximum = 16.0_f32.max(fit * 4.);
    (current * factor).clamp(minimum, maximum)
}

fn anchored_offset(old_image: Rect, pointer: Pos2, viewport: Rect, scaled: Vec2) -> Vec2 {
    // Координата выбранной точки растра остаётся под указателем, пока
    // это позволяет диапазон прокрутки. Меньший растр остаётся по центру.
    let uv = ((pointer - old_image.min) / old_image.size()).clamp(Vec2::ZERO, Vec2::splat(1.));
    let extent = image_extent(scaled, viewport.size());
    let origin = (extent - scaled) / 2.;
    let target = origin + uv * scaled - (pointer - viewport.min);
    target.clamp(Vec2::ZERO, (extent - viewport.size()).max(Vec2::ZERO))
}

fn ctrl_wheel(ui: &Ui, viewport: Rect) -> Option<(Pos2, f32)> {
    if !ui.is_enabled() || !ui.rect_contains_pointer(viewport) {
        return None;
    }
    ui.input_mut(|input| {
        let pointer = input.pointer.hover_pos()?;
        let mut steps = 0_f32;
        let mut consumed = false;
        let ordinary_wheel = input
            .events
            .iter()
            .any(|event| matches!(event, Event::MouseWheel { modifiers, .. } if !modifiers.ctrl));
        input.events.retain(|event| {
            if let Event::MouseWheel {
                unit,
                delta,
                modifiers,
                ..
            } = event
                && modifiers.ctrl
            {
                let axis = if delta.y == 0. { delta.x } else { delta.y };
                let delta = match unit {
                    MouseWheelUnit::Point => axis / 40.,
                    MouseWheelUnit::Line => axis,
                    MouseWheelUnit::Page => axis * 3.,
                };
                if delta.is_finite() {
                    steps += delta.clamp(-32., 32.);
                }
                consumed = true;
                false
            } else {
                true
            }
        });
        if consumed && !ordinary_wheel {
            // egui сам переводит Ctrl+wheel в zoom_delta, но не допускаем
            // обычной прокрутки в том же кадре при иной платформенной настройке.
            input.smooth_scroll_delta = Vec2::ZERO;
        }
        (steps != 0.).then_some((pointer, (steps.clamp(-32., 32.) * 0.2).exp()))
    })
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
    fn active_image_consumes_only_ctrl_wheel_and_reuses_gpu_texture() {
        use crate::{localization::Localization, workspace::FileId};
        use eframe::egui::{Modifiers, MouseWheelSource, RawInput, TouchPhase};
        use msstudio::image_preview::ImagePreviewFormat;

        let context = Context::default();
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let model = EditorImage {
            epoch: 1,
            id: FileId::Live(1),
            data: Some(Arc::new(ImagePreview {
                width: 800,
                height: 600,
                rgba: vec![255; 800 * 600 * 4],
                format: ImagePreviewFormat::Png,
            })),
            notice: Key::ImageReadOnly,
        };
        let body = Rect::from_min_size(pos2(0., 0.), vec2(600., 400.));
        let pointer = pos2(250., 200.);
        let frame =
            |studio: &mut Studio, pointer: Pos2, wheel: Option<(f32, bool)>, disabled: bool| {
                let mut events = vec![Event::PointerMoved(pointer)];
                let modifiers = Modifiers {
                    ctrl: wheel.is_some_and(|(_, ctrl)| ctrl),
                    command: wheel.is_some_and(|(_, ctrl)| ctrl),
                    ..Default::default()
                };
                events.insert(0, Event::ModifiersChanged(modifiers));
                if let Some((delta, _)) = wheel {
                    events.push(Event::MouseWheel {
                        unit: MouseWheelUnit::Line,
                        delta: vec2(0., delta),
                        phase: TouchPhase::Move,
                        source: MouseWheelSource::Wheel,
                        modifiers,
                    });
                }
                let mut remains = false;
                context
                    .run_ui(
                        RawInput {
                            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(700., 500.))),
                            events,
                            ..Default::default()
                        },
                        |ui| {
                            studio.image_texture.sync(ui.ctx(), Some(&model));
                            if disabled {
                                ui.scope_builder(eframe::egui::UiBuilder::new().disabled(), |ui| {
                                    studio.image_view(ui, body, &model)
                                });
                            } else {
                                studio.image_view(ui, body, &model);
                            }
                            remains = ui.input(|input| {
                                input
                                    .events
                                    .iter()
                                    .any(|event| matches!(event, Event::MouseWheel { .. }))
                            });
                        },
                    )
                    .drop_without_applying_deltas();
                remains
            };
        let snapshot = |studio: &Studio| {
            let active = studio.image_texture.active.as_ref().unwrap();
            (
                active.zoom.get(),
                active.rendered_image.get().unwrap(),
                active.handle.as_ref().unwrap().id(),
            )
        };
        frame(&mut studio, pointer, None, false);
        let (mode, original, texture) = snapshot(&studio);
        assert!(mode == ZoomMode::Fit);
        assert!(!frame(&mut studio, pointer, Some((3., true)), false));
        let (mode, up, same_texture) = snapshot(&studio);
        let ZoomMode::Scale(scale) = mode else {
            panic!("Ctrl wheel was not delivered to image view")
        };
        assert!(up.width() > original.width() * 1.5);
        assert_eq!(texture, same_texture);
        let uv = (pointer - original.min) / original.size();
        assert!((up.min + uv * up.size() - pointer).length() < 3.);
        assert!(!frame(&mut studio, pointer, Some((-1., true)), false));
        let (mode, down, same_texture) = snapshot(&studio);
        let ZoomMode::Scale(new_scale) = mode else {
            panic!("manual scale was reset")
        };
        assert!(new_scale < scale && down.width() < up.width());
        assert_eq!(texture, same_texture);
        frame(&mut studio, pointer, Some((1., false)), false);
        assert!(snapshot(&studio).0 == mode);
        assert!(frame(
            &mut studio,
            pos2(650., 200.),
            Some((1., true)),
            false
        ));
        assert!(snapshot(&studio).0 == mode);
        assert!(frame(&mut studio, pointer, Some((1., true)), true));
        assert!(snapshot(&studio).0 == mode);
        assert_eq!(context.zoom_factor(), 1.);
    }

    #[test]
    fn wheel_zoom_bounds_include_fit_for_tiny_and_large_images() {
        assert_eq!(zoomed_scale(1., 1., 1000.), 16.);
        assert_eq!(zoomed_scale(1., 1., 0.001), 0.1);
        assert_eq!(zoomed_scale(32., 32., 2.), 64.);
        assert_eq!(zoomed_scale(0.02, 0.02, 0.001), 0.005);
    }

    #[test]
    fn pointer_anchor_preserves_pixel_when_scrollable() {
        let viewport = Rect::from_min_size(pos2(200., 100.), vec2(400., 300.));
        let old = Rect::from_min_size(pos2(100., 50.), vec2(600., 500.));
        let pointer = pos2(340., 250.);
        let scaled = vec2(900., 750.);
        let offset = anchored_offset(old, pointer, viewport, scaled);
        let uv = (pointer - old.min) / old.size();
        let origin = (image_extent(scaled, viewport.size()) - scaled) / 2.;
        let after = viewport.min + origin + uv * scaled - offset;
        assert!((after - pointer).length() < 0.001);
        assert_eq!(
            anchored_offset(old, pointer, viewport, vec2(30., 25.)),
            Vec2::ZERO
        );
    }

    #[test]
    fn fit_keeps_aspect_ratio_in_both_orientations() {
        assert_eq!(fit_scale(vec2(400., 200.), vec2(100., 100.)), 0.25);
        assert_eq!(fit_scale(vec2(200., 400.), vec2(100., 100.)), 0.25);
    }
}
