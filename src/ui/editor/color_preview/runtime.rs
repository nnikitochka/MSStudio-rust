//! Явные загрузки/выбор файла и короткая подготовка подсказки вне рендера.
use super::{
    Batch, BitmapView, CUSTOM_FONT, FrameConfig, PreviewMode, Row, Styled, Value, accepts_batch,
    clear, publish, release_unseen, set_config, take_request,
};
use crate::{
    localization::{Key, Localization},
    presentation::{
        ColorPreviewResourceStatus as Status, NotificationSource, Presentation, SettingsPage,
    },
    theme::ISLAND_DARK,
    ui::widgets::color,
    workspace::TextSource,
};
use eframe::egui::{self, Context, FontData, FontFamily, TextureOptions};
use msstudio::{
    appearance::ColorPreviewFont,
    minecraft_fonts::{
        FontBundle, FontError, FontRepository,
        render::{PreviewGlyphs, RasterPreview},
    },
    text_colors::{FormatPolicy, parse_with_map},
};
use msstudio_app::workspace::color_preview_value::{
    SourceBoundary, decode_literal_with_offsets, line_values,
};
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
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<Option<FontBundle>, FontError>>,
}
impl Drop for ResourceJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

struct CacheProbe {
    revision: u64,
    rx: Receiver<Result<bool, FontError>>,
}

struct SettingsResource {
    version: String,
    status: Option<Status>,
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
    batch: Batch,
    rx: Receiver<Vec<(usize, PreparedRow)>>,
}
#[derive(Default)]
struct PreparedRow {
    raw: String,
    values: Vec<Prepared>,
}
struct Prepared {
    range: std::ops::Range<usize>,
    interior: std::ops::Range<usize>,
    styled: Styled,
    boundaries: Arc<[SourceBoundary]>,
    bitmap: Option<RasterPreview>,
}

#[derive(Default)]
pub(in crate::ui) struct Runtime {
    pub(in crate::ui) progress: crate::ui::download_progress::Tracker,
    include_plain: bool,
    target_version: Option<String>,
    checked: bool,
    status: Status,
    bundle: Option<Arc<FontBundle>>,
    resource: Option<ResourceJob>,
    settings_resource: Option<SettingsResource>,
    settings_probe: Option<CacheProbe>,
    settings_revision: u64,
    download_resource: Option<ResourceJob>,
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
        if self.settings_resource.as_ref().map(|r| &r.version) != Some(&version) {
            return;
        }
        if self.progress.active() {
            self.progress.show();
            ctx.request_repaint();
            return;
        }
        self.progress.start(version.clone());
        self.queued_download = Some(version);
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
        clear(ctx);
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
        let slot = if download {
            &mut self.download_resource
        } else {
            &mut self.resource
        };
        *slot = Some(ResourceJob {
            version,
            cancel,
            rx,
        });
        true
    }

    fn awaiting_local_bundle(&self, needed: bool) -> bool {
        needed
            && self.bundle.is_none()
            && self.target_version.as_ref().is_some_and(|target| {
                !self.checked
                    || self
                        .resource
                        .as_ref()
                        .is_some_and(|job| &job.version == target)
            })
    }

    fn resource_status(&self) -> Status {
        let current = |job: &ResourceJob| self.target_version.as_ref() == Some(&job.version);
        if self.download_resource.as_ref().is_some_and(current) {
            Status::Loading
        } else if let Some(bundle) = &self.bundle {
            if bundle.partial {
                Status::Partial
            } else {
                Status::Ready
            }
        } else if self.resource.as_ref().is_some_and(current) {
            Status::Loading
        } else {
            self.status
        }
    }

    fn set_settings_version(&mut self, version: Option<&str>) {
        if self.settings_resource.as_ref().map(|r| r.version.as_str()) != version {
            self.settings_revision = self.settings_revision.wrapping_add(1);
            self.settings_resource = version.map(|version| SettingsResource {
                version: version.to_owned(),
                status: None,
            });
        }
    }

    fn set_settings_status(&mut self, version: &str, status: Status) {
        if let Some(resource) = &mut self.settings_resource
            && resource.version == version
        {
            resource.status = Some(status);
        }
    }

    fn sync_settings_resource(&mut self, ctx: &Context, state: &mut Presentation, visible: bool) {
        if let Some(result) = self.settings_probe.as_ref().and_then(|job| poll(&job.rx)) {
            let job = self.settings_probe.take().unwrap();
            if let Some(resource) = &mut self.settings_resource
                && job.revision == self.settings_revision
                && self.target_version.as_ref() != Some(&resource.version)
                && resource.status.is_none()
            {
                let status = match result {
                    Some(Ok(true)) => Status::Cached,
                    Some(Ok(false)) => Status::Missing,
                    _ => Status::Failed,
                };
                if status == Status::Failed {
                    state.notify_error(NotificationSource::Worker, Key::SettingsColorFontFailed);
                }
                resource.status = Some(status);
            }
        }
        let Some(resource) = &mut self.settings_resource else {
            state.set_color_preview_resource(None, Status::Missing);
            return;
        };
        let version = resource.version.as_str();
        let status = if self.queued_download.as_deref() == Some(version)
            || self
                .download_resource
                .as_ref()
                .is_some_and(|job| job.version == version)
        {
            Status::Loading
        } else if self.target_version.as_deref() == Some(version) {
            // Одна версия — одна проверка ресурсов. Страница наблюдает её
            // состояние, но не владеет архивом редактора.
            self.resource_status()
        } else if let Some(status) = resource.status {
            status
        } else if !visible {
            Status::Missing
        } else {
            if self.settings_probe.is_none() {
                let requested = resource.version.clone();
                if let Some(rx) = task(ctx, "msstudio-font-cache-probe", move || {
                    FontRepository::local()
                        .ok_or(FontError::Storage)?
                        .probe_cached(&requested)
                }) {
                    self.settings_probe = Some(CacheProbe {
                        revision: self.settings_revision,
                        rx,
                    });
                } else {
                    resource.status = Some(Status::Failed);
                    state.notify_error(NotificationSource::Worker, Key::SettingsColorFontFailed);
                }
            }
            resource.status.unwrap_or(Status::Loading)
        };
        let version = self.settings_resource.as_ref().map(|r| r.version.as_str());
        if state.set_color_preview_resource(version, status) {
            ctx.request_repaint();
        }
    }

    pub(in crate::ui) fn loaded_bundle(&self) -> Option<&Arc<FontBundle>> {
        self.bundle.as_ref()
    }

    pub(in crate::ui) fn sync(&mut self, ctx: &Context, state: &mut Presentation) {
        if self.progress.take_cancel() {
            if self.queued_download.take().is_some() {
                self.progress.finish(Err(FontError::Cancelled));
            } else if let Some(job) = &self.download_resource {
                job.cancel.store(true, Ordering::Release);
            }
        }
        let prefs = state.color_preview_settings().clone();
        let needs_bundle = prefs.enabled && prefs.font == ColorPreviewFont::Minecraft;
        let version = if needs_bundle {
            state.editor_minecraft_version()
        } else {
            None
        };
        let mut render_changed = false;
        if self.target_version.as_deref() != version {
            self.target_version = version.map(ToOwned::to_owned);
            self.bundle = None;
            self.checked = false;
            self.status = Status::Missing;
            render_changed = true;
        }
        let dialog = state.settings_model();
        let resource_visible = dialog.as_ref().is_some_and(|model| {
            model.page == Some(SettingsPage::ColorPreview)
                && model.color_draft.font == ColorPreviewFont::Minecraft
        });
        self.set_settings_version(if dialog.is_some() {
            state.settings_minecraft_version()
        } else {
            None
        });
        if let Some(result) = self.picker.as_ref().and_then(|job| poll(&job.rx)) {
            let job = self.picker.take().unwrap();
            let result = result.unwrap_or(Err(()));
            let failed = result.is_err();
            if state.complete_color_preview_font(job.request, result) && failed {
                state.notify_error(NotificationSource::Worker, Key::SettingsColorFontInvalid);
            }
        }
        // Если оба результата уже готовы, сначала публикуем полную
        // проверку скачанного архива, затем разбираем старое чтение.
        for download in [true, false] {
            let slot = if download {
                &mut self.download_resource
            } else {
                &mut self.resource
            };
            let Some(result) = slot.as_ref().and_then(|job| poll(&job.rx)) else {
                continue;
            };
            let job = slot.take().unwrap();
            let outcome = result.unwrap_or(Err(FontError::Storage));
            if download {
                self.progress
                    .finish(outcome.as_ref().map_err(|error| *error).and_then(|bundle| {
                        bundle.as_ref().map(|b| b.partial).ok_or(FontError::Storage)
                    }));
            }
            let same_version = self.target_version.as_ref() == Some(&job.version);
            if !download && (!same_version || self.bundle.is_some()) {
                // Проверка могла начаться до публикации другого архива.
                // Её поздняя ошибка уже не описывает текущий результат.
                continue;
            }
            let status = match &outcome {
                Ok(Some(bundle)) if bundle.partial => Status::Partial,
                Ok(Some(_)) => Status::Ready,
                Ok(None) => Status::Missing,
                Err(FontError::Cancelled) => continue,
                Err(_) => Status::Failed,
            };
            if status == Status::Failed {
                state.notify_error(NotificationSource::Worker, Key::SettingsColorFontFailed);
            }
            self.set_settings_status(&job.version, status);
            // Явная загрузка другой сборки не подменяет шрифт открытого
            // файла. Поздняя локальная проверка не затирает готовый архив.
            if same_version {
                self.checked = true;
                self.status = status;
                if let Ok(Some(bundle)) = outcome
                    && self.bundle.as_ref().is_none_or(|current| current.partial)
                {
                    self.bundle = Some(Arc::new(bundle));
                    render_changed = true;
                }
            }
        }
        // Явная сетевая операция не задерживает открытие версии, уже
        // сохранённой на диске. Проверка читает атомарно опубликованный архив.
        if self.download_resource.is_none()
            && let Some(version) = self.queued_download.take()
            && !self.start_resource(ctx, version.clone(), true)
        {
            self.progress.finish(Err(FontError::Storage));
            self.set_settings_status(&version, Status::Failed);
            state.notify_error(NotificationSource::Worker, Key::SettingsColorFontFailed);
        }
        if self.resource.is_none()
            && !self.checked
            && let Some(version) = self.target_version.clone()
        {
            self.checked = true;
            if !self.start_resource(ctx, version, false) {
                self.status = Status::Failed;
            }
        }
        self.sync_settings_resource(ctx, state, resource_visible);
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
                    render_changed = true;
                } else {
                    state.notify_error(NotificationSource::Worker, Key::SettingsColorFontInvalid);
                }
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
        let enabled = prefs.enabled;
        let resources_pending = match &prefs.font {
            ColorPreviewFont::Minecraft => self.awaiting_local_bundle(needs_bundle),
            ColorPreviewFont::Custom(path) => {
                self.custom_checked.as_ref() != Some(path) && self.custom.is_some()
            }
            ColorPreviewFont::Ide => false,
        };
        let include_plain =
            enabled && prefs.plain_values && (mode != PreviewMode::Ide || resources_pending);
        if render_changed
            || self.mode != mode
            || self.enabled != enabled
            || self.include_plain != include_plain
        {
            self.mode = mode;
            self.enabled = enabled;
            self.include_plain = include_plain;
            self.new_generation(ctx);
        }
        if let Some(result) = self.preview.as_ref().and_then(|job| poll(&job.rx)) {
            let job = self.preview.take().unwrap();
            if job.batch.generation == self.revision
                && let TextSource::Buffer(source) = &job.batch.document.text
                && state
                    .color_preview_target()
                    .is_some_and(|(epoch, id, generation, revision)| {
                        super::super::surface::widget_id(epoch, id, generation) == job.batch.owner
                            && source.revision() == revision
                    })
                && accepts_batch(ctx, &job.batch)
            {
                let result = result.unwrap_or_else(|| {
                    job.batch
                        .rows
                        .iter()
                        .map(|&line| (line, PreparedRow::default()))
                        .collect()
                });
                let rows = result
                    .into_iter()
                    .map(|(index, row)| {
                        let values = row
                            .values
                            .into_iter()
                            .map(|p| Value {
                                range: p.range,
                                interior: p.interior,
                                styled: p.styled,
                                boundaries: p.boundaries,
                                bitmap: p.bitmap.map(|bitmap| {
                                    let image = egui::ColorImage::from_rgba_unmultiplied(
                                        [bitmap.width as usize, bitmap.height as usize],
                                        &bitmap.rgba,
                                    );
                                    let texture = ctx.load_texture(
                                        "minecraft-font-inline",
                                        image,
                                        TextureOptions::NEAREST,
                                    );
                                    Arc::new(BitmapView {
                                        texture,
                                        width: bitmap.width,
                                        height: bitmap.height,
                                        fallbacks: bitmap.fallbacks,
                                        caret_x: bitmap.caret_x,
                                    })
                                }),
                            })
                            .collect();
                        (
                            index,
                            Row {
                                raw: row.raw,
                                values,
                            },
                        )
                    })
                    .collect();
                publish(ctx, &job.batch, rows);
            }
        }
        let analysis_pending = enabled
            .then(|| state.color_preview_target())
            .flatten()
            .and_then(|(epoch, id, generation, _)| {
                state
                    .color_preview_waits_for_analysis(id)
                    .then(|| super::super::surface::widget_id(epoch, id, generation))
            });
        set_config(
            ctx,
            FrameConfig {
                generation: self.revision,
                enabled: self.enabled,
                mode: self.mode,
                include_plain: self.include_plain,
                resources_pending,
                analysis_pending,
            },
        );
    }

    pub(in crate::ui) fn after_frame(&mut self, ctx: &Context) {
        release_unseen(ctx);
        let Some(batch) = take_request(ctx) else {
            return;
        };
        if !self.enabled || self.preview.is_some() || !accepts_batch(ctx, &batch) {
            return;
        }
        let work = batch.clone();
        let bundle = self
            .bundle
            .clone()
            .filter(|_| self.mode == PreviewMode::Minecraft);
        let tint = color(ISLAND_DARK.primary);
        let include_plain = self.include_plain && self.mode != PreviewMode::Ide;
        let texture_limit = ctx.input(|input| input.max_texture_side);
        if let Some(rx) = task(ctx, "msstudio-color-preview", move || {
            let mut rows: Vec<_> = work
                .rows
                .iter()
                .map(|&row| (row, prepare_row(&work.document, row, include_plain)))
                .collect();
            let glyphs = bundle.as_ref().and_then(|b| {
                PreviewGlyphs::new(
                    b,
                    rows.iter()
                        .flat_map(|(_, r)| r.values.iter())
                        .flat_map(|v| v.styled.text.chars()),
                )
                .ok()
            });
            if let Some(glyphs) = glyphs {
                let mut remaining = work.bitmap_budget;
                for value in rows.iter_mut().flat_map(|(_, r)| r.values.iter_mut()) {
                    if remaining == 0 {
                        break;
                    }
                    if let Ok(bitmap) = glyphs.render_inline(
                        &value.styled.text,
                        &value.styled.spans,
                        [tint.r(), tint.g(), tint.b()],
                        texture_limit,
                        remaining,
                    ) && bitmap.caret_x.len() == value.boundaries.len()
                    {
                        remaining -= bitmap.rgba.len();
                        value.bitmap = Some(bitmap);
                    }
                }
            }
            rows
        }) {
            self.preview = Some(PreviewJob { batch, rx });
        } else {
            // Сбой запуска задачи не оставляет первое открытие пустым навсегда.
            let rows = batch
                .rows
                .iter()
                .map(|&line| {
                    (
                        line,
                        Row {
                            raw: String::new(),
                            values: Vec::new(),
                        },
                    )
                })
                .collect();
            publish(ctx, &batch, rows);
        }
    }
}

fn prepare_row(
    doc: &crate::workspace::PreviewText,
    row: usize,
    include_plain: bool,
) -> PreparedRow {
    let line = doc.line_range(row);
    let raw = &doc.text[line.clone()];
    let mut values = Vec::new();
    for candidate in line_values(doc, line.clone(), include_plain) {
        let range = candidate.range.start - line.start..candidate.range.end - line.start;
        let literal = &raw[range.clone()];
        let Some(decoded) = decode_literal_with_offsets(candidate.kind, literal) else {
            continue;
        };
        let (parsed, projection) = parse_with_map(&decoded.text, FormatPolicy::CONFIG);
        if !include_plain && parsed.spans.is_empty()
            || parsed.text.is_empty()
            || parsed.limited
            || parsed.text.chars().any(char::is_control)
            || parsed.text.chars().count() > 512
        {
            continue;
        }
        // Обратная карта парсера цветовых кодов композиционно переводит
        // видимые границы в декодированный литерал, затем в исходные байты.
        let Some(boundaries) = parsed
            .text
            .char_indices()
            .map(|(byte, _)| byte)
            .chain(std::iter::once(parsed.text.len()))
            .map(|byte| decoded.source_at(projection.source_at(byte)))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let interior = range.start + decoded.interior.start..range.start + decoded.interior.end;
        values.push(Prepared {
            range,
            interior,
            styled: Styled {
                text: parsed.text.into_owned(),
                spans: parsed.spans,
            },
            boundaries: boundaries.into(),
            bitmap: None,
        });
    }
    PreparedRow {
        raw: if values.is_empty() {
            String::new()
        } else {
            raw.to_owned()
        },
        values,
    }
}

#[cfg(test)]
mod settings_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    #[test]
    fn new_tab_waits_for_its_local_font_even_while_another_version_is_read() {
        let (_tx, rx) = mpsc::channel();
        let mut runtime = Runtime {
            target_version: Some("26.2".into()),
            resource: Some(ResourceJob {
                version: "26.1".into(),
                cancel: Arc::default(),
                rx,
            }),
            ..Default::default()
        };
        assert!(runtime.awaiting_local_bundle(true));
        assert!(!runtime.awaiting_local_bundle(false));
        runtime.resource.as_mut().unwrap().version = "26.2".into();
        runtime.checked = true;
        assert!(runtime.awaiting_local_bundle(true));
        runtime.download_resource = runtime.resource.take();
        // Проверка уже завершилась отсутствием архива. Ручная сеть не
        // удерживает текст, пока могла бы работать штатная раскладка.
        assert!(!runtime.awaiting_local_bundle(true));
    }

    #[test]
    fn ready_bundle_status_survives_late_local_check() {
        let (_tx, rx) = mpsc::channel();
        let mut runtime = Runtime {
            target_version: Some("26.2".into()),
            bundle: Some(Arc::new(FontBundle {
                version: "26.2".into(),
                partial: false,
                providers: Vec::new(),
            })),
            status: Status::Loading,
            resource: Some(ResourceJob {
                version: "26.2".into(),
                cancel: Arc::default(),
                rx,
            }),
            ..Default::default()
        };
        assert_eq!(runtime.resource_status(), Status::Ready);
        runtime.resource = None;
        assert_eq!(runtime.resource_status(), Status::Ready);
    }

    #[test]
    fn same_tall_viewport_does_not_request_rows_outside_the_budget() {
        use crate::ui::editor::test_fixture;
        let cap = super::super::MAX_ROWS;
        let source = (0..cap + 3)
            .map(|row| format!("name{row}: '&aValue'\n"))
            .collect::<String>();
        let (_, document) = test_fixture::editor(&source, "tall.yml", true);
        let ctx = Context::default();
        set_config(
            &ctx,
            FrameConfig {
                generation: 1,
                enabled: true,
                ..Default::default()
            },
        );
        super::super::begin(&ctx, &document, false);
        let verify = |first| super::super::prepare_visible(&ctx, &document, first..cap + 3);
        assert!(!verify(0));
        let batch = take_request(&ctx).unwrap();
        assert_eq!(batch.rows.len(), cap);
        let rows = batch
            .rows
            .iter()
            .map(|&line| {
                (
                    line,
                    Row {
                        raw: String::new(),
                        values: Vec::new(),
                    },
                )
            })
            .collect();
        publish(&ctx, &batch, rows);
        assert!(verify(0));
        assert!(take_request(&ctx).is_none());
        // В следующий кадр обычная прокрутка добавляет лишь новую строку.
        ctx.run_ui(Default::default(), |_| {})
            .drop_without_applying_deltas();
        assert!(verify(1));
        let batch = take_request(&ctx).unwrap();
        assert_eq!(batch.rows.into_iter().collect::<Vec<_>>(), vec![cap]);
        assert_eq!(batch.visible.len(), cap);
    }

    #[test]
    fn inline_values_use_verified_literals_and_preserve_quotes_and_neighbors() {
        let source = r#"{"&aKey":"plain","msg":"&aHello &cПривет","next":"<red>World</red>"}"#;
        let doc = crate::workspace::PreviewText::for_path(source.to_owned(), Path::new("x.json"));
        let row = prepare_row(&doc, 0, false);
        assert_eq!(row.values.len(), 2);
        let first = &row.values[0];
        assert_eq!(&source[first.range.clone()], r#""&aHello &cПривет""#);
        assert_eq!(&source[first.interior.clone()], "&aHello &cПривет");
        assert_eq!(first.styled.text, "Hello Привет");
        assert_eq!(row.values[1].styled.text, "World");
        assert_eq!(row.raw, source);
    }
    #[test]
    fn exact_source_offsets_compose_unicode_escapes_and_removed_color_tags() {
        let source = r#"{"v":"\u0026aA\uD83D\uDE00<red>Ж</red>"}"#;
        let doc = crate::workspace::PreviewText::for_path(source.to_owned(), Path::new("x.json"));
        let row = prepare_row(&doc, 0, false);
        let value = &row.values[0];
        assert_eq!(value.styled.text, "A😀Ж");
        let offsets = [
            source.find('A').unwrap(),
            source.find(r"\uD83D").unwrap(),
            source.find('Ж').unwrap(),
            value.interior.end,
        ];
        for (boundary, expected) in value.boundaries.iter().zip(offsets) {
            assert_eq!(value.interior.start + usize::from(boundary.byte), expected);
            assert_eq!(
                usize::from(boundary.column),
                source[value.interior.start..expected].chars().count()
            );
        }
    }
    #[test]
    fn properties_descriptions_without_formatting_are_prepared_with_chosen_font() {
        let source = "whoisLocation=&7Местоположение: {0}\nworkbenchCommandDescription=открывает верстак.\nworldCommandUsage=/<command> [мир]\nworldUsageDescription=перемещает между мирами, в незере или в верхнем мире, не изменяя выбранные значения.\n";
        let doc =
            crate::workspace::PreviewText::for_path(source.to_owned(), Path::new("x.properties"));
        for row in 0..4 {
            let prepared = prepare_row(&doc, row, true);
            assert_eq!(prepared.values.len(), 1, "row {row}");
            let value = &prepared.values[0];
            assert_eq!(value.styled.spans.is_empty(), row != 0);
            assert_eq!(
                value.boundaries.len(),
                value.styled.text.chars().count() + 1
            );
        }
        assert!(prepare_row(&doc, 1, false).values.is_empty());
    }
    #[test]
    fn unsupported_multiline_or_plain_values_stay_literal() {
        let doc = crate::workspace::PreviewText::for_path(
            "a: '&aHi'\nb: plain\nc: '<red>one<newline>two'\n# &ccomment\n".to_owned(),
            Path::new("x.yaml"),
        );
        assert_eq!(prepare_row(&doc, 0, false).values.len(), 1);
        for row in 1..4 {
            assert!(prepare_row(&doc, row, false).values.is_empty());
        }
    }
    #[test]
    fn color_click_reveals_on_press_and_ignores_jitter() {
        use crate::ui::test_support::HeadlessContextExt;
        use crate::ui::{
            Studio,
            editor::{folding, test_fixture, viewport::Viewport},
        };
        use eframe::egui::{Event, Modifiers, PointerButton, RawInput, Rect, pos2, vec2};
        use msstudio::editor_engine::Selection;
        let source = "motd: '&aHello &cПривет' # comment\nother: plain";
        let ctx = Context::default();
        let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let (mut workspace, mut active) = test_fixture::editor(source, "x.yml", true);
        let screen = Rect::from_min_size(pos2(0., 0.), vec2(680., 460.));
        let area = Rect::from_min_max(pos2(0., 40.), screen.max);
        let target = source.find("ривет").unwrap();
        let mut point = pos2(0., 0.);
        let mut drag_point = pos2(0., 0.);
        let mut key_point = pos2(0., 0.);
        set_config(
            &ctx,
            FrameConfig {
                generation: 1,
                enabled: true,
                mode: PreviewMode::Ide,
                include_plain: false,
                ..Default::default()
            },
        );
        let mut frame = |events: Vec<Event>, seed: bool| {
            let mut shown = String::new();
            ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    if seed {
                        super::super::begin(&ctx, &active, true);
                        super::super::request(&ctx, &active, 0);
                        let batch = take_request(&ctx).unwrap();
                        let prepared = prepare_row(&batch.document, 0, false).values.pop().unwrap();
                        publish(
                            &ctx,
                            &batch,
                            vec![(
                                0,
                                Row {
                                    raw: active.document.line(0).to_owned(),
                                    values: vec![Value {
                                        range: prepared.range,
                                        interior: prepared.interior,
                                        styled: prepared.styled,
                                        boundaries: prepared.boundaries,
                                        bitmap: None,
                                    }],
                                },
                            )],
                        );
                    }
                    let mut actions = Vec::new();
                    let update = studio.virtual_document(ui, area, &active, true, &mut actions);
                    let visual = folding::layout(
                        ui.painter(),
                        &active,
                        0,
                        None,
                        None,
                        &ISLAND_DARK.editor,
                        Localization::russian(),
                    );
                    shown = visual.galley.text().to_owned();
                    {
                        let viewport = Viewport::new(
                            ui,
                            area,
                            active.document.line_count(),
                            &ISLAND_DARK.editor,
                        );
                        let rect = Rect::from_min_size(
                            pos2(viewport.gutter.content().left(), area.top() + 6.),
                            vec2(400., visual.height()),
                        );
                        let origin = visual.origin(rect, viewport.cell_width);
                        if seed {
                            point =
                                pos2(origin.x + visual.local_x(target).unwrap(), rect.center().y);
                            key_point =
                                pos2(origin.x + visual.local_x(1).unwrap(), rect.center().y);
                        }
                        drag_point = pos2(
                            origin.x + visual.local_x(source.find("Hello").unwrap() + 1).unwrap(),
                            rect.center().y,
                        );
                    }
                    test_fixture::apply(&ctx, &mut workspace, &mut active, update, actions);
                },
            )
            .drop_without_applying_deltas();
            (
                shown,
                active.editor_buffer.as_ref().unwrap().primary,
                point,
                drag_point,
                key_point,
            )
        };
        let (shown, _, at, _, key) = frame(vec![], true);
        assert!(shown.contains("Hello Привет") && !shown.contains("&a"));
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(at)], false);
        let (_, selected, _, _, _) = frame(vec![button(at, true)], false);
        assert_eq!(
            selected,
            Selection {
                anchor: target,
                head: target
            }
        );
        let (shown, selected, _, _, _) = frame(vec![], false);
        assert!(
            shown.contains("&aHello &cПривет"),
            "исходник раскрывается в следующем кадре без ожидания отпускания"
        );
        assert_eq!(
            selected,
            Selection {
                anchor: target,
                head: target
            }
        );
        // Небольшое движение между кадрами не выделяет исходные коды.
        let shifted = at + vec2(2., 1.);
        let (shown, selected, _, _, _) = frame(vec![Event::PointerMoved(shifted)], false);
        assert!(
            shown.contains("&aHello &cПривет"),
            "исходник должен раскрыться ещё до release"
        );
        assert_eq!(
            selected,
            Selection {
                anchor: target,
                head: target
            }
        );
        frame(
            vec![
                button(shifted, false),
                Event::PointerMoved(pos2(400., 100.)),
            ],
            false,
        );
        let (shown, selected, _, _, _) = frame(vec![], false);
        assert!(shown.contains("&aHello &cПривет"));
        assert_eq!(
            selected,
            Selection {
                anchor: target,
                head: target
            }
        );
        // Клик вне редактора (хедер) не сбрасывает сохранённую каретку,
        // но уже в следующем кадре значение снова рисуется цветным.
        let header = pos2(200., 20.);
        frame(vec![Event::PointerMoved(header)], false);
        frame(vec![button(header, true)], false);
        let (shown, selected, _, _, _) = frame(vec![], false);
        assert!(shown.contains("Hello Привет") && !shown.contains("&a"));
        assert_eq!(
            selected,
            Selection {
                anchor: target,
                head: target
            }
        );
        frame(vec![button(header, false)], false);
        // Повторный клик в цветной текст восстанавливает редактирование.
        frame(vec![Event::PointerMoved(at)], false);
        frame(vec![button(at, true)], false);
        frame(vec![button(at, false)], false);
        let (shown, selected, _, _, _) = frame(vec![], false);
        assert!(shown.contains("&aHello &cПривет"));
        assert_eq!(
            selected,
            Selection {
                anchor: target,
                head: target
            }
        );
        // Сначала возвращаемся к началу ключа и повторно видим цветное значение.
        frame(vec![Event::PointerMoved(key)], false);
        frame(vec![button(key, true)], false);
        frame(vec![button(key, false)], false);
        let (shown, _, _, _, _) = frame(vec![], false);
        assert!(!shown.contains("&a"));
        // После раскрытия настоящий drag использует геометрию видимого исходника.
        frame(vec![Event::PointerMoved(at)], false);
        frame(vec![button(at, true)], false);
        let (shown, _, _, drag_to, _) = frame(vec![], false);
        assert!(shown.contains("&aHello &cПривет"));
        let (_, selected, _, _, _) = frame(vec![Event::PointerMoved(drag_to)], false);
        assert_eq!(
            selected,
            Selection {
                anchor: target,
                head: source.find("Hello").unwrap() + 1
            }
        );
        frame(vec![button(drag_to, false)], false);
        let (_, selected, _, _, _) = frame(vec![], false);
        assert_eq!(
            selected,
            Selection {
                anchor: target,
                head: source.find("Hello").unwrap() + 1
            }
        );
        assert_eq!(&*active.document.text, source);
    }

    #[test]
    fn inline_bitmap_preserves_source_glyph_baselines_in_every_config_format() {
        use crate::ui::test_support::HeadlessContextExt;
        use crate::ui::{
            Studio,
            editor::{folding, test_fixture, typography::Typography, viewport::VisualLine},
        };
        use eframe::egui::{ColorImage, RawInput};
        use msstudio::appearance::AppearanceScale;
        let ctx = Context::default();
        let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        ctx.run_headless_ui(RawInput::default(), |ui| {
            for scale in [
                AppearanceScale::Percent100,
                AppearanceScale::Percent125,
                AppearanceScale::Percent150,
            ] {
                Typography::apply(&ctx, scale);
                for (path, source) in [
                    ("x.yml", "name: '&aHello' # suffix"),
                    ("x.toml", "name = '&aHello' # suffix"),
                    ("x.conf", r#"name = "&aHello" # suffix"#),
                    ("x.json", r#"{"name":"&aHello","tail":42}"#),
                    ("x.properties", "name=&aHello"),
                ] {
                    let (_, active) = test_fixture::editor(source, path, true);
                    set_config(
                        &ctx,
                        FrameConfig {
                            generation: 1,
                            enabled: true,
                            mode: PreviewMode::Minecraft,
                            include_plain: false,
                            ..Default::default()
                        },
                    );
                    super::super::begin(&ctx, &active, true);
                    super::super::request(&ctx, &active, 0);
                    let batch = take_request(&ctx).unwrap();
                    let prepared = prepare_row(&batch.document, 0, false).values.pop().unwrap();
                    let interior_end = prepared.interior.end;
                    let count = prepared.boundaries.len();
                    let bitmap = Arc::new(BitmapView {
                        texture: ctx.load_texture(
                            "baseline-test",
                            ColorImage::filled([80, 26], egui::Color32::WHITE),
                            TextureOptions::NEAREST,
                        ),
                        width: 80,
                        height: 26,
                        fallbacks: Vec::new(),
                        caret_x: (0..count).map(|i| i as f32 * 8.).collect(),
                    });
                    publish(
                        &ctx,
                        &batch,
                        vec![(
                            0,
                            Row {
                                raw: source.to_owned(),
                                values: vec![Value {
                                    range: prepared.range,
                                    interior: prepared.interior,
                                    styled: prepared.styled,
                                    boundaries: prepared.boundaries,
                                    bitmap: Some(bitmap),
                                }],
                            },
                        )],
                    );
                    let raw = VisualLine::layout(
                        ui.painter(),
                        &active.document,
                        0,
                        None,
                        &ISLAND_DARK.editor,
                        false,
                    );
                    let styled = folding::layout(
                        ui.painter(),
                        &active,
                        0,
                        None,
                        None,
                        &ISLAND_DARK.editor,
                        Localization::russian(),
                    );
                    assert!(styled.is_mapped(), "{path}");
                    assert_eq!(styled.height(), raw.height(), "{path}");
                    let baseline = |line: &VisualLine, first: bool| {
                        let row = &line.galley.rows[0];
                        let glyph = if first {
                            row.glyphs.first().unwrap()
                        } else {
                            row.glyphs.last().unwrap()
                        };
                        row.pos.y + glyph.pos.y - line.galley.size().y * 0.5
                    };
                    assert!(
                        (baseline(&raw, true) - baseline(&styled, true)).abs() <= 0.5,
                        "{path}: префикс смещён"
                    );
                    if interior_end < source.len() {
                        assert!(
                            (baseline(&raw, false) - baseline(&styled, false)).abs() <= 0.5,
                            "{path}: суффикс смещён"
                        );
                    }
                    super::super::clear(&ctx);
                }
            }
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn first_document_paint_waits_for_projection_and_warm_tabs_do_not_wait() {
        use crate::ui::{
            Studio,
            editor::{surface, test_fixture},
            test_support::HeadlessContextExt,
        };
        use crate::{presentation::EditorDocument, workspace::FileId};
        use eframe::egui::{Event, ImeEvent, RawInput, Rect, Shape, pos2, vec2};
        use std::collections::BTreeSet;

        fn text(shape: &Shape) -> String {
            match shape {
                Shape::Text(text) => text.galley.text().to_owned(),
                Shape::Vec(group) => group.iter().map(text).collect(),
                _ => String::new(),
            }
        }
        let ctx = Context::default();
        let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let (_, a) = test_fixture::editor("first: '&aAlpha'\n# не значение: &a", "alpha.yml", true);
        let (_, mut b) = test_fixture::editor("second: '&bBeta'", "beta.yml", true);
        let (_, mut plain) = test_fixture::editor("plain", "plain.txt", true);
        b.id = FileId::ServerProperties;
        plain.id = FileId::BuildScript;
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(680., 420.));
        let base = FrameConfig {
            generation: 1,
            enabled: true,
            ..Default::default()
        };
        set_config(
            &ctx,
            FrameConfig {
                resources_pending: true,
                ..base
            },
        );

        let frame = |active: &EditorDocument,
                     ready: Option<(&Batch, bool)>,
                     event: Option<Event>| {
            let typing = event.is_some();
            let events = event.into_iter().collect();
            let output = ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    if let Some((batch, partial)) = ready {
                        let rows = batch
                            .rows
                            .iter()
                            .take(if partial { 1 } else { usize::MAX })
                            .map(|&line| {
                                let row = prepare_row(&batch.document, line, false);
                                (
                                    line,
                                    Row {
                                        raw: row.raw,
                                        values: row
                                            .values
                                            .into_iter()
                                            .map(|value| Value {
                                                range: value.range,
                                                interior: value.interior,
                                                styled: value.styled,
                                                boundaries: value.boundaries,
                                                bitmap: None,
                                            })
                                            .collect(),
                                    },
                                )
                            })
                            .collect();
                        publish(&ctx, batch, rows);
                    }
                    let update = studio.virtual_document(ui, rect, active, true, &mut Vec::new());
                    if typing {
                        assert!(update.is_none(), "ввод в невидимый редактор");
                    }
                    release_unseen(&ctx);
                },
            );
            let shown: String = output
                .shapes
                .iter()
                .map(|shape| text(&shape.shape))
                .collect();
            output.drop_without_applying_deltas();
            (shown, take_request(&ctx))
        };

        let typing = || Some(Event::Text("невидимый ввод".into()));
        // Preedit не рисует скрытый документ даже при чистом пакете IME.
        let preedit = Event::Ime(ImeEvent::Preedit {
            text: "ねこ".into(),
            active_range_chars: None,
        });
        assert_eq!(frame(&a, None, Some(preedit)).0, "");
        // Ожидающий локальный ресурс не вызывает временную IDE-раскладку.
        assert_eq!(frame(&a, None, typing()).0, "");
        assert!(frame(&a, None, typing()).1.is_none());
        set_config(&ctx, base);
        let (cold_a, work_a) = frame(&a, None, typing());
        assert_eq!(cold_a, "");
        let work_a = work_a.unwrap();
        assert_eq!(work_a.rows, BTreeSet::from([0, 1]));
        assert_eq!(frame(&a, None, typing()).0, "");
        let (partial, pending) = frame(&a, Some((&work_a, true)), typing());
        assert_eq!(partial, "");
        assert_eq!(pending.unwrap().rows, work_a.rows);
        let (warm_a, pending) = frame(&a, Some((&work_a, false)), None);
        assert!(
            warm_a.contains("Alpha") && !warm_a.contains("&aAlpha"),
            "{warm_a:?}"
        );
        assert!(pending.is_none());

        let (cold_b, work_b) = frame(&b, None, None);
        assert_eq!(cold_b, "");
        assert!(!accepts_batch(&ctx, &work_a));
        let (warm_b, pending) = frame(&b, Some((&work_b.unwrap(), false)), None);
        assert!(warm_b.contains("Beta") && !warm_b.contains("&bBeta"));
        assert!(pending.is_none());

        // Именно первый кадр после смены файла, а не новый результат worker.
        for (doc, expected) in [(&a, "Alpha"), (&b, "Beta"), (&a, "Alpha")] {
            let (shown, pending) = frame(doc, None, None);
            assert!(shown.contains(expected));
            assert!(!shown.contains("&aAlpha") && !shown.contains("&bBeta"));
            assert!(pending.is_none());
        }
        assert!(frame(&plain, None, None).0.contains("plain"));
        assert!(frame(&a, None, None).0.contains("Alpha"));
        assert!(frame(&b, None, None).0.contains("Beta"));
        ctx.data_mut(|data| surface::release_widget(data, super::super::owner(&a)));
        let (shown, pending) = frame(&a, None, None);
        assert_eq!(shown, "");
        assert!(pending.is_some());
    }

    #[test]
    fn inline_layout_maps_clicks_and_restores_original_under_caret() {
        use crate::ui::test_support::HeadlessContextExt;
        use crate::{
            localization::Localization,
            theme::ISLAND_DARK,
            ui::{
                Studio,
                editor::{folding, test_fixture},
            },
        };
        use eframe::egui::{Context, RawInput, pos2};
        use msstudio::editor_engine::Selection;
        let source = "motd: '&aHello &cПривет' # comment\nother: plain";
        let ctx = Context::default();
        let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let (mut workspace, mut active) = test_fixture::editor(source, "x.yml", true);
        let _ = ctx.run_headless_ui(RawInput::default(), |ui| {
            set_config(
                &ctx,
                FrameConfig {
                    generation: 1,
                    enabled: true,
                    mode: PreviewMode::Ide,
                    include_plain: false,
                    ..Default::default()
                },
            );
            super::super::begin(&ctx, &active, true);
            super::super::request(&ctx, &active, 0);
            let batch = take_request(&ctx).unwrap();
            let prepared = prepare_row(&batch.document, 0, false);
            assert_eq!(prepared.values.len(), 1);
            let prepared = prepared.values.into_iter().next().unwrap();
            let bounds = prepared.interior.clone();
            publish(
                &ctx,
                &batch,
                vec![(
                    0,
                    Row {
                        raw: active.document.line(0).to_owned(),
                        values: vec![Value {
                            range: prepared.range,
                            interior: prepared.interior,
                            styled: prepared.styled,
                            boundaries: prepared.boundaries,
                            bitmap: None,
                        }],
                    },
                )],
            );
            let layout = |doc: &crate::presentation::EditorDocument| {
                folding::layout(
                    ui.painter(),
                    doc,
                    0,
                    None,
                    None,
                    &ISLAND_DARK.editor,
                    Localization::russian(),
                )
            };
            let shown = layout(&active);
            assert!(shown.galley.text().contains("Hello Привет"));
            assert!(!shown.galley.text().contains("&a"));
            assert!(shown.galley.text().contains("# comment"));
            // Нажимаем между буквами П и р, когда перед текстом
            // скрыты оба цветовых кода, включая &c.
            let glyph = shown.galley.text().find("ривет").unwrap();
            let index = shown.galley.text()[..glyph].chars().count();
            let x = shown
                .galley
                .pos_from_cursor(egui::text::CCursor::new(index))
                .left();
            let caret = shown.hit(pos2(x, 8.), pos2(0., 0.)).0;
            assert_eq!(caret, source.find("ривет").unwrap());
            assert!((shown.local_x(caret).unwrap() - x).abs() < 0.01);
            let marks = shown.range_rects(bounds.start + 1..bounds.end - 1, pos2(0., 0.), 0.);
            assert_eq!(marks.len(), 1);
            test_fixture::select(
                &mut workspace,
                &mut active,
                Selection {
                    anchor: caret,
                    head: caret,
                },
            );
            assert_eq!(layout(&active).galley.text(), active.document.line(0));
            let outside = source.find("other").unwrap();
            test_fixture::select(
                &mut workspace,
                &mut active,
                Selection {
                    anchor: outside,
                    head: outside,
                },
            );
            assert!(layout(&active).galley.text().contains("Hello Привет"));
            assert_eq!(&*active.document.text, source);
        });
    }
}
