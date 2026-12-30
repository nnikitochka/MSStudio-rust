//! Один растровый предпросмотр переиспользует готовый набор шрифтов редактора.

use std::{
    cell::{Ref, RefCell},
    ops::Range,
    sync::{
        Arc, Weak,
        mpsc::{self, Receiver, TryRecvError},
    },
};

use eframe::egui::{self, TextureHandle, TextureOptions};
use msstudio::minecraft_fonts::{
    FontBundle,
    render::{PreviewFallback, RasterPreview, SceneGeometry, SceneLimits},
};
use msstudio_app::color_workbench::{Analysis, ResultSnapshot, Scene};
use msstudio_editor::text_colors::{Span, Style};

#[derive(PartialEq, Eq)]
struct TextGeometry {
    text: Box<str>,
    shaping: Box<[u8]>,
}

impl TextGeometry {
    fn new(visible: &str, styles: impl Iterator<Item = (Range<usize>, Style)>) -> Self {
        Self {
            text: visible.into(),
            shaping: shaping(visible, styles).collect(),
        }
    }

    fn matches(&self, visible: &str, styles: impl Iterator<Item = (Range<usize>, Style)>) -> bool {
        &*self.text == visible && self.shaping.iter().copied().eq(shaping(visible, styles))
    }
}

fn shaping<'a>(
    visible: &'a str,
    styles: impl Iterator<Item = (Range<usize>, Style)> + 'a,
) -> impl Iterator<Item = u8> + 'a {
    let mut runs = styles.peekable();
    visible.char_indices().map(move |(byte, _)| {
        while runs.peek().is_some_and(|(range, _)| range.end <= byte) {
            runs.next();
        }
        runs.peek()
            .filter(|(range, _)| range.contains(&byte))
            .map_or(0, |(_, style)| {
                u8::from(style.bold)
                    | (u8::from(style.italic) << 1)
                    | (u8::from(style.obfuscated) << 2)
            })
    })
}

fn styles(analysis: &Analysis) -> impl Iterator<Item = (Range<usize>, Style)> + '_ {
    analysis
        .runs
        .iter()
        .map(|run| (run.range.clone(), run.style))
}

struct GeometryKey {
    text: TextGeometry,
    bundle: Weak<FontBundle>,
    layout: SceneLimits,
    scene: Scene,
}

impl GeometryKey {
    fn matches(&self, other: &Self) -> bool {
        self.layout == other.layout
            && self.scene == other.scene
            && self.bundle.ptr_eq(&other.bundle)
            && self.text == other.text
    }
}

#[derive(Clone)]
struct Request {
    geometry: Arc<GeometryKey>,
    result: Weak<ResultSnapshot>,
    rgb: [u8; 3],
}

impl Request {
    fn matches(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.geometry, &other.geometry)
            && self.result.ptr_eq(&other.result)
            && self.rgb == other.rgb
    }
}

struct Pending {
    request: Request,
    result: Receiver<Option<Rendered>>,
}

struct Rendered {
    geometry: Arc<SceneGeometry>,
    raster: RasterPreview,
}

pub(super) struct FontPreviewImage {
    pub(super) texture: TextureHandle,
    pub(super) geometry: Arc<SceneGeometry>,
    pub(super) obfuscation: Option<crate::ui::obfuscation::GameInk>,
    pub(super) fallbacks: Vec<PreviewFallback>,
    pub(super) truncated: bool,
}

#[derive(Default)]
struct State {
    wanted: Option<Request>,
    attempted: bool,
    pending: Option<Pending>,
    prepared: Option<Arc<SceneGeometry>>,
    ready: Option<FontPreviewImage>,
    reserved_height: Option<(Scene, f32)>,
}

pub(super) struct SceneView<'a> {
    state: Ref<'a, State>,
    scene: Scene,
}

impl SceneView<'_> {
    pub(super) fn image(&self) -> Option<&FontPreviewImage> {
        self.state.ready.as_ref()
    }

    pub(super) fn unavailable(&self) -> bool {
        let state = &*self.state;
        state.attempted && state.pending.is_none() && state.ready.is_none()
    }

    pub(super) fn reserved_height(&self) -> f32 {
        self.state
            .reserved_height
            .filter(|(scene, _)| *scene == self.scene)
            .map_or(0., |(_, height)| height)
    }
}

#[derive(Default)]
pub(in crate::ui) struct FontPreview {
    state: RefCell<State>,
}

#[derive(Clone, Copy)]
pub(super) struct SceneFont<'a> {
    preview: &'a FontPreview,
    bundle: &'a Arc<FontBundle>,
}

impl FontPreview {
    pub(in crate::ui) fn clear(&self) {
        let mut state = self.state.borrow_mut();
        // Не запускаем второй worker, пока ограниченный проход не закончился.
        let _ = state.receive();
        let pending = state.pending.take();
        *state = State {
            pending,
            ..State::default()
        };
    }

    pub(super) fn with_bundle<'a>(
        &'a self,
        bundle: Option<&'a Arc<FontBundle>>,
    ) -> Option<SceneFont<'a>> {
        if let Some(bundle) = bundle {
            Some(SceneFont {
                preview: self,
                bundle,
            })
        } else {
            self.clear();
            None
        }
    }
}

impl<'a> SceneFont<'a> {
    pub(super) fn view(
        self,
        ui: &egui::Ui,
        result: Option<&Arc<ResultSnapshot>>,
        visible: &str,
        scene: Scene,
        layout: SceneLimits,
        rgb: [u8; 3],
    ) -> Option<SceneView<'a>> {
        let result = result.filter(|_| !visible.is_empty());
        if ui.is_enabled() {
            if let Some(result) = result {
                let mut state = self.preview.state.borrow_mut();
                state.request(result, visible, self.bundle, scene, layout, rgb);
                if let Some((request, rendered)) = state.receive() {
                    state.publish(ui.ctx(), &request, rendered);
                }
                state.start(ui.ctx());
            } else {
                self.preview.clear();
            }
        }
        // Модальное окно не переключает шрифт и не запускает работу под собой.
        // Кэш читается только для того же снимка и игровой сцены, который уже рисовался.
        let state = self.preview.state.borrow();
        if !ui.is_enabled()
            && !result
                .is_some_and(|result| state.is_requested(result, self.bundle, scene, layout, rgb))
        {
            return None;
        }
        result.map(|_| SceneView { state, scene })
    }
}

impl State {
    fn is_requested(
        &self,
        result: &Arc<ResultSnapshot>,
        bundle: &Arc<FontBundle>,
        scene: Scene,
        layout: SceneLimits,
        rgb: [u8; 3],
    ) -> bool {
        self.wanted.as_ref().is_some_and(|old| {
            old.geometry.layout == layout
                && old.geometry.scene == scene
                && std::ptr::eq(old.geometry.bundle.as_ptr(), Arc::as_ptr(bundle))
                && std::ptr::eq(old.result.as_ptr(), Arc::as_ptr(result))
                && old.rgb == rgb
        })
    }

    fn set_request(&mut self, mut request: Request) {
        if let Some(old) = &self.wanted
            && (Arc::ptr_eq(&old.geometry, &request.geometry)
                || old.geometry.matches(&request.geometry))
        {
            request.geometry = Arc::clone(&old.geometry);
        } else {
            self.prepared = None;
            self.ready = None;
        }
        self.wanted = Some(request);
        self.attempted = false;
    }

    fn request(
        &mut self,
        result: &Arc<ResultSnapshot>,
        visible: &str,
        bundle: &Arc<FontBundle>,
        scene: Scene,
        layout: SceneLimits,
        rgb: [u8; 3],
    ) {
        if self.is_requested(result, bundle, scene, layout, rgb) {
            return;
        }
        let analysis = &result.analysis;
        let geometry = self
            .wanted
            .as_ref()
            .filter(|old| {
                old.geometry.layout == layout
                    && old.geometry.scene == scene
                    && std::ptr::eq(old.geometry.bundle.as_ptr(), Arc::as_ptr(bundle))
                    && old.geometry.text.matches(visible, styles(analysis))
            })
            .map_or_else(
                || {
                    Arc::new(GeometryKey {
                        text: TextGeometry::new(visible, styles(analysis)),
                        bundle: Arc::downgrade(bundle),
                        layout,
                        scene,
                    })
                },
                |old| Arc::clone(&old.geometry),
            );
        self.set_request(Request {
            geometry,
            result: Arc::downgrade(result),
            rgb,
        });
    }

    fn receive(&mut self) -> Option<(Request, Option<Rendered>)> {
        let received = match self.pending.as_ref()?.result.try_recv() {
            Ok(value) => value,
            Err(TryRecvError::Disconnected) => None,
            Err(TryRecvError::Empty) => return None,
        };
        let job = self.pending.take()?;
        Some((job.request, received))
    }

    fn accepts_geometry(&self, request: &Request) -> bool {
        self.wanted
            .as_ref()
            .is_some_and(|wanted| wanted.geometry.matches(&request.geometry))
    }

    fn accepts_paint(&self, request: &Request) -> bool {
        self.wanted
            .as_ref()
            .is_some_and(|wanted| wanted.matches(request))
    }

    fn reject_paint(&mut self, request: &Request) {
        if self.accepts_paint(request) {
            // Ошибка именно текущей отрисовки — не штатное ожидание новой.
            // Старый растр больше не выдаётся за текущие цвета.
            self.attempted = true;
            self.ready = None;
            self.prepared = None;
        }
    }

    fn publish(&mut self, ctx: &egui::Context, request: &Request, rendered: Option<Rendered>) {
        let Some(Rendered { geometry, raster }) = rendered else {
            self.reject_paint(request);
            return;
        };
        if !self.accepts_geometry(request) {
            return;
        }
        self.prepared = Some(Arc::clone(&geometry));
        if !self.accepts_paint(request) {
            // Поздний результат может помочь новой перекраске готовыми глифами,
            // но только актуальный RGBA имеет право попасть в кадр.
            return;
        }
        self.attempted = true;
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [raster.width as usize, raster.height as usize],
            &raster.rgba,
        );
        let texture = if let Some(mut old) = self.ready.take() {
            old.texture.set(image, TextureOptions::NEAREST);
            old.texture
        } else {
            ctx.load_texture("color-workbench-minecraft", image, TextureOptions::NEAREST)
        };
        self.reserved_height = Some((request.geometry.scene, raster.height as f32));
        self.ready = Some(FontPreviewImage {
            texture,
            geometry,
            obfuscation: raster
                .obfuscation
                .map(|ink| crate::ui::obfuscation::GameInk::new(ink, ctx)),
            fallbacks: raster.fallbacks,
            truncated: raster.truncated,
        });
    }

    fn start(&mut self, ctx: &egui::Context) {
        if self.pending.is_some() || self.attempted {
            return;
        }
        let Some(request) = self.wanted.clone() else {
            return;
        };
        let worker_request = request.clone();
        let prepared = self.prepared.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        let wake = ctx.clone();
        self.attempted = true;
        if std::thread::Builder::new()
            .name("msstudio-color-workbench-font".to_owned())
            .spawn(move || {
                let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    render(&worker_request, prepared)
                }))
                .unwrap_or(None);
                let _ = sender.send(image);
                drop(sender);
                wake.request_repaint();
            })
            .is_ok()
        {
            self.pending = Some(Pending {
                request,
                result: receiver,
            });
        } else {
            self.reject_paint(&request);
        }
    }
}

fn render(request: &Request, prepared: Option<Arc<SceneGeometry>>) -> Option<Rendered> {
    let result = request.result.upgrade()?;
    let visible = &*request.geometry.text.text;
    let clipped = visible.len() < result.analysis.text.len();
    let spans: Vec<_> = result
        .analysis
        .runs
        .iter()
        .take_while(|run| run.range.start < visible.len())
        .map(|run| Span {
            range: run.range.start..run.range.end.min(visible.len()),
            style: run.style,
        })
        .collect();
    let geometry = if let Some(prepared) = prepared {
        prepared
    } else {
        let bundle = request.geometry.bundle.upgrade()?;
        Arc::new(SceneGeometry::prepare(&bundle, visible, &spans, request.geometry.layout).ok()?)
    };
    let raster = geometry.paint(&spans, request.rgb, clipped);
    Some(Rendered { geometry, raster })
}

#[cfg(test)]
mod tests {
    use super::*;
    use msstudio_editor::text_colors::Color;

    fn key(text: &str, font: &Arc<FontBundle>) -> Arc<GeometryKey> {
        Arc::new(GeometryKey {
            text: TextGeometry::new(text, std::iter::empty()),
            bundle: Arc::downgrade(font),
            layout: SceneLimits::new(120, 10, false, true),
            scene: Scene::ChatOpen,
        })
    }

    fn empty_bundle() -> Arc<FontBundle> {
        Arc::new(FontBundle {
            version: "fixture".into(),
            providers: Vec::new(),
            partial: true,
            needs_legacy_upgrade: false,
            obfuscation: Default::default(),
        })
    }

    #[test]
    fn colors_and_paint_decorations_do_not_change_shaping() {
        let red = Style {
            foreground: Some(Color::Rgb([255, 0, 0])),
            ..Style::default()
        };
        let blue = Style {
            foreground: Some(Color::Rgb([0, 0, 255])),
            ..Style::default()
        };
        let geometry = TextGeometry::new("Жa", [(0..3, red)].into_iter());
        let underlined = Style {
            underline: true,
            ..blue
        };
        assert!(geometry.matches("Жa", [(0..2, blue), (2..3, underlined)].into_iter()));
        let italic = Style {
            italic: true,
            ..blue
        };
        assert!(!geometry.matches("Жa", [(0..3, italic)].into_iter()));
        let masked = Style {
            obfuscated: true,
            ..blue
        };
        assert!(!geometry.matches("Жa", [(0..3, masked)].into_iter()));
        assert!(!geometry.matches("Яa", [(0..3, red)].into_iter()));
    }

    #[test]
    fn accepts_only_current_paint_and_never_uses_stale_text_or_font_geometry() {
        let fonts = empty_bundle();
        let old = Request {
            geometry: key("Жa", &fonts),
            result: Weak::new(),
            rgb: [1; 3],
        };
        let ctx = egui::Context::default();
        let geometry =
            Arc::new(SceneGeometry::prepare(&fonts, "Жa", &[], old.geometry.layout).unwrap());
        let render = |rgb| Rendered {
            geometry: Arc::clone(&geometry),
            raster: geometry.paint(&[], rgb, false),
        };
        let mut state = State::default();
        state.set_request(old.clone());
        state.publish(&ctx, &old, Some(render(old.rgb)));
        let texture = state.ready.as_ref().unwrap().texture.id();
        let recolor = Request {
            geometry: key("Жa", &fonts),
            rgb: [2; 3],
            ..old.clone()
        };
        state.set_request(recolor);
        assert!(state.accepts_geometry(&old));
        assert!(!state.accepts_paint(&old));
        assert_eq!(state.ready.as_ref().unwrap().texture.id(), texture);
        state.publish(&ctx, &old, Some(render([7; 3])));
        state.publish(&ctx, &old, None);
        assert_eq!(state.ready.as_ref().unwrap().fallbacks[0].rgb, old.rgb);
        let latest = state.wanted.clone().unwrap();
        state.publish(&ctx, &latest, Some(render(latest.rgb)));
        let latest_image = state.ready.as_ref().unwrap();
        assert_eq!(latest_image.texture.id(), texture);
        assert_eq!(latest_image.fallbacks[0].rgb, latest.rgb);

        // Ошибка актуальной перекраски не оставляет прошлый кадр навсегда.
        let failed = Request {
            rgb: [3; 3],
            ..latest.clone()
        };
        state.set_request(failed.clone());
        assert_eq!(state.ready.as_ref().unwrap().texture.id(), texture);
        state.publish(&ctx, &failed, None);
        assert!(state.attempted);
        assert!(state.ready.is_none());

        // После следующего успешного запроса снова доступен игровой растр.
        state.set_request(latest.clone());
        state.publish(&ctx, &latest, Some(render(latest.rgb)));
        assert!(state.ready.is_some());
        let changed = Request {
            geometry: key("Яa", &fonts),
            ..old.clone()
        };
        state.set_request(changed);
        assert!(state.ready.is_none());
        assert!(!state.accepts_geometry(&old));
        state.set_request(Request {
            geometry: key("Жa", &empty_bundle()),
            ..old.clone()
        });
        assert!(!state.accepts_geometry(&old));
    }
}
