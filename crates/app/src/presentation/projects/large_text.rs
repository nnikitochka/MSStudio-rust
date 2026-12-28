//! Typed consent and navigation for ordinary large text tabs.
use std::sync::Arc;

use crate::domain::projects::{LargeText, LargeTextPage, LargeWindowPosition, ProjectError};

use crate::{
    presentation::{
        Action, Effect, FocusTarget, NotificationSource, Presentation, ProjectOperation,
    },
    workspace::FileId,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LargePageAction {
    Resume,
    Reload,
    Full,
    Seek {
        generation: u64,
        byte: u64,
        passive: bool,
    },
    Shift {
        generation: u64,
        window_start: u64,
        window_len: u16,
        anchor: u16,
        keep_start: u16,
        keep_end: u16,
        forward: bool,
    },
    Remember {
        generation: u64,
        window_start: u64,
        window_len: u16,
        anchor: u16,
    },
}

/// A one-shot passive worker read, with exact owner and latest serial.
/// No global modal/busy state; a newer intent replaces the pending one.
#[derive(Clone, Debug)]
pub struct LargeReadRequest {
    pub id: FileId,
    pub epoch: u64,
    pub generation: u64,
    pub serial: u64,
    pub handle: Arc<LargeText>,
    pub position: LargeWindowPosition,
}

pub(in crate::presentation) struct LargeConfirmation {
    pub id: FileId,
    pub epoch: u64,
    pub serial: u64,
    pub full_limit: Option<usize>,
    pub handle: Arc<LargeText>,
}

pub struct LargeDialogModel {
    pub serial: u64,
    pub path: String,
    pub size: u64,
    pub full_limit: Option<usize>,
    pub confirm: Action,
    pub cancel: Action,
}

impl Presentation {
    pub fn large_dialog_model(&self) -> Option<LargeDialogModel> {
        let pending = self.projects.large_confirmation.as_ref()?;
        Some(LargeDialogModel {
            serial: pending.serial,
            path: pending
                .handle
                .source()
                .relative_path()
                .to_string_lossy()
                .into_owned(),
            size: pending.handle.size(),
            full_limit: pending.full_limit,
            confirm: Action::ResolveLargeFile(pending.id, pending.serial, true),
            cancel: Action::ResolveLargeFile(pending.id, pending.serial, false),
        })
    }

    pub(in crate::presentation) fn resolve_large_file(
        &mut self,
        id: FileId,
        serial: u64,
        confirm: bool,
    ) -> Effect {
        if self
            .projects
            .large_confirmation
            .as_ref()
            .is_none_or(|pending| pending.id != id || pending.serial != serial)
        {
            return Effect::None;
        }
        let Some(pending) = self.projects.large_confirmation.take() else {
            return Effect::None;
        };
        if pending.id != id
            || pending.epoch != self.workspace.epoch()
            || self.workspace.active_file() != Some(id)
            || !self
                .workspace
                .large_text(id)
                .is_some_and(|tab| tab.handle == pending.handle)
        {
            return Effect::Changed;
        }
        if !confirm {
            if pending.full_limit.is_none() {
                self.workspace.close(id);
                self.session_changed();
            }
            return Effect::Changed;
        }
        if let Some(limit) = pending.full_limit {
            if self.project_busy()
                || self
                    .workspace
                    .full_edit_capacity(id, pending.handle.size() as usize)
                    .is_none_or(|current| current < limit)
                || !self.workspace.reserve_full_editor(id, limit)
            {
                if let Some(tab) = self.workspace.large_text_mut(id) {
                    tab.full_error = Some(crate::domain::projects::ProjectError::FileTooLarge);
                }
                return Effect::Changed;
            }
            if let Some(tab) = self.workspace.large_text_mut(id) {
                tab.loading = true;
                tab.full_error = None;
            }
            return self.projects.request(ProjectOperation::ReadFullFile {
                id,
                handle: pending.handle,
                limit,
            });
        }
        if let Some(tab) = self.workspace.large_text_mut(id) {
            tab.approved = true;
        }
        self.request_large_page(id, LargePageAction::Resume)
    }

    pub(in crate::presentation) fn request_large_page(
        &mut self,
        id: FileId,
        action: LargePageAction,
    ) -> Effect {
        if self.project_busy()
            || self.project_is_modal()
            || self.virtual_editor_active()
            || self.workspace.active_file() != Some(id)
        {
            return Effect::None;
        }
        if action == LargePageAction::Full && !crate::domain::projects::FULL_EDIT_SUPPORTED {
            if let Some(tab) = self.workspace.large_text_mut(id) {
                tab.full_error = Some(ProjectError::SaveUnsupported);
                return Effect::Changed;
            }
            return Effect::None;
        }
        let full_limit = if action == LargePageAction::Full {
            self.workspace
                .large_text(id)
                .and_then(|tab| usize::try_from(tab.handle.size()).ok())
                .and_then(|size| self.workspace.full_edit_capacity(id, size))
        } else {
            None
        };
        let epoch = self.workspace.epoch();
        let Some(tab) = self.workspace.large_text_mut(id) else {
            return Effect::None;
        };
        if action == LargePageAction::Reload {
            tab.serial = None;
            tab.pending = None;
            tab.seek_pending = false;
            tab.loading = false;
            return self.request_file(id);
        }
        if tab.error.is_some() {
            return Effect::None;
        }
        if action == LargePageAction::Full {
            if tab.loading {
                return Effect::None;
            }
            let Some(limit) = full_limit else {
                tab.full_error = Some(ProjectError::FileTooLarge);
                return Effect::Changed;
            };
            self.projects.large_serial = self.projects.large_serial.wrapping_add(1);
            self.projects.large_confirmation = Some(LargeConfirmation {
                id,
                epoch,
                serial: self.projects.large_serial,
                full_limit: Some(limit),
                handle: tab.handle.clone(),
            });
            return Effect::Changed;
        }
        if !tab.approved && tab.handle.needs_confirmation() {
            // Only explicit open/resume can authorize a restored tab. A
            // stale scrollbar action must not open another generation.
            if action != LargePageAction::Resume {
                return Effect::None;
            }
            self.projects.large_serial = self.projects.large_serial.wrapping_add(1);
            self.projects.large_confirmation = Some(LargeConfirmation {
                id,
                epoch,
                serial: self.projects.large_serial,
                full_limit: None,
                handle: tab.handle.clone(),
            });
            return Effect::Changed;
        }
        let total = tab.handle.size();
        let current = |generation, start, len| {
            tab.generation == generation
                && tab.page.as_ref().is_some_and(|page| {
                    page.offset == start && page.end - page.offset == u64::from(len)
                })
        };
        let position = match action {
            LargePageAction::Resume if !tab.loading && tab.page.is_none() => {
                LargeWindowPosition::Seek(tab.offset.min(total))
            }
            LargePageAction::Seek {
                generation, byte, ..
            } if generation == tab.generation && byte <= total && tab.page.is_some() => {
                LargeWindowPosition::Seek(byte)
            }
            LargePageAction::Shift {
                generation,
                window_start,
                window_len,
                anchor,
                keep_start,
                keep_end,
                forward,
            } if !tab.loading
                && current(generation, window_start, window_len)
                && keep_start <= anchor
                && anchor <= keep_end
                && keep_end <= window_len
                && usize::from(keep_end - keep_start)
                    <= crate::domain::projects::LARGE_WINDOW_KEEP_BYTES
                && (if forward {
                    keep_end == window_len && window_start + u64::from(window_len) < total
                } else {
                    keep_start == 0 && window_start > 0
                }) =>
            {
                let (a, b) = (usize::from(keep_start), usize::from(keep_end));
                let page = tab.page.as_ref().expect("checked window");
                let Some(keep) = page.text.get(a..b) else {
                    return Effect::None;
                };
                if !page.text.is_char_boundary(usize::from(anchor))
                    || keep.bytes().filter(|&b| b == b'\n').count()
                        > crate::domain::projects::LARGE_WINDOW_KEEP_LINES
                {
                    return Effect::None;
                }
                LargeWindowPosition::Shift {
                    anchor: window_start + u64::from(anchor),
                    keep_start: window_start + u64::from(keep_start),
                    keep_end: window_start + u64::from(keep_end),
                    forward,
                }
            }
            LargePageAction::Remember {
                generation,
                window_start,
                window_len,
                anchor,
            } if current(generation, window_start, window_len) && anchor <= window_len => {
                // A passive prefetch may complete after more wheel input.
                // Keep the latest actual visible source position, but do
                // not overwrite an exact explicit seek still in flight.
                if !tab.seek_pending
                    && tab
                        .page
                        .as_ref()
                        .is_some_and(|page| page.text.is_char_boundary(usize::from(anchor)))
                {
                    tab.offset = window_start + u64::from(anchor);
                }
                return Effect::None;
            }
            _ => return Effect::None,
        };
        tab.approved = true;
        tab.loading = true;
        tab.seek_pending = matches!(position, LargeWindowPosition::Seek(_));
        self.projects.large_serial = self.projects.large_serial.wrapping_add(1);
        tab.serial = Some(self.projects.large_serial);
        tab.pending = Some(position);
        if matches!(
            action,
            LargePageAction::Resume | LargePageAction::Seek { passive: false, .. }
        ) {
            self.focus = FocusTarget::Editor;
        }
        Effect::Changed
    }

    pub fn take_large_read_request(&mut self) -> Option<LargeReadRequest> {
        if self.project_busy() || self.project_is_modal() || self.virtual_editor_active() {
            return None;
        }
        let epoch = self.workspace.epoch();
        let id = self.workspace.active_file()?;
        let tab = self.workspace.large_text_mut(id)?;
        let serial = tab.serial?;
        let position = tab.pending.take()?;
        Some(LargeReadRequest {
            id,
            epoch,
            generation: tab.generation,
            serial,
            handle: tab.handle.clone(),
            position,
        })
    }

    pub fn complete_large_read(
        &mut self,
        request: LargeReadRequest,
        result: Result<LargeTextPage, ProjectError>,
    ) -> bool {
        if self.virtual_editor_active()
            || self.workspace.epoch() != request.epoch
            || self.workspace.active_file() != Some(request.id)
            || self.workspace.project_id() != Some(request.handle.project())
        {
            return false;
        }
        let Some(tab) = self.workspace.large_text_mut(request.id).filter(|tab| {
            tab.generation == request.generation
                && tab.serial == Some(request.serial)
                && tab.loading
                && tab.handle == request.handle
        }) else {
            return false;
        };
        tab.loading = false;
        tab.serial = None;
        tab.seek_pending = false;
        match result {
            Ok(page) => {
                if !page.seek && !(page.offset..=page.end).contains(&tab.offset) {
                    // The user reversed direction while a passive read was
                    // pending. Keep the actual old viewport and request
                    // its new side only if it is still needed.
                    return true;
                }
                if page.seek {
                    tab.offset = page.anchor;
                }
                tab.page = Some(page);
            }
            Err(error) => {
                tab.error = Some(error);
                tab.approved = false;
                tab.page = None;
                self.workspace
                    .apply_file_root_failure(request.id, error.into());
                self.notify_project_failure(NotificationSource::Files, error);
            }
        }
        true
    }

    pub(in crate::presentation) fn open_economic_file(&mut self, id: FileId) -> Effect {
        if self.project_busy()
            || self.project_is_modal()
            || self.virtual_editor_active()
            || self.workspace.active_file() != Some(id)
            || !self.workspace.editor_full_mode(id)
            || !self.workspace.can_refresh_from_disk(id)
        {
            return Effect::None;
        }
        self.request_file(id)
    }

    /// Автоматически перечитываем лишь одно уже разрешённое окно при
    /// возвращении к вкладке в текущем сеансе. После рестарта — явное открытие.
    pub fn request_active_large_text(&mut self) -> Effect {
        if self.virtual_editor_active() {
            self.workspace.release_active_large_text();
            return Effect::None;
        }
        let Some(id) = self.workspace.active_file() else {
            return Effect::None;
        };
        if self.workspace.large_text(id).is_some_and(|tab| {
            tab.approved && !tab.loading && tab.page.is_none() && tab.error.is_none()
        }) {
            self.request_large_page(id, LargePageAction::Resume)
        } else {
            Effect::None
        }
    }
}
