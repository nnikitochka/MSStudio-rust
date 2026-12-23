//! Проект хранит ссылки на серверные директории, а не их копии.

use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::project_files::{FileKind, ProjectTree, safe_open};

mod edit;
#[cfg(all(test, target_os = "linux"))]
mod edit_tests;
mod recovery;
mod repository;
mod stored_path;
#[cfg(test)]
mod tests;

pub use recovery::{RecoveryDraft, RecoveryRepository};
pub use repository::ProjectRepository;

pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_ROOTS: usize = 16;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct ProjectId(u64);

impl ProjectId {
    pub(crate) fn valid(self) -> bool {
        self.0 != 0
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct ServerRootId(u64);

impl ServerRootId {
    pub(crate) fn valid(self) -> bool {
        self.0 != 0
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectFileId {
    root_id: ServerRootId,
    #[serde(with = "stored_path")]
    relative_path: PathBuf,
}

impl ProjectFileId {
    pub fn new(root_id: ServerRootId, relative_path: PathBuf) -> Self {
        Self {
            root_id,
            relative_path,
        }
    }

    pub fn root_id(&self) -> ServerRootId {
        self.root_id
    }

    pub fn relative_path(&self) -> &Path {
        &self.relative_path
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerRoot {
    id: ServerRootId,
    name: String,
    #[serde(with = "stored_path")]
    path: PathBuf,
}

impl ServerRoot {
    pub fn id(&self) -> ServerRootId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    id: ProjectId,
    name: String,
    roots: Vec<ServerRoot>,
}

impl Project {
    pub fn id(&self) -> ProjectId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn roots(&self) -> &[ServerRoot] {
        &self.roots
    }

    pub fn scan_root(&self, id: &ServerRootId) -> Result<ProjectTree, ProjectError> {
        let root = self.root(id)?;
        Ok(ProjectTree::scan_registered_root(root.path())?)
    }

    /// Открывает только поддерживаемый текстовый файл в зарегистрированной
    /// серверной папке. Текст остаётся неизменным, доступ только для чтения.
    pub fn read_text(&self, id: &ProjectFileId) -> Result<String, ProjectError> {
        self.read_text_metered(id).0
    }

    /// Возвращает также фактически прочитанные байты, даже при ошибке текста:
    /// вызывающий сможет ограничить весь объём чтения без обхода reader.
    pub fn read_text_metered(&self, id: &ProjectFileId) -> (Result<String, ProjectError>, usize) {
        let mut bytes = Vec::new();
        let read = (|| {
            let root = self.root(&id.root_id)?;
            let relative = id.relative_path();
            if !safe_open::valid_relative_path(relative) {
                return Err(ProjectError::InvalidFilePath);
            }
            if FileKind::from_path(relative) == FileKind::Other {
                return Err(ProjectError::UnsupportedFileType);
            }
            let file = safe_open::open_regular_file(root.path(), relative)?;
            if file.metadata()?.len() > MAX_FILE_BYTES {
                return Err(ProjectError::FileTooLarge);
            }
            // Размер мог измениться между проверкой и чтением.
            file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX_FILE_BYTES {
                return Err(ProjectError::FileTooLarge);
            }
            if bytes.contains(&0) {
                return Err(ProjectError::InvalidText);
            }
            Ok(())
        })();
        let consumed = bytes.len();
        (
            read.and_then(|()| String::from_utf8(bytes).map_err(|_| ProjectError::InvalidText)),
            consumed,
        )
    }

    fn root(&self, id: &ServerRootId) -> Result<&ServerRoot, ProjectError> {
        self.roots
            .iter()
            .find(|root| root.id == *id)
            .ok_or(ProjectError::RootNotFound)
    }
}

/// Коды ошибок для локализации в слое интерфейса. Здесь нет содержимого
/// конфигов, имён каталогов или сообщений ОС с приватными путями.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectError {
    Io(io::ErrorKind),
    StorageUnavailable,
    InvalidMetadata,
    MetadataTooLarge,
    InvalidName,
    DuplicateProjectName,
    DuplicateRootName,
    DuplicateRootPath,
    ProjectNotFound,
    RootNotFound,
    RootLimit,
    RootOverlapsStorage,
    InvalidRoot,
    InvalidFilePath,
    UnsupportedFileType,
    FileTooLarge,
    InvalidText,
    IdExhausted,
    SaveConflict,
    SaveUnsupported,
    RecoveryConflict,
    RecoveryLimit,
}

impl From<io::Error> for ProjectError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

impl fmt::Display for ProjectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for ProjectError {}
