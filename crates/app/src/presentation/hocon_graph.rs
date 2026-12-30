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

pub(crate) struct Active {
    epoch: u64,
    pub(crate) scope: WatchScope,
    pub(crate) file: FileId,
    pin: HoconDocumentPin,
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
    /// Вызывается до/после получения результатов, не читает диск. На
    /// обычном редакторе только lookup текущего файла (без копии документа).
    pub(crate) fn sync_hocon_graph(&mut self) {
        if let Some(active) = self.hocon_active.as_deref() {
            if self.workspace.active_file() == Some(active.file)
                && self.workspace.epoch() == active.epoch
                && self.workspace.hocon_pin(active.file).as_ref() == Some(&active.pin)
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

    pub(crate) fn hocon_files_changed(&mut self, scope: &WatchScope, paths: Option<&[PathBuf]>) {
        if self
            .workspace
            .active_file()
            .and_then(|id| self.workspace.file(id))
            .and_then(|file| file.source.as_ref())
            .is_some_and(|origin| {
                origin.root_id() == scope.binding.id()
                    && paths
                        .is_none_or(|paths| paths.iter().any(|path| path != origin.relative_path()))
            })
        {
            self.hocon_lookup_generation = self.hocon_lookup_generation.wrapping_add(1);
        }
        let Some(active) = self.hocon_active.as_deref() else {
            return;
        };
        if active.scope != *scope {
            return;
        }
        let Some(paths) = paths else {
            self.invalidate_hocon_reference(active.file);
            return;
        };
        if paths
            .iter()
            .any(|path| self.workspace.hocon_depends_on(active.file, path))
        {
            self.invalidate_hocon_reference(active.file);
        } else if paths
            .iter()
            .any(|path| DiskKind::from_path(path) == DiskKind::Hocon)
        {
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
        if self
            .hocon_active
            .as_ref()
            .is_some_and(|active| !active.cancel.load(Ordering::Relaxed))
        {
            return None;
        }
        let file = self.workspace.active_file()?;
        let pin = self.workspace.hocon_pin(file)?;
        if self.virtual_editor_active() {
            return None;
        }
        let source = self.workspace.file(file)?.source.as_ref()?.clone();
        let scope = WatchScope {
            project: self.workspace.project_id()?,
            binding: self.workspace.root_binding(source.root_id())?.clone(),
        };
        let document = self.workspace.document(file)?;
        let buffer = self.workspace.editor_buffer_view(file)?;
        let origin = HoconDependencyVersion::Open {
            id: file,
            generation: self.workspace.edit_generation(file),
            revision: buffer.revision,
        };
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
        self.hocon_active = Some(Box::new(Active {
            scope: scope.clone(),
            epoch: self.workspace.epoch(),
            file,
            pin,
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
        fn has(preview: &PreviewText, kind: crate::workspace::SyntaxDiagnosticKind) -> bool {
            preview
                .analysis()
                .is_some_and(|analysis| analysis.diagnostics().any(|d| d.kind == kind))
        }
        let previous = self.workspace.document(file);
        let appeared =
            |kind| has(&preview, kind) && !previous.as_ref().is_some_and(|doc| has(doc, kind));
        let missing = appeared(crate::workspace::SyntaxDiagnosticKind::UnresolvedReference);
        let identity = (active.epoch, file);
        let unused = has(
            &preview,
            crate::workspace::SyntaxDiagnosticKind::UnusedInclude,
        );
        let verified = preview.analysis().is_some() && !preview.hocon_forward_incomplete();
        let changed = self
            .workspace
            .publish_hocon_graph(file, &active.pin, preview);
        if changed && missing {
            self.notify_error(
                super::NotificationSource::Files,
                crate::localization::Key::HoconUnresolvedReference,
            );
        }
        if changed && verified {
            if unused && self.hocon_unused_notice != Some(identity) {
                self.notify_warning(
                    super::NotificationSource::Files,
                    crate::localization::Key::HoconUnusedInclude,
                );
            }
            self.hocon_unused_notice = unused.then_some(identity);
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
            .is_some_and(|(origin, changed)| origin.root_id() == changed.root_id())
        {
            self.hocon_lookup_generation = self.hocon_lookup_generation.wrapping_add(1);
        }
        let Some(active) = self.hocon_active.as_deref() else {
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
        if active.file == file
            || self
                .workspace
                .hocon_depends_on(active.file, source.relative_path())
        {
            self.invalidate_hocon_reference(active.file);
        } else if DiskKind::from_path(source.relative_path()) == DiskKind::Hocon {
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
