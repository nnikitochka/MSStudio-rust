//! Scope и очередь автообновления активной сборки, без файлового ввода-вывода.
use msstudio::projects::{BuildSnapshot, ProjectError, WatchEvent, WatchScope};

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
        let (_, scope) = self.scope.as_ref()?;
        Some(BuildRequest {
            generation: self.generation,
            scope: scope.clone(),
            artifacts: self.wanted.take()?,
        })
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
        self.build_live.take()
    }

    pub(crate) fn complete_build(
        &mut self,
        request: BuildRequest,
        result: Result<BuildSnapshot, ProjectError>,
    ) -> bool {
        let live = &mut self.build_live;
        if live.generation != request.generation
            || !live.scope.as_ref().is_some_and(|(epoch, scope)| {
                *epoch == self.workspace.epoch() && *scope == request.scope
            })
        {
            return false;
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
        let (tree_changed, incomplete) = self
            .workspace
            .replace_live_snapshot(request.scope.binding.id(), snapshot.tree);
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
