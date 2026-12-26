//! Scope и очередь автообновления активной сборки, без файлового ввода-вывода.
use msstudio::projects::{BuildArtifacts, BuildSnapshot, ProjectError, WatchEvent, WatchScope};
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

pub(crate) struct BuildRequest {
    pub scope: WatchScope,
    pub generation: u64,
    pub artifacts: bool,
    pub scan_tree: bool,
    epoch: u64,
    pub cancel: Arc<AtomicBool>,
}

impl BuildRequest {
    fn new(
        scope: WatchScope,
        epoch: u64,
        generation: u64,
        scan_tree: bool,
        artifacts: bool,
    ) -> Self {
        Self {
            scope,
            epoch,
            generation,
            scan_tree,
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
            true,
            self.wanted.take()?,
        ))
    }
}

impl Presentation {
    /// Scope подписки учитывает и логическую привязку, и конкретное
    /// открытие workspace (даже при переоткрытии того же проекта).
    pub(crate) fn sync_build_watch(&mut self) -> Option<(u64, WatchScope)> {
        let scope = (|| {
            if !self.panel_visible(PanelId::Plugins) && !self.panel_visible(PanelId::Project) {
                return None;
            }
            let project = self.workspace.project_id()?;
            let root = self.workspace.active_root()?;
            let binding = self.workspace.root_binding(root)?.clone();
            Some((self.workspace.epoch(), WatchScope { project, binding }))
        })();
        self.build_live.sync(scope);
        self.build_live
            .scope
            .as_ref()
            .map(|(_, scope)| (self.build_live.generation, scope.clone()))
    }

    pub(crate) fn build_watch_event(&mut self, event: WatchEvent) -> bool {
        self.build_live.watch(event)
    }

    pub(crate) fn build_refresh_allowed(&self) -> bool {
        // Не меняем snapshot под файловой транзакцией/диалогом;
        // накопившееся событие обработается после завершения.
        !self.project_busy() && !self.project_is_modal()
    }

    /// Явная файловая операция уже завершилась, пока фоновый
    /// снимок ещё летит. Не возвращаем промежуточный снимок до неё.
    pub(crate) fn invalidate_build_snapshot(&mut self) {
        if self.build_live.scope.is_some() {
            self.build_live.wanted.get_or_insert(false);
        }
    }

    pub(crate) fn take_build_request(&mut self) -> Option<BuildRequest> {
        // Начальное событие после установки подписки сверяет и дерево, и
        // JAR активной сборки; не запускаем перед ним ещё одну инспекцию.
        if let Some(request) = self.build_live.take() {
            return Some(request);
        }
        let project = self.projects.active_project()?;
        let epoch = self.workspace.epoch();
        let active = self.workspace.active_root();
        let pending = |root: &&msstudio::projects::ServerRoot| {
            root.artifacts().is_none()
                && self.workspace.root_binding(root.id()) == Some(&root.binding())
        };
        let root = project
            .roots()
            .iter()
            .filter(pending)
            .min_by_key(|root| Some(root.id()) != active)?;
        let scope = WatchScope {
            project: project.id(),
            binding: root.binding(),
        };
        if self
            .build_live
            .scope
            .as_ref()
            .is_some_and(|(owner, watched)| *owner == epoch && *watched == scope)
            && self.build_live.available.is_none()
        {
            // Подписка ещё устанавливается. Недоступная подписка тоже
            // выдаёт конечное событие; скрытые панели сюда не попадают.
            return None;
        }
        Some(BuildRequest::new(
            scope,
            epoch,
            self.build_live.generation,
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
        if request.scan_tree {
            return self
                .build_live
                .scope
                .as_ref()
                .is_some_and(|(_, scope)| *scope == request.scope);
        }
        // При смене активной сборки отложенное чтение другой сборки
        // уступает ещё не проверенной выбранной. Уже проверенные соседние
        // метаданные от смены выделения не теряются.
        !self.projects.active_project().is_some_and(|project| {
            project.roots().iter().any(|root| {
                Some(root.id()) == self.workspace.active_root()
                    && root.id() != request.scope.binding.id()
                    && root.artifacts().is_none()
            })
        })
    }

    pub(crate) fn complete_build(
        &mut self,
        request: BuildRequest,
        result: Result<BuildSnapshot, ProjectError>,
    ) -> bool {
        if !self.build_request_current(&request) {
            return false;
        }
        let live = &mut self.build_live;
        if request.cancel.load(Ordering::Relaxed) {
            // Отменённая начальная проверка снова остаётся в очереди.
            if request.scan_tree {
                live.wanted = Some(live.wanted.unwrap_or(false) || request.artifacts);
            }
            return false;
        }
        if !request.scan_tree {
            // Если за время проверки этой сборки подписка известила о
            // замене JAR, дождёмся повторной инспекции из её события.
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
            // Снимок уже заведомо промежуточный. Не показываем его
            // даже на один кадр и не теряем ещё не опубликованную проверку JAR.
            *waiting |= request.artifacts;
            return false;
        }
        let Ok(snapshot) = result else {
            return live.tree_incomplete.replace(true) != Some(true);
        };
        let Some(tree) = snapshot.tree else {
            return false;
        };
        let (tree_changed, incomplete) = self
            .workspace
            .replace_live_snapshot(request.scope.binding.id(), tree);
        let notice_changed = live.tree_incomplete.replace(incomplete) != Some(incomplete);
        let artifacts_changed = snapshot.artifacts.is_some_and(|artifacts| {
            self.projects
                .update_build_artifacts(&request.scope, artifacts)
        });
        // Те же FileId/FolderId, фокус, буферы и открытые вкладки.
        // Вкладка в своём прежнем состоянии, даже если путь исчез.
        tree_changed || notice_changed || artifacts_changed
    }

    pub(super) fn build_notice(&self, root: msstudio::projects::ServerRootId) -> Option<Key> {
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
