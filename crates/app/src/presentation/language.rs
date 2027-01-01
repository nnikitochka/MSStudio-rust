//! Языковые расширения владеют снимком данных, а не изменениями редактора.

use std::sync::Arc;

use super::Presentation;
use crate::{
    domain::projects::{BuildArtifacts, ServerRootId},
    extensions::languages::{self, Provider},
    workspace::{FileId, PreviewText, TextSource},
};

pub(crate) struct ActiveDocument {
    pub(crate) stamp: DocumentStamp,
    pub(crate) preview: PreviewText,
}

impl std::ops::Deref for ActiveDocument {
    type Target = DocumentStamp;

    fn deref(&self) -> &Self::Target {
        &self.stamp
    }
}

pub(crate) struct DocumentStamp {
    pub(crate) provider: &'static Provider,
    pub(crate) file: FileId,
    pub(crate) path: Arc<std::path::Path>,
    pub(crate) epoch: u64,
    pub(crate) generation: u64,
    pub(crate) root: ServerRootId,
    pub(crate) binding_revision: u64,
    pub(crate) artifacts: Option<Arc<BuildArtifacts>>,
    text: TextSource,
}

impl DocumentStamp {
    pub(crate) fn same_context(&self, other: &Self) -> bool {
        std::ptr::eq(self.provider, other.provider)
            && self.epoch == other.epoch
            && self.root == other.root
            && self.binding_revision == other.binding_revision
            && match (&self.artifacts, &other.artifacts) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }

    pub(crate) fn same_snapshot(&self, other: &Self) -> bool {
        self.file == other.file
            && self.path == other.path
            && self.generation == other.generation
            && self.same_context(other)
            && self.text.same_identity(&other.text)
    }
}

impl Presentation {
    pub(crate) fn set_language_generation(&mut self, generation: Option<u64>) {
        self.language_generation = generation;
    }

    pub(crate) fn active_language_document(&self) -> Option<ActiveDocument> {
        if languages::installed().is_empty() || self.virtual_editor_active() {
            return None;
        }
        let file = self.workspace.active_file()?;
        let (_, root, source) = self.registered_file(file)?;
        let provider = languages::matching(source.relative_path())?;
        let preview = self.workspace.document(file)?;
        Some(ActiveDocument {
            stamp: DocumentStamp {
                provider,
                file,
                path: Arc::from(source.relative_path()),
                epoch: self.workspace.epoch(),
                generation: self.workspace.edit_generation(file),
                root: source.root_id(),
                binding_revision: self.workspace.root_binding(source.root_id())?.revision(),
                artifacts: root.confirmed_artifacts_arc(),
                text: preview.text.clone(),
            },
            preview,
        })
    }

    pub(crate) fn invalidate_language_preview(&mut self, file: FileId) -> bool {
        self.workspace.invalidate_language_preview(file)
    }

    pub(crate) fn defer_language_workspace(&mut self, file: FileId) -> bool {
        self.workspace.defer_language_workspace(file)
    }

    pub(crate) fn publish_elapsed_language_preview(
        &mut self,
        file: FileId,
        preview: &PreviewText,
    ) -> bool {
        self.workspace
            .publish_elapsed_language_preview(file, preview)
    }

    pub(crate) fn publish_language_preview(
        &mut self,
        owner: &DocumentStamp,
        preview: PreviewText,
    ) -> bool {
        if !self
            .active_language_document()
            .is_some_and(|active| active.same_snapshot(owner))
        {
            return false;
        }
        self.workspace.publish_language_preview(owner.file, preview)
    }
}
