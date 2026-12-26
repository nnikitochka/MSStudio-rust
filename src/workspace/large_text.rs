//! Лёгкие вкладки больших файлов: страница только у активного владельца.
use std::sync::Arc;

use msstudio::projects::{LargeText, LargeTextPage, LargeWindowPosition, ProjectError};

use super::{FileId, Workspace};

pub(crate) struct LargeTab {
    pub handle: Arc<LargeText>,
    pub page: Option<LargeTextPage>,
    pub approved: bool,
    pub loading: bool,
    pub error: Option<ProjectError>,
    pub full_error: Option<ProjectError>,
    pub offset: u64,
    pub generation: u64,
    pub serial: Option<u64>,
    pub pending: Option<LargeWindowPosition>,
    pub seek_pending: bool,
}

impl Workspace {
    pub(crate) fn large_text(&self, id: FileId) -> Option<&LargeTab> {
        self.large_texts.get(&id)
    }

    pub(crate) fn large_text_mut(&mut self, id: FileId) -> Option<&mut LargeTab> {
        self.large_texts.get_mut(&id)
    }

    pub(crate) fn insert_large_text(
        &mut self,
        id: FileId,
        handle: Arc<LargeText>,
        page: Option<LargeTextPage>,
    ) -> bool {
        if !self.can_open_tab(id) || !self.can_refresh_from_disk(id) {
            return false;
        }
        self.previews.remove(&id);
        self.images.remove(&id);
        self.nbts.remove(&id);
        self.forget_edit(id);
        self.forget_cached_file(id);
        self.restore_text_metadata(id);
        self.carets.remove(&id);
        self.editor_scroll.remove(&id);
        self.restore_editor_scroll.remove(&id);
        self.large_generation = self.large_generation.wrapping_add(1);
        let offset = page.as_ref().map_or(0, |window| window.anchor);
        self.large_texts.insert(
            id,
            LargeTab {
                handle,
                approved: page.is_some(),
                page,
                loading: false,
                error: None,
                full_error: None,
                offset,
                generation: self.large_generation,
                serial: None,
                pending: None,
                seek_pending: false,
            },
        );
        self.open(id);
        true
    }

    pub(crate) fn release_active_large_text(&mut self) {
        if let Some(tab) = self
            .active_file
            .and_then(|id| self.large_texts.get_mut(&id))
        {
            tab.page = None;
            tab.loading = false;
            tab.serial = None;
            tab.pending = None;
            tab.seek_pending = false;
        }
    }
}
