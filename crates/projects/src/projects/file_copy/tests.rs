use super::*;
use crate::projects::{RootMaintenance, tests::TestArea};
use std::{
    ffi::OsStr,
    fs,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, symlink},
    },
    path::Path,
};

struct Fixture {
    area: TestArea,
    repo: ProjectRepository,
    recovery: RecoveryRepository,
    project: Project,
    from: PathBuf,
    to: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let area = TestArea::new();
        let repo = area.repo();
        let from = area.dir("source");
        let to = area.dir("target");
        fs::create_dir(to.join("nested")).unwrap();
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "one", &from).unwrap();
        let project = repo.add_root(&project.id(), "two", &to).unwrap();
        let recovery = RecoveryRepository::new(area.dir("config").join("recovery"));
        Self {
            area,
            repo,
            recovery,
            project,
            from,
            to,
        }
    }
    fn service(&self) -> FileCopy<'_> {
        FileCopy::new(&self.repo, &self.recovery)
    }
    fn copy_request(&self, name: &Path) -> CopyRequest {
        let root = &self.project.roots()[0];
        CopyRequest {
            expected: self.project.clone(),
            binding: root.binding(),
            source: ProjectFileId::new(root.id(), name.to_path_buf()),
            protected: Vec::new(),
        }
    }
    fn paste_request(&self, folder: Option<&Path>) -> PasteRequest {
        let root = &self.project.roots()[1];
        PasteRequest {
            expected: self.project.clone(),
            binding: root.binding(),
            folder: folder.map(Path::to_path_buf),
            protected: Vec::new(),
            alias_candidates: Vec::new(),
        }
    }
}
#[test]
fn same_project_cross_root_exact_bytes_repeated_paste_and_no_replace() {
    let f = Fixture::new();
    let name = Path::new(OsStr::from_bytes(b"config-\xff.txt"));
    let source = f.from.join(name);
    fs::write(&source, b"binary\0\xff").unwrap();
    let before = fs::metadata(&source).unwrap().ino();
    let copied = f.service().prepare(f.copy_request(name)).unwrap();
    let first = f.service().paste(&copied, &f.paste_request(None)).unwrap();
    assert_eq!(first.destination.relative_path(), name);
    assert_eq!(fs::read(f.to.join(name)).unwrap(), b"binary\0\xff");
    assert_ne!(fs::metadata(f.to.join(name)).unwrap().ino(), before);
    assert_eq!(
        f.service().paste(&copied, &f.paste_request(None)),
        Err(ProjectError::CopyExists)
    );
    let second = f
        .service()
        .paste(&copied, &f.paste_request(Some(Path::new("nested"))))
        .unwrap();
    assert_eq!(
        second.destination.relative_path(),
        Path::new("nested").join(name)
    );
    assert_eq!(
        fs::read(f.to.join("nested").join(name)).unwrap(),
        b"binary\0\xff"
    );
    assert_eq!(fs::read(source).unwrap(), b"binary\0\xff");
    assert_eq!(f.repo.open(&f.project.id()).unwrap(), f.project);
}
#[test]
fn stale_source_and_binding_invalid_destination_refuse_without_copy() {
    let f = Fixture::new();
    fs::write(f.from.join("x"), "original").unwrap();
    let request = f.copy_request(Path::new("x"));
    let copied = f.service().prepare(request.clone()).unwrap();
    fs::rename(f.from.join("x"), f.from.join("preserved")).unwrap();
    fs::write(f.from.join("x"), "replacement").unwrap();
    assert_eq!(
        f.service().paste(&copied, &f.paste_request(None)),
        Err(ProjectError::CopyChanged)
    );
    let copied = f.service().prepare(request.clone()).unwrap();
    let mut same_dir = f.paste_request(None);
    same_dir.binding = request.binding.clone();
    assert_eq!(
        f.service().paste(&copied, &same_dir),
        Err(ProjectError::CopyExists)
    );
    symlink(f.area.dir("outside"), f.to.join("link")).unwrap();
    assert!(
        f.service()
            .paste(&copied, &f.paste_request(Some(Path::new("link"))))
            .is_err()
    );
    assert!(
        f.service()
            .paste(&copied, &f.paste_request(Some(Path::new("../outside"))))
            .is_err()
    );
    assert!(!f.to.join("x").exists());
    let replacement = f.area.dir("relocated");
    RootMaintenance::new(&f.repo, &f.recovery)
        .relink(&f.project, f.project.roots()[1].id(), &replacement)
        .unwrap();
    assert_eq!(
        f.service().paste(&copied, &f.paste_request(None)),
        Err(ProjectError::RootBindingChanged)
    );
    assert_eq!(fs::read_to_string(f.from.join("x")).unwrap(), "replacement");
    assert_eq!(
        fs::read_to_string(f.from.join("preserved")).unwrap(),
        "original"
    );
    assert!(!replacement.join("x").exists());
}
#[test]
fn source_and_absent_destination_drafts_and_non_regular_source_block() {
    let f = Fixture::new();
    fs::write(f.from.join("x"), "original").unwrap();
    let request = f.copy_request(Path::new("x"));
    let mut dirty = request.clone();
    dirty.protected.push(dirty.source.clone());
    assert_eq!(f.service().prepare(dirty), Err(ProjectError::CopyHasDraft));
    let copied = f.service().prepare(request.clone()).unwrap();
    f.recovery
        .record_draft(&f.project, &request.source, "original", "draft", None)
        .unwrap();
    assert_eq!(
        f.service().paste(&copied, &f.paste_request(None)),
        Err(ProjectError::CopyHasDraft)
    );
    assert_eq!(fs::read_to_string(f.from.join("x")).unwrap(), "original");
    f.recovery
        .commit_draft(&f.project, &request.source, "original", "draft")
        .unwrap();
    let copied = f.service().prepare(request.clone()).unwrap();
    let destination = ProjectFileId::new(f.project.roots()[1].id(), "x".into());
    fs::write(f.to.join("x"), "baseline").unwrap();
    f.recovery
        .record_draft(&f.project, &destination, "baseline", "target draft", None)
        .unwrap();
    fs::remove_file(f.to.join("x")).unwrap();
    assert_eq!(
        f.service().paste(&copied, &f.paste_request(None)),
        Err(ProjectError::CopyHasDraft)
    );
    assert!(!f.to.join("x").exists());
    symlink(f.from.join("x"), f.from.join("link")).unwrap();
    fs::create_dir(f.from.join("folder")).unwrap();
    assert!(
        f.service()
            .prepare(f.copy_request(Path::new("link")))
            .is_err()
    );
    assert!(
        f.service()
            .prepare(f.copy_request(Path::new("folder")))
            .is_err()
    );
}
