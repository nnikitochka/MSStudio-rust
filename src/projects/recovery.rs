//! Черновики автосохранения хранятся отдельно от серверов и session.json.

use std::path::PathBuf;

use super::{Project, ProjectError, ProjectFileId};

/// Полное редактирование большого файла требует журнала v2 и записи больших
/// снимков. Обычный v1-редактор Windows от этой возможности не зависит.
pub const FULL_EDIT_SUPPORTED: bool = cfg!(target_os = "linux");

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryDraft {
    /// Точные исходные байты, на которых основаны изменения.
    pub baseline: String,
    /// Текущий текст с исходной кодировкой/переводами строк.
    pub text: String,
}

/// Валидированная привязка записи журнала без текста конфигурации.
pub(super) struct DraftLocation {
    pub project: super::ProjectId,
    pub file: ProjectFileId,
    pub root: PathBuf,
}

#[derive(Clone, Debug)]
pub struct RecoveryRepository {
    storage: PathBuf,
}

impl RecoveryRepository {
    pub fn new(storage: PathBuf) -> Self {
        Self { storage }
    }

    pub fn default_local() -> Result<Self, ProjectError> {
        let session = crate::session::SessionRepository::default_local()
            .map_err(|_| ProjectError::StorageUnavailable)?;
        Ok(Self::new(session.storage_path().join("recovery")))
    }

    pub fn storage_path(&self) -> &std::path::Path {
        &self.storage
    }
}

#[cfg(target_os = "linux")]
mod linux;

#[cfg(windows)]
mod windows;

#[cfg(not(any(target_os = "linux", windows)))]
impl RecoveryRepository {
    pub fn list(&self, _: &Project) -> Result<Vec<ProjectFileId>, ProjectError> {
        Ok(Vec::new())
    }

    pub(super) fn draft_locations(&self, _: &Project) -> Result<Vec<DraftLocation>, ProjectError> {
        Err(ProjectError::DeleteUnsupported)
    }

    pub fn recover(
        &self,
        _: &Project,
        _: &ProjectFileId,
        _: Option<&str>,
    ) -> Result<Option<RecoveryDraft>, ProjectError> {
        Ok(None)
    }

    pub fn record_draft(
        &self,
        _: &Project,
        _: &ProjectFileId,
        _: &str,
        _: &str,
        _: Option<&str>,
    ) -> Result<(), ProjectError> {
        Err(ProjectError::SaveUnsupported)
    }

    pub fn draft_lengths(
        &self,
        _: &Project,
        _: &ProjectFileId,
    ) -> Result<Option<(usize, usize)>, ProjectError> {
        Ok(None)
    }

    pub fn check_full_edit_capacity(
        &self,
        _: &Project,
        _: &ProjectFileId,
        _: usize,
        _: usize,
    ) -> Result<(), ProjectError> {
        Err(ProjectError::SaveUnsupported)
    }

    pub fn commit_draft(
        &self,
        _: &Project,
        _: &ProjectFileId,
        _: &str,
        _: &str,
    ) -> Result<(), ProjectError> {
        Err(ProjectError::SaveUnsupported)
    }
}
