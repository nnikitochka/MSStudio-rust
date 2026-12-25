//! Черновики автосохранения хранятся отдельно от серверов и session.json.

use std::path::PathBuf;

use super::{Project, ProjectError, ProjectFileId};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryDraft {
    /// Точные исходные байты, на которых основаны изменения.
    pub baseline: String,
    /// Текущий текст с исходной кодировкой/переводами строк.
    pub text: String,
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

#[cfg(not(target_os = "linux"))]
impl RecoveryRepository {
    pub fn list(&self, _: &Project) -> Result<Vec<ProjectFileId>, ProjectError> {
        Ok(Vec::new())
    }

    pub(super) fn has_draft_at_path(
        &self,
        _: &Project,
        _: &ProjectFileId,
        _: super::trash::PhysicalFile,
    ) -> Result<bool, ProjectError> {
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
