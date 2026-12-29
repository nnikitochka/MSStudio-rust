//! Проекция снимка файлов и манифестов активной сборки. Не читает диск.

use super::{
    Action, Control, Effect, FocusTarget, Icon, PanelId, Presentation, ProjectRow, TreeItem,
};
use crate::domain::projects::{PluginJar, ServerRootId};
use crate::{
    localization::Key,
    workspace::{FolderId, Node, TreeId, TreeMovement, TreeScrollRestore},
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PluginTarget {
    root: ServerRootId,
    epoch: u64,
    node: TreeId,
}

pub enum PluginRow {
    Tree {
        row: ProjectRow,
        version: Option<Arc<str>>,
    },
    Separator,
    Name {
        name: Arc<str>,
        version: Option<Arc<str>>,
    },
}

pub struct PluginsModel {
    pub root: Option<ServerRootId>,
    pub epoch: u64,
    pub root_revision: u64,
    pub folder: Option<FolderId>,
    pub ready: bool,
    pub scroll: Option<[u32; 2]>,
    pub restore_scroll: Option<TreeScrollRestore>,
    pub active: bool,
    pub rows: Vec<PluginRow>,
    pub hide: Control,
    pub dependencies: Control,
    pub notice: Option<Key>,
}

struct Plugin<'a> {
    name: &'a str,
    aliases: Vec<String>,
    version: Option<&'a str>,
    conflicting_versions: bool,
}

/// Один JAR может содержать несколько дескрипторов разных платформ.
/// Одинаковое имя внутри одного архива не должно дублироваться в списке.
fn inventory(jars: &[PluginJar]) -> Vec<Plugin<'_>> {
    let mut plugins = Vec::new();
    for jar in jars {
        let mut per_jar = BTreeMap::<String, Plugin<'_>>::new();
        for manifest in &jar.manifests {
            let name = manifest.name.to_lowercase();
            let plugin = per_jar.entry(name.clone()).or_insert_with(|| Plugin {
                name: &manifest.name,
                aliases: vec![name],
                version: None,
                conflicting_versions: false,
            });
            if let Some(id) = &manifest.id {
                let id = id.to_lowercase();
                if !plugin.aliases.contains(&id) {
                    plugin.aliases.push(id);
                }
            }
            if let Some(version) = manifest.version.as_deref() {
                if plugin.version.is_some_and(|existing| existing != version) {
                    plugin.conflicting_versions = true;
                }
                plugin.version = Some(version);
            }
        }
        plugins.extend(per_jar.into_values());
    }
    plugins.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(b.name))
    });
    plugins
}

fn folder_matches<'a>(plugins: &'a [Plugin<'a>]) -> HashMap<&'a str, Vec<usize>> {
    let mut aliases = HashMap::<&str, Vec<usize>>::new();
    for (index, plugin) in plugins.iter().enumerate() {
        for alias in &plugin.aliases {
            aliases.entry(alias).or_default().push(index);
        }
    }
    aliases
}

fn matched_version<'a>(plugins: &'a [Plugin<'a>], matches: &[usize]) -> Option<&'a str> {
    let mut version = None;
    for &index in matches {
        let plugin = &plugins[index];
        if plugin.conflicting_versions {
            return None;
        }
        if let Some(candidate) = plugin.version {
            if version.is_some_and(|existing| existing != candidate) {
                return None;
            }
            version = Some(candidate);
        }
    }
    version
}

impl Presentation {
    pub(super) fn plugins_model(&self) -> PluginsModel {
        let root = self.workspace.active_root();
        let epoch = self.workspace.epoch();
        let mut model = PluginsModel {
            root,
            epoch,
            root_revision: root
                .and_then(|id| self.workspace.root_binding(id))
                .map_or(0, |binding| binding.revision()),
            folder: None,
            ready: false,
            scroll: self.workspace.plugins_scroll(),
            restore_scroll: self.workspace.restore_plugins_scroll(),
            active: self.focus == FocusTarget::Panel(PanelId::Plugins),
            rows: Vec::new(),
            hide: Control::new(
                Key::PluginsHide,
                Icon::HideToolWindow,
                Action::HidePanel(PanelId::Plugins),
            ),
            dependencies: Control {
                enabled: false,
                ..Control::new(
                    Key::PluginBoardOpen,
                    Icon::DependencyGraph,
                    root.map_or(Action::Unavailable, Action::OpenPluginDependencies),
                )
            },
            notice: None,
        };
        let Some(root) = root else {
            return model;
        };
        if self.workspace.root_health(root) == Some(crate::workspace::RootHealth::Pending) {
            model.notice = Some(Key::ProjectTreeLoading);
            return model;
        }

        let artifacts = self
            .projects
            .active_project()
            .and_then(|project| {
                project.roots().iter().find(|r| {
                    r.id() == root && self.workspace.root_binding(root) == Some(&r.binding())
                })
            })
            .and_then(|r| r.artifacts());
        let Some(artifacts) = artifacts else {
            model.notice = Some(Key::PluginsInspecting);
            return model;
        };
        model.ready = true;
        model.dependencies.enabled = !self.project_busy()
            && !self.project_is_modal()
            && self
                .workspace
                .root_health(root)
                .is_some_and(|health| !health.unavailable());
        model.folder = self.plugin_root_folder();
        model.notice = match self.build_notice(root) {
            Some(Key::BuildWatchUnavailable) => Some(Key::PluginsWatchUnavailable),
            Some(_) => Some(Key::PluginsIncomplete),
            None => (!artifacts.plugins_complete()).then_some(Key::PluginsIncomplete),
        };

        let plugins = inventory(artifacts.plugins());
        let aliases = folder_matches(&plugins);
        let mut seen = vec![false; plugins.len()];
        let mut identified = Vec::new();
        let mut unknown = Vec::new();
        // Только настоящий каталог plugins в корне выбранной сборки.
        if let Some(Node::Folder { children, .. }) = self
            .workspace
            .nodes()
            .iter()
            .find(|node| matches!(node, Node::Folder { id, .. } if Some(*id) == model.folder))
        {
            for node in children {
                let Node::Folder { id, .. } = node else {
                    continue;
                };
                let path = self.workspace.folder_path(root, *id);
                let name = path.as_deref().and_then(|path| path.file_name()?.to_str());
                let matches = name
                    .map(str::to_lowercase)
                    .and_then(|name| aliases.get(name.as_str()))
                    .map_or(&[][..], Vec::as_slice);
                if matches.is_empty() {
                    // Точное служебное имя Paper; не скрываем остальные
                    // точечные каталоги и общие конфиги библиотек метрик.
                    if name != Some(".paper-remapped") {
                        unknown.push(node);
                    }
                } else {
                    for &index in matches {
                        seen[index] = true;
                    }
                    identified.push((node, matched_version(&plugins, matches).map(Arc::from)));
                }
            }
        }
        for (node, version) in identified {
            self.collect_plugin_rows(root, node, 0, None, version, &mut model.rows);
        }
        if !unknown.is_empty() && !model.rows.is_empty() {
            model.rows.push(PluginRow::Separator);
        }
        for node in unknown {
            self.collect_plugin_rows(root, node, 0, None, None, &mut model.rows);
        }
        if seen.iter().any(|&seen| !seen) && !model.rows.is_empty() {
            model.rows.push(PluginRow::Separator);
        }
        for (plugin, matched) in plugins.iter().zip(seen) {
            if !matched {
                model.rows.push(PluginRow::Name {
                    name: Arc::from(plugin.name),
                    version: plugin
                        .version
                        .filter(|_| !plugin.conflicting_versions)
                        .map(Arc::from),
                });
            }
        }
        model
    }

    fn collect_plugin_rows(
        &self,
        root: ServerRootId,
        node: &Node,
        depth: usize,
        parent: Option<FolderId>,
        version: Option<Arc<str>>,
        rows: &mut Vec<PluginRow>,
    ) {
        let (id, label, item, disclosure) = match node {
            Node::Folder {
                id,
                name,
                kind,
                children,
            } => (
                TreeId::Folder(*id),
                name.clone(),
                TreeItem::Folder {
                    expanded: self.workspace.is_expanded(*id),
                    kind: *kind,
                },
                !children.is_empty(),
            ),
            Node::File(id) => {
                let Some(meta) = self.workspace.file(*id) else {
                    return;
                };
                (
                    TreeId::File(*id),
                    meta.name.clone(),
                    TreeItem::File(meta.kind),
                    false,
                )
            }
        };
        let target = PluginTarget {
            root,
            epoch: self.workspace.epoch(),
            node: id,
        };
        rows.push(PluginRow::Tree {
            row: ProjectRow {
                id,
                label,
                depth,
                parent,
                item,
                selected: self.workspace.is_plugin_selected(root, id),
                lead: self
                    .workspace
                    .tree_selection_lead(crate::workspace::TreePanel::Plugins)
                    == Some(id),
                select_action: Action::SelectPluginNode(target),
                activate_action: Action::ActivatePluginNode(target),
                disclosure_action: disclosure.then_some(Action::TogglePluginFolder(target)),
            },
            version,
        });
        if let Node::Folder { id, children, .. } = node
            && self.workspace.is_expanded(*id)
        {
            for child in children {
                self.collect_plugin_rows(root, child, depth + 1, Some(*id), None, rows);
            }
        }
    }

    pub(super) fn plugin_root_folder(&self) -> Option<FolderId> {
        let root = self.workspace.active_root()?;
        if self
            .workspace
            .root_health(root)
            .is_none_or(|health| !health.indexed())
        {
            return None;
        }
        self.workspace.nodes().iter().find_map(|node| match node {
            Node::Folder { id, name, .. }
                if name.as_ref() == "plugins"
                    && self
                        .workspace
                        .folder_path(root, *id)
                        .is_some_and(|path| path == std::path::Path::new("plugins")) =>
            {
                Some(*id)
            }
            _ => None,
        })
    }

    fn plugin_target_visible(&self, target: PluginTarget) -> bool {
        self.panel_visible(PanelId::Plugins)
            && self.workspace.active_root() == Some(target.root)
            && self.workspace.epoch() == target.epoch
            && self
                .plugins_model()
                .rows
                .iter()
                .any(|item| matches!(item, PluginRow::Tree {row, ..} if row.id == target.node))
    }

    /// Клавиатурные файловые команды адресуются только видимой строке своей панели.
    pub(super) fn selected_plugin_target(&self) -> Option<PluginTarget> {
        if !self.panel_visible(PanelId::Plugins) {
            return None;
        }
        let root = self.workspace.active_root()?;
        self.workspace
            .tree_selection_lead(crate::workspace::TreePanel::Plugins)?;
        let rows = self.plugins_model().rows;
        let member = rows.iter().filter_map(|entry| match entry {
            PluginRow::Tree { row, .. } if row.selected => Some(row),
            _ => None,
        });
        // Если lead исчез из проекции, полный batch всё равно проверит
        // соответствие видимых строк набору и явно откажется.
        let row = member
            .clone()
            .find(|row| row.lead)
            .or_else(|| member.into_iter().next())?;
        Some(PluginTarget {
            root,
            epoch: self.workspace.epoch(),
            node: row.id,
        })
    }

    pub(super) fn selected_plugin_node(&self) -> Option<TreeId> {
        self.selected_plugin_target().map(|target| target.node)
    }

    pub(super) fn focused_tree_node(&self) -> Option<TreeId> {
        match self.focus {
            FocusTarget::Panel(PanelId::Plugins) => self.selected_plugin_node(),
            FocusTarget::Panel(PanelId::Project) => self.workspace.selected_node(),
            _ => None,
        }
    }

    pub(super) fn select_plugin_node(&mut self, target: PluginTarget) -> bool {
        if !self.plugin_target_visible(target) {
            return false;
        }
        let changed = self.workspace.select_plugin_row(target.root, target.node);
        self.focus_panel(PanelId::Plugins) || changed
    }

    pub(super) fn toggle_plugin_folder(&mut self, target: PluginTarget) -> bool {
        let TreeId::Folder(folder) = target.node else {
            return false;
        };
        if !self.plugin_target_visible(target) || self.project_busy() || !self.plugins_model().rows.iter().any(|entry| matches!(entry, PluginRow::Tree {row, ..} if row.id == target.node && row.disclosure_action.is_some())) {
            return false;
        }
        self.workspace.toggle_folder(folder);
        if self
            .workspace
            .tree_selection_lead(crate::workspace::TreePanel::Plugins)
            .is_none()
        {
            self.workspace.select_plugin_row(target.root, target.node);
        }
        self.focus_panel(PanelId::Plugins);
        true
    }

    pub(super) fn activate_plugin_node(&mut self, target: PluginTarget) -> Effect {
        if !self.plugin_target_visible(target) {
            return Effect::None;
        }
        match target.node {
            TreeId::Folder(_) => {
                if self.toggle_plugin_folder(target) {
                    Effect::Changed
                } else {
                    Effect::None
                }
            }
            TreeId::File(file) => {
                self.select_plugin_node(target);
                self.open_file(file)
            }
        }
    }

    pub(super) fn move_plugin_selection(&mut self, movement: TreeMovement) -> bool {
        self.move_plugin_selection_mode(movement, crate::workspace::TreeSelectionMode::Replace)
    }

    pub(super) fn move_plugin_selection_mode(
        &mut self,
        movement: TreeMovement,
        mode: crate::workspace::TreeSelectionMode,
    ) -> bool {
        if !self.panel_visible(PanelId::Plugins) {
            return false;
        }
        let model = self.plugins_model();
        let rows: Vec<_> = model
            .rows
            .iter()
            .filter_map(|item| match item {
                PluginRow::Tree { row, .. } => Some(row),
                _ => None,
            })
            .collect();
        let Some(root) = model.root else {
            return false;
        };
        let selected = rows.iter().position(|row| row.lead);
        let target = match (movement, selected) {
            (TreeMovement::First, _) | (_, None) => rows.first().copied(),
            (TreeMovement::Last, _) => rows.last().copied(),
            (TreeMovement::Previous, Some(i)) => {
                i.checked_sub(1).and_then(|i| rows.get(i)).copied()
            }
            (TreeMovement::Next, Some(i)) => rows.get(i + 1).copied(),
            (TreeMovement::Left, Some(i)) => {
                let row = rows[i];
                if matches!(row.item, TreeItem::Folder { expanded: true, .. }) {
                    return self.toggle_plugin_folder(PluginTarget {
                        root,
                        epoch: model.epoch,
                        node: row.id,
                    });
                }
                rows.iter()
                    .find(|candidate| {
                        row.parent
                            .is_some_and(|parent| candidate.id == TreeId::Folder(parent))
                    })
                    .copied()
            }
            (TreeMovement::Right, Some(i)) => {
                let row = rows[i];
                if matches!(
                    row.item,
                    TreeItem::Folder {
                        expanded: false,
                        ..
                    }
                ) && row.disclosure_action.is_some()
                {
                    return self.toggle_plugin_folder(PluginTarget {
                        root,
                        epoch: model.epoch,
                        node: row.id,
                    });
                }
                rows.get(i + 1)
                    .filter(|child| child.depth > row.depth)
                    .copied()
            }
        };
        let Some(row) = target else {
            return false;
        };
        let visible: Vec<_> = rows.iter().map(|row| row.id).collect();
        self.workspace.choose_tree_selection(
            crate::workspace::TreePanel::Plugins,
            row.id,
            mode,
            &visible,
        )
    }

    pub(super) fn tree_selection_rows(&self, panel: crate::workspace::TreePanel) -> Vec<TreeId> {
        match panel {
            crate::workspace::TreePanel::Files => self
                .workspace
                .visible_nodes()
                .into_iter()
                .map(|(id, _)| id)
                .collect(),
            crate::workspace::TreePanel::Plugins => self
                .plugins_model()
                .rows
                .into_iter()
                .filter_map(|row| match row {
                    PluginRow::Tree { row, .. } => Some(row.id),
                    _ => None,
                })
                .collect(),
        }
    }
}
