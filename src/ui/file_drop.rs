//! Координаты относятся к последнему показанному дереву. Для асинхронного
//! Wayland payload цель сохраняется в момент drop, а не при чтении pipe.

use std::{collections::VecDeque, path::PathBuf, sync::Arc};

#[cfg(target_os = "linux")]
use eframe::egui::Rect;
use eframe::egui::{Context, Id, Popup, Pos2};
use msstudio::projects::ServerRootId;

use crate::{
    presentation::{ImportTarget, Presentation},
    ui::project::interaction::TreeDropAreas,
};

#[cfg(target_os = "linux")]
use crate::localization::Key;

const MAX_PENDING: usize = 8;
const VIEW: &str = "project-file-drop-view";

pub(super) struct DropView {
    root: ServerRootId,
    epoch: u64,
    revision: u64,
    areas: TreeDropAreas,
}

impl DropView {
    pub(super) fn new(epoch: u64, root: ServerRootId, revision: u64, areas: TreeDropAreas) -> Self {
        Self {
            root,
            epoch,
            revision,
            areas,
        }
    }

    pub(super) fn show(self, context: &Context) {
        context.data_mut(|data| data.insert_temp(Id::unique(VIEW), Arc::new(self)));
    }

    pub(super) fn clear(context: &Context) {
        context.data_mut(|data| data.remove::<Arc<Self>>(Id::unique(VIEW)));
    }

    fn visible(context: &Context) -> Option<Arc<Self>> {
        // Контекстное меню или его подменю может закрывать строки дерева.
        // Один и тот же запрет действует и для native drop, и для Started
        // из Wayland, доставленного позже, чем был вычислен area.
        if Popup::is_any_open(context) || super::project::drag::captured(context) {
            return None;
        }
        context.data(|data| data.get_temp::<Arc<Self>>(Id::unique(VIEW)))
    }

    #[cfg(target_os = "linux")]
    pub(super) fn surface_areas(context: &Context) -> Vec<Rect> {
        let Some(view) = Self::visible(context) else {
            return Vec::new();
        };
        let zoom = context.zoom_factor();
        let scale = |p: Pos2| eframe::egui::pos2(p.x * zoom, p.y * zoom);
        let mut areas: Vec<Rect> = Vec::new();
        for rect in view.areas.surface_regions() {
            let rect = Rect::from_min_max(scale(rect.min), scale(rect.max));
            // Склеиваем только соседние разрешённые полосы, не перекрывая
            // разделители и строки без папки, которые нельзя принять.
            if let Some(last) = areas.last_mut()
                && last.left() == rect.left()
                && last.right() == rect.right()
                && last.top() <= rect.top()
                && last.bottom() >= rect.top()
            {
                last.max.y = last.max.y.max(rect.bottom());
            } else {
                areas.push(rect);
            }
        }
        areas
    }

    pub(super) fn target(
        context: &Context,
        presentation: &Presentation,
        position: Pos2,
    ) -> Option<ImportTarget> {
        let view = Self::visible(context)?;
        if !presentation.tree_panel_visible(view.areas.panel) {
            return None;
        }
        presentation
            .import_target_in(
                view.areas.panel,
                view.epoch,
                view.root,
                view.areas.at(position)?.1,
            )
            .filter(|target| target.revision() == view.revision)
    }
}

#[derive(Default)]
pub(super) struct DropQueue(VecDeque<PendingDrop>);

struct PendingDrop {
    target: ImportTarget,
    files: Files,
}

enum Files {
    #[cfg(target_os = "linux")]
    Waiting(u64),
    Ready(Vec<PathBuf>),
}

impl DropQueue {
    #[cfg(target_os = "linux")]
    pub(super) fn started(&mut self, target: ImportTarget, id: u64) -> bool {
        self.push(target, Files::Waiting(id))
    }

    #[cfg(target_os = "linux")]
    pub(super) fn finished(
        &mut self,
        id: u64,
        result: Result<Vec<PathBuf>, crate::wayland_file_drop::DropError>,
    ) -> (bool, Option<Key>) {
        use crate::wayland_file_drop::DropError;
        let Some(index) = self
            .0
            .iter()
            .position(|drop| matches!(drop.files, Files::Waiting(waiting) if waiting == id))
        else {
            return (false, None);
        };
        match result {
            Ok(paths) => {
                self.0[index].files = Files::Ready(paths);
                (true, None)
            }
            Err(error) => {
                self.0.remove(index);
                (
                    false,
                    Some(match error {
                        DropError::Read => Key::ProjectImportDropReadError,
                        DropError::Invalid => Key::ProjectImportDropInvalid,
                        DropError::TooLarge => Key::ProjectImportDropTooLarge,
                        DropError::Busy => Key::ProjectImportDropBusy,
                    }),
                )
            }
        }
    }

    pub(super) fn native(&mut self, target: ImportTarget, paths: Vec<PathBuf>) -> bool {
        paths.is_empty() || self.push(target, Files::Ready(paths))
    }

    fn push(&mut self, target: ImportTarget, files: Files) -> bool {
        if self.0.len() >= MAX_PENDING {
            return false;
        }
        self.0.push_back(PendingDrop { target, files });
        true
    }

    pub(super) fn retain_current(&mut self, presentation: &Presentation) {
        self.0
            .retain(|drop| presentation.import_target_current(&drop.target));
    }

    pub(super) fn pop_ready(&mut self) -> Option<(ImportTarget, Vec<PathBuf>)> {
        if !matches!(self.0.front()?.files, Files::Ready(_)) {
            return None;
        }
        let PendingDrop { target, files } = self.0.pop_front()?;
        match files {
            Files::Ready(paths) => Some((target, paths)),
            #[cfg(target_os = "linux")]
            Files::Waiting(_) => None,
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn popup_blocks_new_drop_targets_without_discarding_accepted_delivery() {
        use crate::{
            localization::Localization,
            presentation::{Action, Effect, ProjectAction, ProjectCompletion},
            workspace::Workspace,
        };
        use msstudio::projects::Project;

        let project: Project = serde_json::from_value(serde_json::json!({
            "id": 1,
            "name": "Synthetic",
            "roots": [{"id": 1, "name": "Root", "path": "/synthetic-test-root"}]
        }))
        .unwrap();
        let root = &project.roots()[0];
        let mut workspace = Workspace::for_project(&project);
        workspace.append_root(root, Ok(None), true);
        let epoch = workspace.epoch();
        let mut state = Presentation::new(Localization::russian());
        assert!(matches!(
            state.dispatch(Action::ManageProjects),
            Effect::Project(_)
        ));
        state.complete_project(ProjectCompletion::Listed(Ok(vec![project.clone()])));
        assert!(matches!(
            state.dispatch_project(ProjectAction::Open(project.id())),
            Effect::Project(_)
        ));
        let root = root.id();
        state.complete_project(ProjectCompletion::Opened(Ok((project, workspace))));

        let context = Context::default();
        let bounds = Rect::from_min_max(Pos2::ZERO, Pos2::new(100., 100.));
        let position = Pos2::new(20., 20.);
        DropView::new(
            epoch,
            root,
            0,
            TreeDropAreas::new(
                crate::workspace::TreePanel::Files,
                bounds,
                Some((bounds, None)),
            ),
        )
        .show(&context);
        let target = DropView::target(&context, &state, position).unwrap();
        assert!(!DropView::surface_areas(&context).is_empty());
        let mut queue = DropQueue::default();
        assert!(queue.started(target.clone(), 42));

        Popup::open_id(&context, Id::unique("tree-context-menu"));
        assert!(DropView::target(&context, &state, position).is_none());
        assert!(DropView::surface_areas(&context).is_empty());
        queue.retain_current(&state);
        let paths = vec![PathBuf::from("/synthetic-source")];
        assert!(queue.finished(42, Ok(paths.clone())).0);
        assert_eq!(queue.pop_ready(), Some((target.clone(), paths)));

        Popup::close_all(&context);
        assert_eq!(DropView::target(&context, &state, position), Some(target));
        assert!(!DropView::surface_areas(&context).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn native_acceptance_area_keeps_separator_name_and_scrollbar_outside() {
        use crate::workspace::{FolderId, TreePanel};
        use eframe::egui::pos2;

        let context = Context::default();
        context.set_zoom_factor(1.25);
        let full = |top, bottom| Rect::from_min_max(pos2(0., top), pos2(100., bottom));
        let viewport = full(10., 90.).with_max_x(91.);
        let mut areas = TreeDropAreas::new(
            TreePanel::Plugins,
            viewport,
            Some((full(70., 100.), Some(FolderId::Project))),
        );
        areas.row(full(0., 20.), Some(FolderId::Project));
        areas.row(full(20., 30.), Some(FolderId::Project));
        for position in [
            pos2(20., 5.),
            pos2(20., 35.),
            pos2(20., 60.),
            pos2(99., 75.),
            pos2(20., 95.),
        ] {
            assert!(areas.at(position).is_none());
        }
        let root = serde_json::from_str("1").expect("fixture root");
        DropView::new(1, root, 0, areas).show(&context);
        let regions = DropView::surface_areas(&context);
        let to_surface = |p: Pos2| pos2(p.x * context.zoom_factor(), p.y * context.zoom_factor());
        assert_eq!(
            regions,
            [
                Rect::from_min_max(to_surface(pos2(0., 10.)), to_surface(pos2(91., 30.))),
                Rect::from_min_max(to_surface(pos2(0., 70.)), to_surface(pos2(91., 90.)))
            ]
        );
    }

    #[test]
    fn reversed_payload_completion_keeps_distinct_targets_and_order() {
        use crate::{
            localization::Localization,
            presentation::{Action, Effect, ProjectAction, ProjectCompletion},
            project_io::fixtures::EditingFixture,
            workspace::{TreeId, Workspace},
        };
        use msstudio::{project_files::ProjectTree, projects::Project};

        let mut queue = DropQueue::default();
        let target = |fixture: &EditingFixture, root_id: u64, folder: &str| {
            std::fs::create_dir(fixture.root.join(folder)).unwrap();
            let project: Project = serde_json::from_value(serde_json::json!({
                "id": 1,
                "name": "Synthetic",
                "roots": [{"id": root_id, "name": "Root", "path": fixture.root}]
            }))
            .unwrap();
            let root = &project.roots()[0];
            let tree = ProjectTree::scan(root.path()).unwrap();
            let mut workspace = Workspace::for_project(&project);
            workspace.append_root(root, Ok(Some(&tree)), true);
            let epoch = workspace.epoch();
            let root = root.id();
            let mut state = Presentation::new(Localization::russian());
            assert!(matches!(
                state.dispatch(Action::ManageProjects),
                Effect::Project(_)
            ));
            state.complete_project(ProjectCompletion::Listed(Ok(vec![project.clone()])));
            assert!(matches!(
                state.dispatch_project(ProjectAction::Open(project.id())),
                Effect::Project(_)
            ));
            state.complete_project(ProjectCompletion::Opened(Ok((project, workspace))));
            let model = state.model().project.unwrap();
            let folder = model
                .rows
                .iter()
                .find_map(|row| match row.id {
                    TreeId::Folder(id) if row.label.as_ref() == folder => Some(id),
                    _ => None,
                })
                .unwrap();
            state.import_target(epoch, root, Some(folder)).unwrap()
        };
        let first_fixture = EditingFixture::config();
        let second_fixture = EditingFixture::config();
        let first = target(&first_fixture, 1, "plugins");
        let second = target(&second_fixture, 2, "config");
        assert_ne!(first, second);
        assert!(queue.started(first.clone(), 42));
        assert!(queue.started(second.clone(), 43));
        assert!(queue.finished(43, Ok(vec![PathBuf::from("/tmp/two")])).0);
        assert!(queue.pop_ready().is_none());
        assert!(queue.finished(42, Ok(vec![PathBuf::from("/tmp/one")])).0);
        let (one, paths) = queue.pop_ready().unwrap();
        assert_eq!(one, first);
        assert_eq!(paths, [Path::new("/tmp/one")]);
        let (two, paths) = queue.pop_ready().unwrap();
        assert_eq!(two, second);
        assert_eq!(paths, [Path::new("/tmp/two")]);
    }
}
