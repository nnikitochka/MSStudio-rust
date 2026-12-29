//! История подтверждённых ошибок IDE за текущий запуск. Только данные для UI.
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use crate::domain::projects::ProjectError;

use super::{Effect, PanelId, Presentation};
use crate::localization::Key;

const CAPACITY: usize = 128;
const COALESCE: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum NotificationSeverity {
    Info,
    #[allow(dead_code)]
    Warning,
    Error,
}

impl NotificationSeverity {
    pub fn label(self) -> Key {
        match self {
            Self::Info => Key::NotificationsInfo,
            Self::Warning => Key::NotificationsWarning,
            Self::Error => Key::NotificationsError,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NotificationSource {
    Projects,
    Files,
    Autosave,
    Session,
    Terminal,
    Worker,
    Extensions,
}

impl NotificationSource {
    pub fn label(self) -> Key {
        match self {
            Self::Projects => Key::NotificationsProjects,
            Self::Files => Key::NotificationsFiles,
            Self::Autosave => Key::NotificationsAutosave,
            Self::Session => Key::NotificationsSession,
            Self::Terminal => Key::NotificationsTerminal,
            Self::Worker => Key::NotificationsWorker,
            Self::Extensions => Key::NotificationsExtensions,
        }
    }
}

#[derive(Clone)]
pub struct Notification {
    pub id: u64,
    pub source: NotificationSource,
    pub severity: NotificationSeverity,
    pub detail: Key,
    pub timestamp: Arc<str>,
    pub count: u32,
    pub unread: bool,
    updated: Instant,
}

pub struct NotificationsModel {
    // Снимок для текущего кадра, без копирования истории и строк.
    entries: Option<Arc<VecDeque<Notification>>>,
    pub unread: Option<NotificationSeverity>,
    pub active: bool,
}

impl NotificationsModel {
    pub fn entries(&self) -> impl DoubleEndedIterator<Item = &Notification> {
        self.entries.iter().flat_map(|entries| entries.iter())
    }

    pub fn is_empty(&self) -> bool {
        self.entries
            .as_ref()
            .is_none_or(|entries| entries.is_empty())
    }
}

#[derive(Default)]
pub(super) struct Notifications {
    entries: Option<Arc<VecDeque<Notification>>>,
    unread: Option<NotificationSeverity>,
    last_id: u64,
}

impl Notifications {
    pub(super) fn model(&self, active: bool) -> NotificationsModel {
        NotificationsModel {
            entries: self.entries.clone(),
            unread: self.unread,
            active,
        }
    }

    pub(super) fn unread(&self) -> Option<NotificationSeverity> {
        self.unread
    }

    fn push(
        &mut self,
        source: NotificationSource,
        severity: NotificationSeverity,
        detail: Key,
        wall: SystemTime,
        now: Instant,
    ) {
        let entries = Arc::make_mut(self.entries.get_or_insert_default());
        let timestamp = timestamp(wall).into();
        if let Some(last) = entries.back_mut()
            && last.source == source
            && last.severity == severity
            && last.detail == detail
            && now.saturating_duration_since(last.updated) <= COALESCE
        {
            last.updated = now;
            last.timestamp = timestamp;
            last.count = last.count.saturating_add(1);
            last.unread = true;
        } else {
            if entries.len() == CAPACITY {
                entries.pop_front();
            }
            self.last_id = self.last_id.wrapping_add(1);
            entries.push_back(Notification {
                id: self.last_id,
                source,
                severity,
                detail,
                timestamp,
                count: 1,
                unread: true,
                updated: now,
            });
        }
        self.update_unread();
    }

    fn update_unread(&mut self) {
        self.unread = self
            .entries
            .iter()
            .flat_map(|entries| entries.iter())
            .filter(|entry| entry.unread)
            .map(|entry| entry.severity)
            .max();
    }

    fn mark_read(&mut self, id: u64) -> bool {
        let Some(entries) = &mut self.entries else {
            return false;
        };
        let Some(index) = entries
            .iter()
            .position(|entry| entry.id == id && entry.unread)
        else {
            return false;
        };
        Arc::make_mut(entries)[index].unread = false;
        self.update_unread();
        true
    }

    pub(super) fn mark_all_read(&mut self) -> bool {
        if self.unread.take().is_none() {
            return false;
        }
        if let Some(entries) = &mut self.entries {
            for entry in Arc::make_mut(entries) {
                entry.unread = false;
            }
        }
        true
    }

    fn dismiss(&mut self, id: u64) -> bool {
        let Some(entries) = &mut self.entries else {
            return false;
        };
        let Some(index) = entries.iter().position(|entry| entry.id == id) else {
            return false;
        };
        Arc::make_mut(entries).remove(index);
        if entries.is_empty() {
            self.entries = None;
        }
        self.update_unread();
        true
    }

    fn clear(&mut self) -> bool {
        self.unread = None;
        self.entries.take().is_some()
    }
}

/// Часы записываются при поступлении события, не обновляются таймером.
fn timestamp(wall: SystemTime) -> String {
    let seconds = wall
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Ok(seconds) = libc::time_t::try_from(seconds) {
        let mut time = std::mem::MaybeUninit::<libc::tm>::uninit();
        // SAFETY: вход и отдельный выход имеют нужный тип и живут до возврата.
        if !unsafe { libc::localtime_r(&seconds, time.as_mut_ptr()) }.is_null() {
            // SAFETY: ненулевой ответ localtime_r означает заполненный tm.
            let local = unsafe { time.assume_init() };
            return format!(
                "{:02}.{:02}.{:04} {:02}:{:02}:{:02}",
                local.tm_mday,
                local.tm_mon + 1,
                i64::from(local.tm_year) + 1900,
                local.tm_hour,
                local.tm_min,
                local.tm_sec,
            );
        }
    }
    format!(
        "{:02}:{:02}:{:02} UTC",
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// Отказы ввода, формата, пользовательская отмена и обычные защитные
/// ограничения не являются операционными ошибками IDE.
fn is_project_failure(error: ProjectError) -> bool {
    matches!(
        error,
        ProjectError::Io(_)
            | ProjectError::StorageUnavailable
            | ProjectError::InvalidMetadata
            | ProjectError::MetadataTooLarge
            | ProjectError::IdExhausted
            | ProjectError::ProjectNotFound
            | ProjectError::RootNotFound
            | ProjectError::RootUnavailable(_)
            | ProjectError::RecoveryConflict
            | ProjectError::RecoveryLimit
            | ProjectError::ImportRollbackFailed
            | ProjectError::DeleteDraftUnverifiable
            | ProjectError::DeleteTrashUnavailable
            | ProjectError::MoveDraftUnverifiable
            | ProjectError::MoveUnavailable
            | ProjectError::CopyDraftUnverifiable
            | ProjectError::CopyUnavailable
            | ProjectError::UndoDraftUnverifiable
            | ProjectError::UndoUnavailable
            | ProjectError::NameUnverifiable
            | ProjectError::NameUnavailable
    )
}

impl Presentation {
    /// Шлюз намеренно принимает только безопасные локализационные ключи.
    pub fn notify_error(&mut self, source: NotificationSource, detail: Key) {
        self.notifications.push(
            source,
            NotificationSeverity::Error,
            detail,
            SystemTime::now(),
            Instant::now(),
        );
    }

    pub(super) fn notify_warning(&mut self, source: NotificationSource, detail: Key) {
        self.notifications.push(
            source,
            NotificationSeverity::Warning,
            detail,
            SystemTime::now(),
            Instant::now(),
        );
    }

    pub(super) fn notify_info(&mut self, source: NotificationSource, detail: Key) {
        self.notifications.push(
            source,
            NotificationSeverity::Info,
            detail,
            SystemTime::now(),
            Instant::now(),
        );
    }

    pub(super) fn notify_project_failure(
        &mut self,
        source: NotificationSource,
        error: ProjectError,
    ) {
        if is_project_failure(error) {
            self.notify_error(source, super::projects::error_key(error));
        }
    }

    pub(super) fn notification_action(&mut self, action: NotificationAction) -> Effect {
        if !self.panel_visible(PanelId::Notifications) {
            return Effect::None;
        }
        let changed = match action {
            NotificationAction::Read(id) => self.notifications.mark_read(id),
            NotificationAction::ReadAll => self.notifications.mark_all_read(),
            NotificationAction::Dismiss(id) => self.notifications.dismiss(id),
            NotificationAction::Clear => self.notifications.clear(),
            NotificationAction::Copy(id) => {
                let Some(entry) = self
                    .notifications
                    .entries
                    .as_ref()
                    .and_then(|entries| entries.iter().find(|entry| entry.id == id))
                else {
                    return Effect::None;
                };
                return Effect::Clipboard(format!(
                    "{} — {}\n{}\n{}",
                    self.localization.text(entry.severity.label()),
                    self.localization.text(entry.source.label()),
                    self.localization.text(entry.detail),
                    entry.timestamp,
                ));
            }
        };
        if changed {
            Effect::Changed
        } else {
            Effect::None
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum NotificationAction {
    Read(u64),
    ReadAll,
    Dismiss(u64),
    Clear,
    Copy(u64),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::{Action, FocusTarget};

    #[test]
    fn bounded_history_coalesces_only_adjacent_equal_errors_in_window() {
        let mut notifications = Notifications::default();
        let now = Instant::now();
        let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(30);
        let source = NotificationSource::Files;
        let detail = Key::ProjectIoError;
        let severity = NotificationSeverity::Error;
        notifications.push(source, severity, detail, wall, now);
        let first = notifications.model(false).entries().next().unwrap().id;
        assert!(notifications.mark_all_read());
        notifications.push(source, severity, detail, wall, now + COALESCE);
        let view = notifications.model(false);
        let entry = view.entries().next().unwrap();
        assert_eq!((entry.id, entry.count, entry.unread), (first, 2, true));
        notifications.push(source, severity, detail, wall, now + COALESCE * 3);
        assert_eq!(view.entries().count(), 1, "снимок не изменён");
        for i in 1..=CAPACITY {
            notifications.push(
                source,
                severity,
                detail,
                wall,
                now + COALESCE * (3 * i as u32 + 3),
            );
        }
        let view = notifications.model(false);
        assert_eq!(view.entries().count(), CAPACITY);
        assert!(view.entries().all(|entry| entry.id != first));
    }

    #[test]
    fn accepted_error_completion_is_reported_once_and_expected_refusal_is_not() {
        use super::super::ProjectCompletion;
        use std::io::ErrorKind;

        let mut state = Presentation::default();
        state.complete_project(ProjectCompletion::Listed(Err(ProjectError::Io(
            ErrorKind::PermissionDenied,
        ))));
        assert!(
            state.notifications.model(false).is_empty(),
            "нет текущей операции"
        );
        state.dispatch(Action::ManageProjects);
        state.complete_project(ProjectCompletion::Listed(Err(ProjectError::Io(
            ErrorKind::PermissionDenied,
        ))));
        state.complete_project(ProjectCompletion::Listed(Err(ProjectError::Io(
            ErrorKind::PermissionDenied,
        ))));
        let view = state.notifications.model(false);
        let entry = view.entries().next().unwrap();
        assert_eq!(view.entries().count(), 1);
        assert_eq!(
            entry.count, 1,
            "второй результат уже не относится к операции"
        );
        assert!(entry.detail == Key::ProjectPermissionError);

        let mut state = Presentation::default();
        state.dispatch(Action::ManageProjects);
        state.complete_project(ProjectCompletion::Listed(Err(ProjectError::InvalidName)));
        state.session_notice(Key::SessionLimited);
        assert!(state.notifications.model(false).is_empty());
        state.dispatch_project(super::super::ProjectAction::Close);
        assert!(matches!(
            state.dispatch(Action::ManageProjects),
            Effect::Project(_)
        ));
        state.complete_project(ProjectCompletion::Failed);
        let view = state.notifications.model(false);
        let entry = view.entries().next().unwrap();
        assert_eq!(view.entries().count(), 1);
        assert_eq!(entry.source, NotificationSource::Worker);
    }

    #[test]
    fn notification_panel_actions_require_visibility_and_hide_marks_read() {
        let mut state = Presentation::default();
        state.notify_error(NotificationSource::Session, Key::SessionLoadError);
        assert_eq!(
            state.model().rails.notification_unread,
            Some(NotificationSeverity::Error)
        );
        assert_eq!(
            state.dispatch(Action::Notification(NotificationAction::Clear)),
            Effect::None
        );
        state.dispatch(Action::TogglePanel(PanelId::Logs));
        state.dispatch(Action::TogglePanel(PanelId::Notifications));
        let model = state.model();
        assert!(model.logs.is_none());
        assert_eq!(model.focus, FocusTarget::Panel(PanelId::Notifications));
        let id = model.notifications.unwrap().entries().next().unwrap().id;
        let Effect::Clipboard(text) =
            state.dispatch(Action::Notification(NotificationAction::Copy(id)))
        else {
            panic!("ожидалось копирование уведомления");
        };
        assert!(text.contains(state.localization.text(Key::SessionLoadError)));
        assert_eq!(
            state.dispatch(Action::Notification(NotificationAction::Read(id))),
            Effect::Changed
        );
        assert_eq!(state.model().rails.notification_unread, None);
        state.notify_error(NotificationSource::Session, Key::SessionSaveError);
        assert!(state.model().rails.notification_unread.is_some());
        state.dispatch(Action::TogglePanel(PanelId::Logs));
        assert_eq!(state.model().rails.notification_unread, None);
        state.dispatch(Action::ActivatePanel(PanelId::Notifications));
        assert_eq!(
            state.dispatch(Action::Notification(NotificationAction::Dismiss(id))),
            Effect::Changed
        );
        assert_eq!(state.model().notifications.unwrap().entries().count(), 1);
        assert_eq!(
            state.dispatch(Action::Notification(NotificationAction::Clear)),
            Effect::Changed
        );
        assert!(state.model().notifications.unwrap().is_empty());
    }
}
