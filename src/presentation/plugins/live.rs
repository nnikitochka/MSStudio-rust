//! Scope и очередь автообновления панели, без файлового ввода-вывода.
use msstudio::projects::{PluginSnapshot, ProjectError, WatchEvent, WatchScope};

use crate::{localization::Key, workspace::RootHealth};

use super::{PanelId, Presentation};

#[derive(Default)]
pub(in crate::presentation) struct PluginLive {
    scope: Option<(u64, WatchScope)>,
    generation: u64,
    wanted: Option<bool>,
    available: Option<bool>,
    tree_incomplete: Option<bool>,
}

pub(crate) struct PluginRequest {
    pub scope: WatchScope,
    pub generation: u64,
    pub artifacts: bool,
}

impl PluginLive {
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

    fn take(&mut self) -> Option<PluginRequest> {
        let (_, scope) = self.scope.as_ref()?;
        Some(PluginRequest {
            generation: self.generation,
            scope: scope.clone(),
            artifacts: self.wanted.take()?,
        })
    }
}

impl Presentation {
    /// Scope подписки учитывает и логическую привязку, и конкретное
    /// открытие workspace (даже при переоткрытии того же проекта).
    pub(crate) fn sync_plugins_watch(&mut self) -> Option<(u64, WatchScope)> {
        let scope = (|| {
            if !self.panel_visible(PanelId::Plugins) {
                return None;
            }
            let project = self.workspace.project_id()?;
            let root = self.workspace.active_root()?;
            let binding = self.workspace.root_binding(root)?.clone();
            Some((self.workspace.epoch(), WatchScope { project, binding }))
        })();
        self.plugin_live.sync(scope);
        self.plugin_live
            .scope
            .as_ref()
            .map(|(_, scope)| (self.plugin_live.generation, scope.clone()))
    }

    pub(crate) fn plugins_watch_event(&mut self, event: WatchEvent) -> bool {
        self.plugin_live.watch(event)
    }

    pub(crate) fn plugins_refresh_allowed(&self) -> bool {
        // Не меняем snapshot под файловой транзакцией/диалогом;
        // накопившееся событие обработается после завершения.
        !self.project_busy() && !self.project_is_modal()
    }

    pub(crate) fn take_plugin_request(&mut self) -> Option<PluginRequest> {
        self.plugin_live.take()
    }

    pub(crate) fn complete_plugins(
        &mut self,
        request: PluginRequest,
        result: Result<PluginSnapshot, ProjectError>,
    ) -> bool {
        let live = &mut self.plugin_live;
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
        let (tree_changed, incomplete) = self.workspace.replace_plugins_snapshot(
            request.scope.binding.id(),
            snapshot.tree.as_ref().map_err(|error| *error),
        );
        let notice_changed = live.tree_incomplete.replace(incomplete) != Some(incomplete);
        let artifacts_changed = snapshot.artifacts.is_some_and(|artifacts| {
            self.projects
                .update_plugin_artifacts(&request.scope, artifacts)
        });
        // Те же FileId/FolderId, фокус, буферы и открытые вкладки.
        // Вкладка в своём прежнем состоянии, даже если путь исчез.
        tree_changed || notice_changed || artifacts_changed
    }

    pub(in crate::presentation::plugins) fn plugin_notice(
        &self,
        root: msstudio::projects::ServerRootId,
        health: Option<RootHealth>,
        artifacts_incomplete: bool,
    ) -> Option<Key> {
        let live = &self.plugin_live;
        let scoped = live.scope.as_ref().is_some_and(|(epoch, scope)| {
            *epoch == self.workspace.epoch()
                && self.workspace.project_id() == Some(scope.project)
                && self.workspace.root_binding(root) == Some(&scope.binding)
        });
        if scoped && live.available == Some(false) {
            return Some(Key::PluginsWatchUnavailable);
        }
        (artifacts_incomplete
            || if scoped {
                live.tree_incomplete
                    .unwrap_or(health != Some(RootHealth::Ready))
            } else {
                health != Some(RootHealth::Ready)
            })
        .then_some(Key::PluginsIncomplete)
    }
}
