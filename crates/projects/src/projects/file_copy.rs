//! Один файл во внутреннем буфере проекта. Подтверждённая привязка
//! и inode живут до следующего Copy; Paste никогда не заменяет запись.
use std::path::PathBuf;

use super::{
    Project, ProjectError, ProjectFileId, ProjectId, ProjectRepository, RecoveryRepository,
    RootBinding,
};

#[cfg(target_os = "linux")]
#[path = "file_copy/linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "file_copy/windows.rs"]
mod platform;
#[cfg(any(target_os = "linux", windows))]
use super::file_entry::{FileStamp, platform::FolderStamp};
#[cfg(not(any(target_os = "linux", windows)))]
#[derive(Debug, PartialEq, Eq)]
struct FileStamp;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CopyRequest {
    pub expected: Project,
    pub binding: RootBinding,
    pub source: ProjectFileId,
    pub protected: Vec<ProjectFileId>,
}
#[derive(Debug, Eq, PartialEq)]
pub struct PreparedCopy {
    request: CopyRequest,
    stamp: FileStamp,
}
impl PreparedCopy {
    pub fn request(&self) -> &CopyRequest {
        &self.request
    }
    pub fn project(&self) -> ProjectId {
        self.request.expected.id()
    }
    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn into_stamp(self) -> FileStamp {
        self.stamp
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PasteRequest {
    pub expected: Project,
    pub binding: RootBinding,
    pub folder: Option<PathBuf>,
    pub protected: Vec<ProjectFileId>,
    pub alias_candidates: Vec<ProjectFileId>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct CopiedFile {
    pub destination: ProjectFileId,
    pub aliases: Vec<ProjectFileId>,
}

pub struct FileCopy<'a> {
    projects: &'a ProjectRepository,
    recovery: &'a RecoveryRepository,
}
impl<'a> FileCopy<'a> {
    pub fn new(projects: &'a ProjectRepository, recovery: &'a RecoveryRepository) -> Self {
        Self { projects, recovery }
    }
    pub fn prepare(&self, request: CopyRequest) -> Result<PreparedCopy, ProjectError> {
        #[cfg(any(target_os = "linux", windows))]
        {
            self.projects
                .with_project(&request.expected.id(), |project| {
                    self.prepare_locked(project, request)
                })
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (&self.projects, &self.recovery, request);
            Err(ProjectError::CopyUnavailable)
        }
    }
    pub fn paste(
        &self,
        source: &PreparedCopy,
        request: &PasteRequest,
    ) -> Result<CopiedFile, ProjectError> {
        self.paste_recorded(source, request).map(|(file, _)| file)
    }
    pub fn paste_recorded(
        &self,
        source: &PreparedCopy,
        request: &PasteRequest,
    ) -> Result<(CopiedFile, super::UndoReceipt), ProjectError> {
        #[cfg(any(target_os = "linux", windows))]
        {
            self.projects
                .with_project_exclusive(&source.project(), |project| {
                    self.paste_locked(project, &source.request, &source.stamp, request, None)
                })
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (source, request);
            Err(ProjectError::CopyUnavailable)
        }
    }
    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn prepare_locked(
        &self,
        project: &Project,
        request: CopyRequest,
    ) -> Result<PreparedCopy, ProjectError> {
        platform::prepare(self.recovery, project, request)
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn preflight_locked(
        &self,
        project: &Project,
        source: &CopyRequest,
        stamp: &FileStamp,
        request: &PasteRequest,
        target: Option<&FolderStamp>,
    ) -> Result<FolderStamp, ProjectError> {
        platform::preflight(self.recovery, project, source, stamp, request, target)
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn paste_locked(
        &self,
        project: &Project,
        source: &CopyRequest,
        source_stamp: &FileStamp,
        request: &PasteRequest,
        target: Option<&FolderStamp>,
    ) -> Result<(CopiedFile, super::UndoReceipt), ProjectError> {
        let (copied, stamp) = platform::paste(
            self.recovery,
            project,
            source,
            source_stamp,
            request,
            target,
        )?;
        let receipt = super::UndoReceipt::copied(
            request.expected.clone(),
            request.binding.clone(),
            copied.destination.clone(),
            stamp,
            copied.aliases.clone(),
        );
        Ok((copied, receipt))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
