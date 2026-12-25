//! Одноразовый справочник конкретной привязки; фильтр и действия без egui.
use msstudio::projects::{
    MaterialCatalog, MaterialError, MaterialSourceKind, ProjectError, ProjectId, RootBinding,
    ServerRootId,
};

use crate::{
    localization::Key,
    presentation::{Effect, Presentation, ProjectOperation},
};

use super::{error_key, path_display::display_path};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MaterialTask {
    pub project: ProjectId,
    pub binding: RootBinding,
    pub epoch: u64,
}

pub(crate) enum MaterialAction {
    Filter(String),
    Legacy(bool),
    Copy(usize),
    Close,
}

pub(crate) struct MaterialDialog {
    task: MaterialTask,
    root_name: String,
    result: Option<Result<MaterialCatalog, MaterialError>>,
    query: String,
    legacy: bool,
    matches: Vec<usize>,
    copied: Option<usize>,
    source_path: String,
}

pub(crate) struct MaterialDialogModel<'a> {
    pub root_name: &'a str,
    pub query: &'a str,
    pub legacy: bool,
    pub state: MaterialDialogState<'a>,
}

pub(crate) enum MaterialDialogState<'a> {
    Loading,
    Unavailable(Key),
    Ready {
        catalog: &'a MaterialCatalog,
        source: Key,
        source_path: &'a str,
        rows: &'a [usize],
        copied: Option<usize>,
    },
}

impl MaterialDialog {
    fn new(task: MaterialTask, root_name: String) -> Self {
        Self {
            task,
            root_name,
            result: None,
            query: String::new(),
            legacy: false,
            matches: Vec::new(),
            copied: None,
            source_path: String::new(),
        }
    }

    fn filter(&mut self) {
        self.matches.clear();
        let Some(Ok(catalog)) = &self.result else {
            return;
        };
        let query = self.query.trim().to_ascii_uppercase();
        self.matches.extend(
            catalog
                .names
                .iter()
                .enumerate()
                .filter_map(|(index, name)| {
                    (name.starts_with("LEGACY_") == self.legacy && name.contains(&query))
                        .then_some(index)
                }),
        );
        self.copied = None;
    }

    fn model(&self) -> MaterialDialogModel<'_> {
        let state = match &self.result {
            None => MaterialDialogState::Loading,
            Some(Err(error)) => MaterialDialogState::Unavailable(match error {
                MaterialError::Project(error) => error_key(*error),
                MaterialError::UnrecognizedCore => Key::MaterialsUnknownCore,
                MaterialError::UnsupportedCore => Key::MaterialsUnsupportedCore,
                MaterialError::NoSource => Key::MaterialsNoSource,
                MaterialError::InvalidSource => Key::MaterialsInvalidSource,
                MaterialError::Ambiguous => Key::MaterialsAmbiguous,
            }),
            Some(Ok(catalog)) => MaterialDialogState::Ready {
                catalog,
                source: match catalog.source.kind {
                    MaterialSourceKind::Core => Key::MaterialsSourceCore,
                    MaterialSourceKind::BuildLibrary => Key::MaterialsSourceLibrary,
                    MaterialSourceKind::Maven => Key::MaterialsSourceMaven,
                    MaterialSourceKind::Gradle => Key::MaterialsSourceGradle,
                },
                source_path: &self.source_path,
                rows: &self.matches,
                copied: self.copied,
            },
        };
        MaterialDialogModel {
            root_name: &self.root_name,
            query: &self.query,
            legacy: self.legacy,
            state,
        }
    }
}

impl Presentation {
    pub(in crate::presentation) fn open_materials(&mut self, root: ServerRootId) -> Effect {
        if !self.root_actions_available() {
            return Effect::None;
        }
        let Some(project) = self.projects.active_project() else {
            return Effect::None;
        };
        let Some(server) = project.roots().iter().find(|server| server.id() == root) else {
            return Effect::None;
        };
        let binding = server.binding();
        if self.workspace.root_binding(root) != Some(&binding) {
            return Effect::None;
        }
        let task = MaterialTask {
            project: project.id(),
            binding,
            epoch: self.workspace.epoch(),
        };
        let root_name = server.name().to_owned();
        self.close_search();
        self.switcher = None;
        self.show_menu = false;
        self.projects.materials = Some(MaterialDialog::new(task.clone(), root_name));
        self.projects.request(ProjectOperation::LoadMaterials(task))
    }

    pub(crate) fn material_dialog_model(&self) -> Option<MaterialDialogModel<'_>> {
        self.projects.materials.as_ref().map(MaterialDialog::model)
    }

    pub(crate) fn dispatch_material(&mut self, action: MaterialAction) -> Effect {
        let Some(dialog) = &mut self.projects.materials else {
            return Effect::None;
        };
        match action {
            MaterialAction::Close => {
                self.projects.materials = None;
            }
            MaterialAction::Filter(query) => {
                dialog.query = query.chars().take(128).collect();
                dialog.filter();
            }
            MaterialAction::Legacy(legacy) => {
                dialog.legacy = legacy;
                dialog.filter();
            }
            MaterialAction::Copy(index) => {
                let Some(Ok(catalog)) = &dialog.result else {
                    return Effect::None;
                };
                if dialog.matches.binary_search(&index).is_err() {
                    return Effect::None;
                }
                dialog.copied = Some(index);
                return Effect::Clipboard(catalog.names[index].clone());
            }
        }
        Effect::Changed
    }

    pub(super) fn complete_materials(
        &mut self,
        task: MaterialTask,
        result: Result<MaterialCatalog, MaterialError>,
    ) -> Effect {
        let Some(dialog) = &mut self.projects.materials else {
            return Effect::Changed;
        };
        if dialog.task != task
            || self.workspace.project_id() != Some(task.project)
            || self.workspace.epoch() != task.epoch
            || self.workspace.root_binding(task.binding.id()) != Some(&task.binding)
        {
            self.projects.materials = None;
            return Effect::Changed;
        }
        if let Ok(catalog) = &result {
            dialog.source_path = display_path(&catalog.source.jar);
        }
        let root_failure = match &result {
            Err(MaterialError::Project(error)) => Some(*error),
            _ => None,
        };
        dialog.result = Some(result);
        dialog.filter();
        if let Some(error) = root_failure
            && self.workspace.apply_root_failure(task.binding.id(), error)
        {
            self.session_changed();
        }
        Effect::Changed
    }

    pub(super) fn materials_worker_failed(&mut self) -> Effect {
        if let Some(dialog) = &mut self.projects.materials {
            dialog.result = Some(Err(MaterialError::Project(ProjectError::Io(
                std::io::ErrorKind::Other,
            ))));
        }
        Effect::Changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        localization::Localization,
        presentation::{Action, ProjectAction, ProjectCompletion},
        workspace::Workspace,
    };
    use msstudio::projects::{
        MaterialSource, MaterialSourceKind, ProjectRepository, ServerCoreKind,
    };

    #[test]
    fn catalog_is_binding_scoped_filters_exact_identifiers_and_copies_only_visible_rows() {
        let dir =
            std::env::temp_dir().join(format!("msstudio-material-model-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let root = std::fs::canonicalize(&dir).unwrap().join("build");
        std::fs::create_dir(&root).unwrap();
        let repo = ProjectRepository::new(dir.join("metadata"));
        let project = repo.create("Fixture").unwrap();
        let project = repo.add_root(&project.id(), "Build", &root).unwrap();
        let server = &project.roots()[0];
        let mut workspace = Workspace::for_project(&project);
        workspace.append_root(
            server,
            Ok(Some(&project.scan_root(&server.id()).unwrap())),
            false,
        );
        let mut state = Presentation::new(Localization::russian());
        state.open_project_manager();
        state.complete_project(ProjectCompletion::Listed(Ok(vec![project.clone()])));
        state.dispatch_project(ProjectAction::Open(project.id()));
        state.complete_project(ProjectCompletion::Opened(Ok((project.clone(), workspace))));
        let Effect::Project(ProjectOperation::LoadMaterials(task)) =
            state.dispatch(Action::OpenMaterials(server.id()))
        else {
            panic!("catalog request")
        };
        assert!(state.project_is_modal());
        assert_eq!(
            state.dispatch(Action::SelectRoot(server.id())),
            Effect::None
        );
        state.complete_project(ProjectCompletion::MaterialsLoaded {
            task,
            result: Ok(MaterialCatalog {
                minecraft_version: Some("1.21".into()),
                core: ServerCoreKind::Paper,
                source: MaterialSource {
                    kind: MaterialSourceKind::Core,
                    jar: root.join("server.jar"),
                    api_version: None,
                },
                names: vec!["LEGACY_WOOD".into(), "OAK_PLANKS".into(), "STONE".into()],
            }),
        });
        state.dispatch_material(MaterialAction::Filter("oak".into()));
        let MaterialDialogState::Ready { rows, .. } = state.material_dialog_model().unwrap().state
        else {
            panic!("ready")
        };
        assert_eq!(rows, [1]);
        assert_eq!(
            state.dispatch_material(MaterialAction::Copy(0)),
            Effect::None
        );
        assert_eq!(
            state.dispatch_material(MaterialAction::Copy(1)),
            Effect::Clipboard("OAK_PLANKS".into())
        );
        state.dispatch_material(MaterialAction::Filter(String::new()));
        state.dispatch_material(MaterialAction::Legacy(true));
        let MaterialDialogState::Ready { rows, .. } = state.material_dialog_model().unwrap().state
        else {
            panic!("ready")
        };
        assert_eq!(rows, [0]);
        assert_eq!(
            state.dispatch_material(MaterialAction::Copy(0)),
            Effect::Clipboard("LEGACY_WOOD".into())
        );
        state.dispatch_material(MaterialAction::Close);
        assert!(!state.project_is_modal());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
