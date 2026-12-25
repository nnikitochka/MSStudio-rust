//! Просмотр растра: единственная текстура текущей вкладки, без файлового I/O.
use std::{
    cell::Cell,
    collections::HashMap,
    sync::{Arc, Weak},
};

use eframe::egui::{
    Align, Button, Color32, ColorImage, Context, Event, Layout, MouseWheelUnit, Painter, Pos2,
    Rect, ScrollArea, Sense, TextureFilter, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2,
};
use msstudio::image_preview::ImagePreview;

use crate::{localization::Key, presentation::EditorImage, theme::metrics, workspace::FileId};

use super::super::{
    Studio,
    scroll::{self, IslandScrollArea},
    widgets::{color, section},
};

#[derive(Default)]
pub(in crate::ui) struct ImageTextureCache {
    active: Option<ImageTexture>,
    // Масштаб и точное смещение принадлежат открытой вкладке, а не
    // текстуре видеокарты или временному результату декодирования.
    views: HashMap<(u64, FileId), ImageViewState>,
}

struct ImageViewState {
    zoom: Cell<ZoomMode>,
    pan: Cell<Vec2>,
}

impl Default for ImageViewState {
    fn default() -> Self {
        Self {
            zoom: Cell::new(ZoomMode::Fit),
            pan: Cell::new(Vec2::ZERO),
        }
    }
}

struct ImageTexture {
    owner: (u64, FileId),
    // Слабая ссылка не удерживает декодированный буфер после закрытия вкладки.
    source: Weak<ImagePreview>,
    handle: Option<TextureHandle>,
    transparent: bool,
    restore_pan: Cell<bool>,
    rendered_image: Cell<Option<Rect>>,
}

#[derive(Clone, Copy, PartialEq)]
enum ZoomMode {
    Fit,
    Scale(f32),
}

impl ImageTextureCache {
    pub(in crate::ui) fn sync(
        &mut self,
        ctx: &Context,
        epoch: u64,
        model: Option<&EditorImage>,
        is_open: impl Fn(FileId) -> bool,
    ) {
        self.views.retain(|&(owner_epoch, file), _| {
            let retain = owner_epoch == epoch && is_open(file);
            if !retain {
                // Закрытая вкладка не оставляет ни собственного масштаба,
                // ни старой прокрутки при повторном открытии того же файла.
                ctx.data_mut(|data| {
                    data.remove::<eframe::egui::scroll_area::State>(scroll::state_id(
                        "image-view-scroll",
                        (owner_epoch, file),
                    ))
                });
            }
            retain
        });
        let Some((model, data)) =
            model.and_then(|image| image.data.as_ref().map(|data| (image, data)))
        else {
            self.release_active(ctx);
            return;
        };
        let owner = (model.epoch, model.id);
        self.views.entry(owner).or_default();
        let source = Arc::downgrade(data);
        if self
            .active
            .as_ref()
            .is_some_and(|texture| texture.owner == owner && texture.source.ptr_eq(&source))
        {
            return;
        }
        self.release_active(ctx);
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
            owner,
            source,
            handle,
            transparent: data
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] != 255),
            restore_pan: Cell::new(true),
            rendered_image: Cell::new(None),
        });
    }

    fn release_active(&mut self, ctx: &Context) {
        if let Some(texture) = self.active.take() {
            // Сохранённое положение уже в views. Старая инерция и GPU-текстура
            // не должны переживать переключение активного изображения.
            ctx.data_mut(|data| {
                data.remove::<eframe::egui::scroll_area::State>(scroll::state_id(
                    "image-view-scroll",
                    texture.owner,
                ))
            });
        }
    }
}

impl Studio {
    pub(super) fn image_view(&self, ui: &mut Ui, body: Rect, model: &EditorImage) {
        let Some((data, texture)) = model.data.as_ref().zip(self.image_texture.active.as_ref())
        else {
            self.image_message(ui, body, model.notice);
            return;
        };
        let Some(view_state) = self.image_texture.views.get(&(model.epoch, model.id)) else {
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
                Button::new(self.localization.text(label)).selected(view_state.zoom.get() == mode),
            );
            if response.clicked() {
                view_state.zoom.set(mode);
                if mode == ZoomMode::Fit {
                    view_state.pan.set(Vec2::ZERO);
                }
                reset = true;
            }
            controls.add_space(6.);
        }
        if let ZoomMode::Scale(scale) = view_state.zoom.get()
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
        if ui.is_enabled()
            && texture.restore_pan.get()
            && let ZoomMode::Scale(scale) = view_state.zoom.get()
        {
            view_state
                .zoom
                .set(ZoomMode::Scale(zoomed_scale(scale, fit, 1.)));
        }
        let mut target_offset = None;
        if let Some((pointer, factor)) = ctrl_wheel(ui, body) {
            let current = match view_state.zoom.get() {
                ZoomMode::Fit => fit,
                ZoomMode::Scale(scale) => scale,
            };
            let scale = zoomed_scale(current, fit, factor);
            if scale != current {
                let old = texture.rendered_image.get().unwrap_or_else(|| {
                    let scaled = original * current;
                    let center = match view_state.zoom.get() {
                        ZoomMode::Fit => canvas.center(),
                        ZoomMode::Scale(_) => {
                            body.min + image_extent(scaled, body.size()) * 0.5
                                - view_state.pan.get()
                        }
                    };
                    Rect::from_center_size(center, scaled)
                });
                target_offset = Some(anchored_offset(old, pointer, body, original * scale));
                view_state.zoom.set(ZoomMode::Scale(scale));
                ui.ctx().request_repaint(); // Обновить подпись масштаба один раз.
            }
        }
        if let ZoomMode::Scale(scale) = view_state.zoom.get() {
            let scaled = original * scale;
            let extent = image_extent(scaled, body.size());
            if reset && target_offset.is_none() {
                target_offset = Some(((extent - body.size()) / 2.).max(Vec2::ZERO));
            }
            let enabled = ui.is_enabled();
            let (mut view, mut scroll) = scroll::section(
                ui,
                "image-view-scroll",
                (model.epoch, model.id),
                body,
                Layout::top_down(Align::Min),
                ScrollArea::both().auto_shrink([false, false]),
                Some(view_state.pan.get()),
            );
            let restore = if enabled {
                texture.restore_pan.replace(false)
            } else {
                texture.restore_pan.get()
            };
            if let Some(offset) = target_offset.or_else(|| restore.then(|| view_state.pan.get())) {
                scroll = scroll.scroll_offset(offset);
            }
            let output = scroll.show_island(&mut view, |ui| {
                let (outer, _) = ui.allocate_exact_size(extent, Sense::hover());
                let image = Rect::from_center_size(outer.center(), scaled);
                if enabled {
                    texture.rendered_image.set(Some(image));
                }
                paint_image(ui.painter(), handle, image, texture.transparent);
            });
            if enabled {
                // ScrollArea ограничивает ранее сохранённое смещение текущими
                // размерами (в том числе после повторного чтения файла).
                view_state.pan.set(output.state.clamped_offset());
            }
        } else {
            let image = Rect::from_center_size(canvas.center(), original * fit);
            if ui.is_enabled() {
                texture.rendered_image.set(Some(image));
                texture.restore_pan.set(false);
            }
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
    use crate::ui::test_support::HeadlessContextExt;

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
        let frame = |studio: &mut Studio,
                     pointer: Pos2,
                     wheel: Option<(f32, bool)>,
                     disabled: bool| {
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
                .run_headless_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(700., 500.))),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        studio
                            .image_texture
                            .sync(ui.ctx(), model.epoch, Some(&model), |file| file == model.id);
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
                studio.image_texture.views[&(model.epoch, model.id)]
                    .zoom
                    .get(),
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
    fn open_image_tabs_keep_independent_view_after_texture_release() {
        use crate::localization::Localization;
        use eframe::egui::{RawInput, scroll_area::State};
        use msstudio::image_preview::ImagePreviewFormat;
        let context = Context::default();
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let image = |id, size| EditorImage {
            epoch: 3,
            id: FileId::Live(id),
            data: Some(Arc::new(ImagePreview {
                width: size,
                height: size,
                rgba: vec![255; size as usize * size as usize * 4],
                format: ImagePreviewFormat::Png,
            })),
            notice: Key::ImageReadOnly,
        };
        let first = image(1, 800);
        let second = image(2, 600);
        let body = Rect::from_min_size(pos2(0., 0.), vec2(500., 400.));
        let frame = |studio: &mut Studio, model: Option<&EditorImage>, first_open, disabled| {
            context
                .run_headless_ui(
                    RawInput {
                        screen_rect: Some(body),
                        ..Default::default()
                    },
                    |ui| {
                        studio.image_texture.sync(ui.ctx(), 3, model, |file| {
                            file == second.id || first_open && file == first.id
                        });
                        if let Some(model) = model {
                            if disabled {
                                ui.scope_builder(eframe::egui::UiBuilder::new().disabled(), |ui| {
                                    studio.image_view(ui, body, model)
                                });
                            } else {
                                studio.image_view(ui, body, model);
                            }
                        }
                    },
                )
                .drop_without_applying_deltas();
        };
        frame(&mut studio, Some(&first), true, false);
        let state = &studio.image_texture.views[&(3, first.id)];
        state.zoom.set(ZoomMode::Scale(2.));
        state.pan.set(vec2(240., 330.));
        studio
            .image_texture
            .active
            .as_ref()
            .unwrap()
            .restore_pan
            .set(true);
        frame(&mut studio, Some(&first), true, false);
        let old_handle = studio
            .image_texture
            .active
            .as_ref()
            .unwrap()
            .handle
            .as_ref()
            .unwrap()
            .id();
        let old_rect = studio
            .image_texture
            .active
            .as_ref()
            .unwrap()
            .rendered_image
            .get();
        let pan = studio.image_texture.views[&(3, first.id)].pan.get();
        assert_eq!(pan, vec2(240., 330.));
        frame(&mut studio, Some(&first), true, true);
        assert_eq!(
            State::load(&context, scroll::frozen_state_id("image-view-scroll"))
                .unwrap()
                .clamped_offset(),
            pan
        );
        assert_eq!(
            studio
                .image_texture
                .active
                .as_ref()
                .unwrap()
                .rendered_image
                .get(),
            old_rect
        );
        frame(&mut studio, None, true, false);
        assert!(studio.image_texture.active.is_none());
        frame(&mut studio, Some(&second), true, false);
        assert!(studio.image_texture.views[&(3, second.id)].zoom.get() == ZoomMode::Fit);
        frame(&mut studio, Some(&first), true, false);
        assert!(studio.image_texture.views[&(3, first.id)].zoom.get() == ZoomMode::Scale(2.));
        assert_eq!(studio.image_texture.views[&(3, first.id)].pan.get(), pan);
        assert_ne!(
            studio
                .image_texture
                .active
                .as_ref()
                .unwrap()
                .handle
                .as_ref()
                .unwrap()
                .id(),
            old_handle
        );
        studio.image_texture.views[&(3, first.id)]
            .zoom
            .set(ZoomMode::Scale(100.));
        studio.image_texture.views[&(3, first.id)]
            .pan
            .set(vec2(1_000_000., 1_000_000.));
        let replacement = image(1, 1200);
        frame(&mut studio, Some(&replacement), true, false);
        assert!(studio.image_texture.views[&(3, first.id)].zoom.get() == ZoomMode::Scale(16.));
        let clamped = studio.image_texture.views[&(3, first.id)].pan.get();
        assert!(clamped.x < 20_000. && clamped.y < 20_000.);
        frame(&mut studio, None, false, false);
        assert!(!studio.image_texture.views.contains_key(&(3, first.id)));
        assert!(
            State::load(
                &context,
                scroll::state_id("image-view-scroll", (3_u64, first.id))
            )
            .is_none()
        );
        frame(&mut studio, Some(&first), true, false);
        assert!(studio.image_texture.views[&(3, first.id)].zoom.get() == ZoomMode::Fit);
        assert_eq!(
            studio.image_texture.views[&(3, first.id)].pan.get(),
            Vec2::ZERO
        );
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
