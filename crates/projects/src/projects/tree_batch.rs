//! Одна подтверждаемая группа файловых действий. Prepare удерживает inode,
//! commit сначала проверяет ВСЕ элементы, затем применяет по одному под
//! общей блокировкой каталога. Никакого скрытого разбиения или blind rollback.
use std::{path::PathBuf, sync::Arc};

use super::{
    EntryKind, MovedFile, PrefixChange, Project, ProjectError, ProjectFileId, ProjectRepository,
    RecoveryRepository, RootBinding, TrashRepository, UndoFailure, UndoOutcome, UndoReceipt,
    UndoRequest,
};

/// Предел именно одной операции, не модели выделения. При 64 элементах
/// одновременно удерживаются до двух source guards, трёх move guards и
/// нескольких receipt guards на элемент; ограниченная история освобождает их.
pub const MAX_BATCH_ENTRIES: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntryOperand {
    pub id: ProjectFileId,
    pub binding: RootBinding,
    pub kind: EntryKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectionRequest {
    pub expected: Project,
    pub sources: Vec<EntryOperand>,
    pub protected: Vec<ProjectFileId>,
    pub alias_candidates: Vec<ProjectFileId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TreeOperation {
    Copy,
    Move,
    Trash,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BatchTarget {
    Folder {
        binding: RootBinding,
        relative: Option<PathBuf>,
    },
    Trash,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatchItem {
    pub source: EntryOperand,
    pub destination: Option<ProjectFileId>,
}

#[cfg(any(target_os = "linux", windows))]
use super::file_entry::platform::{FileStamp, FolderStamp};
#[cfg(any(target_os = "linux", windows))]
use super::movement::MoveStamp;

#[derive(Debug, Eq, PartialEq)]
pub struct PreparedEntries {
    request: SelectionRequest,
    operation: TreeOperation,
    #[cfg(any(target_os = "linux", windows))]
    stamps: Vec<Arc<FileStamp>>,
}
impl PreparedEntries {
    pub fn request(&self) -> &SelectionRequest {
        &self.request
    }
    pub fn operation(&self) -> TreeOperation {
        self.operation
    }

    /// Частичный Cut сохраняет исходные доказательства оставшихся записей,
    /// а не подтверждает возможную подмену повторным открытием по имени.
    pub fn remaining(&self, completed: &[ProjectFileId]) -> Option<Self> {
        let keep = |operand: &EntryOperand| !completed.contains(&operand.id);
        let mut request = self.request.clone();
        request.sources.retain(keep);
        if request.sources.is_empty() {
            return None;
        }
        Some(Self {
            request,
            operation: self.operation,
            #[cfg(any(target_os = "linux", windows))]
            stamps: self
                .request
                .sources
                .iter()
                .zip(&self.stamps)
                .filter(|(operand, _)| keep(operand))
                .map(|(_, stamp)| Arc::clone(stamp))
                .collect(),
        })
    }
}

#[cfg(any(target_os = "linux", windows))]
#[derive(Debug, Eq, PartialEq)]
enum Proof {
    Copy {
        source: Arc<FileStamp>,
        target: Arc<FolderStamp>,
    },
    Move(MoveStamp),
    Trash(FileStamp),
}

#[derive(Debug, Eq, PartialEq)]
pub struct PreparedTreeBatch {
    expected: Arc<Project>,
    operation: TreeOperation,
    target: BatchTarget,
    items: Vec<BatchItem>,
    alias_candidates: Vec<ProjectFileId>,
    #[cfg(any(target_os = "linux", windows))]
    proofs: Vec<Proof>,
}
impl PreparedTreeBatch {
    pub fn operation(&self) -> TreeOperation {
        self.operation
    }
    pub fn target(&self) -> &BatchTarget {
        &self.target
    }
    pub fn items(&self) -> &[BatchItem] {
        &self.items
    }
}

#[derive(Debug)]
pub enum TreeChange {
    Copied {
        aliases: Vec<ProjectFileId>,
    },
    Moved(MovedFile),
    MovedDirectory {
        aliases: MovedFile,
        prefixes: Vec<PrefixChange>,
    },
    Removed(Vec<ProjectFileId>),
}

#[derive(Debug)]
pub struct BatchEntryOutcome {
    pub item: BatchItem,
    pub change: TreeChange,
    pub receipt: Option<UndoReceipt>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum BatchError {
    Refused(ProjectError),
    Uncertain { paths: Vec<PathBuf> },
}

#[derive(Debug, Eq, PartialEq)]
pub struct BatchFailure {
    pub item: BatchItem,
    pub error: BatchError,
}

#[derive(Debug, Default)]
pub struct BatchOutcome {
    pub completed: Vec<BatchEntryOutcome>,
    pub failure: Option<BatchFailure>,
}

#[derive(Debug)]
pub struct BatchUndoEntry {
    pub entry_kind: EntryKind,
    pub outcome: UndoOutcome,
}

#[derive(Debug, Eq, PartialEq)]
pub struct BatchUndoFailure {
    pub index: usize,
    pub error: UndoFailure,
}

#[derive(Debug, Default)]
pub struct BatchUndoOutcome {
    pub completed: Vec<BatchUndoEntry>,
    pub failure: Option<BatchUndoFailure>,
}

pub struct TreeBatch<'a> {
    projects: &'a ProjectRepository,
    recovery: &'a RecoveryRepository,
    trash: Option<&'a TrashRepository>,
}
impl<'a> TreeBatch<'a> {
    pub fn new(
        projects: &'a ProjectRepository,
        recovery: &'a RecoveryRepository,
        trash: &'a TrashRepository,
    ) -> Self {
        Self::with_optional_trash(projects, recovery, Some(trash))
    }

    pub fn with_optional_trash(
        projects: &'a ProjectRepository,
        recovery: &'a RecoveryRepository,
        trash: Option<&'a TrashRepository>,
    ) -> Self {
        Self {
            projects,
            recovery,
            trash,
        }
    }

    pub fn prepare_entries(
        &self,
        request: SelectionRequest,
        operation: TreeOperation,
    ) -> Result<PreparedEntries, ProjectError> {
        #[cfg(any(target_os = "linux", windows))]
        {
            self.prepare_entries_supported(request, operation)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (&self.projects, &self.recovery, &self.trash, request);
            Err(unavailable(operation))
        }
    }

    pub fn prepare_batch(
        &self,
        entries: &PreparedEntries,
        target: BatchTarget,
        protected: Vec<ProjectFileId>,
        alias_candidates: Vec<ProjectFileId>,
    ) -> Result<PreparedTreeBatch, ProjectError> {
        #[cfg(any(target_os = "linux", windows))]
        {
            self.prepare_batch_supported(entries, target, protected, alias_candidates)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (target, protected, alias_candidates);
            Err(unavailable(entries.operation))
        }
    }

    pub fn commit_batch(
        &self,
        prepared: PreparedTreeBatch,
        protected_now: Vec<ProjectFileId>,
    ) -> BatchOutcome {
        #[cfg(any(target_os = "linux", windows))]
        {
            self.commit_supported(prepared, protected_now)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = protected_now;
            BatchOutcome {
                completed: Vec::new(),
                failure: prepared.items.into_iter().next().map(|item| BatchFailure {
                    item,
                    error: BatchError::Refused(unavailable(prepared.operation)),
                }),
            }
        }
    }

    pub fn undo_batch(&self, receipts: &[UndoReceipt], request: &UndoRequest) -> BatchUndoOutcome {
        #[cfg(any(target_os = "linux", windows))]
        {
            self.undo_supported(receipts, request)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = request;
            BatchUndoOutcome {
                completed: Vec::new(),
                failure: receipts.len().checked_sub(1).map(|index| BatchUndoFailure {
                    index,
                    error: ProjectError::UndoUnavailable.into(),
                }),
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn unavailable(operation: TreeOperation) -> ProjectError {
    match operation {
        TreeOperation::Copy => ProjectError::CopyUnavailable,
        TreeOperation::Move => ProjectError::MoveUnavailable,
        TreeOperation::Trash => ProjectError::DeleteUnsupported,
    }
}

#[cfg(any(target_os = "linux", windows))]
mod implementation;

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests;
