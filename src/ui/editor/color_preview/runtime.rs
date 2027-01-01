//! Явные загрузки/выбор файла и короткая подготовка подсказки вне рендера.
use super::{
    Batch, BitmapView, CUSTOM_FONT, FrameConfig, ListKey, PreviewMode, Row, Styled, Value,
    accepts_batch, advance_generation, publish, release_unseen, set_config, take_request,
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
        FontBundle, FontCacheStatus, FontError, FontRepository,
        render::{PreviewGlyphs, RasterPreview},
    },
    text_colors::{FormatPolicy, parse_with_map},
};
use msstudio_app::workspace::color_preview_value::{
    SourceBoundary, decode_literal_with_offsets, line_values, literal_list_member,
};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

mod worker;
use worker::PreviewWorker;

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

fn bundle_status(bundle: &FontBundle) -> Status {
    if bundle.needs_legacy_upgrade {
        Status::NeedsUpgrade
    } else if bundle.partial {
        Status::Partial
    } else {
        Status::Ready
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
    rx: Receiver<Result<FontCacheStatus, FontError>>,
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
    rx: Receiver<PreparedBatch>,
}
#[derive(Default)]
struct PreparedBatch {
    rows: Vec<(usize, PreparedRow)>,
    summaries: Vec<(u32, Option<super::ListSummary>)>,
}

#[derive(Default)]
struct PreparedRow {
    raw: String,
    values: Vec<Prepared>,
    list: Option<ListKey>,
    formatted: bool,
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
    preview_worker: Option<PreviewWorker>,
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
    pub(in crate::ui) fn storage_busy(&self) -> bool {
        self.resource.is_some()
            || self.settings_probe.is_some()
            || self.download_resource.is_some()
            || self.queued_download.is_some()
    }

    /// Загруженный immutable набор остаётся для текущего редактора; статус
    /// дискового архива меняется на Missing и допускает явную повторную загрузку.
    pub(in crate::ui) fn storage_cleared(&mut self) {
        self.settings_revision = self.settings_revision.wrapping_add(1);
        if let Some(resource) = &mut self.settings_resource {
            resource.status = None;
        }
        self.checked = self.bundle.is_some();
        self.status = Status::Missing;
    }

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
        advance_generation(ctx, self.revision, self.enabled);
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
            if self.status == Status::Missing {
                return Status::Missing;
            }
            bundle_status(bundle)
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
                    Some(Ok(FontCacheStatus::Cached)) => Status::Cached,
                    Some(Ok(FontCacheStatus::NeedsUpgrade)) => Status::NeedsUpgrade,
                    Some(Ok(FontCacheStatus::Missing)) => Status::Missing,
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
        crate::ui::obfuscation::set_animation(ctx, prefs.animate_obfuscated_text);
        let needs_bundle = prefs.enabled && prefs.font == ColorPreviewFont::Minecraft;
        let version = if needs_bundle {
            state.editor_minecraft_version()
        } else {
            None
        };
        let mut render_changed = false;
        if self.target_version.as_deref() != version {
            self.target_version = version.map(ToOwned::to_owned);
            render_changed = self.bundle.take().is_some();
            self.checked = false;
            self.status = Status::Missing;
        }
        let dialog = state.settings_model();
        let resource_visible = state.resource_readiness_open()
            || dialog.as_ref().is_some_and(|model| {
                model.page == Some(SettingsPage::ColorPreview)
                    && model.color_draft.font == ColorPreviewFont::Minecraft
            });
        self.set_settings_version(if state.resource_readiness_open() {
            state.resource_readiness_version()
        } else if dialog.is_some() {
            state.settings_minecraft_version()
        } else if self
            .settings_resource
            .as_ref()
            .is_some_and(|known| state.resource_readiness_version() == Some(known.version.as_str()))
        {
            // Один маленький снимок для активной версии не требует повторной
            // проверки архива при закрытии/открытии окна. Файлы не загружаются.
            state.resource_readiness_version()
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
                Ok(Some(bundle)) => bundle_status(bundle),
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
        let storage_blocked =
            state.storage_clearing(msstudio_projects::cache_storage::CacheKind::MinecraftFonts);
        // Явная сетевая операция не задерживает открытие версии, уже
        // сохранённой на диске. Проверка читает атомарно опубликованный архив.
        if !storage_blocked
            && self.download_resource.is_none()
            && let Some(version) = self.queued_download.take()
            && !self.start_resource(ctx, version.clone(), true)
        {
            self.progress.finish(Err(FontError::Storage));
            self.set_settings_status(&version, Status::Failed);
            state.notify_error(NotificationSource::Worker, Key::SettingsColorFontFailed);
        }
        if !storage_blocked
            && self.resource.is_none()
            && !self.checked
            && let Some(version) = self.target_version.clone()
        {
            self.checked = true;
            if !self.start_resource(ctx, version, false) {
                self.status = Status::Failed;
            }
        }
        self.sync_settings_resource(ctx, state, resource_visible && !storage_blocked);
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
        if !enabled || state.color_preview_target().is_none() {
            // При закрытии документа/отключении форматирования очередь
            // закрывается. Текущий PreviewJob всё ещё проходит штатную
            // проверку ревизии; UI не ждёт завершения потока.
            self.preview_worker = None;
        }
        let resources_pending = match &prefs.font {
            ColorPreviewFont::Minecraft => self.awaiting_local_bundle(needs_bundle),
            ColorPreviewFont::Custom(path) => {
                self.custom_checked.as_ref() != Some(path) && self.custom.is_some()
            }
            ColorPreviewFont::Ide => false,
        };
        // Публикация метаданных ядра и чтение архива сами не меняют
        // отрисовку, пока в работе тот же резервный шрифт IDE.
        let include_plain = enabled && prefs.plain_values && mode != PreviewMode::Ide;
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
                let result = result.unwrap_or_else(|| PreparedBatch {
                    rows: job
                        .batch
                        .rows
                        .iter()
                        .map(|&line| (line, PreparedRow::default()))
                        .collect(),
                    summaries: job
                        .batch
                        .summarize
                        .iter()
                        .map(|list| (list.start as u32, None))
                        .collect(),
                });
                let rows = result
                    .rows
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
                                        obfuscation: bitmap
                                            .obfuscation
                                            .map(crate::ui::obfuscation::GameInk::new),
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
                                list: row.list,
                            },
                        )
                    })
                    .collect();
                publish(ctx, &job.batch, rows, result.summaries);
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
                include_plain: self.include_plain || (resources_pending && prefs.plain_values),
                split_list_backdrops: !prefs.group_list_rows,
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
        let include_plain = self.include_plain;
        let texture_limit = ctx.input(|input| input.max_texture_side);
        if let Some(rx) = PreviewWorker::submit(&mut self.preview_worker, ctx, move || {
            let PreparedBatch {
                mut rows,
                summaries,
            } = prepare_batch_rows(&work, include_plain);
            // Растровый бюджет сначала расходуют видимые строки, а не
            // предварительно измеренные элементы за границами viewport.
            rows.sort_by_key(|(line, _)| (!work.onscreen.contains(line), *line));
            let glyphs = bundle.as_ref().and_then(|b| {
                let glyphs = PreviewGlyphs::new(
                    b,
                    rows.iter()
                        .flat_map(|(_, r)| r.values.iter())
                        .flat_map(|v| v.styled.text.chars()),
                )
                .ok()?;
                if rows.iter().flat_map(|(_, row)| &row.values).any(|value| {
                    PreviewGlyphs::needs_obfuscation(b, &value.styled.text, &value.styled.spans)
                }) {
                    Some(glyphs.with_obfuscation(b))
                } else {
                    Some(glyphs)
                }
            });
            if let Some(glyphs) = glyphs {
                let mut remaining = work.bitmap_budget;
                for value in rows.iter_mut().flat_map(|(_, r)| r.values.iter_mut()) {
                    if value.styled.text.is_empty() {
                        continue;
                    }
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
                        remaining -= bitmap.texture_bytes();
                        value.bitmap = Some(bitmap);
                    }
                }
            }
            PreparedBatch { rows, summaries }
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
                            list: None,
                        },
                    )
                })
                .collect();
            let summaries = batch
                .summarize
                .iter()
                .map(|list| (list.start as u32, None))
                .collect();
            publish(ctx, &batch, rows, summaries);
        }
    }
}

fn prepare_batch_rows(work: &Batch, include_plain: bool) -> PreparedBatch {
    let summaries: Vec<_> = work
        .summarize
        .iter()
        .map(|&list| {
            (
                list.start as u32,
                prepare_list_summary(&work.document, list, include_plain),
            )
        })
        .collect();
    let mut active_lists = work.active_lists.clone();
    active_lists.extend(
        summaries
            .iter()
            .filter_map(|(id, summary)| summary.is_some().then_some(*id)),
    );
    let rows = work
        .rows
        .iter()
        .map(|&row| {
            let mut prepared = prepare_row_with(&work.document, row, include_plain, |id| {
                active_lists.contains(&id)
            });
            if prepared
                .list
                .is_some_and(|key| !active_lists.contains(&key.member.list_start))
            {
                prepared.list = None;
            }
            (row, prepared)
        })
        .collect();
    PreparedBatch { rows, summaries }
}

// Для длинного списка не держим растры или готовые значения всех строк.
// Сводка строится в том же задании, занимает несколько скаляров и хранит
// границы самого широкого исходного элемента (без сжатия цветовых кодов).
fn prepare_list_summary(
    doc: &crate::workspace::PreviewText,
    list: super::LongList,
    include_plain: bool,
) -> Option<super::ListSummary> {
    let mut previous = None::<ListKey>;
    let mut summary = None::<super::ListSummary>;
    let mut widest_prefix = 0;
    let mut widest_end = 0;
    for physical in list.lines(doc) {
        let row = prepare_row_with(doc, physical, include_plain, |_| true);
        let Some(key) = row
            .list
            .filter(|key| key.member.list_start == list.start as u32)
        else {
            continue;
        };
        if previous.map_or(key.member.first_item_start != key.member.item_start, |p| {
            p.member.next_item_start != Some(key.member.item_start)
        }) {
            return None;
        }
        previous = Some(key);
        let [value] = row.values.as_slice() else {
            return None;
        };
        let columns = |byte: u16| {
            doc.line(physical)[..usize::from(byte)]
                .chars()
                .map(|ch| if ch == '\t' { 4 } else { 1 })
                .sum::<usize>()
        };
        let left = columns(key.interior[0]);
        let right = columns(key.interior[1]);
        let member = (physical, key.interior);
        let summary = summary.get_or_insert(super::ListSummary {
            first: physical,
            last: physical,
            left: member,
            widest: member,
            has_preview: false,
        });
        if left > widest_prefix {
            widest_prefix = left;
            summary.left = member;
        }
        if right - left > widest_end {
            widest_end = right - left;
            summary.widest = member;
        }
        summary.last = physical;
        summary.has_preview |= row.formatted || (include_plain && !value.styled.text.is_empty());
    }
    let summary = summary?;
    (summary.has_preview && previous?.member.next_item_start.is_none()).then_some(summary)
}

#[cfg(test)]
fn prepare_row(
    doc: &crate::workspace::PreviewText,
    row: usize,
    include_plain: bool,
) -> PreparedRow {
    prepare_row_with(doc, row, include_plain, |_| false)
}

fn prepare_row_with(
    doc: &crate::workspace::PreviewText,
    row: usize,
    include_plain: bool,
    active_list: impl FnOnce(u32) -> bool,
) -> PreparedRow {
    let line = doc.line_range(row);
    let raw = &doc.text[line.clone()];
    if raw.len() > super::MAX_ROW_BYTES {
        return PreparedRow::default();
    }
    let candidates = line_values(doc, line.clone(), true);
    // Одна строка соответствует одному доказанному элементу. Несколько
    // значений на одной физической строке не имеют общих внешних кавычек.
    let list = (|| {
        let TextSource::Buffer(source) = &doc.text else {
            return None;
        };
        let [candidate] = candidates.as_slice() else {
            return None;
        };
        let member = literal_list_member(doc, &candidate.range)?;
        let start = candidate.range.start - line.start;
        let end = candidate.range.end - line.start;
        let quoted = msstudio_languages::color_preview::is_simple_quoted(&raw[start..end]);
        Some(ListKey {
            revision: source.revision(),
            member,
            literal: [start as u16, end as u16],
            interior: [
                (start + usize::from(quoted)) as u16,
                (end - usize::from(quoted)) as u16,
            ],
        })
    })();
    let force = list.is_some_and(|key| active_list(key.member.list_start));
    let mut values = Vec::new();
    let mut formatted = false;
    for candidate in candidates {
        let range = candidate.range.start - line.start..candidate.range.end - line.start;
        let literal = &raw[range.clone()];
        if !force
            && !include_plain
            && !msstudio_languages::color_preview::may_contain_markup(literal)
        {
            continue;
        }
        let Some(decoded) = decode_literal_with_offsets(candidate.kind, literal) else {
            continue;
        };
        let (parsed, projection) = parse_with_map(&decoded.text, FormatPolicy::CONFIG);
        if (!force && !include_plain && parsed.spans.is_empty())
            || (!force && parsed.text.is_empty())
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
        formatted |= parsed.formatted;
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
        list,
        formatted,
        raw: if values.is_empty() {
            String::new()
        } else {
            raw.to_owned()
        },
        values,
    }
}

#[cfg(test)]
fn publish_rows(ctx: &Context, batch: &Batch, rows: Vec<(usize, Row)>) {
    publish(ctx, batch, rows, Vec::new());
}

#[cfg(test)]
mod build_tests;

#[cfg(test)]
mod settings_tests;

#[cfg(test)]
mod tests;
