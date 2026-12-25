//! Координаты относятся к последнему показанному дереву. Для асинхронного
//! Wayland payload цель сохраняется в момент drop, а не при чтении pipe.

use std::{collections::VecDeque, path::PathBuf, sync::Arc};

use eframe::egui::{Context, Id, Pos2, Rect};
use msstudio::projects::ServerRootId;

use crate::{
    localization::Key,
    presentation::{ImportTarget, Presentation},
    workspace::FolderId,
};

const MAX_PENDING: usize = 8;
const VIEW: &str = "project-file-drop-view";

#[derive(Clone)]
pub(super) struct DropView {
    root: ServerRootId,
    epoch: u64,
    body: Rect,
    rows: Vec<(Rect, Option<FolderId>)>,
}

impl DropView {
    pub(super) fn new(epoch: u64, root: ServerRootId, body: Rect) -> Self {
        Self {
            root,
            epoch,
            body,
            rows: Vec::new(),
        }
    }

    pub(super) fn row(&mut self, bounds: Rect, folder: Option<FolderId>) {
        self.rows.push((bounds, folder));
    }

    pub(super) fn show(self, context: &Context) {
        context.data_mut(|data| data.insert_temp(Id::unique(VIEW), Arc::new(self)));
    }

    pub(super) fn clear(context: &Context) {
        context.data_mut(|data| data.remove::<Arc<Self>>(Id::unique(VIEW)));
    }

    #[cfg(target_os = "linux")]
    pub(super) fn surface_area(context: &Context) -> Option<Rect> {
        let view = context.data(|data| data.get_temp::<Arc<Self>>(Id::unique(VIEW)))?;
        let zoom = context.zoom_factor();
        let scale = |p: Pos2| eframe::egui::pos2(p.x * zoom, p.y * zoom);
        Some(Rect::from_min_max(
            scale(view.body.min),
            scale(view.body.max),
        ))
    }

    fn folder_at(&self, position: Pos2) -> Option<Option<FolderId>> {
        self.body.contains(position).then(|| {
            self.rows
                .iter()
                .find(|(row, _)| row.contains(position))
                .and_then(|(_, folder)| *folder)
        })
    }

    pub(super) fn target(
        context: &Context,
        presentation: &Presentation,
        position: Pos2,
    ) -> Option<ImportTarget> {
        let view = context.data(|data| data.get_temp::<Arc<Self>>(Id::unique(VIEW)))?;
        presentation.import_target(view.epoch, view.root, view.folder_at(position)?)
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
    fn reversed_payload_completion_keeps_distinct_targets_and_order() {
        let mut queue = DropQueue::default();
        let target = |root, path: &str| ImportTarget {
            project: serde_json::from_str("1").unwrap(),
            root: serde_json::from_str(root).unwrap(),
            epoch: 5,
            folder: Some(path.into()),
        };
        let first = target("1", "plugins");
        let second = target("2", "config");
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
