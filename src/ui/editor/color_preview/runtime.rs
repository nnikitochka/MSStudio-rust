//! Явные загрузки/выбор файла и короткая подготовка подсказки вне рендера.
use super::{
    CUSTOM_FONT, FrameConfig, HoverKey, HoverRequest, PreviewMode, PreviewView, Ready, Styled,
    clear_hover, current_request, publish, set_config, stored_request,
};
use crate::{
    localization::{Key, Localization},
    presentation::{
        ColorPreviewResourceStatus as Status, NotificationSource, Presentation, SettingsPage,
    },
    theme::ISLAND_DARK,
    ui::widgets::color,
};
use eframe::egui::{self, Context, FontData, FontFamily, TextureOptions};
use msstudio::{
    appearance::{ColorPreviewFont, ColorPreviewSettings},
    minecraft_fonts::{
        FontBundle, FontError, FontRepository,
        render::{RasterPreview, rasterize_preview},
    },
    text_colors::{FormatPolicy, Span, parse},
};
use msstudio_app::workspace::color_preview_value::decode;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

fn task<T: Send + 'static>(
    ctx: &Context,
    name: &'static str,
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<Receiver<T>> {
    let (tx, rx) = mpsc::sync_channel(1);
    let context = ctx.clone();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            // Даже оборвавшаяся задача будит UI; отсутствие результата
            // обрабатывается как ошибка, не как вечная загрузка.
            if let Ok(result) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
                let _ = tx.send(result);
            }
            drop(tx);
            context.request_repaint();
        })
        .ok()?;
    Some(rx)
}

fn poll<T>(rx: &Receiver<T>) -> Option<Option<T>> {
    match rx.try_recv() {
        Ok(result) => Some(Some(result)),
        Err(TryRecvError::Disconnected) => Some(None),
        Err(TryRecvError::Empty) => None,
    }
}

struct ResourceJob {
    version: String,
    download: bool,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<Option<FontBundle>, FontError>>,
}
impl Drop for ResourceJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

struct PickerJob {
    request: u64,
    rx: Receiver<Result<Option<PathBuf>, ()>>,
}
struct CustomJob {
    path: PathBuf,
    rx: Receiver<Option<Vec<u8>>>,
}
struct PreviewJob {
    key: HoverKey,
    rx: Receiver<Option<Prepared>>,
}
struct Prepared {
    styled: Styled,
    bitmap: Option<RasterPreview>,
}

#[derive(Default)]
pub(in crate::ui) struct Runtime {
    pub(in crate::ui) progress: crate::ui::download_progress::Tracker,
    desired: ColorPreviewSettings,
    target_version: Option<String>,
    checked: bool,
    status: Status,
    bundle: Option<Arc<FontBundle>>,
    resource: Option<ResourceJob>,
    queued_download: Option<String>,
    picker: Option<PickerJob>,
    custom: Option<CustomJob>,
    custom_checked: Option<PathBuf>,
    custom_registered: bool,
    mode: PreviewMode,
    enabled: bool,
    revision: u64,
    preview: Option<PreviewJob>,
}

fn read_custom(path: &Path) -> Option<Vec<u8>> {
    if !ColorPreviewFont::accepts_custom_path(path) {
        return None;
    }
    let data = crate::ui::font_file::read(path, 8 * 1024 * 1024)?;
    if !data.starts_with(&[0, 1, 0, 0]) && !data.starts_with(b"OTTO") {
        return None;
    }
    let font = skrifa::FontRef::from_index(&data, 0).ok()?;
    use skrifa::MetadataProvider;
    font.charmap().mappings().next()?;
    Some(data)
}

fn install_custom(ctx: &Context, data: Option<Vec<u8>>) {
    let mut defs = ctx.fonts(|fonts| fonts.definitions().clone());
    let family = FontFamily::Name(CUSTOM_FONT.into());
    defs.families.remove(&family);
    defs.font_data.remove(CUSTOM_FONT);
    if let Some(data) = data {
        defs.font_data
            .insert(CUSTOM_FONT.to_owned(), Arc::new(FontData::from_owned(data)));
        let mut fallback = vec![CUSTOM_FONT.to_owned()];
        if let Some(mono) = defs.families.get(&FontFamily::Monospace) {
            fallback.extend(mono.iter().cloned());
        }
        defs.families.insert(family, fallback);
    }
    ctx.set_fonts(defs);
}

impl Runtime {
    pub(in crate::ui) fn download(&mut self, ctx: &Context, version: String) {
        if self.target_version.as_ref() != Some(&version) {
            return;
        }
        if self.progress.active() {
            self.progress.show();
            if !self.progress.has_version(&version) {
                self.checked = false;
                self.status = Status::Missing;
            }
            ctx.request_repaint();
            return;
        }
        self.progress.start(version.clone());
        self.queued_download = Some(version);
        self.status = Status::Loading;
        ctx.request_repaint();
    }
    pub(in crate::ui) fn choose_font(
        &mut self,
        ctx: &Context,
        request: u64,
        localization: Localization,
    ) -> bool {
        if self.picker.is_some() {
            return false;
        }
        let title = localization
            .text(Key::SettingsColorFontPickerTitle)
            .to_owned();
        let filter = localization
            .text(Key::SettingsColorFontPickerFilter)
            .to_owned();
        let Some(rx) = task(
            ctx,
            "msstudio-font-picker",
            move || match rfd::FileDialog::new()
                .set_title(title)
                .add_filter(filter, &["ttf", "otf"])
                .pick_file()
            {
                Some(path) if read_custom(&path).is_some() => Ok(Some(path)),
                Some(_) => Err(()),
                None => Ok(None),
            },
        ) else {
            return false;
        };
        self.picker = Some(PickerJob { request, rx });
        true
    }
    fn new_generation(&mut self, ctx: &Context) {
        self.revision = self.revision.wrapping_add(1);
        clear_hover(ctx);
    }
    fn start_resource(&mut self, ctx: &Context, version: String, download: bool) -> bool {
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let requested = version.clone();
        let report = self.progress.reporter(ctx);
        let Some(rx) = task(ctx, "msstudio-minecraft-fonts", move || {
            let repo = FontRepository::local().ok_or(FontError::Storage)?;
            if download {
                repo.download_with_progress(&requested, &cancelled, report)
                    .map(Some)
            } else {
                repo.load(&requested)
            }
        }) else {
            return false;
        };
        self.resource = Some(ResourceJob {
            version,
            download,
            cancel,
            rx,
        });
        true
    }
    pub(in crate::ui) fn sync(&mut self, ctx: &Context, state: &mut Presentation) {
        if self.progress.take_cancel() {
            if self.queued_download.take().is_some() {
                self.progress.finish(Err(FontError::Cancelled));
                self.checked = false;
                self.status = Status::Missing;
            } else if let Some(job) = &self.resource
                && job.download
            {
                job.cancel.store(true, Ordering::Release);
            }
        }
        let prefs = state.color_preview_settings().clone();
        let dialog = state.settings_model();
        let settings_open = dialog.is_some();
        let needs_bundle = dialog.as_ref().map_or_else(
            || prefs.enabled && matches!(prefs.font, ColorPreviewFont::Minecraft),
            |model| {
                model.page == Some(SettingsPage::ColorPreview)
                    && matches!(model.color_draft.font, ColorPreviewFont::Minecraft)
            },
        );
        let version = if settings_open || needs_bundle {
            state.color_preview_version(settings_open)
        } else {
            None
        };
        if self.target_version != version {
            self.target_version = version;
            self.bundle = None;
            self.checked = false;
            self.status = Status::Missing;
            self.new_generation(ctx);
        }
        if !needs_bundle && self.bundle.take().is_some() {
            self.checked = false;
            self.status = Status::Missing;
            self.new_generation(ctx);
        }
        if self.desired != prefs {
            self.desired = prefs.clone();
            self.new_generation(ctx);
        }
        if let Some(result) = self.picker.as_ref().and_then(|job| poll(&job.rx)) {
            let job = self.picker.take().unwrap();
            let result = result.unwrap_or(Err(()));
            let failed = result.is_err();
            if state.complete_color_preview_font(job.request, result) && failed {
                state.notify_error(NotificationSource::Worker, Key::SettingsColorFontInvalid);
            }
        }
        if let Some(result) = self.resource.as_ref().and_then(|job| poll(&job.rx)) {
            let job = self.resource.take().unwrap();
            let outcome = result.unwrap_or(Err(FontError::Storage));
            if job.download {
                self.progress
                    .finish(outcome.as_ref().map_err(|error| *error).and_then(|bundle| {
                        bundle.as_ref().map(|b| b.partial).ok_or(FontError::Storage)
                    }));
            }
            if (job.download || self.target_version.as_ref() == Some(&job.version))
                && outcome.as_ref().is_err_and(|e| *e != FontError::Cancelled)
            {
                state.notify_error(NotificationSource::Worker, Key::SettingsColorFontFailed);
            }
            if self.target_version.as_ref() == Some(&job.version) {
                self.checked = true;
                match outcome {
                    Ok(Some(bundle)) => {
                        self.status = if bundle.partial {
                            Status::Partial
                        } else {
                            Status::Ready
                        };
                        if needs_bundle {
                            self.bundle = Some(Arc::new(bundle));
                        } else {
                            self.checked = false;
                        }
                        if self.queued_download.as_ref() == Some(&job.version) {
                            self.queued_download = None;
                        }
                    }
                    Ok(None) => self.status = Status::Missing,
                    Err(FontError::Cancelled) => self.status = Status::Missing,
                    Err(_) => self.status = Status::Failed,
                }
                self.new_generation(ctx);
            }
        }
        if self.resource.is_none() {
            if let Some(version) = self.queued_download.take() {
                if !self.start_resource(ctx, version, true) {
                    self.progress.finish(Err(FontError::Storage));
                    self.status = Status::Failed;
                    state.notify_error(NotificationSource::Worker, Key::SettingsColorFontFailed);
                }
            } else if needs_bundle
                && !self.checked
                && let Some(version) = self.target_version.clone()
            {
                self.checked = true;
                if !self.start_resource(ctx, version, false) {
                    self.status = Status::Failed;
                }
            }
        }
        if self
            .resource
            .as_ref()
            .is_some_and(|job| self.target_version.as_ref() == Some(&job.version))
        {
            self.status = Status::Loading;
        }
        if settings_open {
            if state.set_color_preview_resource(self.target_version.clone(), self.status) {
                ctx.request_repaint();
            }
        } else {
            state.set_color_preview_resource(None, Status::Missing);
        }
        let custom_path = match &prefs.font {
            ColorPreviewFont::Custom(path) if prefs.enabled => Some(path),
            _ => None,
        };
        if self.custom_checked.as_ref() != custom_path {
            if self.custom_registered {
                install_custom(ctx, None);
                self.custom_registered = false;
            }
            self.custom_checked = None;
        }
        if let Some(result) = self.custom.as_ref().and_then(|job| poll(&job.rx)) {
            let job = self.custom.take().unwrap();
            if custom_path == Some(&job.path) {
                self.custom_checked = Some(job.path);
                if let Some(Some(bytes)) = result {
                    install_custom(ctx, Some(bytes));
                    self.custom_registered = true;
                } else {
                    state.notify_error(NotificationSource::Worker, Key::SettingsColorFontInvalid);
                }
                self.new_generation(ctx);
            }
        }
        if self.custom.is_none()
            && self.custom_checked.is_none()
            && let Some(path) = custom_path
        {
            let path = path.clone();
            let source = path.clone();
            if let Some(rx) = task(ctx, "msstudio-custom-font", move || read_custom(&source)) {
                self.custom = Some(CustomJob { path, rx });
            } else {
                self.custom_checked = Some(path);
            }
        }
        let mode = match prefs.font {
            ColorPreviewFont::Minecraft if self.bundle.is_some() => PreviewMode::Minecraft,
            ColorPreviewFont::Custom(_) if self.custom_registered => PreviewMode::Custom,
            _ => PreviewMode::Ide,
        };
        let enabled = prefs.enabled && !settings_open;
        if self.mode != mode || self.enabled != enabled {
            self.mode = mode;
            self.enabled = enabled;
            self.new_generation(ctx);
        }
        if let Some(result) = self.preview.as_ref().and_then(|job| poll(&job.rx)) {
            let job = self.preview.take().unwrap();
            if job.key.generation == self.revision
                && stored_request(ctx).is_some_and(|request| request.key == job.key)
            {
                let view = match result.flatten() {
                    Some(prepared) => {
                        let bitmap = prepared.bitmap.map(|bitmap| {
                            let image = egui::ColorImage::from_rgba_unmultiplied(
                                [bitmap.width as usize, bitmap.height as usize],
                                &bitmap.rgba,
                            );
                            let texture = ctx.load_texture(
                                "minecraft-font-preview",
                                image,
                                TextureOptions::NEAREST,
                            );
                            super::BitmapView {
                                texture,
                                width: bitmap.width,
                                height: bitmap.height,
                                fallbacks: bitmap.fallbacks,
                                partial: bitmap.partial,
                                truncated: bitmap.truncated,
                            }
                        });
                        PreviewView::Text {
                            styled: prepared.styled,
                            bitmap,
                        }
                    }
                    None => PreviewView::Empty,
                };
                publish(
                    ctx,
                    Ready {
                        key: job.key,
                        view: Arc::new(view),
                    },
                );
            }
        }
        set_config(
            ctx,
            FrameConfig {
                generation: self.revision,
                enabled: self.enabled,
                mode: self.mode,
            },
        );
    }
    pub(in crate::ui) fn after_frame(&mut self, ctx: &Context) {
        if !self.enabled {
            return;
        }
        let Some(request) = current_request(ctx) else {
            clear_hover(ctx);
            return;
        };
        if request.key.generation != self.revision
            || super::has_ready(ctx, &request.key)
            || self.preview.is_some()
        {
            return;
        }
        let key = request.key.clone();
        let bundle = self
            .bundle
            .clone()
            .filter(|_| self.mode == PreviewMode::Minecraft);
        let tint = color(ISLAND_DARK.primary);
        if let Some(rx) = task(ctx, "msstudio-color-preview", move || {
            prepare(request, bundle, [tint.r(), tint.g(), tint.b()])
        }) {
            self.preview = Some(PreviewJob { key, rx });
        }
    }
}

fn prepare(
    request: HoverRequest,
    bundle: Option<Arc<FontBundle>>,
    default_rgb: [u8; 3],
) -> Option<Prepared> {
    let value = decode(request.key.kind, &request.key.raw)?;
    let parsed = parse(&value, FormatPolicy::CONFIG);
    if parsed.spans.is_empty() || parsed.text.is_empty() {
        return None;
    }
    let bitmap = bundle
        .as_ref()
        .and_then(|bundle| rasterize_preview(bundle, &parsed, default_rgb).ok());
    let end = parsed
        .text
        .char_indices()
        .nth(512)
        .map_or(parsed.text.len(), |(i, _)| i);
    let spans: Vec<Span> = parsed
        .spans
        .into_iter()
        .filter_map(|mut span| {
            span.range.end = span.range.end.min(end);
            (span.range.start < span.range.end).then_some(span)
        })
        .collect();
    let styled = Styled {
        text: parsed.text[..end].to_owned(),
        spans,
        truncated: parsed.limited || end < parsed.text.len(),
    };
    Some(Prepared { styled, bitmap })
}
