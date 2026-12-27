//! Общий пакетный сценарий поверх существующих доказательств отдельных
//! операций. Физические действия остаются в FileMovement/Deletion/Copy/Undo.
use super::*;
use crate::projects::{
    CopyRequest, DeleteFailure, DeleteRequest, FileCopy, FileDeletion, FileMovement, FileUndo,
    MAX_DELETE_ALIAS_CANDIDATES, MoveFailure, MoveRequest, PasteRequest,
    file_entry::{platform::Source, same_name},
    is_build_cache_name,
};

fn invalid(operation: TreeOperation) -> ProjectError {
    match operation {
        TreeOperation::Copy => ProjectError::CopyInvalid,
        TreeOperation::Move => ProjectError::MoveInvalid,
        TreeOperation::Trash => ProjectError::DeleteInvalidFile,
    }
}
fn changed(operation: TreeOperation) -> ProjectError {
    match operation {
        TreeOperation::Copy => ProjectError::CopyChanged,
        TreeOperation::Move => ProjectError::MoveChanged,
        TreeOperation::Trash => ProjectError::DeleteChanged,
    }
}
fn check_limits(
    sources: usize,
    protected: &[ProjectFileId],
    aliases: &[ProjectFileId],
    operation: TreeOperation,
) -> Result<(), ProjectError> {
    if sources == 0 {
        return Err(invalid(operation));
    }
    if sources > MAX_BATCH_ENTRIES {
        return Err(ProjectError::BatchLimit);
    }
    if protected.len() > MAX_DELETE_ALIAS_CANDIDATES || aliases.len() > MAX_DELETE_ALIAS_CANDIDATES
    {
        return Err(ProjectError::DeleteAliasLimit);
    }
    Ok(())
}
fn absolute(project: &Project, file: &ProjectFileId) -> Result<PathBuf, ProjectError> {
    Ok(project.edit_root(file)?.join(file.relative_path()))
}
fn guarded_path(
    project: &Project,
    item: &EntryOperand,
    operation: TreeOperation,
) -> Result<PathBuf, ProjectError> {
    project.check_binding(&item.binding)?;
    if item.binding.id() != item.id.root_id() {
        return Err(invalid(operation));
    }
    project.check_root(&item.binding.id())?;
    let path = absolute(project, &item.id)?;
    if path
        .components()
        .any(|part| is_build_cache_name(part.as_os_str()))
    {
        return Err(invalid(operation));
    }
    Ok(path)
}
fn copy_request(
    project: &Project,
    source: &EntryOperand,
    protected: &[ProjectFileId],
) -> CopyRequest {
    CopyRequest {
        expected: project.clone(),
        binding: source.binding.clone(),
        source: source.id.clone(),
        protected: protected.to_vec(),
    }
}
fn move_request(
    project: &Project,
    item: &BatchItem,
    protected: &[ProjectFileId],
    aliases: &[ProjectFileId],
) -> Result<MoveRequest, ProjectError> {
    Ok(MoveRequest {
        expected: project.clone(),
        binding: item.source.binding.clone(),
        source: item.source.id.clone(),
        destination: item.destination.clone().ok_or(ProjectError::MoveInvalid)?,
        protected: protected.to_vec(),
        alias_candidates: aliases.to_vec(),
    })
}
fn delete_request(
    project: &Project,
    source: &EntryOperand,
    protected: &[ProjectFileId],
    aliases: &[ProjectFileId],
) -> DeleteRequest {
    DeleteRequest {
        expected: project.clone(),
        binding: source.binding.clone(),
        source: source.id.clone(),
        protected: protected.to_vec(),
        alias_candidates: aliases.to_vec(),
    }
}
fn paste_request(
    project: &Project,
    target: &BatchTarget,
    protected: &[ProjectFileId],
    aliases: &[ProjectFileId],
) -> Result<PasteRequest, ProjectError> {
    let BatchTarget::Folder { binding, relative } = target else {
        return Err(ProjectError::CopyInvalid);
    };
    Ok(PasteRequest {
        expected: project.clone(),
        binding: binding.clone(),
        folder: relative.clone(),
        protected: protected.to_vec(),
        alias_candidates: aliases.to_vec(),
    })
}

fn initial_pin(
    project: &Project,
    operand: &EntryOperand,
    operation: TreeOperation,
) -> Result<FileStamp, ProjectError> {
    let root = project.edit_root(&operand.id)?;
    let source = Source::open_entry(root, operand.id.relative_path(), operand.kind)
        .map_err(|_| changed(operation))?;
    #[cfg(target_os = "linux")]
    if operand.kind == EntryKind::Directory {
        crate::projects::file_entry::platform::check_directory_mounts(
            &source.path,
            source.stamp.file.identity,
        )?;
    }
    source.pin().map_err(|_| changed(operation))
}

/// Physical ancestor checks consult only selected paths, not the subtree.
fn independent(
    project: &Project,
    left: &EntryOperand,
    left_stamp: &FileStamp,
    right: &EntryOperand,
    right_stamp: &FileStamp,
) -> Result<bool, ProjectError> {
    if left_stamp.physical().file == right_stamp.physical().file {
        return Ok(false);
    }
    for (folder, stamp, other) in [(left, left_stamp, right), (right, right_stamp, left)] {
        if folder.kind != EntryKind::Directory {
            continue;
        }
        let path = absolute(project, &folder.id)?;
        let entry = stamp.physical();
        let guard = crate::projects::naming::platform::NameGuard::directory(
            &path,
            &path,
            entry.parent,
            entry.parent,
            entry.file,
        );
        if guard.affects(
            &absolute(project, &other.id)?,
            other.kind == EntryKind::Directory,
        )? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn item(
    project: &Project,
    source: &EntryOperand,
    operation: TreeOperation,
    target: &BatchTarget,
) -> Result<BatchItem, ProjectError> {
    let destination = match (operation, target) {
        (TreeOperation::Trash, BatchTarget::Trash) => None,
        (TreeOperation::Copy | TreeOperation::Move, BatchTarget::Folder { binding, relative }) => {
            project.check_binding(binding)?;
            if operation == TreeOperation::Move && source.binding != *binding {
                return Err(ProjectError::MoveInvalid);
            }
            if relative
                .as_ref()
                .is_some_and(|p| !crate::project_files::safe_open::valid_relative_path(p))
            {
                return Err(invalid(operation));
            }
            let name = source
                .id
                .relative_path()
                .file_name()
                .ok_or(invalid(operation))?;
            Some(ProjectFileId::new(
                binding.id(),
                relative.clone().unwrap_or_default().join(name),
            ))
        }
        _ => return Err(invalid(operation)),
    };
    Ok(BatchItem {
        source: source.clone(),
        destination,
    })
}

fn move_failure(error: MoveFailure, paths: Vec<PathBuf>) -> BatchError {
    match error {
        MoveFailure::Refused(error) => BatchError::Refused(error),
        MoveFailure::Uncertain => BatchError::Uncertain { paths },
    }
}
fn delete_failure(error: DeleteFailure, mut paths: Vec<PathBuf>) -> BatchError {
    match error {
        DeleteFailure::Refused(error) => BatchError::Refused(error),
        DeleteFailure::Uncertain { trash_path } => {
            paths.push(trash_path);
            BatchError::Uncertain { paths }
        }
        DeleteFailure::Unknown => BatchError::Uncertain { paths },
    }
}
fn refused(item: &BatchItem, error: ProjectError) -> BatchOutcome {
    BatchOutcome {
        completed: Vec::new(),
        failure: Some(BatchFailure {
            item: item.clone(),
            error: BatchError::Refused(error),
        }),
    }
}

impl TreeBatch<'_> {
    fn trash_repository(&self) -> Result<&TrashRepository, ProjectError> {
        self.trash.ok_or(ProjectError::DeleteTrashUnavailable)
    }

    pub(super) fn prepare_entries_supported(
        &self,
        request: SelectionRequest,
        operation: TreeOperation,
    ) -> Result<PreparedEntries, ProjectError> {
        check_limits(
            request.sources.len(),
            &request.protected,
            &request.alias_candidates,
            operation,
        )?;
        self.projects
            .with_catalog_project_exclusive(&request.expected.id(), |project, all| {
                project.check_catalog_snapshot(&request.expected)?;
                let mut stamps: Vec<Arc<FileStamp>> = Vec::with_capacity(request.sources.len());
                for (index, operand) in request.sources.iter().enumerate() {
                    guarded_path(project, operand, operation)?;
                    let stamp = match operation {
                        TreeOperation::Copy => {
                            if operand.kind != EntryKind::File {
                                return Err(ProjectError::CopySourceUnsupported);
                            }
                            FileCopy::new(self.projects, self.recovery)
                                .prepare_locked(
                                    project,
                                    copy_request(project, operand, &request.protected),
                                )?
                                .into_stamp()
                        }
                        TreeOperation::Move => {
                            let stamp = initial_pin(project, operand, operation)?;
                            let cut = MoveRequest {
                                expected: project.clone(),
                                binding: operand.binding.clone(),
                                source: operand.id.clone(),
                                destination: operand.id.clone(),
                                protected: request.protected.clone(),
                                alias_candidates: request.alias_candidates.clone(),
                            };
                            FileMovement::new(self.projects, self.recovery).check_source_locked(
                                project,
                                all,
                                &cut,
                                &stamp,
                                operand.kind,
                            )?;
                            stamp
                        }
                        TreeOperation::Trash => FileDeletion::new(
                            self.projects,
                            self.recovery,
                            self.trash_repository()?,
                        )
                        .prepare_locked(
                            project,
                            all,
                            delete_request(
                                project,
                                operand,
                                &request.protected,
                                &request.alias_candidates,
                            ),
                            operand.kind,
                        )?
                        .into_stamp(),
                    };
                    for (other, other_stamp) in request.sources[..index].iter().zip(&stamps) {
                        if !independent(project, operand, &stamp, other, other_stamp)? {
                            return Err(invalid(operation));
                        }
                    }
                    stamps.push(Arc::new(stamp));
                }
                Ok(PreparedEntries {
                    request,
                    operation,
                    stamps,
                })
            })
    }

    pub(super) fn prepare_batch_supported(
        &self,
        entries: &PreparedEntries,
        target: BatchTarget,
        protected: Vec<ProjectFileId>,
        alias_candidates: Vec<ProjectFileId>,
    ) -> Result<PreparedTreeBatch, ProjectError> {
        let operation = entries.operation;
        check_limits(
            entries.request.sources.len(),
            &protected,
            &alias_candidates,
            operation,
        )?;
        self.projects.with_catalog_project_exclusive(
            &entries.request.expected.id(),
            |project, all| {
                project.check_catalog_snapshot(&entries.request.expected)?;
                let mut items: Vec<BatchItem> = Vec::with_capacity(entries.request.sources.len());
                let mut proofs = Vec::with_capacity(entries.request.sources.len());
                let mut target_pin: Option<Arc<FolderStamp>> = None;
                for (operand, source_stamp) in entries.request.sources.iter().zip(&entries.stamps) {
                    guarded_path(project, operand, operation)?;
                    let current = item(project, operand, operation, &target)?;
                    if current.destination.as_ref().is_some_and(|destination| {
                        items.iter().any(|other| {
                            other.destination.as_ref().is_some_and(|old| {
                                old.relative_path()
                                    .file_name()
                                    .zip(destination.relative_path().file_name())
                                    .is_some_and(|(a, b)| same_name(a, b))
                            })
                        })
                    }) {
                        return Err(match operation {
                            TreeOperation::Copy => ProjectError::CopyExists,
                            _ => ProjectError::MoveDestinationExists,
                        });
                    }
                    let proof = match operation {
                        TreeOperation::Copy => {
                            let request =
                                paste_request(project, &target, &protected, &alias_candidates)?;
                            let preflight = FileCopy::new(self.projects, self.recovery)
                                .preflight_locked(
                                    project,
                                    &copy_request(project, operand, &protected),
                                    source_stamp,
                                    &request,
                                    target_pin.as_deref(),
                                )?;
                            let pin = target_pin.get_or_insert_with(|| Arc::new(preflight));
                            Proof::Copy {
                                source: Arc::clone(source_stamp),
                                target: Arc::clone(pin),
                            }
                        }
                        TreeOperation::Move => {
                            let prepared = FileMovement::new(self.projects, self.recovery)
                                .prepare_locked(
                                    project,
                                    all,
                                    move_request(project, &current, &protected, &alias_candidates)?,
                                    operand.kind,
                                )?;
                            if !prepared.same_source(source_stamp) {
                                return Err(changed(operation));
                            }
                            Proof::Move(prepared.into_stamp())
                        }
                        TreeOperation::Trash => {
                            let stamp = FileDeletion::new(
                                self.projects,
                                self.recovery,
                                self.trash_repository()?,
                            )
                            .prepare_locked(
                                project,
                                all,
                                delete_request(project, operand, &protected, &alias_candidates),
                                operand.kind,
                            )?
                            .into_stamp();
                            if &stamp != source_stamp.as_ref() {
                                return Err(changed(operation));
                            }
                            Proof::Trash(stamp)
                        }
                    };
                    items.push(current);
                    proofs.push(proof);
                }
                Ok(PreparedTreeBatch {
                    expected: Arc::new(project.clone()),
                    operation,
                    target,
                    items,
                    alias_candidates,
                    proofs,
                })
            },
        )
    }

    fn preflight(
        &self,
        project: &Project,
        all: &[Project],
        batch: &PreparedTreeBatch,
        item: &BatchItem,
        proof: &Proof,
        protected: &[ProjectFileId],
    ) -> Result<(), ProjectError> {
        let aliases = &batch.alias_candidates;
        match proof {
            Proof::Copy { source, target } => {
                let request = paste_request(project, &batch.target, protected, aliases)?;
                FileCopy::new(self.projects, self.recovery).preflight_locked(
                    project,
                    &copy_request(project, &item.source, protected),
                    source,
                    &request,
                    Some(target),
                )?;
            }
            Proof::Move(stamp) => {
                let candidate = FileMovement::new(self.projects, self.recovery)
                    .prepare_locked(
                        project,
                        all,
                        move_request(project, item, protected, aliases)?,
                        item.source.kind,
                    )?
                    .into_stamp();
                if &candidate != stamp {
                    return Err(ProjectError::MoveChanged);
                }
            }
            Proof::Trash(stamp) => {
                let candidate =
                    FileDeletion::new(self.projects, self.recovery, self.trash_repository()?)
                        .prepare_locked(
                            project,
                            all,
                            delete_request(project, &item.source, protected, aliases),
                            item.source.kind,
                        )?
                        .into_stamp();
                if &candidate != stamp {
                    return Err(ProjectError::DeleteChanged);
                }
            }
        }
        Ok(())
    }

    fn apply_one(
        &self,
        project: &Project,
        all: &[Project],
        batch: &PreparedTreeBatch,
        item: &BatchItem,
        proof: &Proof,
        protected: &[ProjectFileId],
    ) -> Result<BatchEntryOutcome, BatchError> {
        let aliases = &batch.alias_candidates;
        let mut paths = vec![absolute(project, &item.source.id).map_err(BatchError::Refused)?];
        if let Some(destination) = &item.destination {
            paths.push(absolute(project, destination).map_err(BatchError::Refused)?);
        }
        let (change, mut receipt) = match proof {
            Proof::Copy { source, target } => {
                let request = paste_request(project, &batch.target, protected, aliases)
                    .map_err(BatchError::Refused)?;
                let (copied, receipt) = FileCopy::new(self.projects, self.recovery)
                    .paste_locked(
                        project,
                        &copy_request(project, &item.source, protected),
                        source,
                        &request,
                        Some(target),
                    )
                    .map_err(|err| {
                        if err == ProjectError::ImportRollbackFailed {
                            BatchError::Uncertain {
                                paths: paths.clone(),
                            }
                        } else {
                            BatchError::Refused(err)
                        }
                    })?;
                (
                    TreeChange::Copied {
                        aliases: copied.aliases,
                    },
                    Some(receipt),
                )
            }
            Proof::Move(stamp) => {
                let request =
                    move_request(project, item, protected, aliases).map_err(BatchError::Refused)?;
                let (moved, reverse, prefixes) = FileMovement::new(self.projects, self.recovery)
                    .commit_locked(project, all, &request, stamp)
                    .map_err(|err| move_failure(err, paths))?;
                let affected = moved
                    .source_aliases
                    .iter()
                    .chain(&moved.destination_aliases)
                    .cloned()
                    .collect();
                let receipt = UndoReceipt::moved(
                    request,
                    item.source.kind,
                    stamp.source.stamp,
                    reverse,
                    affected,
                );
                let change = if item.source.kind == EntryKind::Directory {
                    TreeChange::MovedDirectory {
                        aliases: moved,
                        prefixes,
                    }
                } else {
                    TreeChange::Moved(moved)
                };
                (change, Some(receipt))
            }
            Proof::Trash(stamp) => {
                let request = delete_request(project, &item.source, protected, aliases);
                let (removed, receipt) = FileDeletion::new(
                    self.projects,
                    self.recovery,
                    self.trash_repository().map_err(BatchError::Refused)?,
                )
                .commit_locked(project, all, &request, stamp, item.source.kind)
                .map_err(|err| delete_failure(err, paths))?;
                let receipt =
                    receipt.map(|trash| UndoReceipt::deleted(request, trash, removed.clone()));
                (TreeChange::Removed(removed), receipt)
            }
        };
        if let Some(ref mut receipt) = receipt {
            receipt.share_expected(Arc::clone(&batch.expected));
        }
        Ok(BatchEntryOutcome {
            item: item.clone(),
            change,
            receipt,
        })
    }

    pub(super) fn commit_supported(
        &self,
        batch: PreparedTreeBatch,
        protected: Vec<ProjectFileId>,
    ) -> BatchOutcome {
        self.commit_checked(batch, protected, |_| {})
    }

    pub(super) fn commit_checked(
        &self,
        batch: PreparedTreeBatch,
        protected: Vec<ProjectFileId>,
        mut before_apply: impl FnMut(usize),
    ) -> BatchOutcome {
        let first = &batch.items[0];
        if let Err(error) = check_limits(
            batch.items.len(),
            &protected,
            &batch.alias_candidates,
            batch.operation,
        ) {
            return refused(first, error);
        }
        self.projects
            .with_catalog_project_exclusive(
                &batch.expected.id(),
                |project, all| -> Result<BatchOutcome, ProjectError> {
                    project.check_catalog_snapshot(&batch.expected)?;
                    // Every source/target proof, alias and latest journal/RAM guard must
                    // still hold before the first namespace mutation.
                    for (item, proof) in batch.items.iter().zip(&batch.proofs) {
                        if let Err(error) =
                            self.preflight(project, all, &batch, item, proof, &protected)
                        {
                            return Ok(refused(item, error));
                        }
                    }
                    let mut outcome = BatchOutcome::default();
                    for (index, (item, proof)) in batch.items.iter().zip(&batch.proofs).enumerate()
                    {
                        before_apply(index);
                        match self.apply_one(project, all, &batch, item, proof, &protected) {
                            Ok(completed) => outcome.completed.push(completed),
                            Err(error) => {
                                outcome.failure = Some(BatchFailure {
                                    item: item.clone(),
                                    error,
                                });
                                break;
                            }
                        }
                    }
                    Ok(outcome)
                },
            )
            .unwrap_or_else(|error| refused(first, error))
    }

    pub(super) fn undo_supported(
        &self,
        receipts: &[UndoReceipt],
        request: &UndoRequest,
    ) -> BatchUndoOutcome {
        let Some(last) = receipts.last() else {
            return BatchUndoOutcome::default();
        };
        let failed = |index, error| BatchUndoOutcome {
            completed: Vec::new(),
            failure: Some(BatchUndoFailure { index, error }),
        };
        if let Err(error) = check_limits(
            receipts.len(),
            &request.protected,
            &request.alias_candidates,
            TreeOperation::Move,
        ) {
            return failed(receipts.len() - 1, error.into());
        }
        let service = FileUndo::with_optional_trash(self.projects, self.recovery, self.trash);
        self.projects
            .with_catalog_project_exclusive(
                &last.project(),
                |project, all| -> Result<BatchUndoOutcome, ProjectError> {
                    for (index, receipt) in receipts.iter().enumerate().rev() {
                        if receipt.project() != last.project()
                            || receipt.expected() != last.expected()
                        {
                            return Ok(failed(index, ProjectError::UndoChanged.into()));
                        }
                        if let Err(error) = service.preflight_locked(project, all, receipt, request)
                        {
                            return Ok(failed(index, error));
                        }
                    }
                    let mut result = BatchUndoOutcome::default();
                    for (index, receipt) in receipts.iter().enumerate().rev() {
                        match service.apply_locked(project, all, receipt, request) {
                            Ok(outcome) => result.completed.push(BatchUndoEntry {
                                entry_kind: receipt.entry_kind(),
                                outcome,
                            }),
                            Err(error) => {
                                result.failure = Some(BatchUndoFailure { index, error });
                                break;
                            }
                        }
                    }
                    Ok(result)
                },
            )
            .unwrap_or_else(|error| failed(receipts.len() - 1, error.into()))
    }
}
