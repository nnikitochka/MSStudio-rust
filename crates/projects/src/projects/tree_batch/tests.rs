use super::*;
use crate::projects::{ProjectError, UndoChange, tests::TestArea};
use std::{fs, path::Path};

struct Fixture {
    area: TestArea,
    repo: ProjectRepository,
    recovery: RecoveryRepository,
    trash: TrashRepository,
    root: PathBuf,
    project: Project,
}
impl Fixture {
    fn new() -> Self {
        let area = TestArea::new();
        let root = area.dir("server");
        fs::create_dir(root.join("dest")).unwrap();
        let repo = area.repo();
        let project = repo.create("synthetic batch").unwrap();
        let project = repo.add_root(&project.id(), "root", &root).unwrap();
        let recovery = RecoveryRepository::new(area.dir("config").join("recovery"));
        let trash = TrashRepository::home_only(area.dir("data"));
        Self {
            area,
            repo,
            recovery,
            trash,
            root,
            project,
        }
    }
    fn service(&self) -> TreeBatch<'_> {
        TreeBatch::new(&self.repo, &self.recovery, &self.trash)
    }
    fn binding(&self) -> RootBinding {
        self.project
            .roots()
            .iter()
            .find(|r| r.path() == self.root)
            .unwrap()
            .binding()
    }
    fn id(&self, relative: &str) -> ProjectFileId {
        ProjectFileId::new(self.binding().id(), relative.into())
    }
    fn selection(&self, sources: &[(&str, EntryKind)]) -> SelectionRequest {
        SelectionRequest {
            expected: self.project.clone(),
            sources: sources
                .iter()
                .map(|(path, kind)| EntryOperand {
                    id: self.id(path),
                    binding: self.binding(),
                    kind: *kind,
                })
                .collect(),
            protected: Vec::new(),
            alias_candidates: Vec::new(),
        }
    }
    fn target(&self) -> BatchTarget {
        BatchTarget::Folder {
            binding: self.binding(),
            relative: Some("dest".into()),
        }
    }
    fn undo_request(&self) -> UndoRequest {
        UndoRequest {
            protected: Vec::new(),
            alias_candidates: Vec::new(),
        }
    }
    fn file(&self, relative: &str) {
        fs::write(self.root.join(relative), relative.as_bytes()).unwrap();
    }
    fn folder(&self, relative: &str) {
        fs::create_dir_all(self.root.join(relative)).unwrap();
    }
    fn prepare(&self, sources: &[(&str, EntryKind)], op: TreeOperation) -> PreparedTreeBatch {
        let service = self.service();
        let selection = service
            .prepare_entries(self.selection(sources), op)
            .unwrap();
        service
            .prepare_batch(
                &selection,
                if op == TreeOperation::Trash {
                    BatchTarget::Trash
                } else {
                    self.target()
                },
                Vec::new(),
                Vec::new(),
            )
            .unwrap()
    }
}
fn receipts(outcome: BatchOutcome) -> Vec<UndoReceipt> {
    assert!(outcome.failure.is_none(), "{:?}", outcome.failure);
    outcome
        .completed
        .into_iter()
        .map(|completed| completed.receipt.expect("verified undo receipt"))
        .collect()
}

#[test]
fn mixed_directory_and_file_move_then_group_undo_keeps_current_subtree() {
    let f = Fixture::new();
    f.folder("alpha/nested");
    f.file("alpha/nested/config.yml");
    f.file("sibling.txt");
    let dir_id =
        crate::projects::file_entry::platform::directory_identity(&f.root.join("alpha")).unwrap();
    #[cfg(target_os = "linux")]
    {
        let sentinel = f.area.dir("outside").join("sentinel");
        fs::write(&sentinel, b"external sentinel").unwrap();
        std::os::unix::fs::symlink(&sentinel, f.root.join("alpha/nested/link")).unwrap();
        fs::hard_link(&sentinel, f.root.join("alpha/nested/hard")).unwrap();
    }
    let prepared = f.prepare(
        &[
            ("alpha", EntryKind::Directory),
            ("sibling.txt", EntryKind::File),
        ],
        TreeOperation::Move,
    );
    assert!(f.root.join("alpha/nested/config.yml").is_file());
    let outcome = f.service().commit_batch(prepared, Vec::new());
    assert_eq!(outcome.completed.len(), 2, "{:?}", outcome.failure);
    assert!(
        matches!(&outcome.completed[0].change, TreeChange::MovedDirectory { prefixes, .. } if prefixes.iter().any(|change| change.source.as_ref() == Some(&f.id("alpha")) && change.destination == f.id("dest/alpha")))
    );
    let history = receipts(outcome);
    assert_eq!(history[0].entry_kind(), EntryKind::Directory);
    assert_eq!(history[1].entry_kind(), EntryKind::File);
    assert!(!f.root.join("alpha").exists());
    assert_eq!(
        crate::projects::file_entry::platform::directory_identity(&f.root.join("dest/alpha"))
            .unwrap(),
        dir_id
    );
    // Undo moves the exact directory inode, not an earlier byte snapshot.
    fs::write(
        f.root.join("dest/alpha/nested/config.yml"),
        b"new nested value",
    )
    .unwrap();
    let undone = f.service().undo_batch(&history, &f.undo_request());
    assert!(undone.failure.is_none(), "{:?}", undone.failure);
    assert_eq!(undone.completed.len(), 2);
    assert_eq!(undone.completed[0].entry_kind, EntryKind::File);
    assert!(
        matches!(&undone.completed[1].outcome.change, UndoChange::MovedDirectory { destination, prefixes, .. } if *destination == f.id("alpha") && prefixes.iter().any(|change| change.source.as_ref() == Some(&f.id("dest/alpha"))))
    );
    assert_eq!(
        crate::projects::file_entry::platform::directory_identity(&f.root.join("alpha")).unwrap(),
        dir_id
    );
    assert_eq!(
        fs::read(f.root.join("alpha/nested/config.yml")).unwrap(),
        b"new nested value"
    );
    #[cfg(target_os = "linux")]
    {
        assert!(
            fs::symlink_metadata(f.root.join("alpha/nested/link"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read(f.root.join("alpha/nested/hard")).unwrap(),
            b"external sentinel"
        );
        assert_eq!(
            fs::read(f.area.dir("outside").join("sentinel")).unwrap(),
            b"external sentinel"
        );
    }
    assert!(f.root.join("sibling.txt").is_file());
    assert!(!f.root.join("dest/alpha").exists());
}

#[test]
fn directory_trash_is_recoverable_and_group_undo_refuses_occupied_slot() {
    let f = Fixture::new();
    f.folder("folder/nested");
    f.file("folder/nested/x");
    f.file("x");
    let identity =
        crate::projects::file_entry::platform::directory_identity(&f.root.join("folder")).unwrap();
    #[cfg(target_os = "linux")]
    {
        let sentinel = f.area.dir("sentinels").join("outside");
        fs::write(&sentinel, b"untouched").unwrap();
        std::os::unix::fs::symlink(&sentinel, f.root.join("folder/nested/link")).unwrap();
    }
    let batch = f.prepare(
        &[("folder", EntryKind::Directory), ("x", EntryKind::File)],
        TreeOperation::Trash,
    );
    let outcome = f.service().commit_batch(batch, Vec::new());
    assert_eq!(outcome.completed.len(), 2, "{:?}", outcome.failure);
    assert!(
        matches!(&outcome.completed[0].change, TreeChange::Removed(aliases) if aliases.contains(&f.id("folder")))
    );
    let history = receipts(outcome);
    assert!(!f.root.join("folder").exists() && !f.root.join("x").exists());
    let trash_path = history[0].diagnostic_paths().last().unwrap().clone();
    assert_eq!(
        fs::read(trash_path.join("nested/x")).unwrap(),
        b"folder/nested/x"
    );
    assert_eq!(
        crate::projects::file_entry::platform::directory_identity(&trash_path).unwrap(),
        identity
    );
    f.folder("folder");
    let refused = f.service().undo_batch(&history, &f.undo_request());
    assert!(refused.completed.is_empty());
    assert!(refused.failure.is_some());
    assert!(!f.root.join("x").exists());
    fs::remove_dir(f.root.join("folder")).unwrap();
    let undone = f.service().undo_batch(&history, &f.undo_request());
    assert!(undone.failure.is_none(), "{:?}", undone.failure);
    assert_eq!(undone.completed.len(), 2);
    assert!(
        matches!(&undone.completed[1].outcome.change, UndoChange::Restored {file,aliases} if *file==f.id("folder") && aliases.contains(&f.id("folder")))
    );
    assert_eq!(
        crate::projects::file_entry::platform::directory_identity(&f.root.join("folder")).unwrap(),
        identity
    );
    assert_eq!(
        fs::read(f.root.join("folder/nested/x")).unwrap(),
        b"folder/nested/x"
    );
    assert!(!trash_path.exists());
    #[cfg(target_os = "linux")]
    assert_eq!(
        fs::read(f.area.dir("sentinels").join("outside")).unwrap(),
        b"untouched"
    );
}

#[test]
fn prepare_and_commit_refuse_rebound_source_parent_and_destination() {
    let f = Fixture::new();
    f.folder("parent/folder");
    f.file("parent/folder/value");
    let service = f.service();
    let cut = service
        .prepare_entries(
            f.selection(&[("parent/folder", EntryKind::Directory)]),
            TreeOperation::Move,
        )
        .unwrap();
    fs::rename(f.root.join("parent/folder"), f.root.join("kept")).unwrap();
    f.folder("parent/folder");
    f.file("parent/folder/replacement");
    assert!(
        service
            .prepare_batch(&cut, f.target(), Vec::new(), Vec::new())
            .is_err()
    );
    assert!(
        f.root.join("kept/value").is_file() && f.root.join("parent/folder/replacement").is_file()
    );
    let batch = f.prepare(
        &[("parent/folder", EntryKind::Directory)],
        TreeOperation::Move,
    );
    fs::rename(f.root.join("parent"), f.root.join("old-parent")).unwrap();
    f.folder("parent/folder");
    f.file("parent/folder/third");
    let outcome = service.commit_batch(batch, Vec::new());
    assert!(outcome.completed.is_empty());
    assert!(outcome.failure.is_some());
    assert!(
        f.root.join("old-parent/folder/replacement").is_file()
            && f.root.join("parent/folder/third").is_file()
    );
    let batch = f.prepare(
        &[("parent/folder", EntryKind::Directory)],
        TreeOperation::Move,
    );
    fs::rename(f.root.join("dest"), f.root.join("old-dest")).unwrap();
    f.folder("dest");
    let outcome = service.commit_batch(batch, Vec::new());
    assert!(outcome.completed.is_empty());
    assert!(outcome.failure.is_some());
    assert!(f.root.join("parent/folder/third").is_file());
    assert!(!f.root.join("dest/folder").exists() && !f.root.join("old-dest/folder").exists());
}

#[test]
fn protected_descendant_and_missing_destination_draft_fail_before_mutation() {
    let f = Fixture::new();
    f.folder("folder/nested");
    f.file("folder/nested/config.yml");
    let batch = f.prepare(&[("folder", EntryKind::Directory)], TreeOperation::Move);
    let outcome = f
        .service()
        .commit_batch(batch, vec![f.id("folder/nested/config.yml")]);
    assert!(outcome.completed.is_empty());
    assert!(matches!(
        outcome.failure,
        Some(BatchFailure {
            error: BatchError::Refused(ProjectError::MoveHasDraft),
            ..
        })
    ));
    assert!(f.root.join("folder/nested/config.yml").is_file());
    f.folder("dest/folder/nested");
    fs::write(f.root.join("dest/folder/nested/config.yml"), "base").unwrap();
    f.recovery
        .record_draft(
            &f.project,
            &f.id("dest/folder/nested/config.yml"),
            "base",
            "draft",
            None,
        )
        .unwrap();
    fs::remove_file(f.root.join("dest/folder/nested/config.yml")).unwrap();
    fs::remove_dir(f.root.join("dest/folder/nested")).unwrap();
    fs::remove_dir(f.root.join("dest/folder")).unwrap();
    let cut = f
        .service()
        .prepare_entries(
            f.selection(&[("folder", EntryKind::Directory)]),
            TreeOperation::Move,
        )
        .unwrap();
    assert_eq!(
        f.service()
            .prepare_batch(&cut, f.target(), Vec::new(), Vec::new())
            .unwrap_err(),
        ProjectError::MoveHasDraft
    );
    assert!(
        !f.root.join("dest/folder").exists() && f.root.join("folder/nested/config.yml").is_file()
    );
}

#[test]
fn registered_nested_root_parent_child_selection_and_self_descendant_are_refused() {
    let f = Fixture::new();
    f.folder("folder/nested");
    f.file("folder/nested/item");
    let service = f.service();
    assert!(
        service
            .prepare_entries(
                f.selection(&[
                    ("folder", EntryKind::Directory),
                    ("folder/nested/item", EntryKind::File)
                ]),
                TreeOperation::Move
            )
            .is_err()
    );
    let cut = service
        .prepare_entries(
            f.selection(&[("folder", EntryKind::Directory)]),
            TreeOperation::Move,
        )
        .unwrap();
    assert!(
        service
            .prepare_batch(
                &cut,
                BatchTarget::Folder {
                    binding: f.binding(),
                    relative: Some("folder/nested".into())
                },
                Vec::new(),
                Vec::new()
            )
            .is_err()
    );
    let other = f.repo.create("nested project").unwrap();
    f.repo
        .add_root(&other.id(), "nested", &f.root.join("folder/nested"))
        .unwrap();
    assert_eq!(
        service
            .prepare_entries(
                f.selection(&[("folder", EntryKind::Directory)]),
                TreeOperation::Trash
            )
            .unwrap_err(),
        ProjectError::NameRegisteredRoot
    );
    assert!(f.root.join("folder/nested/item").is_file());
}

#[test]
fn preflight_collision_and_limit_are_zero_mutations_copy_only_regular_files() {
    let f = Fixture::new();
    f.folder("a");
    f.folder("b");
    f.file("a/x");
    f.file("b/x");
    let service = f.service();
    let copy = service
        .prepare_entries(
            f.selection(&[("a/x", EntryKind::File), ("b/x", EntryKind::File)]),
            TreeOperation::Copy,
        )
        .unwrap();
    assert_eq!(
        service
            .prepare_batch(&copy, f.target(), Vec::new(), Vec::new())
            .unwrap_err(),
        ProjectError::CopyExists
    );
    assert!(!f.root.join("dest/x").exists());
    assert_eq!(
        service
            .prepare_entries(
                f.selection(&[("a", EntryKind::Directory)]),
                TreeOperation::Copy
            )
            .unwrap_err(),
        ProjectError::CopySourceUnsupported
    );
    assert_eq!(
        service
            .prepare_entries(
                f.selection(&vec![("a/x", EntryKind::File); MAX_BATCH_ENTRIES + 1]),
                TreeOperation::Move
            )
            .unwrap_err(),
        ProjectError::BatchLimit
    );
    let copy = f.prepare(&[("a/x", EntryKind::File)], TreeOperation::Copy);
    fs::write(f.root.join("dest/x"), b"collision").unwrap();
    let outcome = service.commit_batch(copy, Vec::new());
    assert!(outcome.completed.is_empty());
    assert!(outcome.failure.is_some());
    assert_eq!(fs::read(f.root.join("dest/x")).unwrap(), b"collision");
    assert_eq!(fs::read(f.root.join("a/x")).unwrap(), b"a/x");
}

#[test]
fn partial_commit_stops_at_first_runtime_collision_and_keeps_original_cut_proofs() {
    let f = Fixture::new();
    f.file("one");
    f.file("two");
    f.file("three");
    let service = f.service();
    let cut = service
        .prepare_entries(
            f.selection(&[
                ("one", EntryKind::File),
                ("two", EntryKind::File),
                ("three", EntryKind::File),
            ]),
            TreeOperation::Move,
        )
        .unwrap();
    let batch = service
        .prepare_batch(&cut, f.target(), Vec::new(), Vec::new())
        .unwrap();
    let outcome = service.commit_checked(batch, Vec::new(), |index| {
        if index == 1 {
            fs::write(f.root.join("dest/two"), b"late collision").unwrap();
        }
    });
    assert_eq!(outcome.completed.len(), 1);
    assert_eq!(outcome.completed[0].item.source.id, f.id("one"));
    assert!(outcome.completed[0].receipt.is_some());
    assert!(
        matches!(outcome.failure,Some(BatchFailure {item,error:BatchError::Refused(ProjectError::MoveDestinationExists)}) if item.source.id==f.id("two"))
    );
    assert!(f.root.join("dest/one").exists() && !f.root.join("one").exists());
    assert!(f.root.join("three").exists() && !f.root.join("dest/three").exists());
    assert_eq!(
        fs::read(f.root.join("dest/two")).unwrap(),
        b"late collision"
    );
    let remaining = cut.remaining(&[f.id("one")]).unwrap();
    assert_eq!(
        remaining
            .request()
            .sources
            .iter()
            .map(|e| e.id.clone())
            .collect::<Vec<_>>(),
        [f.id("two"), f.id("three")]
    );
    fs::remove_file(f.root.join("dest/two")).unwrap();
    fs::rename(f.root.join("two"), f.root.join("formerly-two")).unwrap();
    f.file("two");
    assert_eq!(
        service
            .prepare_batch(&remaining, f.target(), Vec::new(), Vec::new())
            .unwrap_err(),
        ProjectError::MoveChanged
    );
    assert_eq!(fs::read(f.root.join("formerly-two")).unwrap(), b"two");
    let history = outcome
        .completed
        .into_iter()
        .map(|entry| entry.receipt.unwrap())
        .collect::<Vec<_>>();
    assert!(
        service
            .undo_batch(&history, &f.undo_request())
            .failure
            .is_none()
    );
    assert!(f.root.join("one").exists());
}

#[test]
fn overlapping_registered_roots_get_proven_directory_prefix_pairs_not_zipped_aliases() {
    let mut f = Fixture::new();
    f.folder("from/folder/nested");
    f.file("from/folder/nested/x");
    f.folder("to");
    f.project = f
        .repo
        .add_root(&f.project.id(), "source alias", &f.root.join("from"))
        .unwrap();
    f.project = f
        .repo
        .add_root(&f.project.id(), "destination alias", &f.root.join("to"))
        .unwrap();
    let from_binding = f
        .project
        .roots()
        .iter()
        .find(|r| r.path().ends_with(Path::new("from")))
        .unwrap()
        .binding();
    let to_binding = f
        .project
        .roots()
        .iter()
        .find(|r| r.path().ends_with(Path::new("to")))
        .unwrap()
        .binding();
    let service = f.service();
    let cut = service
        .prepare_entries(
            f.selection(&[("from/folder", EntryKind::Directory)]),
            TreeOperation::Move,
        )
        .unwrap();
    let target = BatchTarget::Folder {
        binding: f.binding(),
        relative: Some("to".into()),
    };
    let batch = service
        .prepare_batch(&cut, target, Vec::new(), Vec::new())
        .unwrap();
    let outcome = service.commit_batch(batch, Vec::new());
    assert!(outcome.failure.is_none(), "{:?}", outcome.failure);
    let TreeChange::MovedDirectory { aliases, prefixes } = &outcome.completed[0].change else {
        panic!("directory mapping missing")
    };
    let source_alias = ProjectFileId::new(from_binding.id(), "folder".into());
    let destination_alias = ProjectFileId::new(to_binding.id(), "folder".into());
    assert!(aliases.source_aliases.contains(&source_alias));
    assert!(aliases.destination_aliases.contains(&destination_alias));
    assert!(
        prefixes
            .iter()
            .any(|change| change.source.as_ref() == Some(&source_alias)
                && change.destination == f.id("to/folder"))
    );
    assert!(
        prefixes
            .iter()
            .any(|change| change.source.is_none() && change.destination == destination_alias)
    );
    assert_eq!(
        fs::read(f.root.join("to/folder/nested/x")).unwrap(),
        b"from/folder/nested/x"
    );
}

#[test]
fn no_trash_capability_does_not_block_move_copy_or_exact_move_undo() {
    let f = Fixture::new();
    f.file("one");
    f.file("two");
    let service = TreeBatch::with_optional_trash(&f.repo, &f.recovery, None);
    let cut = service
        .prepare_entries(
            f.selection(&[("one", EntryKind::File)]),
            TreeOperation::Move,
        )
        .unwrap();
    let batch = service
        .prepare_batch(&cut, f.target(), Vec::new(), Vec::new())
        .unwrap();
    let history = receipts(service.commit_batch(batch, Vec::new()));
    assert!(
        service
            .undo_batch(&history, &f.undo_request())
            .failure
            .is_none()
    );
    assert!(f.root.join("one").exists());
    let copy = service
        .prepare_entries(
            f.selection(&[("two", EntryKind::File)]),
            TreeOperation::Copy,
        )
        .unwrap();
    let batch = service
        .prepare_batch(&copy, f.target(), Vec::new(), Vec::new())
        .unwrap();
    let history = receipts(service.commit_batch(batch, Vec::new()));
    assert!(f.root.join("dest/two").is_file());
    let undone = service.undo_batch(&history, &f.undo_request());
    assert!(matches!(
        undone.failure,
        Some(BatchUndoFailure {
            error: UndoFailure::Refused(ProjectError::UndoUnavailable),
            ..
        })
    ));
    assert!(f.root.join("dest/two").is_file());
    assert_eq!(
        service
            .prepare_entries(
                f.selection(&[("one", EntryKind::File)]),
                TreeOperation::Trash
            )
            .unwrap_err(),
        ProjectError::DeleteTrashUnavailable
    );
}
