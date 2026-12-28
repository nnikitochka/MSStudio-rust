//! Презентация версионного браузера: один текущий каталог, явный выбор
//! конкретного эффекта и адресные запросы на ленивое чтение/воспроизведение.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use super::{Effect, FocusTarget, NotificationSource, PanelId, Presentation};
use crate::{
    domain::projects::{ProjectId, RootBinding},
    localization::Key,
};
use msstudio_projects::resource_browser::{
    MAX_FAVORITES, SoundCatalog, SoundError, SoundPreview, valid_favorite_ids,
};

pub use crate::domain::session::ResourceTab;
mod preload;
use msstudio_projects::resource_browser::SoundPreloadProgress;
use preload::PreloadState;
pub use preload::{ResourcePreloadModel, ResourcePreloadPhase, ResourcePreloadRequest};

/// Ошибки транспорта остаются различимы и в панели, и в уведомлениях.
pub fn resource_error_key(error: SoundError) -> Option<Key> {
    Some(match error {
        SoundError::InvalidVersion => Key::ResourcesErrorVersion,
        SoundError::VersionNotFound => Key::ResourcesErrorMissingVersion,
        SoundError::Unsupported => Key::ResourcesErrorUnsupported,
        SoundError::Network => Key::ResourcesErrorNetwork,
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
    Tab(ResourceTab),
    Refresh,
    Select(ResourceHandle),
    ToggleFavorite(ResourceHandle),
    CopyId(ResourceHandle),
    Play(ResourceHandle, u16),
    Stop,
    Volume(u8),
    CancelPreload,
    ResumePreload,
}

#[derive(Clone, Debug)]
pub struct ResourceRow {
    pub handle: ResourceHandle,
    pub id: Arc<str>,
    pub favorite: bool,
    pub available: bool,
}

#[derive(Clone, Debug)]
pub struct ResourceVariantRow {
    pub index: u16,
    pub id: Arc<str>,
    pub available: bool,
}

pub struct ResourcesModel {
    pub active: bool,
    pub tab: ResourceTab,
    pub version: Option<Arc<str>>,
    pub query: Arc<str>,
    pub rows: Arc<[ResourceRow]>,
    pub selected: Option<ResourceHandle>,
    pub selected_row: Option<usize>,
    pub variants: Arc<[ResourceVariantRow]>,
    pub playing: Option<(ResourceHandle, u16)>,
    pub play_loading: bool,
    pub volume: u8,
    pub loading: bool,
    pub catalog_ready: bool,
    pub notice: Option<Key>,
    pub preload: Option<ResourcePreloadModel>,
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
    scope: Scope,
    serial: u64,
    pub refresh: bool,
    pub allow_network_if_missing: bool,
    pub cancel: Arc<AtomicBool>,
}

impl ResourceCatalogRequest {
    pub fn version(&self) -> &str {
        &self.scope.version
    }
}

#[derive(Clone, Debug)]
pub struct ResourcePlayRequest {
    scope: Scope,
    serial: u64,
    preview: SoundPreview,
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
    tab: ResourceTab,
    favorites: Vec<String>,
    query: Arc<str>,
    rows: Arc<[ResourceRow]>,
    selected: Option<Arc<str>>,
    selected_row: Option<usize>,
    variants: Arc<[ResourceVariantRow]>,
    playing: Option<Playing>,
    request_catalog: Option<ResourceCatalogRequest>,
    catalog_cancel: Option<Arc<AtomicBool>>,
    catalog_network_allowed: bool,
    preload: PreloadState,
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
            tab: ResourceTab::Sounds,
            favorites: Vec::new(),
            query: Arc::from(""),
            rows: Arc::from([]),
            selected: None,
            selected_row: None,
            variants: Arc::from([]),
            playing: None,
            request_catalog: None,
            catalog_cancel: None,
            catalog_network_allowed: false,
            preload: PreloadState::default(),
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
        self.catalog_network_allowed = false;
        self.loading = false;
    }

    pub(super) fn reset_browser(&mut self) {
        self.preload.hide();
        self.change_scope(None);
    }

    fn change_scope(&mut self, scope: Option<Scope>) {
        self.stop();
        self.cancel_catalog();
        self.preload.reset_scope(scope.is_some());
        self.catalog = None;
        self.notice = None;
        self.scope = scope;
        self.selected = None;
        self.reproject();
        self.request_catalog(false, self.preload.opened());
    }

    fn request_catalog(&mut self, refresh: bool, allow_network_if_missing: bool) {
        let Some(scope) = &self.scope else { return };
        self.catalog_serial = self.catalog_serial.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(previous) = self.catalog_cancel.replace(Arc::clone(&cancel)) {
            previous.store(true, Ordering::Release);
        }
        self.request_catalog = Some(ResourceCatalogRequest {
            scope: scope.clone(),
            serial: self.catalog_serial,
            refresh,
            allow_network_if_missing,
            cancel,
        });
        self.catalog_network_allowed = refresh || allow_network_if_missing;
        self.loading = true;
        self.notice = None;
    }

    /// Вызывается только при пользовательском показе/фокусировке панели.
    /// Повторный фокус не отменяет явную кнопку «Приостановить».
    pub(super) fn activate_browser(&mut self) -> bool {
        if !self.preload.mark_opened() {
            return false;
        }
        self.begin_preload();
        true
    }

    fn begin_preload(&mut self) {
        let Some(scope) = &self.scope else { return };
        if self
            .playing
            .as_ref()
            .is_some_and(|playing| playing.priority)
        {
            self.preload.pause(ResourcePreloadPhase::PausedForPlayback);
            return;
        }
        if !self.loading
            && let Some(catalog) = &self.catalog
        {
            self.preload.begin(scope, catalog);
        } else {
            self.preload.prepare();
            if !self.loading || !self.catalog_network_allowed {
                self.request_catalog(false, true);
            }
        }
    }

    fn cancel_preload_by_user(&mut self) -> bool {
        if !self.preload.active()
            && self.preload.phase() != Some(ResourcePreloadPhase::PausedForPlayback)
        {
            return false;
        }
        self.preload.mark_opened();
        self.cancel_catalog();
        self.preload.pause(ResourcePreloadPhase::Paused);
        true
    }

    fn resume_preload_by_user(&mut self) -> bool {
        if !matches!(
            self.preload.phase(),
            Some(ResourcePreloadPhase::Paused | ResourcePreloadPhase::Failed)
        ) {
            return false;
        }
        self.preload.mark_opened();
        self.begin_preload();
        true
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
        let mut push = |id: Arc<str>, favorite: bool, available: bool| {
            if id.contains(query.as_str()) {
                rows.push(ResourceRow {
                    handle: ResourceHandle {
                        revision,
                        index: rows.len() as u32,
                    },
                    id,
                    favorite,
                    available,
                });
            }
        };
        match self.tab {
            ResourceTab::Sounds => {
                if let Some(catalog) = &self.catalog {
                    for event in catalog.events() {
                        let favorite = self
                            .favorites
                            .binary_search_by(|id| id.as_str().cmp(event.id.as_ref()))
                            .is_ok();
                        push(Arc::clone(&event.id), favorite, event.available());
                    }
                }
            }
            ResourceTab::Favorites => {
                for id in &self.favorites {
                    let event = self.catalog.as_ref().and_then(|catalog| catalog.event(id));
                    push(
                        event.map_or_else(|| Arc::from(id.as_str()), |event| Arc::clone(&event.id)),
                        true,
                        event.is_some_and(|event| event.available()),
                    );
                }
            }
        }
        self.rows = rows.into();
        self.selected_row = self
            .selected
            .as_ref()
            .and_then(|selected| self.rows.iter().position(|row| row.id == *selected));
        if self.selected_row.is_none() {
            self.selected = None;
            self.stop();
            self.resume_after_playback();
        }
        self.refresh_variants();
    }

    fn refresh_variants(&mut self) {
        self.variants = self
            .selected
            .as_ref()
            .and_then(|id| self.catalog.as_ref()?.event(id))
            .map(|event| {
                event
                    .variants
                    .iter()
                    .enumerate()
                    .map(|(index, variant)| ResourceVariantRow {
                        index: index as u16,
                        id: Arc::clone(&variant.id),
                        available: variant.available(),
                    })
                    .collect::<Vec<_>>()
                    .into()
            })
            .unwrap_or_else(|| Arc::from([]));
    }

    fn row(&self, handle: ResourceHandle) -> Option<&ResourceRow> {
        self.rows
            .get(handle.index as usize)
            .filter(|row| row.handle == handle)
    }

    fn selected_handle(&self) -> Option<ResourceHandle> {
        self.rows.get(self.selected_row?).map(|row| row.handle)
    }

    fn select(&mut self, handle: ResourceHandle) -> bool {
        let Some(row) = self.row(handle) else {
            return false;
        };
        let id = Arc::clone(&row.id);
        if self.selected.as_ref() == Some(&id) {
            return false;
        }
        self.stop();
        self.selected = Some(id);
        self.selected_row = Some(handle.index as usize);
        self.refresh_variants();
        self.resume_after_playback();
        true
    }

    fn play(&mut self, handle: ResourceHandle, variant: u16) -> bool {
        if self.selected_handle() != Some(handle) || self.loading {
            return false;
        }
        let Some(scope) = self.scope.clone() else {
            return false;
        };
        let Some(event) = self.selected.clone() else {
            return false;
        };
        let Some(preview) = self
            .catalog
            .as_ref()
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
            cancel,
        });
        self.notice = None;
        true
    }
}

impl Presentation {
    fn resource_scope_ref(&self) -> Option<(ProjectId, &RootBinding, u64, &str)> {
        if !self.panel_visible(PanelId::Resources) {
            return None;
        }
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
        if !unchanged {
            let scope = next.map(|(project, root, epoch, version)| Scope {
                project,
                root: root.clone(),
                epoch,
                version: Arc::from(version),
            });
            self.resources.change_scope(scope);
        }
    }

    pub fn resources_model(&self) -> Option<ResourcesModel> {
        if !self.panel_visible(PanelId::Resources) {
            return None;
        }
        let state = &self.resources;
        let playing = state.playing.as_ref().and_then(|playing| {
            (state.selected.as_ref() == Some(&playing.event))
                .then(|| state.selected_handle())
                .flatten()
                .map(|handle| (handle, playing.variant))
        });
        Some(ResourcesModel {
            active: self.focus == FocusTarget::Panel(PanelId::Resources),
            tab: state.tab,
            version: state.scope.as_ref().map(|scope| Arc::clone(&scope.version)),
            query: Arc::clone(&state.query),
            rows: Arc::clone(&state.rows),
            selected: state.selected_handle(),
            selected_row: state.selected_row,
            variants: Arc::clone(&state.variants),
            playing,
            play_loading: state
                .playing
                .as_ref()
                .is_some_and(|playing| playing.loading),
            volume: state.volume,
            loading: state.loading,
            catalog_ready: state.catalog.is_some(),
            notice: state
                .notice
                .or_else(|| state.scope.is_none().then_some(Key::ResourcesNoVersion)),
            preload: state.preload.model(),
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
        self.resources.activate_browser();
        self.resources.query = Arc::from(query);
        self.resources.reproject();
        Effect::Changed
    }

    pub(super) fn dispatch_resource(&mut self, action: ResourceAction) -> Effect {
        self.sync_resources_scope();
        if !self.panel_visible(PanelId::Resources) {
            return Effect::None;
        }
        let state = &mut self.resources;
        match action {
            ResourceAction::Tab(tab) => {
                if state.tab != tab {
                    state.tab = tab;
                    state.reproject();
                    self.session_changed();
                }
            }
            ResourceAction::Refresh if !state.loading && state.scope.is_some() => {
                state.stop();
                state.preload.mark_opened();
                state.preload.prepare();
                state.request_catalog(true, true);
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
            ResourceAction::Select(handle) => {
                if state.row(handle).is_none() {
                    return Effect::None;
                }
                state.select(handle);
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
        self.resources.scope.as_ref() == Some(&request.scope)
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
            Ok(Some(catalog)) if catalog.version() == request.scope.version.as_ref() => {
                state.stop();
                state.catalog = Some(catalog);
                state.notice = None;
                state.reproject();
                if state.preload.active() {
                    state.begin_preload();
                }
            }
            Ok(None) => {
                state.notice = Some(Key::ResourcesNoAssets);
                state.preload.pause(ResourcePreloadPhase::Paused);
            }
            failed => {
                let error = match failed {
                    Err(error) => resource_error_key(error),
                    _ => Some(Key::ResourcesErrorIntegrity),
                };
                state.notice = error;
                if let Some(error) = error {
                    state.preload.fail(error);
                    self.notify_error(NotificationSource::Projects, error);
                } else {
                    state.preload.pause(ResourcePreloadPhase::Paused);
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
    }

    /// Сигнал только после доказанного локального промаха. Попадание в кэш
    /// не прерывает фоновые загрузки и воспроизводится сразу.
    pub fn resource_needs_priority(&mut self, request: &ResourcePlayRequest) -> bool {
        if !self.resource_play_current(request) {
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
            self.notify_error(NotificationSource::Projects, error);
        }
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
    fn restored_browser_is_cache_only_until_deliberate_activation_and_cancel_resumes_safely() {
        let (_area, a, b) = scopes();
        let mut presentation = Presentation::new(crate::localization::Localization::russian());
        presentation.resources.change_scope(Some(a));
        let restored = presentation.take_resource_catalog_request().unwrap();
        assert!(!restored.refresh && !restored.allow_network_if_missing);
        presentation.complete_resource_catalog(&restored, Ok(Some(fixture_catalog("26.2"))));
        assert_eq!(
            presentation.resources.preload.phase(),
            Some(ResourcePreloadPhase::Paused)
        );
        assert!(presentation.take_resource_preload_request().is_none());
        assert!(presentation.resources.activate_browser());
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
        assert!(!presentation.resources.activate_browser()); // повторный фокус не отменяет паузу
        assert!(presentation.take_resource_preload_request().is_none());
        presentation.complete_resource_preload(&request, Ok(())); // поздний результат
        assert_eq!(
            presentation.resources.preload.phase(),
            Some(ResourcePreloadPhase::Paused)
        );
        assert!(presentation.resources.resume_preload_by_user());
        let resumed = presentation.take_resource_preload_request().unwrap();
        assert!(presentation.resource_preload_current(&resumed));
        presentation.resources.change_scope(Some(b));
        assert!(resumed.cancel.load(Ordering::Acquire));
        let switched = presentation.take_resource_catalog_request().unwrap();
        assert!(switched.allow_network_if_missing);
        presentation.complete_resource_catalog(&switched, Ok(Some(fixture_catalog("26.2"))));
        let new = presentation.take_resource_preload_request().unwrap();
        assert!(presentation.resource_preload_current(&new));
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
        presentation.resources.reset_browser();
        assert!(new.cancel.load(Ordering::Acquire));
        assert!(presentation.resources.preload.model().is_none());
    }

    #[test]
    fn only_a_missing_preview_preempts_prefetch_and_manual_pause_is_not_overridden() {
        let (_area, a, _) = scopes();
        let mut presentation = Presentation::new(crate::localization::Localization::russian());
        presentation.resources.activate_browser();
        presentation.resources.change_scope(Some(a));
        let open = presentation.take_resource_catalog_request().unwrap();
        assert!(open.allow_network_if_missing);
        presentation.complete_resource_catalog(&open, Ok(Some(fixture_catalog("26.2"))));
        let preload = presentation.take_resource_preload_request().unwrap();
        let handle = presentation.resources.rows[0].handle;
        assert!(presentation.resources.select(handle));
        assert!(presentation.resources.play(handle, 0));
        let cached = presentation.take_resource_play_request().unwrap();
        presentation.resource_started(&cached);
        assert!(presentation.resource_preload_current(&preload));
        assert!(!preload.cancel.load(Ordering::Acquire));
        presentation.resource_finished(&cached, None);
        assert!(presentation.resource_preload_current(&preload));

        assert!(presentation.resources.play(handle, 0));
        let missing = presentation.take_resource_play_request().unwrap();
        assert!(!presentation.resource_needs_priority(&cached));
        assert!(presentation.resource_needs_priority(&missing));
        assert!(preload.cancel.load(Ordering::Acquire));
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
        assert!(presentation.resources.cancel_preload_by_user());
        presentation.resource_finished(&another, None);
        assert_eq!(
            presentation.resources.preload.phase(),
            Some(ResourcePreloadPhase::Paused)
        );
        assert!(presentation.take_resource_preload_request().is_none());
    }

    #[test]
    fn switching_build_or_event_cancels_the_previous_worker_and_result() {
        let (_area, a, b) = scopes();
        let mut presentation = Presentation::new(crate::localization::Localization::russian());
        presentation.resources.change_scope(Some(a));
        let old = presentation.take_resource_catalog_request().unwrap();
        assert!(!old.refresh);
        presentation.resources.change_scope(Some(b));
        assert!(old.cancel.load(Ordering::Acquire));
        let current = presentation.take_resource_catalog_request().unwrap();
        presentation.complete_resource_catalog(&old, Ok(Some(fixture_catalog("26.2"))));
        assert!(presentation.resources.catalog.is_none());
        presentation.complete_resource_catalog(&current, Ok(Some(fixture_catalog("26.2"))));
        assert_eq!(presentation.resources.rows.len(), 2);
        let a = presentation.resources.rows[0].handle;
        let b = presentation.resources.rows[1].handle;
        assert!(presentation.resources.select(a));
        assert!(presentation.resources.play(a, 0));
        let old = presentation.take_resource_play_request().unwrap();
        assert!(presentation.resource_play_current(&old));
        assert!(presentation.resources.select(b));
        assert!(old.cancel.load(Ordering::Acquire));
        presentation.resource_started(&old);
        assert!(presentation.resources.playing.is_none());
        assert!(presentation.resources.play(b, 0));
        let current = presentation.take_resource_play_request().unwrap();
        assert!(presentation.resource_play_current(&current));
        presentation.resource_finished(&old, Some(Key::ResourcesPlaybackFailed));
        assert!(presentation.resource_play_current(&current));
        presentation.resource_started(&current);
        assert!(!presentation.resources.playing.as_ref().unwrap().loading);
        presentation.resources.change_scope(None);
        assert!(current.cancel.load(Ordering::Acquire));
        assert!(!presentation.resource_play_current(&current));
        assert!(presentation.resources.catalog.is_none());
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
        let mut state = ResourcesState::default();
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
        assert!(!state.rows[0].available);
    }
}
