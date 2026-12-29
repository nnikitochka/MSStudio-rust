//! Резидентные документы и лёгкие вкладки имеют разные сроки жизни.
//! Сброс кеша освобождает снимок текста и историю его виджета, но не вкладку.

use std::collections::HashMap;

use crate::domain::image_preview::ImagePreviewError;

use super::{FileId, MAX_OPEN_FILES, MAX_PREVIEW_BYTES, Workspace, session_path_cost};

// Даже тысячи маленьких текстов и их истории не должны оставаться резидентными.
// Для несохранённых/конфликтных данных это мягкий предел: они не удаляются.
const SOFT_RESIDENT_FILES: usize = 24;
// Ограничение относится только к сериализуемым ссылкам вкладок, а не к тексту.
const TAB_METADATA_BUDGET: usize = 768 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DeferredError {
    Read(ImagePreviewError),
    CacheFull,
    RecoveryLarge,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DeferredState {
    Pending,
    Loading,
    Failed(DeferredError),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DeferredTab {
    pub state: DeferredState,
    // На диске остаётся страховая копия, например конфликтный черновик,
    // который не поместился при восстановлении сессии.
    pub recovery: bool,
}

#[derive(Default)]
pub(super) struct DocumentCache {
    // От старого обращения к новому; это не список недавно открытых файлов.
    lru: Vec<FileId>,
    deferred: HashMap<FileId, DeferredTab>,
}

impl DocumentCache {
    fn touch(&mut self, id: FileId) {
        self.lru.retain(|&file| file != id);
        self.lru.push(id);
    }

    fn defer(&mut self, id: FileId, recovery: bool) {
        self.lru.retain(|&file| file != id);
        let entry = self.deferred.entry(id).or_insert(DeferredTab {
            state: DeferredState::Pending,
            recovery,
        });
        entry.recovery |= recovery;
    }

    fn remove(&mut self, id: FileId) {
        self.lru.retain(|&file| file != id);
        self.deferred.remove(&id);
    }

    pub(super) fn forget(&mut self, id: FileId) {
        self.remove(id);
    }
}

impl Workspace {
    pub(super) fn tab_metadata_cost(&self) -> usize {
        self.open_files
            .iter()
            .filter_map(|file| self.files.get(file)?.source.as_ref())
            .map(|source| 128 + session_path_cost(source))
            .sum()
    }

    pub(crate) fn can_open_tab(&self, id: FileId) -> bool {
        let Some(meta) = self.files.get(&id) else {
            return false;
        };
        self.open_files.contains(&id)
            || (self.open_files.len() < MAX_OPEN_FILES
                && self.tab_metadata_cost()
                    + meta
                        .source
                        .as_ref()
                        .map_or(0, |source| 128 + session_path_cost(source))
                    <= TAB_METADATA_BUDGET)
    }

    pub(super) fn defer_tab(&mut self, id: FileId, recovery: bool) -> bool {
        if !self.can_open_tab(id)
            || self.has_preview(id)
            || self.image_tab(id).is_some()
            || self.nbt_tab(id).is_some()
            || self.large_text(id).is_some()
        {
            return false;
        }
        if !self.open_files.contains(&id) {
            self.open_files.push(id);
        }
        self.cache.defer(id, recovery);
        true
    }

    pub(crate) fn deferred_tab(&self, id: FileId) -> Option<DeferredTab> {
        self.cache.deferred.get(&id).copied()
    }

    pub(crate) fn retry_deferred(&mut self, id: FileId) -> bool {
        let Some(tab) = self.cache.deferred.get_mut(&id) else {
            return false;
        };
        if matches!(tab.state, DeferredState::Failed(_)) {
            tab.state = DeferredState::Pending;
            true
        } else {
            false
        }
    }

    pub(crate) fn begin_deferred_load(&mut self, id: FileId) {
        if let Some(tab) = self.cache.deferred.get_mut(&id) {
            tab.state = DeferredState::Loading;
        }
    }

    pub(crate) fn cancel_deferred_load(&mut self, id: FileId) {
        if let Some(tab) = self.cache.deferred.get_mut(&id)
            && tab.state == DeferredState::Loading
        {
            tab.state = DeferredState::Pending;
        }
    }

    pub(crate) fn fail_deferred_load(&mut self, id: FileId, error: DeferredError) {
        if let Some(tab) = self.cache.deferred.get_mut(&id) {
            tab.state = DeferredState::Failed(error);
        }
    }

    pub(super) fn track_resident(&mut self, id: FileId) {
        self.cache.deferred.remove(&id);
        self.cache.touch(id);
    }

    pub(super) fn touch_resident(&mut self, id: FileId) {
        if self.has_preview(id) {
            self.cache.touch(id);
        }
    }

    pub(super) fn forget_cached_file(&mut self, id: FileId) {
        self.cache.remove(id);
    }

    pub(super) fn retain_open_cache(&mut self) {
        self.cache
            .lru
            .retain(|file| self.previews.contains_key(file) || self.edits.has_editor_buffer(*file));
        self.cache
            .deferred
            .retain(|file, _| self.open_files.contains(file));
    }

    /// Выбираем кандидатов прежде, чем освобождать их. При невозможности
    /// вместить новый документ прежние резидентные данные не исчезают.
    pub(super) fn reserve_preview(&mut self, id: FileId, new_bytes: usize) -> bool {
        let mut bytes = self.preview_bytes_except(id).saturating_add(new_bytes);
        let mut count = self.previews.len()
            + self.edits.buffer_files().count()
            + self
                .nbts
                .values()
                .filter(|state| matches!(state, super::NbtState::Editable(_)))
                .count()
            + usize::from(!self.has_preview(id));
        if bytes <= MAX_PREVIEW_BYTES && count <= SOFT_RESIDENT_FILES {
            return true;
        }
        let mut victims = Vec::new();
        for &candidate in &self.cache.lru {
            if bytes <= MAX_PREVIEW_BYTES && count <= SOFT_RESIDENT_FILES {
                break;
            }
            // Активный редактор всегда остаётся доступен, пока новый документ
            // не принят. Конфликтные/несохранённые данные не трогаем вообще.
            if candidate == id
                || self.active_file == Some(candidate)
                || !self.edit_evictable(candidate)
            {
                continue;
            }
            let Some(cost) = self.preview_storage_bytes(candidate) else {
                continue;
            };
            bytes = bytes.saturating_sub(cost);
            count -= 1;
            victims.push(candidate);
        }
        if bytes > MAX_PREVIEW_BYTES {
            return false;
        }
        for candidate in victims {
            self.previews.remove(&candidate);
            self.forget_edit(candidate);
            self.cache.defer(candidate, false);
            if self.editor_scroll.contains_key(&candidate) {
                self.restore_editor_scroll.insert(candidate);
            }
        }
        true
    }
}
