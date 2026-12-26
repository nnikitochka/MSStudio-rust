//! Typed consent and navigation for ordinary large text tabs.
use std::sync::Arc;

use msstudio::projects::{LargePagePosition, LargeText};

use crate::{
    presentation::{Action, Effect, FocusTarget, Presentation, ProjectOperation},
    workspace::FileId,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum LargePageAction {
    Resume,
    First,
    Previous,
    Next,
    Last,
    Reload,
    Full,
    At(u64),
}

pub(in crate::presentation) struct LargeConfirmation {
    pub id: FileId,
    pub epoch: u64,
    pub serial: u64,
    pub full_limit: Option<usize>,
    pub handle: Arc<LargeText>,
}

pub(crate) struct LargeDialogModel {
    pub serial: u64,
    pub path: String,
    pub size: u64,
    pub full_limit: Option<usize>,
    pub confirm: Action,
    pub cancel: Action,
}

impl Presentation {
    pub(crate) fn large_dialog_model(&self) -> Option<LargeDialogModel> {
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
                    tab.full_error = Some(msstudio::projects::ProjectError::FileTooLarge);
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
            || self.logs.active()
            || self.workspace.active_file() != Some(id)
        {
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
        if tab.loading {
            return Effect::None;
        }
        if action == LargePageAction::Reload {
            return self.request_file(id);
        }
        if tab.error.is_some() {
            return Effect::None;
        }
        if action == LargePageAction::Full {
            let Some(limit) = full_limit else {
                tab.full_error = Some(msstudio::projects::ProjectError::FileTooLarge);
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
        let position = match action {
            LargePageAction::Resume => LargePagePosition::From(tab.offset),
            LargePageAction::First => LargePagePosition::From(0),
            LargePageAction::Previous => match tab.page.as_ref() {
                Some(page) if page.offset > 0 => LargePagePosition::Before(page.offset),
                _ => return Effect::None,
            },
            LargePageAction::Next => match tab.page.as_ref() {
                Some(page) if page.end < total => LargePagePosition::From(page.end),
                _ => return Effect::None,
            },
            LargePageAction::Last => LargePagePosition::Before(total),
            LargePageAction::At(offset) if offset < total => LargePagePosition::Around(offset),
            LargePageAction::At(_) => return Effect::None,
            LargePageAction::Reload | LargePageAction::Full => unreachable!(),
        };
        tab.approved = true;
        tab.loading = true;
        self.focus = FocusTarget::Editor;
        self.projects.request(ProjectOperation::ReadLargePage {
            id,
            handle: tab.handle.clone(),
            position,
        })
    }

    pub(in crate::presentation) fn open_economic_file(&mut self, id: FileId) -> Effect {
        if self.project_busy()
            || self.project_is_modal()
            || self.workspace.active_file() != Some(id)
            || !self.workspace.editor_full_mode(id)
            || !self.workspace.can_refresh_from_disk(id)
        {
            return Effect::None;
        }
        self.request_file(id)
    }

    /// Автоматически перечитываем лишь одну уже разрешённую страницу при
    /// возвращении к вкладке в текущем сеансе. После рестарта — явное открытие.
    pub(crate) fn request_active_large_text(&mut self) -> Effect {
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
