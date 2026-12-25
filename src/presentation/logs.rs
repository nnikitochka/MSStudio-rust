//! Модель списка и единственной read-only вкладки логов, независимая от egui.
use msstudio::projects::{LogEntry, LogError, LogListing, LogPage, LogScope, OpenLog};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use super::{Effect, FocusTarget, PanelId, Presentation};
use crate::localization::Key;

#[derive(Debug)]
pub(crate) enum LogOperation {
    List(LogScope),
    Open {
        scope: LogScope,
        entry: LogEntry,
        previous: Option<Arc<OpenLog>>,
    },
    Page {
        handle: Arc<OpenLog>,
        offset: u64,
    },
}

#[derive(Debug)]
pub(crate) struct LogRequest {
    pub serial: u64,
    pub cancel: Arc<AtomicBool>,
    pub operation: LogOperation,
}

pub(crate) enum LogResult {
    List(LogListing),
    Open(Arc<OpenLog>, LogPage),
    Page(LogPage),
    Failed(LogError),
}

#[derive(Clone)]
pub(crate) struct LogsModel {
    pub generation: u64,
    pub listing: Option<Arc<LogListing>>,
    pub selected: Option<usize>,
    pub busy: bool,
    pub notice: Option<Key>,
    pub active: bool,
    pub has_scope: bool,
}

#[derive(Clone)]
pub(crate) struct LogViewerModel {
    pub id: u64,
    pub name: Arc<str>,
    pub active: bool,
    pub page: Option<LogPage>,
    pub can_previous: bool,
    pub busy: bool,
    pub notice: Option<Key>,
}

struct Viewer {
    id: u64,
    name: Arc<str>,
    active: bool,
    handle: Option<Arc<OpenLog>>,
    page: Option<LogPage>,
    previous: Vec<u64>,
    pending_offset: Option<u64>,
    notice: Option<Key>,
}

#[derive(Default)]
pub(super) struct LogsState {
    scope: Option<LogScope>,
    shown: bool,
    generation: u64,
    serial: u64,
    selected: Option<usize>,
    listing: Option<Arc<LogListing>>,
    notice: Option<Key>,
    viewer: Option<Viewer>,
    queued: Option<LogRequest>,
    inflight: Option<(u64, Arc<AtomicBool>)>,
}

impl Drop for LogsState {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl LogsState {
    fn cancel(&mut self) {
        if let Some((_, cancel)) = self.inflight.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.queued = None;
    }
    fn request(&mut self, operation: LogOperation) {
        self.cancel();
        self.serial = self.serial.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.inflight = Some((self.serial, cancel.clone()));
        self.queued = Some(LogRequest {
            serial: self.serial,
            cancel,
            operation,
        });
    }
    fn list(&mut self) {
        let Some(scope) = self.scope.clone() else {
            return;
        };
        self.notice = None;
        self.selected = None;
        self.generation = self.generation.wrapping_add(1);
        self.request(LogOperation::List(scope));
    }
    fn sync(&mut self, scope: Option<LogScope>, shown: bool) -> bool {
        let changed = self.scope != scope;
        let newly_shown = shown && !self.shown;
        if changed {
            self.cancel();
            self.scope = scope;
            self.listing = None;
            self.selected = None;
            self.viewer = None;
            self.notice = None;
            self.generation = self.generation.wrapping_add(1);
        }
        if shown && (changed || newly_shown) && self.inflight.is_none() {
            self.list();
        }
        // Не продолжаем индексировать скрытую панель. Открытая вкладка
        // остаётся доступной независимо от видимости списка.
        if !shown && self.shown && self.viewer.is_none() {
            self.cancel();
        }
        self.shown = shown;
        changed || newly_shown
    }
    fn entry(&self, generation: u64, row: usize) -> Option<&LogEntry> {
        (generation == self.generation && self.inflight.is_none() && self.shown)
            .then(|| self.listing.as_ref()?.rows.get(row))
            .flatten()
    }
    fn open(&mut self, generation: u64, row: usize) -> bool {
        let Some(entry) = self.entry(generation, row).cloned() else {
            return false;
        };
        let Some(scope) = self.scope.clone() else {
            return false;
        };
        self.selected = Some(row);
        let previous = self
            .viewer
            .as_ref()
            .and_then(|viewer| viewer.handle.clone());
        self.request(LogOperation::Open {
            scope,
            entry: entry.clone(),
            previous,
        });
        self.viewer = Some(Viewer {
            id: self.serial,
            name: entry.name,
            active: true,
            handle: None,
            page: None,
            previous: Vec::new(),
            pending_offset: Some(0),
            notice: None,
        });
        true
    }
    fn page(&mut self, id: u64, forward: bool) -> bool {
        if self.inflight.is_some() {
            return false;
        }
        let Some(viewer) = &mut self.viewer else {
            return false;
        };
        if !viewer.active || viewer.id != id {
            return false;
        }
        let Some(handle) = viewer.handle.clone() else {
            return false;
        };
        let Some(page) = &viewer.page else {
            return false;
        };
        let Some(offset) = (if forward {
            page.next
        } else {
            viewer.previous.last().copied()
        }) else {
            return false;
        };
        viewer.pending_offset = Some(offset);
        viewer.notice = None;
        self.request(LogOperation::Page { handle, offset });
        true
    }
    fn complete(&mut self, serial: u64, result: LogResult) -> bool {
        if !self.inflight.as_ref().is_some_and(|(id, _)| *id == serial) {
            return false;
        }
        self.inflight = None;
        match result {
            LogResult::List(listing) => self.listing = Some(Arc::new(listing)),
            LogResult::Open(handle, page) => {
                if let Some(viewer) = &mut self.viewer {
                    viewer.handle = Some(handle);
                    viewer.page = Some(page);
                    viewer.pending_offset = None;
                }
            }
            LogResult::Page(page) => {
                if let Some(viewer) = &mut self.viewer {
                    if let Some(previous) = &viewer.page {
                        if page.offset > previous.offset {
                            // Неограниченный plain и архивы с неполными страницами:
                            // ограничиваем историю обратных переходов отдельно.
                            if viewer.previous.len() == 4096 {
                                viewer.previous.remove(0);
                            }
                            viewer.previous.push(previous.offset);
                        } else {
                            viewer.previous.pop();
                        }
                    }
                    viewer.page = Some(page);
                    viewer.pending_offset = None;
                }
            }
            LogResult::Failed(error) => {
                if let Some(viewer) = &mut self.viewer
                    && viewer.pending_offset.take().is_some()
                {
                    viewer.notice = Some(error_key(error));
                } else {
                    self.notice = Some(error_key(error));
                }
            }
        }
        true
    }
    pub(super) fn active(&self) -> bool {
        self.viewer.as_ref().is_some_and(|v| v.active)
    }
    pub(super) fn blur(&mut self) -> bool {
        self.viewer
            .as_mut()
            .is_some_and(|v| std::mem::replace(&mut v.active, false))
    }
    pub(super) fn close(&mut self) -> bool {
        if self
            .viewer
            .as_ref()
            .is_some_and(|v| v.pending_offset.is_some())
        {
            self.cancel();
        }
        self.viewer.take().is_some()
    }
    pub(super) fn model(&self, active: bool) -> LogsModel {
        LogsModel {
            generation: self.generation,
            listing: self.listing.clone(),
            selected: self.selected,
            busy: self.inflight.is_some(),
            notice: self.notice,
            active,
            has_scope: self.scope.is_some(),
        }
    }
    pub(super) fn viewer_model(&self) -> Option<LogViewerModel> {
        self.viewer.as_ref().map(|viewer| LogViewerModel {
            id: viewer.id,
            name: viewer.name.clone(),
            active: viewer.active,
            page: if viewer.active {
                viewer.page.clone()
            } else {
                None
            },
            can_previous: !viewer.previous.is_empty(),
            busy: viewer.pending_offset.is_some(),
            notice: viewer.notice,
        })
    }
}

fn error_key(error: LogError) -> Key {
    match error {
        LogError::Changed => Key::LogsChanged,
        LogError::Archive => Key::LogsInvalidArchive,
        LogError::Limit => Key::LogsArchiveLimit,
        _ => Key::LogsError,
    }
}

impl Presentation {
    fn log_scope(&self) -> Option<LogScope> {
        let project = self.workspace.project_id()?;
        let root = self.workspace.active_root()?;
        Some(LogScope {
            project,
            binding: self.workspace.root_binding(root)?.clone(),
        })
    }
    pub(crate) fn sync_logs(&mut self) -> bool {
        let shown = self.panel_visible(PanelId::Logs);
        // No root/path clone, retained listing or IO for a closed tool with
        // no open viewer. The normal editor retains its former idle cost.
        if !shown && self.logs.viewer.is_none() {
            return self.logs.sync(None, false);
        }
        let scope = self.log_scope();
        self.logs.sync(scope, shown)
    }

    pub(crate) fn take_log_request(&mut self) -> Option<LogRequest> {
        self.logs.queued.take()
    }
    pub(crate) fn complete_log(&mut self, serial: u64, result: LogResult) -> bool {
        self.sync_logs();
        self.logs.complete(serial, result)
    }
    pub(crate) fn log_active(&self) -> bool {
        self.logs.active()
    }
    pub(super) fn refresh_logs(&mut self) -> Effect {
        self.sync_logs();
        if self.panel_visible(PanelId::Logs)
            && self.logs.scope.is_some()
            && self.logs.inflight.is_none()
        {
            self.logs.list();
            Effect::Changed
        } else {
            Effect::None
        }
    }
    pub(super) fn select_log(&mut self, generation: u64, row: usize, open: bool) -> Effect {
        self.sync_logs();
        if open {
            if self.logs.open(generation, row) {
                self.close_search();
                self.switcher = None;
                self.maximized_panel = None;
                self.set_focus(FocusTarget::Editor);
                Effect::Changed
            } else {
                Effect::None
            }
        } else if self.logs.entry(generation, row).is_some() {
            self.logs.selected = Some(row);
            self.focus_panel(PanelId::Logs);
            Effect::Changed
        } else {
            Effect::None
        }
    }
    pub(super) fn activate_log(&mut self, id: u64) -> bool {
        if let Some(viewer) = &mut self.logs.viewer
            && viewer.id == id
        {
            viewer.active = true;
            self.set_focus(FocusTarget::Editor);
            true
        } else {
            false
        }
    }
    pub(super) fn close_log(&mut self, id: u64) -> bool {
        if self.logs.viewer.as_ref().is_some_and(|v| v.id == id) {
            self.logs.close()
        } else {
            false
        }
    }
    pub(super) fn page_log(&mut self, id: u64, forward: bool) -> bool {
        self.logs.page(id, forward)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{localization::Localization, presentation::Action, workspace::Workspace};
    use msstudio::projects::ProjectRepository;
    use std::{fs, time::SystemTime};

    #[test]
    fn old_list_completion_after_root_switch_does_not_replace_new_scope() {
        let path =
            std::env::temp_dir().join(format!("msstudio-logs-presentation-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(path.clone());
        let repo = ProjectRepository::new(path.join("metadata"));
        let a = path.join("a");
        let b = path.join("b");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let project = repo.create("Logs scope").unwrap();
        let project = repo.add_root(&project.id(), "A", &a).unwrap();
        let project = repo.add_root(&project.id(), "B", &b).unwrap();
        let mut state = Presentation::new(Localization::russian());
        state.workspace = Workspace::for_project(&project);
        for root in project.roots() {
            let tree = project.scan_root(&root.id()).unwrap();
            state.workspace.append_root(root, Ok(Some(&tree)), false);
        }
        assert_eq!(
            state.dispatch(Action::TogglePanel(PanelId::Logs)),
            Effect::Changed
        );
        state.sync_logs();
        let request_a = state.take_log_request().unwrap();
        let scope_a = match &request_a.operation {
            LogOperation::List(scope) => scope,
            _ => panic!("list"),
        };
        assert_eq!(scope_a.binding.id(), project.roots()[0].id());
        // A root replacement may arrive as a normal worker completion in the
        // same tick as the old list. complete_log itself syncs before accepting.
        state.workspace.select_root(project.roots()[1].id());
        let entry = LogEntry {
            relative: "logs/old.log".into(),
            name: "old.log".into(),
            archive: false,
            modified: SystemTime::UNIX_EPOCH,
            size: 1,
            date: None,
            sequence: None,
        };
        assert!(!state.complete_log(
            request_a.serial,
            LogResult::List(LogListing {
                rows: vec![entry.clone()],
                missing: false,
                limited: false
            })
        ));
        assert!(request_a.cancel.load(Ordering::Relaxed));
        let request_b = state.take_log_request().unwrap();
        assert_ne!(request_a.serial, request_b.serial);
        assert!(state.complete_log(
            request_b.serial,
            LogResult::List(LogListing {
                rows: vec![entry],
                missing: false,
                limited: false
            })
        ));
        let generation = state.logs.model(true).generation;
        assert_eq!(
            state.dispatch(Action::OpenLog(generation, 0)),
            Effect::Changed
        );
        assert!(state.log_active());
        assert!(state.editor_input_target().is_none());
        let open = state.take_log_request().unwrap();
        assert_eq!(state.dispatch(Action::CloseFocusedContent), Effect::Changed);
        assert!(!state.log_active());
        assert!(open.cancel.load(Ordering::Relaxed));
        assert!(!state.complete_log(open.serial, LogResult::Failed(LogError::Invalid)));
    }
}
