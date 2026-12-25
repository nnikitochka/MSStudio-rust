use super::*;
use crate::projects::{FileUndo, TrashRepository, UndoKind, UndoRequest, tests::TestArea};
use std::{fs, os::unix::fs::MetadataExt};

struct Fixture {
    area: TestArea,
    repo: ProjectRepository,
    recovery: RecoveryRepository,
    project: Project,
    root: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let area = TestArea::new();
        let root = area.dir("server");
        let repo = area.repo();
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "root", &root).unwrap();
        let recovery = RecoveryRepository::new(area.dir("config").join("recovery"));
        Self {
            area,
            repo,
            recovery,
            project,
            root,
        }
    }
    fn service(&self) -> NameEditing<'_> {
        NameEditing::new(&self.repo, &self.recovery)
    }
    fn id(&self, path: &str) -> ProjectFileId {
        ProjectFileId::new(self.project.roots()[0].id(), path.into())
    }
    fn prepare(&self, intent: NameIntent) -> PreparedName {
        self.service()
            .prepare(NameRequest {
                expected: self.project.clone(),
                binding: self.project.roots()[0].binding(),
                intent,
            })
            .unwrap()
    }
    fn input(name: &str) -> NameInput {
        NameInput {
            name: name.into(),
            protected: Vec::new(),
            alias_candidates: Vec::new(),
        }
    }
}

#[test]
fn creates_empty_entries_preserves_directory_payload_and_file_rename_undo() {
    let f = Fixture::new();
    let mkdir = f.prepare(NameIntent::Create {
        parent: PathBuf::new(),
        kind: EntryKind::Directory,
    });
    let directory = f.service().commit(&mkdir, Fixture::input("alpha")).unwrap();
    assert!(f.root.join("alpha").is_dir());
    assert!(directory.receipt.is_none());
    let create = f.prepare(NameIntent::Create {
        parent: "alpha".into(),
        kind: EntryKind::File,
    });
    let file = f
        .service()
        .commit(&create, Fixture::input("old.txt"))
        .unwrap();
    let mut created = file.receipt.unwrap();
    assert_eq!(created.kind(), UndoKind::Create);
    assert_eq!(fs::read(f.root.join("alpha/old.txt")).unwrap(), b"");
    let inode = fs::metadata(f.root.join("alpha/old.txt")).unwrap().ino();
    let rename = f.prepare(NameIntent::Rename {
        source: f.id("alpha/old.txt"),
        kind: EntryKind::File,
    });
    let renamed = f
        .service()
        .commit(&rename, Fixture::input("new.txt"))
        .unwrap();
    assert_eq!(
        fs::metadata(f.root.join("alpha/new.txt")).unwrap().ino(),
        inode
    );
    let trash = TrashRepository::home_only(f.area.dir("data"));
    let undo = FileUndo::new(&f.repo, &f.recovery, &trash);
    let request = UndoRequest {
        protected: vec![],
        alias_candidates: vec![],
    };
    let result = undo.apply(&renamed.receipt.unwrap(), &request).unwrap();
    created.rebase(&result.rebase.unwrap());
    assert!(f.root.join("alpha/old.txt").exists());
    undo.apply(&created, &request).unwrap();
    assert!(!f.root.join("alpha/old.txt").exists());
    fs::write(f.root.join("alpha/payload.yml"), "keep").unwrap();
    let dir_inode = fs::metadata(f.root.join("alpha")).unwrap().ino();
    let rename = f.prepare(NameIntent::Rename {
        source: f.id("alpha"),
        kind: EntryKind::Directory,
    });
    let renamed = f.service().commit(&rename, Fixture::input("beta")).unwrap();
    assert!(renamed.receipt.is_none());
    assert!(!f.root.join("alpha").exists());
    assert_eq!(fs::metadata(f.root.join("beta")).unwrap().ino(), dir_inode);
    assert_eq!(
        fs::read_to_string(f.root.join("beta/payload.yml")).unwrap(),
        "keep"
    );
}

#[test]
fn invalid_collision_replaced_source_and_drafts_never_overwrite() {
    let f = Fixture::new();
    let create = f.prepare(NameIntent::Create {
        parent: PathBuf::new(),
        kind: EntryKind::File,
    });
    for name in ["", " ", ".", "..", "x/y", "x\\y", ".msstudio", "bad\0name"] {
        assert!(matches!(
            f.service().commit(&create, Fixture::input(name)),
            Err(NameFailure::Refused(ProjectError::NameInvalid))
        ));
    }
    fs::write(f.root.join("keep"), "original").unwrap();
    assert!(matches!(
        f.service().commit(&create, Fixture::input("keep")),
        Err(NameFailure::Refused(ProjectError::NameExists))
    ));
    let rename = f.prepare(NameIntent::Rename {
        source: f.id("keep"),
        kind: EntryKind::File,
    });
    fs::rename(f.root.join("keep"), f.root.join("kept")).unwrap();
    fs::write(f.root.join("keep"), "replacement").unwrap();
    assert!(matches!(
        f.service().commit(&rename, Fixture::input("new")),
        Err(NameFailure::Refused(ProjectError::NameChanged))
    ));
    assert_eq!(fs::read_to_string(f.root.join("kept")).unwrap(), "original");
    assert_eq!(
        fs::read_to_string(f.root.join("keep")).unwrap(),
        "replacement"
    );

    fs::create_dir(f.root.join("folder")).unwrap();
    fs::write(f.root.join("folder/x"), "baseline").unwrap();
    let renamed = f.prepare(NameIntent::Rename {
        source: f.id("folder"),
        kind: EntryKind::Directory,
    });
    let mut input = Fixture::input("new");
    input.protected.push(f.id("folder/x"));
    assert!(matches!(
        f.service().commit(&renamed, input),
        Err(NameFailure::Refused(ProjectError::NameHasDraft))
    ));
    fs::create_dir(f.root.join("new")).unwrap();
    fs::write(f.root.join("new/x"), "baseline").unwrap();
    f.recovery
        .record_draft(&f.project, &f.id("new/x"), "baseline", "draft", None)
        .unwrap();
    fs::remove_file(f.root.join("new/x")).unwrap();
    fs::remove_dir(f.root.join("new")).unwrap();
    assert!(matches!(
        f.service().commit(&renamed, Fixture::input("new")),
        Err(NameFailure::Refused(ProjectError::NameHasDraft))
    ));
    assert!(matches!(
        f.service().commit(&create, Fixture::input("new")),
        Err(NameFailure::Refused(ProjectError::NameHasDraft))
    ));
    assert_eq!(
        fs::read_to_string(f.root.join("folder/x")).unwrap(),
        "baseline"
    );
    assert_eq!(
        f.recovery
            .recover(&f.project, &f.id("new/x"), None)
            .unwrap()
            .unwrap()
            .text,
        "draft"
    );
}

#[test]
fn nested_registered_root_in_other_project_refuses_folder_rename_or_create() {
    let f = Fixture::new();
    fs::create_dir_all(f.root.join("outer/nested")).unwrap();
    let other = f.repo.create("other").unwrap();
    f.repo
        .add_root(&other.id(), "nested", &f.root.join("outer/nested"))
        .unwrap();
    let rename = f.prepare(NameIntent::Rename {
        source: f.id("outer"),
        kind: EntryKind::Directory,
    });
    assert!(matches!(
        f.service().commit(&rename, Fixture::input("changed")),
        Err(NameFailure::Refused(ProjectError::NameRegisteredRoot))
    ));
    fs::create_dir(f.root.join("ghost")).unwrap();
    f.repo
        .add_root(&other.id(), "ghost", &f.root.join("ghost"))
        .unwrap();
    fs::remove_dir(f.root.join("ghost")).unwrap();
    let create = f.prepare(NameIntent::Create {
        parent: PathBuf::new(),
        kind: EntryKind::File,
    });
    assert!(matches!(
        f.service().commit(&create, Fixture::input("ghost")),
        Err(NameFailure::Refused(ProjectError::NameRegisteredRoot))
    ));
    assert!(f.root.join("outer/nested").is_dir());
    assert!(!f.root.join("ghost").exists());
}

#[test]
#[ignore = "requires isolated user/mount namespace"]
fn private_storage_bind_alias_cannot_be_renamed_or_used_as_parent() {
    use std::process::Command;
    assert_eq!(
        std::env::var("MSSTUDIO_PRIVATE_TEST_MOUNT_NS").as_deref(),
        Ok("1")
    );
    let f = Fixture::new();
    let private = f.area.dir("private");
    let storage = private.join("recovery");
    fs::create_dir(&storage).unwrap();
    fs::write(storage.join("sentinel"), "private").unwrap();
    let alias = f.root.join("alias");
    fs::create_dir(&alias).unwrap();
    assert!(
        Command::new("mount")
            .arg("--bind")
            .arg(&private)
            .arg(&alias)
            .status()
            .unwrap()
            .success()
    );
    struct Unmount(PathBuf);
    impl Drop for Unmount {
        fn drop(&mut self) {
            assert!(
                Command::new("umount")
                    .arg(&self.0)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }
    let _mount = Unmount(alias.clone());
    let recovery = RecoveryRepository::new(storage.clone());
    let service = NameEditing::new(&f.repo, &recovery);
    let request = |intent| NameRequest {
        expected: f.project.clone(),
        binding: f.project.roots()[0].binding(),
        intent,
    };
    let rename = service
        .prepare(request(NameIntent::Rename {
            source: f.id("alias/recovery"),
            kind: EntryKind::Directory,
        }))
        .unwrap();
    let rejected = service.commit(&rename, Fixture::input("renamed"));
    assert!(
        matches!(
            &rejected,
            Err(NameFailure::Refused(ProjectError::NamePrivateStorage))
        ),
        "{rejected:?}"
    );
    let create = service
        .prepare(request(NameIntent::Create {
            parent: "alias/recovery".into(),
            kind: EntryKind::File,
        }))
        .unwrap();
    assert!(matches!(
        service.commit(&create, Fixture::input("new")),
        Err(NameFailure::Refused(ProjectError::NamePrivateStorage))
    ));
    assert_eq!(
        fs::read_to_string(storage.join("sentinel")).unwrap(),
        "private"
    );
    assert!(!private.join("renamed").exists());
    assert!(!storage.join("new").exists());
}
