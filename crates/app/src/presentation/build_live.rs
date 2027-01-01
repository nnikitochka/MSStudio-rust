//! Scope и очередь автообновления активной сборки, без файлового ввода-вывода.
use crate::domain::projects::{
    BuildArtifacts, BuildSnapshot, BuildTreeInspection, ProjectError, ServerRootId, WatchEvent,
    WatchScope,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use crate::{localization::Key, workspace::RootHealth};

use super::{PanelId, Presentation};

#[derive(Default)]
pub(super) struct BuildLive {
    scope: Option<(u64, WatchScope)>,
    generation: u64,
    wanted: Option<bool>,
    available: Option<bool>,
    tree_incomplete: Option<bool>,
}

pub struct BuildRequest {
    pub scope: WatchScope,
    pub generation: u64,
    pub artifacts: bool,
    pub tree_mode: BuildTreeInspection,
    watched: bool,
    epoch: u64,
    pub cancel: Arc<AtomicBool>,
}

impl BuildRequest {
    fn new(
        scope: WatchScope,
        epoch: u64,
        generation: u64,
        tree_mode: BuildTreeInspection,
        watched: bool,
        artifacts: bool,
    ) -> Self {
        Self {
            scope,
            epoch,
            generation,
            tree_mode,
            watched,
            artifacts,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl BuildLive {
    fn sync(&mut self, scope: Option<(u64, WatchScope)>) {
        if self.scope != scope {
            self.scope = scope;
            self.generation = self.generation.wrapping_add(1);
            self.wanted = None;
            self.available = None;
            self.tree_incomplete = None;
        }
    }

    fn watch(&mut self, event: WatchEvent) -> bool {
        if !self
            .scope
            .as_ref()
            .is_some_and(|(_, scope)| *scope == event.scope)
        {
            return false;
        }
        if event.hocon_only {
            return false;
        }
        let changed = self.available != Some(event.available);
        self.available = Some(event.available);
        // Единственное ожидающее обновление. Событие каталога не
        // затирает уже полученное известие о новом/заменённом JAR.
        self.wanted = Some(self.wanted.unwrap_or(false) || event.artifacts);
        changed
    }

    fn take(&mut self) -> Option<BuildRequest> {
        let (epoch, scope) = self.scope.as_ref()?;
        Some(BuildRequest::new(
            scope.clone(),
            *epoch,
            self.generation,
            BuildTreeInspection::Scan,
            true,
            self.wanted.take()?,
        ))
    }
}

impl Presentation {
    fn needs_build_watch(&self) -> bool {
        self.plugin_board_active()
            || [
                PanelId::Project,
                PanelId::Plugins,
                PanelId::Configuration,
                PanelId::Resources,
            ]
            .into_iter()
            .any(|panel| self.panel_visible(panel))
    }

    fn build_watch_root(&self) -> Option<ServerRootId> {
        if self.needs_build_watch() {
            return self.workspace.active_root();
        }
        if self.virtual_editor_active() {
            return None;
        }
        let file = self.workspace.active_file()?;
        let source = self.workspace.file(file)?.source.as_ref()?;
        let root = source.root_id();
        let skript =
            crate::domain::projects::document_index::is_enabled_skript(source.relative_path())
                && crate::extensions::languages::matching(source.relative_path())
                    .is_some_and(|p| p.supports_workspace());
        let needed = skript
            || self.workspace.hocon_include_watch(file).unwrap_or_else(|| {
                self.build_live
                    .scope
                    .as_ref()
                    .is_some_and(|(epoch, scope)| {
                        *epoch == self.workspace.epoch() && scope.binding.id() == root
                    })
            });
        needed.then_some(root)
    }

    pub(crate) fn script_inputs(&mut self) -> &mut crate::workspace::Workspace {
        &mut self.workspace
    }

    pub(crate) fn script_observed(&self, root: ServerRootId) -> bool {
        self.build_live
            .scope
            .as_ref()
            .is_some_and(|(epoch, scope)| {
                *epoch == self.workspace.epoch() && scope.binding.id() == root
            })
            && self.build_live.available != Some(false)
    }

    pub(crate) fn watches_hocon_inputs(&self) -> bool {
        !self.virtual_editor_active()
            && self
                .workspace
                .active_file()
                .and_then(|id| self.workspace.file(id)?.source.as_ref())
                .is_some_and(|source| {
                    crate::domain::project_files::FileKind::from_path(source.relative_path())
                        == crate::domain::project_files::FileKind::Hocon
                        && self
                            .build_live
                            .scope
                            .as_ref()
                            .is_some_and(|(_, scope)| scope.binding.id() == source.root_id())
                })
    }

    pub(super) fn observes_hocon_root(&self, root: ServerRootId) -> bool {
        self.build_watch_root() == Some(root)
            && self.workspace.root_health(root) != Some(RootHealth::Pending)
            && !self
                .build_live
                .scope
                .as_ref()
                .is_some_and(|(epoch, scope)| {
                    *epoch == self.workspace.epoch()
                        && scope.binding.id() == root
                        && self.build_live.available == Some(false)
                })
    }

    /// Scope подписки учитывает и логическую привязку, и конкретное
    /// открытие workspace (даже при переоткрытии того же проекта).
    pub fn sync_build_watch(&mut self) -> Option<(u64, WatchScope)> {
        let scope = (|| {
            let root = self.build_watch_root()?;
            let project = self.workspace.project_id()?;
            // Сначала показываем запрошенное дерево; установка подписки
            // сама перечисляет каталоги, не должна задерживать первую сцену.
            if self.workspace.root_health(root) == Some(RootHealth::Pending) {
                return None;
            }
            let binding = self.workspace.root_binding(root)?.clone();
            Some((self.workspace.epoch(), WatchScope { project, binding }))
        })();
        self.build_live.sync(scope);
        self.build_live
            .scope
            .as_ref()
            .map(|(_, scope)| (self.build_live.generation, scope.clone()))
    }

    pub fn build_watch_event(&mut self, event: WatchEvent) -> bool {
        if self
            .build_live
            .scope
            .as_ref()
            .is_some_and(|(_, scope)| *scope == event.scope)
        {
            use crate::domain::projects::HoconChanges;
            let previous = self
                .workspace
                .hocon_inventory_revision(event.scope.binding.id());
            self.workspace.hocon_cache_watch(&event.scope, &event.hocon);
            match &event.hocon {
                HoconChanges::Paths(paths) => {
                    // Один watcher обслуживает оба индекса. Запись соседнего
                    // скрипта не должна мигать диагностикой открытого HOCON.
                    let hocon: Vec<_> = paths
                        .iter()
                        .filter(|p| {
                            use crate::domain::{
                                project_files::FileKind as DiskKind, projects::document_index,
                            };
                            !document_index::is_enabled_skript(p)
                                && (!cfg!(windows)
                                    || !document_index::is_skript_tree_hint(p)
                                    || matches!(
                                        DiskKind::from_path(p),
                                        DiskKind::Hocon | DiskKind::Json | DiskKind::Properties
                                    ))
                        })
                        .cloned()
                        .collect();
                    if !hocon.is_empty() {
                        self.acknowledge_hocon_owner_watch(&event.scope, &hocon, previous);
                        self.hocon_files_changed(&event.scope, Some(&hocon));
                    }
                }
                HoconChanges::Rescan | HoconChanges::GraphRescan(_) => {
                    self.hocon_files_changed(&event.scope, None)
                }
                HoconChanges::None => {}
            }
        }
        let invalidated = (event.artifacts || !event.available)
            && self
                .build_live
                .scope
                .as_ref()
                .is_some_and(|(_, scope)| *scope == event.scope)
            && self.projects.invalidate_build_artifacts(&event.scope);
        self.build_live.watch(event) || invalidated
    }

    pub fn build_refresh_allowed(&self) -> bool {
        // Не меняем snapshot под файловой транзакцией/диалогом;
        // накопившееся событие обработается после завершения.
        !self.project_busy() && !self.project_has_blocking_modal()
    }

    /// Явная файловая операция уже завершилась, пока фоновый
    /// снимок ещё летит. Не возвращаем промежуточный снимок до неё.
    pub fn invalidate_build_snapshot(&mut self) {
        if self.build_live.scope.is_some() {
            self.build_live.wanted.get_or_insert(false);
        }
    }

    pub fn take_build_request(&mut self) -> Option<BuildRequest> {
        let project = self.projects.active_project()?;
        let epoch = self.workspace.epoch();
        let active = self.workspace.active_root();
        let pending = |root: &&crate::domain::projects::ServerRoot| {
            self.workspace.root_health(root.id()) == Some(RootHealth::Pending)
                && self.workspace.root_binding(root.id()) == Some(&root.binding())
        };
        // Активная сборка всегда первой. По непустому глобальному запросу
        // последовательно дополняем индекс всех остальных корней, не читая JAR.
        let search = self
            .search
            .as_ref()
            .is_some_and(|search| search.needs_index());
        if let Some(root) = project
            .roots()
            .iter()
            .filter(pending)
            .filter(|root| Some(root.id()) == active || search)
            .min_by_key(|root| Some(root.id()) != active)
        {
            let mode = if self.workspace.can_index_root() {
                BuildTreeInspection::Scan
            } else {
                BuildTreeInspection::Probe
            };
            return Some(BuildRequest::new(
                WatchScope {
                    project: project.id(),
                    binding: root.binding(),
                },
                epoch,
                self.build_live.generation,
                mode,
                false,
                false,
            ));
        }
        // Первое событие после установки подписки сверяет дерево и JAR
        // выбранной сборки; не запускаем перед ним вторую SHA-проверку.
        if let Some(request) = self.build_live.take() {
            return Some(request);
        }
        let root = project.roots().iter().find(|root| {
            Some(root.id()) == active
                && root.artifacts().is_none()
                && self.workspace.root_binding(root.id()) == Some(&root.binding())
        })?;
        let scope = WatchScope {
            project: project.id(),
            binding: root.binding(),
        };
        // Сразу после публикации ленивого дерева scope ещё не пересчитан.
        // Видимая панель на следующем пробуждении установит подписку;
        // проверка JAR до её первого события была бы лишней.
        if self.build_watch_root() == Some(root.id())
            && !self
                .build_live
                .scope
                .as_ref()
                .is_some_and(|(owner, watched)| *owner == epoch && *watched == scope)
        {
            return None;
        }
        if self
            .build_live
            .scope
            .as_ref()
            .is_some_and(|(owner, watched)| *owner == epoch && *watched == scope)
            && self.build_live.available.is_none()
        {
            return None;
        }
        // При скрытой/недоступной подписке проверка выбранного ядра всё
        // равно конечна. Нет проверки невыбранных сборок ради открытия проекта.
        Some(BuildRequest::new(
            scope,
            epoch,
            self.build_live.generation,
            BuildTreeInspection::Skip,
            false,
            true,
        ))
    }

    pub(crate) fn build_request_current(&self, request: &BuildRequest) -> bool {
        if request.epoch != self.workspace.epoch()
            || request.generation != self.build_live.generation
            || self.workspace.project_id() != Some(request.scope.project)
            || self.workspace.root_binding(request.scope.binding.id())
                != Some(&request.scope.binding)
        {
            return false;
        }
        if request.watched {
            return self
                .build_live
                .scope
                .as_ref()
                .is_some_and(|(_, scope)| *scope == request.scope);
        }
        let root = request.scope.binding.id();
        let active = self.workspace.active_root();
        if request.tree_mode == BuildTreeInspection::Skip {
            return active == Some(root);
        }
        if self.workspace.root_health(root) != Some(RootHealth::Pending) {
            return false;
        }
        // При смене сборки или закрытии поиска незапрошенное дерево не
        // публикуется. Уже установленные снимки не теряем.
        active == Some(root)
            || (self
                .search
                .as_ref()
                .is_some_and(|search| search.needs_index())
                && active
                    .is_none_or(|id| self.workspace.root_health(id) != Some(RootHealth::Pending)))
    }

    pub fn build_request_should_continue(&self, request: &BuildRequest) -> bool {
        self.build_request_current(request)
            && !(request.artifacts
                && self.workspace.has_pending_roots()
                && self
                    .search
                    .as_ref()
                    .is_some_and(|search| search.needs_index()))
    }

    pub fn complete_build(
        &mut self,
        request: BuildRequest,
        result: Result<BuildSnapshot, ProjectError>,
    ) -> bool {
        if !self.build_request_current(&request) {
            return false;
        }
        let live = &mut self.build_live;
        if request.cancel.load(Ordering::Relaxed) {
            if request.watched {
                live.wanted = Some(live.wanted.unwrap_or(false) || request.artifacts);
            }
            return false;
        }
        if !request.watched {
            if request.tree_mode != BuildTreeInspection::Skip {
                let tree = result
                    .and_then(|snapshot| snapshot.tree.ok_or(ProjectError::InvalidMetadata)?);
                let changed = self.workspace.complete_pending_root(
                    request.scope.binding.id(),
                    tree.as_ref()
                        .map(|tree| tree.as_ref())
                        .map_err(|error| *error),
                );
                if changed {
                    self.complete_search_index();
                }
                return changed;
            }
            if live
                .scope
                .as_ref()
                .is_some_and(|(_, scope)| *scope == request.scope)
                && live.wanted == Some(true)
            {
                return false;
            }
            let artifacts = result
                .ok()
                .and_then(|snapshot| snapshot.artifacts)
                .unwrap_or_else(BuildArtifacts::incomplete);
            return self
                .projects
                .update_build_artifacts(&request.scope, artifacts);
        }

        if let Some(waiting) = &mut live.wanted {
            *waiting |= request.artifacts;
            return false;
        }
        let Ok(snapshot) = result else {
            return live.tree_incomplete.replace(true) != Some(true);
        };
        let Some(tree) = snapshot.tree else {
            return false;
        };
        let tree = tree.and_then(|tree| tree.ok_or(ProjectError::InvalidMetadata));
        let (tree_changed, incomplete) = self
            .workspace
            .replace_live_snapshot(request.scope.binding.id(), tree);
        let notice_changed = live.tree_incomplete.replace(incomplete) != Some(incomplete);
        let artifacts_changed = snapshot.artifacts.is_some_and(|artifacts| {
            self.projects
                .update_build_artifacts(&request.scope, artifacts)
        });
        if tree_changed {
            self.search_tree_changed();
        }
        tree_changed || notice_changed || artifacts_changed
    }

    pub(super) fn build_notice(&self, root: crate::domain::projects::ServerRootId) -> Option<Key> {
        if self.workspace.root_health(root) == Some(RootHealth::Pending) {
            return Some(Key::ProjectTreeLoading);
        }
        let live = &self.build_live;
        let scoped = live.scope.as_ref().is_some_and(|(epoch, scope)| {
            *epoch == self.workspace.epoch()
                && self.workspace.project_id() == Some(scope.project)
                && self.workspace.root_binding(root) == Some(&scope.binding)
        });
        if scoped && live.available == Some(false) {
            return Some(Key::BuildWatchUnavailable);
        }
        let incomplete = if scoped {
            live.tree_incomplete
                .unwrap_or(self.workspace.root_health(root) != Some(RootHealth::Ready))
        } else {
            self.workspace.root_health(root) != Some(RootHealth::Ready)
        };
        incomplete.then_some(Key::ProjectPartialScan)
    }
}
