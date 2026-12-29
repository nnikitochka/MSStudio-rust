//! Один межфайловый снимок для видимого редактора. Не держим исходники
//! импортов после ответа фонового анализатора; закрытие снимает проекцию.
use super::Presentation;
use crate::{
    domain::projects::{ProjectFileId, WatchScope},
    workspace::{FileId, HoconDependencyVersion, HoconDocumentPin, PreviewText, TextSource},
};
use std::{
    collections::BTreeMap,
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
    pub(crate) overlays: BTreeMap<PathBuf, (HoconDependencyVersion, TextSource)>,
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
            self.workspace.remove_hocon_graph(file);
            self.hocon_active = None;
        }
    }

    pub(crate) fn hocon_files_changed(&mut self, scope: &WatchScope, paths: Option<&[PathBuf]>) {
        let Some(active) = self.hocon_active.as_deref() else {
            return;
        };
        if active.scope == *scope
            && paths.is_none_or(|paths| {
                paths
                    .iter()
                    .any(|path| self.workspace.hocon_depends_on(active.file, path))
            })
        {
            self.invalidate_hocon_reference(active.file);
        }
    }

    pub(crate) fn take_hocon_request(&mut self) -> Option<Request> {
        if self.hocon_active.is_some() {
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
        let cancel = Arc::new(AtomicBool::new(false));
        // Только открытые изменённые буферы этой сборки. Текст передаётся по общей ссылке.
        let overlays = self
            .workspace
            .open_files()
            .iter()
            .filter_map(|&id| {
                if id == file || !self.workspace.edit_dirty(id) {
                    return None;
                }
                let other = self.workspace.file(id)?.source.as_ref()?;
                if other.root_id() != source.root_id() {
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
            .collect();
        self.hocon_active = Some(Box::new(Active {
            scope: scope.clone(),
            epoch: self.workspace.epoch(),
            file,
            pin,
            cancel: cancel.clone(),
        }));
        Some(Request {
            scope,
            source,
            document,
            overlays,
            cancel,
        })
    }

    pub(crate) fn finish_hocon_graph(
        &mut self,
        token: &Arc<AtomicBool>,
        preview: PreviewText,
    ) -> bool {
        let Some(active) = self.hocon_active.as_deref() else {
            return false;
        };
        if !Arc::ptr_eq(token, &active.cancel) {
            return false;
        }
        let file = active.file;
        let missing = preview.analysis().is_some_and(|analysis| {
            analysis
                .diagnostics()
                .any(|d| d.kind == crate::workspace::SyntaxDiagnosticKind::UnresolvedReference)
        });
        let changed = self
            .workspace
            .publish_hocon_graph(file, &active.pin, preview);
        if changed && missing {
            self.notify_error(
                super::NotificationSource::Files,
                crate::localization::Key::HoconUnresolvedReference,
            );
        }
        changed
    }

    pub(crate) fn hocon_buffer_changed(&mut self, file: FileId) {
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
        if source.root_id() == active.scope.binding.id()
            && (active.file == file
                || self
                    .workspace
                    .hocon_depends_on(active.file, source.relative_path()))
        {
            self.invalidate_hocon_reference(active.file);
        }
    }
}

impl Presentation {
    pub(crate) fn take_hocon_index(&mut self) -> Option<crate::workspace::IndexRequest> {
        self.workspace.take_hocon_index()
    }

    pub(crate) fn hocon_scope_current(&self, epoch: u64, scope: &WatchScope) -> bool {
        self.workspace.epoch() == epoch
            && self.workspace.project_id() == Some(scope.project)
            && self.workspace.root_binding(scope.binding.id()) == Some(&scope.binding)
    }
}
