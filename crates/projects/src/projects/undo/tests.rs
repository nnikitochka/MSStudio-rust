use super::*;
use crate::projects::{CopyRequest, FileCopy, PasteRequest, tests::TestArea};
use std::fs;

struct Fixture {
    _area: TestArea,
    repo: ProjectRepository,
    recovery: RecoveryRepository,
    trash: TrashRepository,
    project: Project,
    root: PathBuf,
    data: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let area = TestArea::new();
        let repo = area.repo();
        let root = area.dir("server");
        fs::create_dir(root.join("alpha")).unwrap();
        fs::create_dir(root.join("beta")).unwrap();
        let data = area.dir("xdg-data");
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "root", &root).unwrap();
        let recovery = RecoveryRepository::new(area.dir("config").join("recovery"));
        let trash = TrashRepository::home_only(data.clone());
        fs::write(root.join("x"), b"original\0\xff").unwrap();
        Self {
            _area: area,
            repo,
            recovery,
            trash,
            project,
            root,
            data,
        }
    }
    fn id(&self, relative: &str) -> ProjectFileId {
        ProjectFileId::new(self.project.roots()[0].id(), relative.into())
    }
    fn binding(&self) -> RootBinding {
        self.project.roots()[0].binding()
    }
    fn request(&self) -> UndoRequest {
        UndoRequest {
            protected: Vec::new(),
            alias_candidates: Vec::new(),
        }
    }
    fn service(&self) -> FileUndo<'_> {
        FileUndo::new(&self.repo, &self.recovery, &self.trash)
    }
    fn copy(&self) -> UndoReceipt {
        let service = FileCopy::new(&self.repo, &self.recovery);
        let source = service
            .prepare(CopyRequest {
                expected: self.project.clone(),
                binding: self.binding(),
                source: self.id("x"),
                protected: Vec::new(),
            })
            .unwrap();
        let (_, receipt) = service
            .paste_recorded(
                &source,
                &PasteRequest {
                    expected: self.project.clone(),
                    binding: self.binding(),
                    folder: Some("alpha".into()),
                    protected: Vec::new(),
                    alias_candidates: Vec::new(),
                },
            )
            .unwrap();
        receipt
    }
    fn move_file(&self) -> UndoReceipt {
        let service = FileMovement::new(&self.repo, &self.recovery);
        let prepared = service
            .prepare(MoveRequest {
                expected: self.project.clone(),
                binding: self.binding(),
                source: self.id("alpha/x"),
                destination: self.id("beta/x"),
                protected: Vec::new(),
                alias_candidates: Vec::new(),
            })
            .unwrap();
        service.commit_recorded(prepared).unwrap().1
    }
    fn delete(&self, name: &str) -> UndoReceipt {
        let service = FileDeletion::new(&self.repo, &self.recovery, &self.trash);
        let prepared = service
            .prepare(DeleteRequest {
                expected: self.project.clone(),
                binding: self.binding(),
                source: self.id(name),
                protected: Vec::new(),
                alias_candidates: Vec::new(),
            })
            .unwrap();
        service.commit_recorded(prepared).unwrap().1.unwrap()
    }
    fn trash_count(&self) -> (usize, usize) {
        (
            fs::read_dir(self.data.join("Trash/files")).unwrap().count(),
            fs::read_dir(self.data.join("Trash/info")).unwrap().count(),
        )
    }
}

#[test]
fn chained_copy_move_delete_and_three_exact_inverse_operations() {
    let f = Fixture::new();
    let mut copy = f.copy();
    let mut movement = f.move_file();
    let deletion = f.delete("beta/x");
    assert!(!f.root.join("alpha/x").exists() && !f.root.join("beta/x").exists());
    assert_eq!(f.trash_count(), (1, 1));
    let outcome = f.service().apply(&deletion, &f.request()).unwrap();
    assert!(matches!(outcome.change, UndoChange::Restored { file, .. } if file == f.id("beta/x")));
    assert_eq!(f.trash_count(), (0, 0)); // matching .trashinfo cleared
    let rebase = outcome.rebase.unwrap();
    copy.rebase(&rebase);
    movement.rebase(&rebase);
    assert_eq!(fs::read(f.root.join("beta/x")).unwrap(), b"original\0\xff");
    let outcome = f.service().apply(&movement, &f.request()).unwrap();
    assert!(
        matches!(outcome.change, UndoChange::Moved { destination, .. } if destination == f.id("alpha/x"))
    );
    copy.rebase(&outcome.rebase.unwrap());
    assert!(!f.root.join("beta/x").exists());
    assert_eq!(fs::read(f.root.join("alpha/x")).unwrap(), b"original\0\xff");
    let outcome = f.service().apply(&copy, &f.request()).unwrap();
    assert!(matches!(outcome.change, UndoChange::Removed(_)));
    assert!(!f.root.join("alpha/x").exists());
    assert_eq!(fs::read(f.root.join("x")).unwrap(), b"original\0\xff");
    // Undo of copy uses Trash, not unlink of server data.
    assert_eq!(f.trash_count(), (1, 1));
    let file = fs::read_dir(f.data.join("Trash/files"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(fs::read(file.path()).unwrap(), b"original\0\xff");
    assert_eq!(f.repo.open(&f.project.id()).unwrap(), f.project);
}

#[test]
fn replacement_busy_draft_and_occupied_inverse_never_overwrite() {
    let f = Fixture::new();
    let copy = f.copy();
    fs::rename(f.root.join("alpha/x"), f.root.join("alpha/kept")).unwrap();
    fs::write(f.root.join("alpha/x"), "external replacement").unwrap();
    assert!(matches!(
        f.service().apply(&copy, &f.request()),
        Err(UndoFailure::Refused(ProjectError::DeleteChanged))
    ));
    assert_eq!(
        fs::read_to_string(f.root.join("alpha/x")).unwrap(),
        "external replacement"
    );
    assert_eq!(
        fs::read(f.root.join("alpha/kept")).unwrap(),
        b"original\0\xff"
    );
    let movement = f.move_file();
    fs::write(f.root.join("alpha/x"), "occupied").unwrap();
    assert!(matches!(
        f.service().apply(&movement, &f.request()),
        Err(UndoFailure::Refused(ProjectError::MoveDestinationExists))
    ));
    assert_eq!(
        fs::read_to_string(f.root.join("alpha/x")).unwrap(),
        "occupied"
    );
    assert_eq!(
        fs::read_to_string(f.root.join("beta/x")).unwrap(),
        "external replacement"
    );

    let deletion = f.delete("beta/x");
    fs::write(f.root.join("beta/x"), "new").unwrap();
    assert!(matches!(
        f.service().apply(&deletion, &f.request()),
        Err(UndoFailure::Refused(ProjectError::UndoDestinationExists))
    ));
    assert_eq!(fs::read_to_string(f.root.join("beta/x")).unwrap(), "new");
    fs::remove_file(f.root.join("beta/x")).unwrap();
    let mut pending = f.request();
    pending.protected.push(f.id("beta/x"));
    assert!(matches!(
        f.service().apply(&deletion, &pending),
        Err(UndoFailure::Refused(ProjectError::UndoHasDraft))
    ));
    f.recovery
        .record_draft(
            &f.project,
            &f.id("beta/x"),
            "external replacement",
            "draft",
            None,
        )
        .unwrap();
    assert!(matches!(
        f.service().apply(&deletion, &f.request()),
        Err(UndoFailure::Refused(ProjectError::UndoHasDraft))
    ));
    assert!(!f.root.join("beta/x").exists());
    assert_eq!(f.trash_count(), (1, 1));
}

#[test]
fn trash_removed_or_info_replaced_does_not_restore_from_old_fd() {
    let f = Fixture::new();
    let deletion = f.delete("x");
    let paths = deletion.diagnostic_paths();
    let trashed = &paths[1];
    let mut name = trashed.file_name().unwrap().to_os_string();
    name.push(".trashinfo");
    let info = f.data.join("Trash/info").join(name);
    let original_info = info.with_extension("kept");
    fs::rename(&info, &original_info).unwrap();
    fs::write(&info, "replacement info").unwrap();
    assert!(matches!(
        f.service().apply(&deletion, &f.request()),
        Err(UndoFailure::Refused(ProjectError::UndoChanged))
    ));
    assert!(!f.root.join("x").exists());
    assert_eq!(fs::read_to_string(&info).unwrap(), "replacement info");
    fs::remove_file(&info).unwrap();
    fs::rename(&original_info, &info).unwrap();
    let kept = f.root.join("external-restore");
    fs::rename(trashed, &kept).unwrap();
    // Pinned fd still exists, but disappearance of actual Trash name refuses.
    assert!(matches!(
        f.service().apply(&deletion, &f.request()),
        Err(UndoFailure::Refused(ProjectError::UndoChanged))
    ));
    assert!(!f.root.join("x").exists());
    assert_eq!(fs::read(kept).unwrap(), b"original\0\xff");
}

#[test]
fn external_edit_between_forward_operations_does_not_rebase_older_receipt() {
    let f = Fixture::new();
    let mut copy = f.copy();
    fs::write(f.root.join("alpha/x"), "external edit").unwrap();
    let movement = f.move_file();
    let outcome = f.service().apply(&movement, &f.request()).unwrap();
    copy.rebase(&outcome.rebase.unwrap());
    assert!(matches!(
        f.service().apply(&copy, &f.request()),
        Err(UndoFailure::Refused(ProjectError::DeleteChanged))
    ));
    assert_eq!(
        fs::read_to_string(f.root.join("alpha/x")).unwrap(),
        "external edit"
    );
}
