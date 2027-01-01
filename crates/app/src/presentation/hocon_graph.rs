//! Один межфайловый снимок для видимого редактора. Не держим исходники
//! импортов после ответа фонового анализатора; закрытие снимает проекцию.
use super::Presentation;
use crate::{
    domain::project_files::FileKind as DiskKind,
    domain::projects::{ProjectFileId, WatchScope},
    workspace::{
        FileId, HoconDependencyVersion, HoconDocumentPin, HoconOverlays, PreviewText, RootHealth,
        TextSource,
    },
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// Единственный последний законченный локальный разбор видимого файла.
/// Владеет неизменяемым снимком, не даёт ему прав навигации в новом тексте.
pub(crate) struct Candidate {
    epoch: u64,
    file: FileId,
    generation: u64,
    sequence: u64,
    document: PreviewText,
}

#[derive(Clone, Copy)]
pub(crate) struct PublishedNotices {
    owner: (u64, FileId, u64),
    missing: bool,
    unused: bool,
    unavailable: bool,
}

pub(crate) struct Active {
    epoch: u64,
    pub(crate) scope: WatchScope,
    pub(crate) file: FileId,
    pin: HoconDocumentPin,
    generation: u64,
    sequence: u64,
    in_flight: bool,
    failures: u8,
    forward_pending: bool,
    inspect_unused: bool,
    inventory_revision: Option<(u64, RootHealth)>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub(crate) struct Request {
    pub(crate) scope: WatchScope,
    pub(crate) source: ProjectFileId,
    pub(crate) document: PreviewText,
    pub(crate) origin: HoconDependencyVersion,
    pub(crate) inventory: Vec<PathBuf>,
    pub(crate) inventory_complete: bool,
    pub(crate) inspect_unused: bool,
    pub(crate) overlays: HoconOverlays,
    pub(crate) cancel: Arc<AtomicBool>,
}

impl Presentation {
    pub(super) fn stage_hocon_save(
        &mut self,
        job: &crate::workspace::SaveJob,
        document: &PreviewText,
    ) {
        if self.workspace.active_file() != Some(job.file)
            || self.workspace.epoch() != job.epoch
            || self.workspace.edit_generation(job.file) != job.generation
            || self.workspace.project_id() != Some(job.project)
            || self.workspace.root_binding(job.source.root_id()) != Some(&job.binding)
            || !self.workspace.can_publish_revision(job.file, job.revision)
            || document.hocon_candidate_pin().is_none()
            || self.hocon_staged.as_ref().is_some_and(|p| {
                p.epoch == job.epoch
                    && p.generation == job.generation
                    && p.file == job.file
                    && p.sequence >= job.revision
            })
        {
            return;
        }
        self.hocon_staged = Some(Box::new(Candidate {
            epoch: job.epoch,
            file: job.file,
            generation: job.generation,
            sequence: job.revision,
            document: document.clone(),
        }));
    }

    fn complete_hocon_worker(&mut self, token: &Arc<AtomicBool>) {
        if let Some(active) = self.hocon_active.as_deref_mut()
            && Arc::ptr_eq(&active.cancel, token)
        {
            active.in_flight = false;
            active.failures = 0;
        }
    }

    pub(crate) fn fail_hocon_worker(&mut self, token: &Arc<AtomicBool>) -> bool {
        let Some(active) = self.hocon_active.as_deref_mut() else {
            return false;
        };
        if !Arc::ptr_eq(token, &active.cancel) || token.load(Ordering::Relaxed) {
            return false;
        }
        active.in_flight = false;
        if active.sequence != self.workspace.hocon_edit_sequence(active.file) {
            self.hocon_active = None;
            return false;
        }
        if active.failures == 0 {
            // Одна повторная попытка без таймера и без перезапуска на каждом кадре.
            active.failures = 1;
            active.cancel.store(true, Ordering::Relaxed);
            return false;
        }
        let file = active.file;
        let owner = (active.epoch, file, active.generation);
        // Пин остаётся завершённым: следующая правка/смена зависимости
        // создаёт новый запрос, а кадр сам по себе не запускает ничего.
        self.workspace.mark_hocon_unavailable(file);
        let mut notices =
            self.hocon_notices
                .filter(|n| n.owner == owner)
                .unwrap_or(PublishedNotices {
                    owner,
                    missing: false,
                    unused: false,
                    unavailable: false,
                });
        if !notices.unavailable {
            self.notify_warning(
                super::NotificationSource::Files,
                crate::localization::Key::HoconUnavailable,
            );
            notices.unavailable = true;
        }
        self.hocon_notices = Some(notices);
        true
    }

    /// Вызывается до/после получения результатов, не читает диск. На
    /// обычном редакторе только lookup текущего файла (без копии документа).
    pub(crate) fn sync_hocon_graph(&mut self) {
        if self.hocon_staged.as_ref().is_some_and(|p| {
            self.workspace.active_file() != Some(p.file)
                || self.workspace.epoch() != p.epoch
                || self.workspace.edit_generation(p.file) != p.generation
                || self.virtual_editor_active()
        }) {
            self.hocon_staged = None;
        }
        if let Some(active) = self.hocon_active.as_deref() {
            if self.workspace.active_file() == Some(active.file)
                && self.workspace.epoch() == active.epoch
                && self.workspace.edit_generation(active.file) == active.generation
                && (active.in_flight
                    || self.workspace.hocon_pin(active.file).as_ref() == Some(&active.pin))
                && self.workspace.root_binding(active.scope.binding.id())
                    == Some(&active.scope.binding)
                && self
                    .workspace
                    .hocon_inventory_revision(active.scope.binding.id())
                    == active.inventory_revision
                && self.observes_hocon_root(active.scope.binding.id()) == active.inspect_unused
                && !self.virtual_editor_active()
            {
                return;
            }
            self.invalidate_hocon_reference(active.file);
        }
    }

    pub(crate) fn invalidate_hocon_reference(&mut self, file: FileId) {
        if self.workspace.document(file).is_some_and(|doc| {
            matches!(
                doc.syntax_format(),
                Some(crate::workspace::SyntaxFormat::Provider(_))
            )
        }) {
            self.workspace.invalidate_language_preview(file);
            return;
        }
        self.workspace.revoke_hocon_evidence(file);
        self.retire_hocon_owner(file);
    }

    fn retire_hocon_owner(&mut self, file: FileId) {
        if self
            .hocon_active
            .as_deref()
            .is_some_and(|active| active.file == file)
        {
            let visible =
                self.workspace.active_file() == Some(file) && !self.virtual_editor_active();
            self.workspace.remove_hocon_graph(file, visible);
            self.hocon_active = None;
        }
    }

    /// Состав потребителей влияет на обратный поиск, но не на уже
    /// проверенные ссылки этого документа. Старый worker не может вернуть
    /// прежние адреса использований даже до запуска следующего запроса.
    fn refresh_hocon_usages(&mut self) {
        let Some(active) = self.hocon_active.as_deref_mut() else {
            return;
        };
        active.cancel.store(true, Ordering::Relaxed);
        active.inventory_revision = self
            .workspace
            .hocon_inventory_revision(active.scope.binding.id());
        self.workspace.remove_hocon_usages(active.file);
    }

    pub(super) fn acknowledge_hocon_owner_watch(
        &mut self,
        scope: &WatchScope,
        paths: &[PathBuf],
        previous: Option<(u64, RootHealth)>,
    ) {
        let Some(active) = self.hocon_active.as_deref_mut() else {
            return;
        };
        if active.scope == *scope
            && active.inventory_revision == previous
            && let Some(source) = self
                .workspace
                .file(active.file)
                .and_then(|f| f.source.as_ref())
            && !paths.is_empty()
            && paths.iter().all(|p| p == source.relative_path())
        {
            // Индекс увеличивает поколение даже при записи самого буфера.
            // Источник текущего запроса остаётся его неизменяемым снимком.
            active.inventory_revision = self.workspace.hocon_inventory_revision(scope.binding.id());
        }
    }

    pub(crate) fn hocon_files_changed(&mut self, scope: &WatchScope, paths: Option<&[PathBuf]>) {
        if self
            .workspace
            .active_file()
            .and_then(|id| self.workspace.file(id))
            .and_then(|file| file.source.as_ref())
            .is_some_and(|origin| {
                origin.root_id() == scope.binding.id()
                    && DiskKind::from_path(origin.relative_path()) == DiskKind::Hocon
                    && paths
                        .is_none_or(|paths| paths.iter().any(|path| path != origin.relative_path()))
            })
        {
            self.hocon_lookup_generation = self.hocon_lookup_generation.wrapping_add(1);
        }
        let Some(active) = self.hocon_active.as_deref() else {
            // Между вводом и фоновой публикацией активного графа может не быть.
            // Чужое изменение всё равно отзывает старую внешнюю оценку.
            if let Some(file) = self.workspace.active_file()
                && let Some(origin) = self.workspace.file(file).and_then(|f| f.source.as_ref())
                && origin.root_id() == scope.binding.id()
                && DiskKind::from_path(origin.relative_path()) == DiskKind::Hocon
                && paths.is_none_or(|paths| paths.iter().any(|p| p != origin.relative_path()))
            {
                self.workspace.revoke_hocon_evidence(file);
            }
            return;
        };
        if active.scope != *scope {
            return;
        }
        let Some(paths) = paths else {
            self.invalidate_hocon_reference(active.file);
            return;
        };
        let owner = self
            .workspace
            .file(active.file)
            .and_then(|f| f.source.as_ref())
            .map(|f| f.relative_path());
        // Сохранение самого открытого буфера не меняет его снапшот/наложение.
        let other = || paths.iter().filter(|p| Some(p.as_path()) != owner);
        if other().any(|path| {
            (active.in_flight && active.forward_pending)
                || self.workspace.hocon_depends_on(active.file, path)
        }) {
            self.invalidate_hocon_reference(active.file);
        } else if other().any(|path| {
            matches!(
                DiskKind::from_path(path),
                DiskKind::Hocon | DiskKind::Json | DiskKind::Properties
            )
        }) {
            self.refresh_hocon_usages();
        }
    }

    pub(super) fn hocon_overlays(
        &self,
        file: FileId,
        root: crate::domain::projects::ServerRootId,
    ) -> HoconOverlays {
        // Только открытые изменённые буферы этой сборки. Текст передаётся по общей ссылке.
        self.workspace
            .open_files()
            .iter()
            .filter_map(|&id| {
                if id == file || !self.workspace.edit_dirty(id) {
                    return None;
                }
                let other = self.workspace.file(id)?.source.as_ref()?;
                if other.root_id() != root {
                    return None;
                }
                let doc = self.workspace.document(id)?;
                let TextSource::Buffer(buffer) = &doc.text else {
                    return None;
                };
                Some((
                    other.relative_path().to_owned(),
                    (
                        HoconDependencyVersion::Open {
                            id,
                            generation: self.workspace.edit_generation(id),
                            revision: buffer.revision(),
                        },
                        doc.text,
                    ),
                ))
            })
            .collect()
    }

    pub(crate) fn take_hocon_request(&mut self) -> Option<Request> {
        let file = self.workspace.active_file()?;
        if self.virtual_editor_active() {
            return None;
        }
        let generation = self.workspace.edit_generation(file);
        let stage = self.hocon_staged.as_deref().filter(|p| {
            p.epoch == self.workspace.epoch() && p.file == file && p.generation == generation
        });
        if self.hocon_active.as_ref().is_some_and(|active| {
            !active.cancel.load(Ordering::Relaxed)
                && (active.in_flight || stage.is_none_or(|p| p.sequence <= active.sequence))
        }) {
            return None;
        }
        // Штатный дешёвый ранний выход для любого другого формата: не
        // создаём PreviewText, PathBuf и WatchScope при каждом опросе UI.
        let (pin, document, sequence) = if let Some(pin) = self.workspace.hocon_pin(file) {
            (
                pin,
                self.workspace.document(file)?,
                self.workspace.hocon_edit_sequence(file),
            )
        } else {
            let stage = stage?;
            (
                stage.document.hocon_candidate_pin()?,
                stage.document.clone(),
                stage.sequence,
            )
        };
        let source = self.workspace.file(file)?.source.as_ref()?.clone();
        let scope = WatchScope {
            project: self.workspace.project_id()?,
            binding: self.workspace.root_binding(source.root_id())?.clone(),
        };
        let revision = match &document.text {
            TextSource::Buffer(snapshot) => snapshot.revision(),
            TextSource::Static(_) => self.workspace.editor_buffer_view(file)?.revision,
        };
        let origin = HoconDependencyVersion::Open {
            id: file,
            generation,
            revision,
        };
        self.hocon_staged = None;
        let (mut inventory, mut inventory_complete) = if document.has_hocon_declarations() {
            self.workspace.hocon_usage_inventory(source.root_id())
        } else {
            (Vec::new(), false)
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let overlays = self.hocon_overlays(file, source.root_id());
        // Несохранённые вкладки могут временно отсутствовать в частичном
        // дереве. Включаем известные HOCON-снимки в тот же ограниченный список.
        if document.has_hocon_declarations() {
            for path in overlays
                .keys()
                .filter(|path| DiskKind::from_path(path) == DiskKind::Hocon)
            {
                if inventory.contains(path) {
                    continue;
                }
                if inventory.len() < 512 {
                    inventory.push(path.clone());
                } else {
                    inventory_complete = false;
                    break;
                }
            }
        }
        let inventory_revision = self.workspace.hocon_inventory_revision(source.root_id());
        let inspect_unused = self.observes_hocon_root(source.root_id());
        let failures = self
            .hocon_active
            .as_ref()
            .filter(|a| {
                a.pin == pin
                    && a.sequence == sequence
                    && a.generation == generation
                    && a.epoch == self.workspace.epoch()
            })
            .map_or(0, |a| a.failures);
        self.hocon_active = Some(Box::new(Active {
            scope: scope.clone(),
            epoch: self.workspace.epoch(),
            file,
            pin,
            generation,
            sequence,
            in_flight: true,
            failures,
            forward_pending: document.needs_hocon_forward_graph(),
            inspect_unused,
            inventory_revision,
            cancel: cancel.clone(),
        }));
        Some(Request {
            scope,
            source,
            document,
            origin,
            inventory,
            inventory_complete,
            inspect_unused,
            overlays,
            cancel,
        })
    }

    pub(crate) fn finish_hocon_graph(
        &mut self,
        token: &Arc<AtomicBool>,
        preview: PreviewText,
    ) -> bool {
        self.sync_hocon_graph();
        let Some(active) = self.hocon_active.as_deref() else {
            return false;
        };
        if !Arc::ptr_eq(token, &active.cancel) || token.load(Ordering::Relaxed) {
            return false;
        }
        let file = active.file;
        let sequence = active.sequence;
        let owner = (active.epoch, file, active.generation);
        let pin = active.pin.clone();
        let exact = self.workspace.hocon_edit_sequence(file) == sequence;
        self.complete_hocon_worker(token);
        if !self.workspace.can_publish_revision(file, sequence) {
            return false;
        }
        if !exact {
            // Одна завершённая версия до следующего Record: только безопасные
            // визуальные диапазоны. Старую ссылку, tooltip или F2 не публикуем.
            self.hocon_active = None;
            let published = !preview.hocon_forward_incomplete()
                && self.workspace.publish_elapsed_hocon(file, &preview);
            if published {
                self.workspace.record_published_revision(file, sequence);
            }
            return published;
        }
        fn has(preview: &PreviewText, kind: crate::workspace::SyntaxDiagnosticKind) -> bool {
            preview
                .analysis()
                .is_some_and(|analysis| analysis.diagnostics().any(|d| d.kind == kind))
        }
        let missing = has(
            &preview,
            crate::workspace::SyntaxDiagnosticKind::UnresolvedReference,
        );
        let unused = has(
            &preview,
            crate::workspace::SyntaxDiagnosticKind::UnusedInclude,
        );
        let verified = preview.analysis().is_some() && !preview.hocon_forward_incomplete();
        let changed = self.workspace.publish_hocon_graph(file, &pin, preview);
        if changed && verified {
            self.workspace.record_published_revision(file, sequence);
            let previous = self.hocon_notices.filter(|notices| notices.owner == owner);
            if missing && previous.is_none_or(|notices| !notices.missing) {
                self.notify_error(
                    super::NotificationSource::Files,
                    crate::localization::Key::HoconUnresolvedReference,
                );
            }
            if unused && previous.is_none_or(|notices| !notices.unused) {
                self.notify_warning(
                    super::NotificationSource::Files,
                    crate::localization::Key::HoconUnusedInclude,
                );
            }
            self.hocon_notices = Some(PublishedNotices {
                owner,
                missing,
                unused,
                unavailable: false,
            });
        }
        changed
    }

    pub(crate) fn hocon_buffer_changed(&mut self, file: FileId) {
        if self
            .workspace
            .active_file()
            .filter(|id| *id != file)
            .and_then(|id| self.workspace.file(id))
            .and_then(|origin| origin.source.as_ref())
            .zip(
                self.workspace
                    .file(file)
                    .and_then(|file| file.source.as_ref()),
            )
            .is_some_and(|(origin, changed)| {
                origin.root_id() == changed.root_id()
                    && DiskKind::from_path(origin.relative_path()) == DiskKind::Hocon
            })
        {
            self.hocon_lookup_generation = self.hocon_lookup_generation.wrapping_add(1);
        }
        let Some(active) = self.hocon_active.as_deref() else {
            if let Some(owner) = self.workspace.active_file().filter(|&id| id != file)
                && self
                    .workspace
                    .file(owner)
                    .and_then(|f| f.source.as_ref())
                    .zip(self.workspace.file(file).and_then(|f| f.source.as_ref()))
                    .is_some_and(|(owner, edited)| {
                        owner.root_id() == edited.root_id()
                            && DiskKind::from_path(owner.relative_path()) == DiskKind::Hocon
                    })
            {
                self.workspace.revoke_hocon_evidence(owner);
            }
            return;
        };
        let Some(source) = self
            .workspace
            .file(file)
            .and_then(|meta| meta.source.as_ref())
        else {
            return;
        };
        if source.root_id() != active.scope.binding.id() {
            return;
        }
        if active.file == file {
            if !active.in_flight {
                self.retire_hocon_owner(file);
            }
            return;
        }
        if (active.in_flight && active.forward_pending)
            || self
                .workspace
                .hocon_depends_on(active.file, source.relative_path())
        {
            self.invalidate_hocon_reference(active.file);
        } else if matches!(
            DiskKind::from_path(source.relative_path()),
            DiskKind::Hocon | DiskKind::Json | DiskKind::Properties
        ) {
            self.refresh_hocon_usages();
        }
    }
}

impl Presentation {
    pub(crate) fn hocon_index_completed(&mut self, scope: &WatchScope) {
        let Some(active) = self.hocon_active.as_deref() else {
            return;
        };
        if active.scope == *scope
            && let Some(document) = self.workspace.document(active.file)
        {
            if document.hocon_forward_incomplete() {
                // На первом проходе мог исчерпаться бюджет; готовый индекс
                // позволяет повторить прямой поиск, не доверяя частичному графу.
                self.invalidate_hocon_reference(active.file);
            } else if document.has_hocon_declarations() {
                self.refresh_hocon_usages();
            }
        }
    }

    pub(crate) fn take_hocon_index(&mut self) -> Option<crate::workspace::IndexRequest> {
        self.workspace.take_hocon_index()
    }

    pub(crate) fn hocon_scope_current(&self, epoch: u64, scope: &WatchScope) -> bool {
        self.workspace.epoch() == epoch
            && self.workspace.project_id() == Some(scope.project)
            && self.workspace.root_binding(scope.binding.id()) == Some(&scope.binding)
    }
}
