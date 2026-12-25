//! Один файл во внутреннем буфере проекта. Подтверждённая привязка
//! и inode живут до следующего Copy; Paste никогда не заменяет запись.
use std::path::PathBuf;

use super::{
    Project, ProjectError, ProjectFileId, ProjectId, ProjectRepository, RecoveryRepository,
    RootBinding,
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use super::file_entry::FileStamp;
#[cfg(not(target_os = "linux"))]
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
        #[cfg(target_os = "linux")]
        {
            self.projects
                .with_project(&request.expected.id(), |project| {
                    linux::prepare(self.recovery, project, request)
                })
        }
        #[cfg(not(target_os = "linux"))]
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
        #[cfg(target_os = "linux")]
        {
            self.projects
                .with_project_exclusive(&source.project(), |project| {
                    let (copied, stamp) = linux::paste(self.recovery, project, source, request)?;
                    let receipt = super::UndoReceipt::copied(
                        request.expected.clone(),
                        request.binding.clone(),
                        copied.destination.clone(),
                        stamp,
                        copied.aliases.clone(),
                    );
                    Ok((copied, receipt))
                })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (source, request);
            Err(ProjectError::CopyUnavailable)
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
