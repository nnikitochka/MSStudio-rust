//! Презентация версионного браузера: один текущий каталог, явный выбор
//! конкретного эффекта и адресные запросы на ленивое чтение/воспроизведение.
use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use super::{Effect, FocusTarget, NotificationSource, PanelId, Presentation};
use crate::{
    domain::projects::{ProjectId, RootBinding},
    localization::Key,
};
use msstudio_projects::resource_browser::{
    MAX_FAVORITES, SoundCatalog, SoundError, SoundEvent, SoundPreview, valid_favorite_ids,
};

pub use crate::domain::session::ResourceTab;
mod cache_status;
mod groups;
mod preload;
mod readiness;
use cache_status::CacheStatus;
pub use cache_status::ResourceCacheRequest;
use groups::ResourceGroups;
pub use groups::ResourceListRow;
use msstudio_projects::resource_browser::{SoundCacheSnapshot, SoundPreloadProgress};
use preload::PreloadState;
pub use preload::{ResourcePreloadModel, ResourcePreloadPhase, ResourcePreloadRequest};
pub use readiness::{ResourcePart, ResourceReadiness, ResourceReadinessModel};

/// Ошибки транспорта остаются различимы и в панели, и в уведомлениях.
pub fn resource_error_key(error: SoundError) -> Option<Key> {
    Some(match error {
        SoundError::InvalidVersion => Key::ResourcesErrorVersion,
        SoundError::VersionNotFound => Key::ResourcesErrorMissingVersion,
        SoundError::Unsupported => Key::ResourcesErrorUnsupported,
        SoundError::Network => Key::ResourcesErrorNetwork,
        SoundError::Dns => Key::ResourcesErrorDns,
        SoundError::Timeout => Key::ResourcesErrorTimeout,
        SoundError::Integrity => Key::ResourcesErrorIntegrity,
        SoundError::Format => Key::ResourcesErrorFormat,
        SoundError::Limit => Key::ResourcesErrorLimit,
        SoundError::Storage => Key::ResourcesErrorStorage,
        SoundError::Cancelled => return None,
    })
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ResourceHandle {
    pub revision: u64,
    pub index: u32,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ResourceAction {
    OpenReadiness,
    CloseReadiness,
    ManageReadiness(u64, ResourcePart),
    Tab(ResourceTab),
    Refresh,
    CancelCatalogOperation(u64),
    FocusEvent(ResourceHandle),
    ToggleGroup(ResourceHandle),
    ToggleFavorite(ResourceHandle),
    CopyId(ResourceHandle),
    Play(ResourceHandle, u16),
    Stop,
    Volume(u8),
    StartPreload,
    CancelPreload,
    CancelPreloadOperation(u64),
    ResumePreload,
    ResumePreloadOperation(u64),
}

#[derive(Clone)]
pub struct ResourceRow {
    pub handle: ResourceHandle,
    pub id: Arc<str>,
    pub favorite: bool,
    pub unavailable: Option<Key>,
}

#[derive(Clone, Debug)]
pub struct ResourceVariantRow {
    pub index: u16,
    pub id: Arc<str>,
    pub available: bool,
    pub playable: bool,
}

pub struct ResourcesModel {
    pub active: bool,
    pub tab: ResourceTab,
    pub version: Option<Arc<str>>,
    pub query: Arc<str>,
    pub rows: Arc<[ResourceRow]>,
    pub selected: Option<ResourceHandle>,
    groups: ResourceGroups,
    pub playing: Option<(Arc<str>, u16)>,
    pub play_loading: bool,
    pub volume: u8,
    pub loading: bool,
    pub catalog_ready: bool,
    pub notice: Option<Key>,
    pub preload: Option<ResourcePreloadModel>,
    pub cache_checking: bool,
}

impl ResourcesModel {
    pub fn list_len(&self) -> usize {
        self.groups.list_len(self.rows.len())
    }

    pub fn list_row(&self, index: usize) -> Option<ResourceListRow<'_>> {
        self.groups.list_row(&self.rows, index)
    }

    pub fn header_index(&self, index: usize) -> usize {
        self.groups.header_index(index)
    }

    pub fn group_expanded(&self, index: usize) -> bool {
        self.groups.contains(index)
    }
}

/// Лёгкая проекция действующих операций для общей строки состояния IDE.
/// Не зависит от видимости браузера, не копирует каталог и его строки.
#[derive(Clone, Copy)]
pub struct ResourceProgressModel<'a> {
    pub version: &'a str,
    pub catalog_operation: Option<u64>,
    pub cache_checking: bool,
    pub preload: Option<(u64, ResourcePreloadModel)>,
    pub controls_visible: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Scope {
    project: ProjectId,
    root: RootBinding,
    epoch: u64,
    version: Arc<str>,
}

#[derive(Clone, Debug)]
pub struct ResourceCatalogRequest {
    version: Arc<str>,
    serial: u64,
    pub refresh: bool,
    pub cancel: Arc<AtomicBool>,
}

impl ResourceCatalogRequest {
    pub fn version(&self) -> &str {
        &self.version
    }
}

#[derive(Clone, Debug)]
pub struct ResourcePlayRequest {
    scope: Scope,
    serial: u64,
    preview: SoundPreview,
    pub allow_fetch: bool,
    pub cancel: Arc<AtomicBool>,
}

impl ResourcePlayRequest {
    pub fn preview(&self) -> &SoundPreview {
        &self.preview
    }
}

struct Playing {
    event: Arc<str>,
    variant: u16,
    serial: u64,
    loading: bool,
    priority: bool,
    cancel: Arc<AtomicBool>,
}

pub(super) struct ResourcesState {
    scope: Option<Scope>,
    catalog: Option<SoundCatalog>,
    catalog_version: Option<Arc<str>>,
    pending_catalog_error: Option<Key>,
    browser_visible: bool,
    readiness_visible: bool,
    scope_revision: u64,
    catalog_error: Option<Key>,
    tab: ResourceTab,
    favorites: Vec<String>,
    query: Arc<str>,
    rows: Arc<[ResourceRow]>,
    selected: Option<Arc<str>>,
    expanded: HashSet<Arc<str>>,
    groups: ResourceGroups,
    playing: Option<Playing>,
    request_catalog: Option<ResourceCatalogRequest>,
    catalog_cancel: Option<Arc<AtomicBool>>,
    preload: PreloadState,
    cache_status: CacheStatus,
    request_play: Option<ResourcePlayRequest>,
    catalog_serial: u64,
    play_serial: u64,
    row_revision: u64,
    loading: bool,
    notice: Option<Key>,
    volume: u8,
}

impl Default for ResourcesState {
    fn default() -> Self {
        Self {
            scope: None,
            catalog: None,
            catalog_version: None,
            pending_catalog_error: None,
            browser_visible: false,
            readiness_visible: false,
            scope_revision: 0,
            catalog_error: None,
            tab: ResourceTab::Sounds,
            favorites: Vec::new(),
            query: Arc::from(""),
            rows: Arc::from([]),
            selected: None,
            expanded: HashSet::new(),
            groups: ResourceGroups::default(),
            playing: None,
            request_catalog: None,
            catalog_cancel: None,
            preload: PreloadState::default(),
            cache_status: CacheStatus::default(),
            request_play: None,
            catalog_serial: 0,
            play_serial: 0,
            row_revision: 0,
            loading: false,
            notice: None,
            volume: 70,
        }
    }
}

impl ResourcesState {
    fn stop(&mut self) {
        self.play_serial = self.play_serial.wrapping_add(1);
        self.request_play = None;
        if let Some(playing) = self.playing.take() {
            playing.cancel.store(true, Ordering::Release);
        }
    }

    fn cancel_catalog(&mut self) {
        self.catalog_serial = self.catalog_serial.wrapping_add(1);
        self.request_catalog = None;
        if let Some(cancel) = self.catalog_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.loading = false;
    }

    fn cancel_catalog_operation(&mut self, operation: u64) -> bool {
        if !self.loading || self.catalog_serial != operation {
            return false;
        }
        self.cancel_catalog();
        self.catalog_error = None;
        self.notice = Some(Key::ResourcesCatalogCancelled);
        true
    }

    fn current_catalog(&self) -> Option<&SoundCatalog> {
        let scope = self.scope.as_ref()?;
        self.catalog
            .as_ref()
            .filter(|catalog| catalog.version() == scope.version.as_ref())
    }

    pub(super) fn completion_sound_snapshot(
        &self,
        project: ProjectId,
        root: &RootBinding,
        epoch: u64,
        version: &str,
    ) -> (Option<SoundCatalog>, bool) {
        if !self.scope.as_ref().is_some_and(|scope| {
            scope.project == project
                && &scope.root == root
                && scope.epoch == epoch
                && scope.version.as_ref() == version
        }) {
            return (None, false);
        }
        let catalog = self.current_catalog().cloned();
        let pending = catalog.is_none() && self.loading;
        (catalog, pending)
    }

    pub(super) fn reset_browser(&mut self) {
        self.set_browser_visible(false);
    }

    fn set_browser_visible(&mut self, visible: bool) {
        if self.browser_visible == visible {
            return;
        }
        self.browser_visible = visible;
        if !visible {
            // Скрытие панели не прерывает общий версионный каталог.
            self.stop();
            self.resume_after_playback();
            self.selected = None;
            self.expanded.clear();
            self.reproject();
        }
    }

    fn change_scope(&mut self, scope: Option<Scope>, keep_metadata: bool) {
        self.scope_revision = self.scope_revision.wrapping_add(1);
        self.stop();
        self.preload.reset_scope(scope.is_some());
        self.cache_status.invalidate();
        self.scope = scope;
        self.selected = None;
        self.expanded.clear();
        if let Some(scope) = &self.scope {
            // Каталог принадлежит версии, а не панели или конкретной сборке.
            // Готовая или уже запущенная загрузка той же версии используется снова.
            if self.catalog_version.as_ref() != Some(&scope.version) {
                self.catalog_version = Some(Arc::clone(&scope.version));
                self.catalog = None;
                self.pending_catalog_error = None;
                self.request_catalog(false);
            }
        } else if !keep_metadata {
            // Проект закрыт. Временная неподтверждённость ядра в открытом
            // проекте не должна сбрасывать каталог и повторять сеть.
            self.cancel_catalog();
            self.catalog_version = None;
            self.catalog = None;
            self.notice = None;
            self.pending_catalog_error = None;
        }
        self.reproject();
    }

    fn request_catalog(&mut self, refresh: bool) {
        let Some(version) = self.catalog_version.clone() else {
            return;
        };
        self.catalog_serial = self.catalog_serial.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(previous) = self.catalog_cancel.replace(Arc::clone(&cancel)) {
            previous.store(true, Ordering::Release);
        }
        self.request_catalog = Some(ResourceCatalogRequest {
            version,
            serial: self.catalog_serial,
            refresh,
            cancel,
        });
        self.loading = true;
        self.catalog_error = None;
        self.notice = None;
        self.pending_catalog_error = None;
    }

    /// Только явная кнопка пользователя либо возобновление ею ранее
    /// разрешённой очереди после приоритетного Play.
    fn begin_preload(&mut self) -> bool {
        let Some(scope) = self.scope.clone() else {
            return false;
        };
        let Some(catalog) = self.current_catalog().cloned() else {
            return false;
        };
        self.cache_status.invalidate();
        if self
            .playing
            .as_ref()
            .is_some_and(|playing| playing.priority && playing.loading)
        {
            self.preload.pause(ResourcePreloadPhase::PausedForPlayback);
        } else {
            self.preload.begin(&scope, &catalog);
        }
        self.refresh_groups();
        true
    }

    fn cancel_preload_by_user(&mut self) -> bool {
        if !self.preload.permits_missing_play() {
            return false;
        }
        if self
            .playing
            .as_ref()
            .is_some_and(|playing| playing.priority && playing.loading)
        {
            self.stop();
        }
        self.preload.pause(ResourcePreloadPhase::Paused);
        self.cache_status.invalidate();
        self.refresh_groups();
        true
    }

    fn resume_preload_by_user(&mut self) -> bool {
        if !matches!(
            self.preload.phase(),
            Some(ResourcePreloadPhase::Paused | ResourcePreloadPhase::Failed)
        ) {
            return false;
        }
        self.begin_preload()
    }

    fn resume_after_playback(&mut self) {
        if self.preload.phase() == Some(ResourcePreloadPhase::PausedForPlayback)
            && self
                .playing
                .as_ref()
                .is_none_or(|playing| !playing.loading && !playing.priority)
        {
            self.begin_preload();
        }
    }

    fn reproject(&mut self) {
        self.row_revision = self.row_revision.wrapping_add(1);
        let query = self.query.to_ascii_lowercase();
        let revision = self.row_revision;
        let mut rows = Vec::new();
        let mut push = |id: Arc<str>, favorite: bool, event: Option<&SoundEvent>| {
            if id.contains(query.as_str()) {
                rows.push(ResourceRow {
                    handle: ResourceHandle {
                        revision,
                        index: rows.len() as u32,
                    },
                    id,
                    favorite,
                    unavailable: match event {
                        None => Some(Key::ResourcesEventMissing),
                        Some(event) if event.variants.is_empty() => {
                            Some(Key::ResourcesEventNoRecording)
                        }
                        Some(event) if !event.available() => Some(Key::ResourcesVariantUnavailable),
                        Some(_) => None,
                    },
                });
            }
        };
        match self.tab {
            ResourceTab::Sounds => {
                if let Some(catalog) = self.current_catalog() {
                    for event in catalog.events() {
                        let favorite = self
                            .favorites
                            .binary_search_by(|id| id.as_str().cmp(event.id.as_ref()))
                            .is_ok();
                        push(Arc::clone(&event.id), favorite, Some(event));
                    }
                }
            }
            ResourceTab::Favorites => {
                for id in &self.favorites {
                    let event = self.current_catalog().and_then(|catalog| catalog.event(id));
                    push(
                        event.map_or_else(|| Arc::from(id.as_str()), |event| Arc::clone(&event.id)),
                        true,
                        event,
                    );
                }
            }
        }
        self.rows = rows.into();
        self.refresh_groups();
    }

    fn refresh_groups(&mut self) {
        let catalog = self.current_catalog();
        let snapshot = self.cache_status.snapshot();
        let permits_missing = self.preload.permits_missing_play();
        self.groups = ResourceGroups::project(&self.rows, &self.expanded, |row| {
            let Some(event) = catalog.and_then(|catalog| catalog.event(&row.id)) else {
                return Vec::new();
            };
            event
                .variants
                .iter()
                .enumerate()
                .map(|(index, variant)| {
                    let available = variant.available();
                    let cached_or_unknown = snapshot.is_none_or(|snapshot| {
                        catalog
                            .and_then(|catalog| catalog.preview(&row.id, index as u16))
                            .is_some_and(|preview| snapshot.contains(&preview))
                    });
                    ResourceVariantRow {
                        index: index as u16,
                        id: Arc::clone(&variant.id),
                        available,
                        playable: available && (cached_or_unknown || permits_missing),
                    }
                })
                .collect()
        });
    }

    fn row(&self, handle: ResourceHandle) -> Option<&ResourceRow> {
        self.rows
            .get(handle.index as usize)
            .filter(|row| row.handle == handle)
    }

    fn selected_handle(&self) -> Option<ResourceHandle> {
        let selected = self.selected.as_deref()?;
        // И каталог, и избранное уже сортированы по ID; фильтр сохраняет порядок.
        let index = self
            .rows
            .binary_search_by(|row| row.id.as_ref().cmp(selected))
            .ok()?;
        Some(self.rows[index].handle)
    }

    fn focus_event(&mut self, handle: ResourceHandle) -> bool {
        let Some(row) = self.row(handle) else {
            return false;
        };
        self.selected = Some(Arc::clone(&row.id));
        true
    }

    fn toggle_group(&mut self, handle: ResourceHandle) -> bool {
        let Some(row) = self.row(handle) else {
            return false;
        };
        let id = Arc::clone(&row.id);
        self.selected = Some(Arc::clone(&id));
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        self.refresh_groups();
        true
    }

    fn play(&mut self, handle: ResourceHandle, variant: u16) -> bool {
        if !self.browser_visible || self.loading {
            return false;
        }
        let Some(row) = self
            .row(handle)
            .filter(|row| self.expanded.contains(&row.id))
        else {
            return false;
        };
        let event = Arc::clone(&row.id);
        let Some(scope) = self.scope.clone() else {
            return false;
        };
        let Some(preview) = self
            .current_catalog()
            .and_then(|catalog| catalog.preview(&event, variant))
        else {
            return false;
        };
        self.stop();
        let cancel = Arc::new(AtomicBool::new(false));
        self.playing = Some(Playing {
            event,
            variant,
            serial: self.play_serial,
            loading: true,
            priority: false,
            cancel: Arc::clone(&cancel),
        });
        self.request_play = Some(ResourcePlayRequest {
            scope,
            serial: self.play_serial,
            preview,
            allow_fetch: self.preload.permits_missing_play(),
            cancel,
        });
        self.notice = None;
        true
    }
}

impl Presentation {
    fn resource_scope_ref(&self) -> Option<(ProjectId, &RootBinding, u64, &str)> {
        let root = self.workspace.active_root()?;
        let project = self.projects.active_project()?;
        let binding = self.workspace.root_binding(root)?;
        let server = project.roots().iter().find(|server| server.id() == root)?;
        if self.workspace.project_id() != Some(project.id()) || !server.matches_binding(binding) {
            return None;
        }
        // Нельзя переиспользовать версию предыдущего JAR после события
        // изменения артефактов, пока новый снимок ещё не подтверждён.
        server.confirmed_artifacts()?;
        let version = self.minecraft_font_version(server)?;
        Some((project.id(), binding, self.workspace.epoch(), version))
    }

    /// Вызывается до публикации результатов. Стабильный кадр не выделяет
    /// память, закрытие/смена binding отменяют оба рода работ.
    pub fn sync_resources_scope(&mut self) {
        if !self.resource_readiness_available() {
            self.resources.readiness_visible = false;
        }
        let next = self.resource_scope_ref();
        let unchanged = match (&self.resources.scope, next) {
            (None, None) => true,
            (Some(current), Some((project, root, epoch, version))) => {
                current.project == project
                    && &current.root == root
                    && current.epoch == epoch
                    && current.version.as_ref() == version
            }
            _ => false,
        };
        let keep_metadata = self.projects.active_project().is_some();
        if !unchanged
            || (next.is_none() && !keep_metadata && self.resources.catalog_version.is_some())
        {
            let scope = next.map(|(project, root, epoch, version)| Scope {
                project,
                root: root.clone(),
                epoch,
                version: Arc::from(version),
            });
            let keep_metadata = self.projects.active_project().is_some();
            self.resources.change_scope(scope, keep_metadata);
        }
        let visible = self.panel_visible(PanelId::Resources);
        self.resources.set_browser_visible(visible);
        if self.resources.scope.is_some()
            && self
                .resources
                .scope
                .as_ref()
                .map(|scope| scope.version.as_ref())
                == self.resources.catalog_version.as_deref()
            && let Some(error) = self.resources.pending_catalog_error.take()
        {
            self.notify_error(NotificationSource::Projects, error);
        }
    }

    pub fn resource_progress_model(&self) -> Option<ResourceProgressModel<'_>> {
        let state = &self.resources;
        let version = state.catalog_version.as_deref()?;
        let preload = state.preload.operation().zip(state.preload.model());
        Some(ResourceProgressModel {
            version,
            catalog_operation: state.loading.then_some(state.catalog_serial),
            cache_checking: state.cache_status.checking(),
            preload,
            controls_visible: state.browser_visible || state.readiness_visible,
        })
    }

    pub fn resources_model(&self) -> Option<ResourcesModel> {
        if !self.panel_visible(PanelId::Resources) {
            return None;
        }
        let state = &self.resources;
        let playing = state
            .playing
            .as_ref()
            .map(|playing| (Arc::clone(&playing.event), playing.variant));
        Some(ResourcesModel {
            active: self.focus == FocusTarget::Panel(PanelId::Resources),
            tab: state.tab,
            version: state.scope.as_ref().map(|scope| Arc::clone(&scope.version)),
            query: Arc::clone(&state.query),
            rows: Arc::clone(&state.rows),
            selected: state.selected_handle(),
            groups: state.groups.clone(),
            playing,
            play_loading: state
                .playing
                .as_ref()
                .is_some_and(|playing| playing.loading),
            volume: state.volume,
            loading: state.loading && state.scope.is_some(),
            catalog_ready: state.current_catalog().is_some(),
            notice: if state.scope.is_some() {
                state.notice
            } else {
                Some(Key::ResourcesNoVersion)
            },
            preload: state.preload.model(),
            cache_checking: state.cache_status.checking(),
        })
    }

    pub fn set_resource_query(&mut self, value: String) -> Effect {
        self.sync_resources_scope();
        if !self.panel_visible(PanelId::Resources) {
            return Effect::None;
        }
        let end = value
            .char_indices()
            .nth(192)
            .map_or(value.len(), |(offset, _)| offset);
        let query = &value[..end];
        if self.resources.query.as_ref() == query {
            return Effect::None;
        }
        self.resources.query = Arc::from(query);
        self.resources.reproject();
        Effect::Changed
    }

    pub(super) fn dispatch_resource(&mut self, action: ResourceAction) -> Effect {
        self.sync_resources_scope();
        // Каталог существует независимо от показанной панели; адресная
        // отмена общей строки состояния не открывает браузер и не меняет фокус.
        if let ResourceAction::CancelCatalogOperation(operation) = action {
            return if self.resources.cancel_catalog_operation(operation) {
                Effect::Changed
            } else {
                Effect::None
            };
        }
        if let Some(result) = self.dispatch_readiness(action) {
            return result;
        }
        let browser_visible = self.panel_visible(PanelId::Resources);
        let state = &mut self.resources;
        // Команды общей строки состояния адресованы конкретной операции и
        // не отбирают фокус редактора у пользователя.
        match action {
            ResourceAction::CancelPreloadOperation(operation)
                if state.preload.operation() == Some(operation)
                    && state.cancel_preload_by_user() =>
            {
                return Effect::Changed;
            }
            ResourceAction::ResumePreloadOperation(operation)
                if state.preload.operation() == Some(operation)
                    && state.resume_preload_by_user() =>
            {
                return Effect::Changed;
            }
            ResourceAction::CancelPreloadOperation(_)
            | ResourceAction::ResumePreloadOperation(_) => {
                return Effect::None;
            }
            _ => {}
        }
        if !browser_visible {
            return Effect::None;
        }
        match action {
            ResourceAction::Tab(tab) => {
                if state.tab != tab {
                    state.tab = tab;
                    state.reproject();
                    self.session_changed();
                }
            }
            ResourceAction::Refresh
                if !state.loading && state.scope.is_some() && state.current_catalog().is_none() =>
            {
                state.request_catalog(true);
            }
            ResourceAction::StartPreload
                if state.preload.phase() == Some(ResourcePreloadPhase::Idle)
                    && state.tab == ResourceTab::Sounds =>
            {
                if !state.begin_preload() {
                    return Effect::None;
                }
            }
            ResourceAction::CancelPreload => {
                if !state.cancel_preload_by_user() {
                    return Effect::None;
                }
            }
            ResourceAction::ResumePreload => {
                if !state.resume_preload_by_user() {
                    return Effect::None;
                }
            }
            ResourceAction::FocusEvent(handle) => {
                if !state.focus_event(handle) {
                    return Effect::None;
                }
            }
            ResourceAction::ToggleGroup(handle) => {
                if !state.toggle_group(handle) {
                    return Effect::None;
                }
            }
            ResourceAction::ToggleFavorite(handle) => {
                let Some(row) = state.row(handle) else {
                    return Effect::None;
                };
                let id = row.id.to_string();
                match state.favorites.binary_search(&id) {
                    Ok(index) => {
                        state.favorites.remove(index);
                    }
                    Err(index) if state.favorites.len() < MAX_FAVORITES => {
                        state.favorites.insert(index, id);
                    }
                    Err(_) => return Effect::None,
                }
                state.reproject();
                self.session_changed();
            }
            ResourceAction::CopyId(handle) => {
                let Some(row) = state.row(handle) else {
                    return Effect::None;
                };
                let id = row.id.to_string();
                if self.focus_panel(PanelId::Resources) {
                    self.session_changed();
                }
                return Effect::Clipboard(id);
            }
            ResourceAction::Play(handle, variant) => {
                if !state.play(handle, variant) {
                    return Effect::None;
                }
            }
            ResourceAction::Stop if state.playing.is_some() => {
                state.stop();
                state.resume_after_playback();
            }
            ResourceAction::Volume(value) if value <= 100 && value != state.volume => {
                state.volume = value
            }
            _ => return Effect::None,
        }
        if self.focus_panel(PanelId::Resources) {
            self.session_changed();
        }
        Effect::Changed
    }

    pub(super) fn resource_tab(&self) -> ResourceTab {
        self.resources.tab
    }
    pub(super) fn restore_resource_tab(&mut self, tab: ResourceTab) {
        if self.resources.tab != tab {
            self.resources.tab = tab;
            self.resources.reproject();
        }
    }
    pub(super) fn resource_favorites(&self) -> &[String] {
        &self.resources.favorites
    }
    pub(super) fn restore_resource_favorites(&mut self, mut values: Vec<String>) {
        if valid_favorite_ids(&values) {
            values.sort_unstable();
            self.resources.favorites = values;
            self.resources.reproject();
        }
    }

    pub fn take_resource_catalog_request(&mut self) -> Option<ResourceCatalogRequest> {
        self.resources.request_catalog.take()
    }
    pub fn resource_catalog_current(&self, request: &ResourceCatalogRequest) -> bool {
        self.resources.catalog_version.as_ref() == Some(&request.version)
            && self.resources.catalog_serial == request.serial
            && self.resources.loading
    }
    pub fn complete_resource_catalog(
        &mut self,
        request: &ResourceCatalogRequest,
        result: Result<Option<SoundCatalog>, SoundError>,
    ) {
        if !self.resource_catalog_current(request) {
            return;
        }
        let state = &mut self.resources;
        state.loading = false;
        state.catalog_cancel = None;
        match result {
            Ok(Some(catalog)) if catalog.version() == request.version() => {
                state.catalog = Some(catalog);
                state.notice = None;
                state.cache_status.invalidate();
                state.reproject();
            }
            Ok(None) => state.notice = Some(Key::ResourcesNoAssets),
            failed => {
                let error = match failed {
                    Err(error) => resource_error_key(error),
                    _ => Some(Key::ResourcesErrorIntegrity),
                };
                state.catalog_error = error;
                state.notice = error;
                if let Some(error) = error {
                    if state
                        .scope
                        .as_ref()
                        .is_some_and(|scope| scope.version == request.version)
                    {
                        self.notify_error(NotificationSource::Projects, error);
                    } else {
                        state.pending_catalog_error = Some(error);
                    }
                }
            }
        }
    }

    /// Вызывается после освобождения фоновой очереди загрузки. Сканирование
    /// готовых OGG только при видимой панели, не при анализе сборки.
    pub fn ensure_resource_cache_inspection(&mut self) {
        let state = &mut self.resources;
        if !(state.browser_visible || state.readiness_visible)
            || state.preload.permits_missing_play()
            || !state.cache_status.needs_inspection()
        {
            return;
        }
        if let (Some(scope), Some(catalog)) =
            (state.scope.clone(), state.current_catalog().cloned())
        {
            state.cache_status.ensure(&scope, &catalog);
        }
    }

    pub fn take_resource_cache_request(&mut self) -> Option<ResourceCacheRequest> {
        self.resources.cache_status.take_request()
    }

    pub fn resource_cache_current(&self, request: &ResourceCacheRequest) -> bool {
        self.resources
            .cache_status
            .current(self.resources.scope.as_ref(), request)
    }

    pub fn complete_resource_cache(
        &mut self,
        request: &ResourceCacheRequest,
        result: Result<SoundCacheSnapshot, SoundError>,
    ) {
        if !self.resource_cache_current(request) {
            return;
        }
        match result {
            Ok(snapshot) => {
                self.resources.preload.cache_snapshot(snapshot.progress());
                self.resources.cache_status.complete(Some(snapshot));
                self.resources.refresh_groups();
            }
            Err(error) => {
                self.resources.cache_status.complete(None);
                if let Some(error) = resource_error_key(error) {
                    self.resources.notice = Some(error);
                    self.notify_error(NotificationSource::Projects, error);
                }
            }
        }
    }

    pub fn take_resource_preload_request(&mut self) -> Option<ResourcePreloadRequest> {
        self.resources.preload.take_request()
    }

    pub fn resource_preload_current(&self, request: &ResourcePreloadRequest) -> bool {
        self.resources
            .preload
            .current(self.resources.scope.as_ref(), request)
    }

    pub fn resource_preload_progress(
        &mut self,
        request: &ResourcePreloadRequest,
        progress: SoundPreloadProgress,
    ) {
        if self.resource_preload_current(request) {
            self.resources.preload.progress(progress);
        }
    }

    pub fn complete_resource_preload(
        &mut self,
        request: &ResourcePreloadRequest,
        result: Result<(), SoundError>,
    ) {
        if !self.resource_preload_current(request) {
            return;
        }
        self.resources.cache_status.invalidate();
        match result {
            Ok(()) => self.resources.preload.ready(),
            Err(SoundError::Cancelled) => {
                self.resources.preload.pause(ResourcePreloadPhase::Paused)
            }
            Err(error) => {
                if let Some(error) = resource_error_key(error) {
                    self.resources.preload.fail(error);
                    self.notify_error(NotificationSource::Projects, error);
                }
            }
        }
        self.resources.refresh_groups();
    }

    /// Сигнал только после доказанного локального промаха. Попадание в кэш
    /// не прерывает фоновые загрузки и воспроизводится сразу.
    pub fn resource_needs_priority(&mut self, request: &ResourcePlayRequest) -> bool {
        if !self.resource_play_current(request)
            || !request.allow_fetch
            || !self.resources.preload.permits_missing_play()
        {
            return false;
        }
        if let Some(playing) = &mut self.resources.playing {
            playing.priority = true;
        }
        if self.resources.preload.active() {
            self.resources
                .preload
                .pause(ResourcePreloadPhase::PausedForPlayback);
        }
        true
    }

    pub fn resource_priority_current(&self, request: &ResourcePlayRequest) -> bool {
        self.resource_play_current(request)
            && self.resources.preload.phase() == Some(ResourcePreloadPhase::PausedForPlayback)
            && self
                .resources
                .playing
                .as_ref()
                .is_some_and(|playing| playing.priority)
    }

    pub fn take_resource_play_request(&mut self) -> Option<ResourcePlayRequest> {
        self.resources.request_play.take()
    }
    pub fn resource_play_current(&self, request: &ResourcePlayRequest) -> bool {
        self.resources.scope.as_ref() == Some(&request.scope)
            && self
                .resources
                .playing
                .as_ref()
                .is_some_and(|playing| playing.serial == request.serial)
    }
    pub fn resource_started(&mut self, request: &ResourcePlayRequest) {
        if self.resource_play_current(request)
            && let Some(playing) = &mut self.resources.playing
        {
            playing.loading = false;
            self.resources.resume_after_playback();
        }
    }
    pub fn resource_finished(&mut self, request: &ResourcePlayRequest, error: Option<Key>) {
        if !self.resource_play_current(request) {
            return;
        }
        self.resources.stop();
        self.resources.resume_after_playback();
        if let Some(error) = error {
            self.resources.notice = Some(error);
            if error == Key::ResourcesPreloadNeedDownload {
                self.resources.cache_status.invalidate();
                self.resources.refresh_groups();
            } else {
                self.notify_error(NotificationSource::Projects, error);
            }
        }
    }
    /// Удаление дисковых OGG не меняет версию, каталог и избранное.
    /// Следующий видимый браузер проверит кэш без сети; пакет не возобновляется.
    pub(super) fn invalidate_resource_disk_cache(&mut self) {
        let state = &mut self.resources;
        state.stop();
        state.preload.reset_scope(state.scope.is_some());
        state.cache_status.invalidate();
        state.refresh_groups();
    }

    pub fn resource_volume(&self) -> u8 {
        self.resources.volume
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use msstudio_projects::{projects::ProjectRepository, resource_browser::fixture_catalog};
    use std::{fs, path::PathBuf, time::SystemTime};

    struct Area(PathBuf);
    impl Drop for Area {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn scopes() -> (Area, Scope, Scope) {
        let area = Area(std::env::temp_dir().join(format!(
            "msstudio-resource-scope-{}-{}",
            std::process::id(),
            SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        )));
        let repo = ProjectRepository::new(area.0.join("catalog"));
        let project_id = repo.create("synthetic").unwrap().id();
        for name in ["one", "two"] {
            let path = area.0.join(name);
            fs::create_dir_all(&path).unwrap();
            repo.add_root(&project_id, name, &path).unwrap();
        }
        let project = repo.open(&project_id).unwrap();
        let scope = |index: usize| Scope {
            project: project_id,
            root: project.roots()[index].binding(),
            epoch: 1,
            version: Arc::from("26.2"),
        };
        (area, scope(0), scope(1))
    }

    fn test_progress(completed: u32) -> SoundPreloadProgress {
        SoundPreloadProgress {
            completed,
            total: 2,
            ready_bytes: u64::from(completed) * 128,
            total_bytes: 256,
        }
    }

    #[test]
    fn shared_status_addresses_only_the_current_operation_without_opening_browser() {
        let (_area, a, b) = scopes();
        let mut presentation = Presentation::new(crate::localization::Localization::russian());
        presentation.resources.change_scope(Some(a), true);
        let metadata = presentation.take_resource_catalog_request().unwrap();
        let status = presentation.resource_progress_model().unwrap();
        assert!(!status.controls_visible);
        assert_eq!(status.catalog_operation, Some(metadata.serial));
        assert!(
            !presentation
                .resources
                .cancel_catalog_operation(metadata.serial.wrapping_add(1))
        );
        assert!(
            presentation
                .resources
                .cancel_catalog_operation(metadata.serial)
        );
        assert!(metadata.cancel.load(Ordering::Acquire));
        assert!(!presentation.resource_catalog_current(&metadata));
        assert!(
            presentation
                .resource_progress_model()
                .unwrap()
                .catalog_operation
                .is_none()
        );
        presentation.resources.change_scope(Some(b), true);
        assert!(presentation.take_resource_catalog_request().is_none());
        presentation.resources.request_catalog(true);
        let retry = presentation.take_resource_catalog_request().unwrap();
        assert!(
            !presentation
                .resources
                .cancel_catalog_operation(metadata.serial)
        );
        presentation.complete_resource_catalog(&retry, Ok(Some(fixture_catalog("26.2"))));
        presentation.resources.set_browser_visible(true);
        assert!(
            presentation
                .resource_progress_model()
                .unwrap()
                .preload
                .is_none()
        );
        assert!(presentation.resources.begin_preload());
        let operation = presentation
            .resource_progress_model()
            .unwrap()
            .preload
            .unwrap()
            .0;
        let batch = presentation.take_resource_preload_request().unwrap();
        assert!(presentation.resources.cancel_preload_by_user());
        assert!(batch.cancel.load(Ordering::Acquire));
        assert_eq!(
            presentation
                .resource_progress_model()
                .unwrap()
                .preload
                .unwrap()
                .0,
            operation
        );
        assert!(presentation.resources.resume_preload_by_user());
        assert_ne!(
            presentation
                .resource_progress_model()
                .unwrap()
                .preload
                .unwrap()
                .0,
            operation
        );
    }

    #[test]
    fn readiness_inspects_selected_scope_once_without_browser_or_network_and_rejects_stale_results()
    {
        use msstudio_projects::resource_browser::SoundRepository;
        let (area, a, b) = scopes();
        let mut p = Presentation::new(crate::localization::Localization::russian());
        p.resources.change_scope(Some(a), true);
        let cat = p.take_resource_catalog_request().unwrap();
        p.complete_resource_catalog(&cat, Ok(Some(fixture_catalog("26.2"))));
        p.set_color_preview_resource(
            Some("26.2"),
            crate::presentation::ColorPreviewResourceStatus::NeedsUpgrade,
        );
        assert_eq!(
            p.resource_readiness_model().rows[0],
            (ResourcePart::Font, ResourceReadiness::NeedsUpgrade, true)
        );
        let sounds = |state: &Presentation| state.resource_readiness_model().rows[2];
        assert!(!p.resources.browser_visible);
        assert_eq!(
            sounds(&p),
            (ResourcePart::Sounds, ResourceReadiness::Unknown, false)
        );
        p.ensure_resource_cache_inspection();
        assert!(p.take_resource_cache_request().is_none());
        p.resources.readiness_visible = true;
        p.ensure_resource_cache_inspection();
        let inspect = p.take_resource_cache_request().unwrap();
        assert_eq!(sounds(&p).1, ResourceReadiness::Checking);
        p.resources.readiness_visible = false;
        assert!(p.resource_cache_current(&inspect));
        let disk = SoundRepository::new(area.0.join("readiness-synthetic"));
        let empty = disk
            .inspect_cache(inspect.catalog(), &inspect.cancel)
            .unwrap();
        p.complete_resource_cache(&inspect, Ok(empty));
        assert_eq!(
            sounds(&p),
            (ResourcePart::Sounds, ResourceReadiness::Missing, true)
        );
        p.resources.readiness_visible = true;
        p.ensure_resource_cache_inspection();
        assert!(p.take_resource_cache_request().is_none());
        assert!(p.take_resource_preload_request().is_none());
        assert!(p.resources.begin_preload());
        let job = p.take_resource_preload_request().unwrap();
        p.resources.set_browser_visible(true);
        p.resources.set_browser_visible(false);
        p.resources.readiness_visible = false;
        assert!(p.resource_preload_current(&job));
        let rev = p.resource_readiness_model().revision;
        p.resources.change_scope(Some(b), true);
        assert_ne!(p.resource_readiness_model().revision, rev);
        assert!(!p.resource_preload_current(&job));
        assert!(!p.resource_cache_current(&inspect));
        assert!(job.cancel.load(Ordering::Acquire));
        p.complete_resource_preload(&job, Ok(()));
        assert_eq!(sounds(&p).1, ResourceReadiness::Unknown);
    }

    #[test]
    fn confirmed_build_metadata_is_independent_of_panel_and_only_explicit_audio_start_preloads() {
        use msstudio_projects::resource_browser::SoundRepository;
        let (area, a, b) = scopes();
        let mut presentation = Presentation::new(crate::localization::Localization::russian());
        presentation.resources.change_scope(Some(a), true);
        assert!(!presentation.resources.browser_visible);
        let metadata = presentation.take_resource_catalog_request().unwrap();
        assert!(!metadata.refresh);
        assert_eq!(metadata.version(), "26.2");
        // Временная неподтверждённость ядра / другая сборка той же версии
        // не заставляют заново запрашивать уже начатые метаданные.
        presentation.resources.change_scope(None, true);
        assert!(presentation.resource_catalog_current(&metadata));
        presentation.resources.change_scope(Some(b.clone()), true);
        assert!(presentation.take_resource_catalog_request().is_none());
        assert!(presentation.resource_catalog_current(&metadata));
        presentation.complete_resource_catalog(&metadata, Ok(Some(fixture_catalog("26.2"))));
        assert_eq!(
            presentation.resources.preload.phase(),
            Some(ResourcePreloadPhase::Idle)
        );
        assert!(presentation.take_resource_preload_request().is_none());
        presentation.ensure_resource_cache_inspection();
        assert!(presentation.take_resource_cache_request().is_none()); // скрытая панель не хэширует OGG
        presentation.resources.set_browser_visible(true);
        presentation.ensure_resource_cache_inspection();
        let inspection = presentation.take_resource_cache_request().unwrap();
        let repository = SoundRepository::new(area.0.join("audio-cache"));
        let snapshot = repository
            .inspect_cache(inspection.catalog(), &inspection.cancel)
            .unwrap();
        assert_eq!(snapshot.progress().completed, 0);
        presentation.complete_resource_cache(&inspection, Ok(snapshot));
        assert_eq!(
            presentation.resources.preload.phase(),
            Some(ResourcePreloadPhase::Idle)
        );
        assert!(presentation.take_resource_preload_request().is_none());
        // Только нажатие «Загрузить звуки» вызывает begin_preload.
        assert!(presentation.resources.begin_preload());
        let request = presentation.take_resource_preload_request().unwrap();
        assert!(presentation.resource_preload_current(&request));
        presentation.resource_preload_progress(&request, test_progress(1));
        assert_eq!(
            presentation
                .resources
                .preload
                .model()
                .unwrap()
                .progress
                .completed,
            1
        );
        presentation.resource_preload_progress(&request, test_progress(0));
        assert_eq!(
            presentation
                .resources
                .preload
                .model()
                .unwrap()
                .progress
                .completed,
            1
        );
        assert!(presentation.resources.cancel_preload_by_user());
        assert!(request.cancel.load(Ordering::Acquire));
        presentation.resources.set_browser_visible(false);
        presentation.resources.set_browser_visible(true);
        assert!(presentation.take_resource_preload_request().is_none());
        presentation.complete_resource_preload(&request, Ok(())); // поздний результат
        assert_eq!(
            presentation.resources.preload.phase(),
            Some(ResourcePreloadPhase::Paused)
        );
        assert!(presentation.resources.resume_preload_by_user());
        let resumed = presentation.take_resource_preload_request().unwrap();
        assert!(presentation.resource_preload_current(&resumed));
        let mut different = b;
        different.version = Arc::from("1.21.4");
        presentation.resources.change_scope(Some(different), true);
        assert!(resumed.cancel.load(Ordering::Acquire));
        let switched = presentation.take_resource_catalog_request().unwrap();
        assert_eq!(switched.version(), "1.21.4");
        presentation.complete_resource_catalog(&switched, Ok(Some(fixture_catalog("1.21.4"))));
        assert!(presentation.take_resource_preload_request().is_none());
        presentation.resource_preload_progress(&resumed, test_progress(2));
        assert_eq!(
            presentation
                .resources
                .preload
                .model()
                .unwrap()
                .progress
                .completed,
            0
        );
        presentation.resources.change_scope(None, false);
        assert!(presentation.resources.preload.model().is_none());
        assert!(presentation.resources.catalog_version.is_none());
    }

    #[test]
    fn missing_play_before_explicit_button_cannot_fetch_and_cached_play_does_not_pause() {
        let (area, a, _) = scopes();
        let mut presentation = Presentation::new(crate::localization::Localization::russian());
        let project = ProjectRepository::new(area.0.join("catalog"))
            .open(&a.project)
            .unwrap();
        let server = &project.roots()[0];
        let mut workspace = crate::workspace::Workspace::for_project(&project);
        workspace.append_root(
            server,
            Ok(Some(&project.scan_root(&server.id()).unwrap())),
            false,
        );
        presentation.open_project_manager();
        presentation.complete_project(super::super::ProjectCompletion::Listed(Ok(vec![
            project.clone(),
        ])));
        presentation.dispatch_project(super::super::ProjectAction::Open(project.id()));
        presentation.complete_project(super::super::ProjectCompletion::Opened(Ok((
            project, workspace,
        ))));
        presentation.resources.change_scope(Some(a), true);
        presentation.resources.set_browser_visible(true);
        let open = presentation.take_resource_catalog_request().unwrap();
        presentation.complete_resource_catalog(&open, Ok(Some(fixture_catalog("26.2"))));
        let handle = presentation.resources.rows[0].handle;
        assert!(presentation.resources.toggle_group(handle));
        assert!(presentation.resources.play(handle, 0));
        let before_button = presentation.take_resource_play_request().unwrap();
        assert!(!before_button.allow_fetch);
        assert!(!presentation.resource_needs_priority(&before_button));
        presentation.resource_finished(&before_button, Some(Key::ResourcesPreloadNeedDownload));
        assert!(presentation.take_resource_preload_request().is_none());
        assert_eq!(
            presentation.resources.preload.phase(),
            Some(ResourcePreloadPhase::Idle)
        );

        assert!(presentation.resources.begin_preload());
        let preload = presentation.take_resource_preload_request().unwrap();
        assert!(presentation.resources.play(handle, 0));
        let cached = presentation.take_resource_play_request().unwrap();
        presentation.resource_started(&cached);
        assert!(presentation.resource_preload_current(&preload));
        assert!(!preload.cancel.load(Ordering::Acquire));
        presentation.resource_finished(&cached, None);
        assert!(presentation.resource_preload_current(&preload));

        assert!(presentation.resources.play(handle, 0));
        let missing = presentation.take_resource_play_request().unwrap();
        assert!(missing.allow_fetch);
        assert!(!presentation.resource_needs_priority(&cached));
        assert!(presentation.resource_needs_priority(&missing));
        assert!(preload.cancel.load(Ordering::Acquire));
        assert!(presentation.resource_priority_current(&missing));
        assert_eq!(
            presentation.resources.preload.phase(),
            Some(ResourcePreloadPhase::PausedForPlayback)
        );
        presentation.resource_started(&missing);
        assert!(presentation.take_resource_preload_request().is_none());
        presentation.resource_finished(&missing, None);
        let resumed = presentation.take_resource_preload_request().unwrap();
        assert!(presentation.resource_preload_current(&resumed));
        assert!(presentation.resources.play(handle, 0));
        let another = presentation.take_resource_play_request().unwrap();
        assert!(presentation.resource_needs_priority(&another));
        assert!(resumed.cancel.load(Ordering::Acquire));
        presentation.dispatch_readiness(ResourceAction::OpenReadiness);
        let model = presentation.resource_readiness_model();
        assert_eq!(
            model.rows[2],
            (
                ResourcePart::Sounds,
                ResourceReadiness::WaitingForPlayback,
                true
            )
        );
        let action = ResourceAction::ManageReadiness(model.revision, ResourcePart::Sounds);
        assert!(matches!(
            presentation.dispatch_readiness(action),
            Some(Effect::Changed)
        ));
        assert!(another.cancel.load(Ordering::Acquire));
        assert_eq!(
            presentation.resource_readiness_model().rows[2].1,
            ResourceReadiness::Paused
        );
        assert!(!presentation.resource_priority_current(&another));
        presentation.resource_finished(&another, None);
        assert_eq!(
            presentation.resources.preload.phase(),
            Some(ResourcePreloadPhase::Paused)
        );
        assert!(presentation.take_resource_preload_request().is_none());
    }

    #[test]
    fn switching_build_or_playing_another_event_cancels_the_previous_worker_and_result() {
        let (_area, a, mut b) = scopes();
        b.version = Arc::from("1.21.4");
        let mut presentation = Presentation::new(crate::localization::Localization::russian());
        presentation.resources.change_scope(Some(a), true);
        presentation.resources.set_browser_visible(true);
        let old = presentation.take_resource_catalog_request().unwrap();
        assert!(!old.refresh);
        presentation.resources.change_scope(Some(b), true);
        assert!(old.cancel.load(Ordering::Acquire));
        let current = presentation.take_resource_catalog_request().unwrap();
        presentation.complete_resource_catalog(&old, Ok(Some(fixture_catalog("26.2"))));
        assert!(presentation.resources.catalog.is_none());
        presentation.complete_resource_catalog(&current, Ok(Some(fixture_catalog("1.21.4"))));
        assert_eq!(presentation.resources.rows.len(), 2);
        let a = presentation.resources.rows[0].handle;
        let b = presentation.resources.rows[1].handle;
        assert!(presentation.resources.toggle_group(a));
        assert!(presentation.resources.play(a, 0));
        let old = presentation.take_resource_play_request().unwrap();
        assert!(presentation.resource_play_current(&old));
        assert!(presentation.resources.toggle_group(b));
        assert!(!old.cancel.load(Ordering::Acquire));
        assert!(presentation.resources.groups.contains(0));
        assert!(presentation.resources.groups.contains(1));
        assert!(presentation.resources.toggle_group(a));
        assert!(!old.cancel.load(Ordering::Acquire));
        assert!(!presentation.resources.play(a, 0));
        assert!(!presentation.resources.groups.contains(0));
        assert!(presentation.resources.groups.contains(1));
        presentation.resource_started(&old);
        assert!(!presentation.resources.playing.as_ref().unwrap().loading);
        assert!(presentation.resources.play(b, 0));
        assert!(old.cancel.load(Ordering::Acquire));
        let current = presentation.take_resource_play_request().unwrap();
        assert!(presentation.resource_play_current(&current));
        presentation.resource_finished(&old, Some(Key::ResourcesPlaybackFailed));
        assert!(presentation.resource_play_current(&current));
        presentation.resource_started(&current);
        assert!(!presentation.resources.playing.as_ref().unwrap().loading);
        presentation.resources.change_scope(None, false);
        assert!(current.cancel.load(Ordering::Acquire));
        assert!(!presentation.resource_play_current(&current));
        assert!(presentation.resources.catalog.is_none());
    }

    #[test]
    fn expanded_events_keep_independent_rows_and_focus_across_filters() {
        let (_area, scope, _) = scopes();
        let mut state = ResourcesState::default();
        state.change_scope(Some(scope), true);
        state.catalog = Some(fixture_catalog("26.2"));
        state.reproject();
        let first = state.rows[0].handle;
        let second = state.rows[1].handle;

        assert!(state.toggle_group(second));
        assert!(state.toggle_group(first));
        assert_eq!(state.groups.list_len(state.rows.len()), 4);
        assert_eq!(state.groups.header_index(1), 2);
        for (index, handle) in [(0, first), (2, second)] {
            assert!(matches!(
                state.groups.list_row(&state.rows, index),
                Some(ResourceListRow::Header(row)) if row.handle == handle
            ));
            assert!(matches!(
                state.groups.list_row(&state.rows, index + 1),
                Some(ResourceListRow::Variant(row, Some(variant)))
                    if row.handle == handle && variant.index == 0
            ));
        }
        assert!(state.groups.list_row(&state.rows, 4).is_none());
        assert!(state.focus_event(second));
        assert!(state.groups.contains(0) && state.groups.contains(1));
        assert_eq!(state.selected_handle(), Some(second));

        state.query = Arc::from("eat");
        state.reproject();
        assert_eq!(state.groups.list_len(state.rows.len()), 2);
        assert!(state.groups.contains(0));
        assert!(!state.toggle_group(first)); // stale handle from before filtering
        state.query = Arc::from("");
        state.reproject();
        assert_eq!(state.groups.list_len(state.rows.len()), 4);
        let first = state.rows[0].handle;
        assert!(state.toggle_group(first));
        assert_eq!(state.groups.list_len(state.rows.len()), 3);
        assert_eq!(state.groups.header_index(1), 1);
        assert!(!state.groups.contains(0) && state.groups.contains(1));
    }

    #[test]
    fn missing_favorite_expands_to_one_reason_row_without_playback() {
        let mut state = ResourcesState::default();
        state.set_browser_visible(true);
        state.tab = ResourceTab::Favorites;
        state.favorites = vec!["minecraft:entity.generic.eat".into()];
        state.reproject();
        let handle = state.rows[0].handle;
        assert!(state.toggle_group(handle));
        assert_eq!(state.groups.list_len(state.rows.len()), 2);
        assert!(matches!(
            state.groups.list_row(&state.rows, 1),
            Some(ResourceListRow::Variant(row, None))
                if row.unavailable == Some(Key::ResourcesEventMissing)
        ));
        assert!(!state.play(handle, 0));
        assert!(state.toggle_group(handle));
        assert_eq!(state.groups.list_len(state.rows.len()), 1);
    }

    #[test]
    fn copy_event_from_favorites_transfers_input_owner_and_preserves_exact_id() {
        use super::super::Action;
        let mut state = Presentation::new(crate::localization::Localization::russian());
        state.dispatch(Action::ActivatePanel(PanelId::Resources));
        state.restore_resource_favorites(vec!["minecraft:entity.generic.eat".into()]);
        state.dispatch_resource(ResourceAction::Tab(ResourceTab::Favorites));
        state.dispatch(Action::FocusEditor);
        assert_eq!(state.focus, FocusTarget::Editor);
        let handle = state.resources_model().unwrap().rows[0].handle;
        assert!(
            matches!(state.dispatch_resource(ResourceAction::CopyId(handle)), Effect::Clipboard(id) if id == "minecraft:entity.generic.eat")
        );
        assert_eq!(state.focus, FocusTarget::Panel(PanelId::Resources));
    }

    #[test]
    fn favorites_keep_event_ids_without_catalog_and_filter_invalidates_old_row_handles() {
        let (_area, a, _) = scopes();
        let mut state = ResourcesState::default();
        state.change_scope(Some(a), true);
        state.catalog = Some(fixture_catalog("26.2"));
        state.reproject();
        let old = state.rows[0].handle;
        let id = state.rows[0].id.to_string();
        assert!(id.starts_with("minecraft:entity.generic."));
        state.favorites.push(id.clone());
        state.query = Arc::from("eat");
        state.reproject();
        assert!(state.row(old).is_none());
        assert_eq!(state.rows.len(), 1);
        assert_eq!(state.rows[0].id.as_ref(), "minecraft:entity.generic.eat");
        state.catalog = None;
        state.tab = ResourceTab::Favorites;
        state.query = Arc::from("");
        state.reproject();
        assert_eq!(state.rows.len(), 1);
        assert_eq!(state.rows[0].id.as_ref(), id);
        assert!(state.rows[0].favorite);
        assert!(matches!(
            state.rows[0].unavailable,
            Some(Key::ResourcesEventMissing)
        ));
    }
}
