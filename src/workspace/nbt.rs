//! Активный NBT-снимок не принадлежит текстовому буферу и автосохранению.
use super::{FileId, FileKind, Workspace};
use msstudio::nbt::{NbtDocument, NbtError};
use std::sync::Arc;

pub(crate) enum NbtState {
    Ready(Arc<NbtDocument>),
    Failed(NbtError),
}

impl Workspace {
    pub(crate) fn nbt_tab(&self, id: FileId) -> Option<&NbtState> {
        self.nbts.get(&id)
    }

    pub(crate) fn insert_nbt(&mut self, id: FileId, state: NbtState) -> bool {
        if !self.can_open_tab(id) || !self.can_refresh_from_disk(id) {
            return false;
        }
        self.previews.remove(&id);
        self.images.remove(&id);
        self.large_texts.remove(&id);
        self.forget_edit(id);
        self.forget_cached_file(id);
        self.carets.remove(&id);
        self.editor_scroll.remove(&id);
        self.restore_editor_scroll.remove(&id);
        let meta = self.files.get_mut(&id).expect("registered file");
        meta.kind = FileKind::Nbt;
        meta.language = "NBT";
        self.nbts.insert(id, state);
        self.open(id);
        true
    }

    pub(super) fn release_active_nbt(&mut self) {
        if let Some(id) = self.active_file
            && self.nbts.remove(&id).is_some()
            && self.open_files.contains(&id)
        {
            // Та же лёгкая сессионная вкладка, что и у обычного файла;
            // повторное открытие снова доказывает формат и читает снимок.
            self.defer_tab(id, false);
        }
    }
}
