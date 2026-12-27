use super::*;
use crate::projects::{RootMaintenance, tests::TestArea};
use std::{
    ffi::OsStr,
    fs,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, symlink},
    },
};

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
        let repo = area.repo();
        let root = area.dir("server");
        fs::create_dir(root.join("dest")).unwrap();
        let recovery = RecoveryRepository::new(area.dir("config").join("recovery"));
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "root", &root).unwrap();
        Self {
            area,
            repo,
            recovery,
            project,
            root,
        }
    }
    fn service(&self) -> FileMovement<'_> {
        FileMovement::new(&self.repo, &self.recovery)
    }
    fn request(&self, name: &Path) -> MoveRequest {
        let root = &self.project.roots()[0];
        MoveRequest {
            expected: self.project.clone(),
            binding: root.binding(),
            source: ProjectFileId::new(root.id(), name.to_owned()),
            destination: ProjectFileId::new(
                root.id(),
                Path::new("dest").join(name.file_name().unwrap()),
            ),
            protected: Vec::new(),
            alias_candidates: Vec::new(),
        }
    }
}

#[test]
fn raw_name_bytes_inode_and_catalog_preserved_cancel_then_move() {
    let f = Fixture::new();
    let name = Path::new(OsStr::from_bytes(b"config-\xff.txt"));
    let source = f.root.join(name);
    let dest = f.root.join("dest").join(name);
    fs::write(&source, b"binary\0\xff").unwrap();
    let inode = fs::metadata(&source).unwrap().ino();
    let request = f.request(name);
    let prepared = f.service().prepare(request.clone()).unwrap();
    assert_eq!(prepared.source(), source);
    assert_eq!(prepared.destination(), dest);
    drop(prepared);
    assert!(source.exists() && !dest.exists());
    let prepared = f.service().prepare(request.clone()).unwrap();
    let moved = f.service().commit(prepared).unwrap();
    assert_eq!(moved.source_aliases, [request.source]);
    assert_eq!(moved.destination_aliases, [request.destination]);
    assert!(!source.exists());
    assert_eq!(fs::read(&dest).unwrap(), b"binary\0\xff");
    assert_eq!(fs::metadata(&dest).unwrap().ino(), inode);
    assert_eq!(f.repo.open(&f.project.id()).unwrap(), f.project);
}

#[test]
fn rejects_collision_noop_and_unsafe_shapes_without_overwrite() {
    let f = Fixture::new();
    let source = f.root.join("x");
    fs::write(&source, "first").unwrap();
    fs::write(f.root.join("dest/x"), "keep").unwrap();
    let request = f.request(Path::new("x"));
    assert_eq!(
        f.service().prepare(request.clone()),
        Err(ProjectError::MoveDestinationExists)
    );
    assert_eq!(fs::read_to_string(f.root.join("dest/x")).unwrap(), "keep");
    let mut noop = request.clone();
    noop.destination = noop.source.clone();
    assert_eq!(f.service().prepare(noop), Err(ProjectError::MoveInvalid));
    fs::remove_file(f.root.join("dest/x")).unwrap();
    symlink(f.root.join("dest"), f.root.join("link-dir")).unwrap();
    symlink(&source, f.root.join("link")).unwrap();
    fs::hard_link(&source, f.root.join("hard")).unwrap();
    assert!(f.service().prepare(request.clone()).is_err());
    assert!(f.service().prepare(f.request(Path::new("link"))).is_err());
    assert!(f.service().prepare(f.request(Path::new("dest"))).is_err());
    fs::remove_file(f.root.join("hard")).unwrap();
    let mut bad = request;
    bad.destination = ProjectFileId::new(bad.source.root_id(), "link-dir/x".into());
    assert!(f.service().prepare(bad.clone()).is_err());
    bad.destination = ProjectFileId::new(bad.source.root_id(), "../x".into());
    assert!(f.service().prepare(bad.clone()).is_err());
    bad.destination = ProjectFileId::new(bad.source.root_id(), "nested/.msstudio/x".into());
    assert!(f.service().prepare(bad).is_err());
    assert_eq!(fs::read_to_string(source).unwrap(), "first");
}

#[test]
fn stale_source_destination_parent_and_binding_refuse_commit() {
    let f = Fixture::new();
    let source = f.root.join("x");
    fs::write(&source, "first").unwrap();
    let request = f.request(Path::new("x"));
    let prepared = f.service().prepare(request.clone()).unwrap();
    fs::rename(&source, f.root.join("old")).unwrap();
    fs::write(&source, "second").unwrap();
    assert_eq!(
        f.service().commit(prepared),
        Err(MoveFailure::Refused(ProjectError::MoveChanged))
    );
    let prepared = f.service().prepare(request.clone()).unwrap();
    fs::rename(f.root.join("dest"), f.root.join("dest-old")).unwrap();
    fs::create_dir(f.root.join("dest")).unwrap();
    assert_eq!(
        f.service().commit(prepared),
        Err(MoveFailure::Refused(ProjectError::MoveChanged))
    );
    let prepared = f.service().prepare(request.clone()).unwrap();
    fs::write(f.root.join("dest/x"), "collision").unwrap();
    assert_eq!(
        f.service().commit(prepared),
        Err(MoveFailure::Refused(ProjectError::MoveDestinationExists))
    );
    assert_eq!(
        fs::read_to_string(f.root.join("dest/x")).unwrap(),
        "collision"
    );
    fs::remove_file(f.root.join("dest/x")).unwrap();
    let prepared = f.service().prepare(request).unwrap();
    let other = f.area.dir("other");
    RootMaintenance::new(&f.repo, &f.recovery)
        .relink(&f.project, f.project.roots()[0].id(), &other)
        .unwrap();
    assert_eq!(
        f.service().commit(prepared),
        Err(MoveFailure::Refused(ProjectError::RootBindingChanged))
    );
    assert_eq!(fs::read_to_string(source).unwrap(), "second");
    assert_eq!(fs::read_to_string(f.root.join("old")).unwrap(), "first");
}

#[test]
fn existing_source_or_missing_destination_draft_in_any_project_blocks() {
    let f = Fixture::new();
    let source = f.root.join("x");
    fs::write(&source, "first").unwrap();
    let request = f.request(Path::new("x"));
    let other = f.repo.create("other").unwrap();
    let other = f.repo.add_root(&other.id(), "alias", &f.root).unwrap();
    let ghost = ProjectFileId::new(other.roots()[0].id(), "dest/x".into());
    // Draft for destination may have been recorded before external deletion.
    fs::write(f.root.join("dest/x"), "baseline").unwrap();
    f.recovery
        .record_draft(&other, &ghost, "baseline", "draft", None)
        .unwrap();
    fs::remove_file(f.root.join("dest/x")).unwrap();
    assert_eq!(
        f.service().prepare(request.clone()),
        Err(ProjectError::MoveHasDraft)
    );
    assert_eq!(
        f.recovery
            .recover(&other, &ghost, None)
            .unwrap()
            .unwrap()
            .text,
        "draft"
    );
    fs::write(f.root.join("dest/x"), "baseline").unwrap();
    f.recovery
        .commit_draft(&other, &ghost, "baseline", "draft")
        .unwrap();
    fs::remove_file(f.root.join("dest/x")).unwrap();
    let prepared = f.service().prepare(request.clone()).unwrap();
    let old = ProjectFileId::new(other.roots()[0].id(), "x".into());
    f.recovery
        .record_draft(&other, &old, "first", "new draft", None)
        .unwrap();
    assert_eq!(
        f.service().commit(prepared),
        Err(MoveFailure::Refused(ProjectError::MoveHasDraft))
    );
    assert_eq!(fs::read_to_string(source).unwrap(), "first");
    assert!(!f.root.join("dest/x").exists());
}

#[test]
fn source_and_absent_destination_pending_refs_block_and_nested_aliases_reconcile() {
    let mut f = Fixture::new();
    fs::write(f.root.join("x"), "first").unwrap();
    f.project = f
        .repo
        .add_root(&f.project.id(), "nested", &f.root.join("dest"))
        .unwrap();
    let alias = ProjectFileId::new(f.project.roots()[1].id(), "x".into());
    let mut request = f.request(Path::new("x"));
    request.protected.push(alias.clone());
    assert_eq!(
        f.service().prepare(request.clone()),
        Err(ProjectError::MoveHasDraft)
    );
    request.protected = vec![request.source.clone()];
    assert_eq!(
        f.service().prepare(request.clone()),
        Err(ProjectError::MoveHasDraft)
    );
    request.protected.clear();
    let moved = f
        .service()
        .commit(f.service().prepare(request.clone()).unwrap())
        .unwrap();
    assert_eq!(moved.destination_aliases, [request.destination, alias]);
}

/// Runs only under freshly isolated user+mount namespace.
#[test]
#[ignore = "requires isolated user/mount namespace"]
fn bind_destination_draft_and_child_overmount_are_distinguished() {
    use std::process::Command;
    assert_eq!(
        std::env::var("MSSTUDIO_PRIVATE_TEST_MOUNT_NS").as_deref(),
        Ok("1")
    );
    struct Mount(PathBuf);
    impl Drop for Mount {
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
    let bind = |from: &Path, to: PathBuf| {
        assert!(
            Command::new("mount")
                .arg("--bind")
                .arg(from)
                .arg(&to)
                .status()
                .unwrap()
                .success()
        );
        Mount(to)
    };
    let mut f = Fixture::new();
    fs::write(f.root.join("x"), "first").unwrap();
    let alias = f.area.dir("alias");
    let _mount = bind(&f.root, alias.clone());
    f.project = f.repo.add_root(&f.project.id(), "bind", &alias).unwrap();
    let other = f.repo.create("other").unwrap();
    let other = f.repo.add_root(&other.id(), "alias", &alias).unwrap();
    let ghost = ProjectFileId::new(other.roots()[0].id(), "dest/x".into());
    fs::write(f.root.join("dest/x"), "base").unwrap();
    f.recovery
        .record_draft(&other, &ghost, "base", "draft", None)
        .unwrap();
    fs::remove_file(f.root.join("dest/x")).unwrap();
    let mut request = f.request(Path::new("x"));
    assert_eq!(
        f.service().prepare(request.clone()),
        Err(ProjectError::MoveHasDraft)
    );
    fs::write(f.root.join("dest/x"), "base").unwrap();
    f.recovery
        .commit_draft(&other, &ghost, "base", "draft")
        .unwrap();
    fs::remove_file(f.root.join("dest/x")).unwrap();
    let unrelated = f.area.dir("different").join("x");
    fs::write(&unrelated, "mount-only").unwrap();
    let child = bind(&unrelated, alias.join("x"));
    let bind_source = ProjectFileId::new(f.project.roots()[1].id(), "x".into());
    let bind_dest = ProjectFileId::new(f.project.roots()[1].id(), "dest/x".into());
    request.alias_candidates = vec![bind_source.clone(), bind_dest.clone()];
    let prepared = f.service().prepare(request.clone()).unwrap();
    assert!(!prepared.aliases().source_aliases.contains(&bind_source));
    assert!(prepared.aliases().destination_aliases.contains(&bind_dest));
    // Linux marks the underlying dentry as a mount point and may reject
    // rename with EBUSY. This is a safe refusal, not a reason to unlink/copy.
    match f.service().commit(prepared) {
        Ok(moved) => {
            assert!(!moved.source_aliases.contains(&bind_source));
            assert_eq!(fs::read_to_string(f.root.join("dest/x")).unwrap(), "first");
        }
        Err(MoveFailure::Refused(ProjectError::MoveUnavailable)) => {
            assert_eq!(fs::read_to_string(f.root.join("x")).unwrap(), "first");
            assert!(!f.root.join("dest/x").exists());
        }
        result => panic!("unexpected move result: {result:?}"),
    }
    assert_eq!(fs::read_to_string(alias.join("x")).unwrap(), "mount-only");
    drop(child);
    if f.root.join("x").exists() {
        let prepared = f.service().prepare(request).unwrap();
        assert!(prepared.aliases().source_aliases.contains(&bind_source));
        let moved = f.service().commit(prepared).unwrap();
        assert!(moved.source_aliases.contains(&bind_source));
        assert!(moved.destination_aliases.contains(&bind_dest));
    }
    assert!(!f.root.join("x").exists());
    assert_eq!(fs::read_to_string(alias.join("dest/x")).unwrap(), "first");
}

#[test]
#[ignore = "requires isolated user/mount namespace"]
fn different_mount_is_refused_without_copy_or_unlink() {
    use std::process::Command;
    assert_eq!(
        std::env::var("MSSTUDIO_PRIVATE_TEST_MOUNT_NS").as_deref(),
        Ok("1")
    );
    let f = Fixture::new();
    fs::write(f.root.join("x"), "first").unwrap();
    struct Mount(PathBuf);
    impl Drop for Mount {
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
    let dest = f.root.join("dest");
    assert!(
        Command::new("mount")
            .args(["-t", "tmpfs", "tmpfs"])
            .arg(&dest)
            .status()
            .unwrap()
            .success()
    );
    let _mount = Mount(dest);
    assert_eq!(
        f.service().prepare(f.request(Path::new("x"))),
        Err(ProjectError::MoveCrossMount)
    );
    assert_eq!(fs::read_to_string(f.root.join("x")).unwrap(), "first");
    assert!(!f.root.join("dest/x").exists());
}
