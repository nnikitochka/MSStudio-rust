use super::*;
use crate::projects::{RootMaintenance, tests::TestArea};
use std::{
    fs,
    os::unix::{
        ffi::OsStrExt,
        fs::{PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
};

struct Fixture {
    area: TestArea,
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
        let data = area.dir("xdg-data");
        let recovery = RecoveryRepository::new(area.dir("config").join("recovery"));
        let project = repo.create("Test").unwrap();
        let project = repo.add_root(&project.id(), "Main", &root).unwrap();
        let trash = TrashRepository::home_only(data.clone());
        Self {
            area,
            repo,
            recovery,
            trash,
            project,
            root,
            data,
        }
    }
    fn service(&self) -> FileDeletion<'_> {
        FileDeletion::new(&self.repo, &self.recovery, &self.trash)
    }
    fn request(&self, path: impl Into<PathBuf>) -> DeleteRequest {
        let root = &self.project.roots()[0];
        DeleteRequest {
            expected: self.project.clone(),
            binding: root.binding(),
            source: ProjectFileId::new(root.id(), path.into()),
            protected: Vec::new(),
            alias_candidates: Vec::new(),
        }
    }
    fn trash_path(&self) -> PathBuf {
        self.data.join("Trash")
    }
}

#[test]
fn exact_raw_path_and_bytes_are_preserved_by_native_home_trash() {
    use std::ffi::OsStr;
    let fixture = Fixture::new();
    let name = OsStr::from_bytes(b"cfg-% #\xff.txt");
    let file = fixture.root.join(name);
    fs::write(&file, b"binary\0\xff").unwrap();
    let service = fixture.service();
    let prepared = service.prepare(fixture.request(Path::new(name))).unwrap();
    assert_eq!(prepared.path(), file);
    assert!(!fixture.trash_path().exists());
    drop(prepared); // отмена/закрытие подтверждения не создаёт корзину
    assert!(file.exists() && !fixture.trash_path().exists());
    let prepared = service.prepare(fixture.request(Path::new(name))).unwrap();
    assert_eq!(
        service.commit(prepared).unwrap(),
        [fixture.request(Path::new(name)).source]
    );
    assert!(!file.exists());
    let moved = fs::read_dir(fixture.trash_path().join("files"))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(moved.len(), 1);
    assert_eq!(fs::read(moved[0].path()).unwrap(), b"binary\0\xff");
    let mut name = moved[0].file_name();
    name.push(".trashinfo");
    let info = fixture.trash_path().join("info").join(name);
    let metadata = fs::read_to_string(&info).unwrap();
    assert!(
        metadata.starts_with("[Trash Info]\nPath=/")
            && metadata.contains("/cfg-%25%20%23%FF.txt\nDeletionDate=")
    );
    assert_eq!(
        metadata
            .lines()
            .last()
            .unwrap()
            .strip_prefix("DeletionDate=")
            .unwrap()
            .len(),
        19
    );
    assert_eq!(
        fs::metadata(info).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn stale_file_or_binding_refuses_without_creating_trash() {
    let fixture = Fixture::new();
    let file = fixture.root.join("config.yml");
    fs::write(&file, "first").unwrap();
    let service = fixture.service();
    let prepared = service.prepare(fixture.request("config.yml")).unwrap();
    fs::rename(&file, fixture.root.join("preserved.yml")).unwrap();
    fs::write(&file, "other").unwrap();
    assert_eq!(
        service.commit(prepared),
        Err(DeleteFailure::Refused(ProjectError::DeleteChanged))
    );
    assert!(!fixture.trash_path().exists());
    assert_eq!(fs::read_to_string(&file).unwrap(), "other");
    let prepared = service.prepare(fixture.request("config.yml")).unwrap();
    let new = fixture.area.dir("new");
    fs::write(new.join("config.yml"), "other").unwrap();
    RootMaintenance::new(&fixture.repo, &fixture.recovery)
        .relink(&fixture.project, fixture.project.roots()[0].id(), &new)
        .unwrap();
    assert_eq!(
        service.commit(prepared),
        Err(DeleteFailure::Refused(ProjectError::RootBindingChanged))
    );
    assert!(file.exists() && new.join("config.yml").exists() && !fixture.trash_path().exists());
}

#[test]
fn durable_draft_in_another_project_appearing_after_prepare_blocks_commit() {
    let fixture = Fixture::new();
    fs::write(fixture.root.join("config.yml"), "before").unwrap();
    let other = fixture.repo.create("Other").unwrap();
    let other = fixture
        .repo
        .add_root(&other.id(), "Alias", &fixture.root)
        .unwrap();
    let service = fixture.service();
    let prepared = service.prepare(fixture.request("config.yml")).unwrap();
    let source = ProjectFileId::new(other.roots()[0].id(), "config.yml".into());
    fixture
        .recovery
        .record_draft(&other, &source, "before", "draft", None)
        .unwrap();
    assert_eq!(
        service.commit(prepared),
        Err(DeleteFailure::Refused(ProjectError::DeleteHasDraft))
    );
    assert!(matches!(
        service.prepare(fixture.request("config.yml")),
        Err(ProjectError::DeleteHasDraft)
    ));
    assert_eq!(
        fixture
            .recovery
            .recover(&other, &source, None)
            .unwrap()
            .unwrap()
            .text,
        "draft"
    );
    assert!(!fixture.trash_path().exists());
    assert_eq!(
        fs::read_to_string(fixture.root.join("config.yml")).unwrap(),
        "before"
    );
}

#[test]
fn invalid_shape_and_unsafe_trash_fail_closed() {
    let fixture = Fixture::new();
    let file = fixture.root.join("ordinary");
    fs::write(&file, "data").unwrap();
    fs::create_dir(fixture.root.join("folder")).unwrap();
    symlink(&file, fixture.root.join("link")).unwrap();
    fs::hard_link(&file, fixture.root.join("hardlink")).unwrap();
    fs::create_dir_all(fixture.root.join("nested/.msstudio")).unwrap();
    fs::write(
        fixture.root.join("nested/.msstudio/artifacts.json"),
        "cache",
    )
    .unwrap();
    let service = fixture.service();
    for path in [
        "folder",
        "link",
        "hardlink",
        "ordinary",
        "../outside",
        "nested/.msstudio/artifacts.json",
    ] {
        assert!(service.prepare(fixture.request(path)).is_err(), "{path}");
    }
    fs::remove_file(fixture.root.join("hardlink")).unwrap();
    let outside = fixture.area.dir("outside");
    fs::write(outside.join("x"), "keep").unwrap();
    symlink(&outside, fixture.root.join("redirect")).unwrap();
    assert!(service.prepare(fixture.request("redirect/x")).is_err());
    fs::create_dir(fixture.trash_path()).unwrap();
    fs::set_permissions(fixture.trash_path(), fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(
        service.prepare(fixture.request("ordinary")),
        Err(ProjectError::DeleteTrashUnavailable)
    );
    fs::set_permissions(fixture.trash_path(), fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&outside, fixture.trash_path().join("files")).unwrap();
    assert_eq!(
        service.prepare(fixture.request("ordinary")),
        Err(ProjectError::DeleteTrashUnavailable)
    );
    assert_eq!(fs::read_to_string(file).unwrap(), "data");
    assert_eq!(fs::read_to_string(outside.join("x")).unwrap(), "keep");
}

#[test]
fn nested_roots_return_all_lexical_aliases_and_protect_dirty_alias() {
    let mut fixture = Fixture::new();
    let nested = fixture.root.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("same.txt"), "same").unwrap();
    fixture.project = fixture
        .repo
        .add_root(&fixture.project.id(), "Nested", &nested)
        .unwrap();
    let alias = ProjectFileId::new(fixture.project.roots()[1].id(), "same.txt".into());
    let mut request = fixture.request("nested/same.txt");
    request.protected.push(alias.clone());
    assert!(matches!(
        fixture.service().prepare(request),
        Err(ProjectError::DeleteHasDraft)
    ));
    let request = fixture.request("nested/same.txt");
    let prepared = fixture.service().prepare(request.clone()).unwrap();
    let aliases = fixture.service().commit(prepared).unwrap();
    assert_eq!(aliases, [request.source, alias]);
    assert!(!nested.join("same.txt").exists());
}

/// Доп. сценарий запускается только в новой private user/mount namespace.
#[test]
#[ignore = "requires isolated user/mount namespace, see verification report"]
fn bind_mount_aliases_are_protected_and_reconciled() {
    use std::process::Command;
    assert_eq!(
        std::env::var("MSSTUDIO_PRIVATE_TEST_MOUNT_NS").as_deref(),
        Ok("1")
    );
    let mut fixture = Fixture::new();
    fs::write(fixture.root.join("same.txt"), "base").unwrap();
    let alias_path = fixture.area.dir("bind-alias");
    assert!(
        Command::new("mount")
            .arg("--bind")
            .arg(&fixture.root)
            .arg(&alias_path)
            .status()
            .unwrap()
            .success()
    );
    struct Mount(PathBuf);
    impl Drop for Mount {
        fn drop(&mut self) {
            assert!(
                std::process::Command::new("umount")
                    .arg(&self.0)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }
    let _mount = Mount(alias_path.clone());
    fixture.project = fixture
        .repo
        .add_root(&fixture.project.id(), "Bind alias", &alias_path)
        .unwrap();
    let alias = ProjectFileId::new(fixture.project.roots()[1].id(), "same.txt".into());
    let mut request = fixture.request("same.txt");
    request.protected.push(alias.clone());
    assert!(matches!(
        fixture.service().prepare(request),
        Err(ProjectError::DeleteHasDraft)
    ));
    fixture
        .recovery
        .record_draft(&fixture.project, &alias, "base", "draft", None)
        .unwrap();
    assert!(matches!(
        fixture.service().prepare(fixture.request("same.txt")),
        Err(ProjectError::DeleteHasDraft)
    ));
    fixture
        .recovery
        .commit_draft(&fixture.project, &alias, "base", "draft")
        .unwrap();
    let mut request = fixture.request("same.txt");
    request.alias_candidates.push(alias.clone());
    let prepared = fixture.service().prepare(request.clone()).unwrap();
    assert!(prepared.aliases().contains(&alias));
    assert_eq!(
        fixture.service().commit(prepared).unwrap(),
        [request.source, alias]
    );
    assert!(!fixture.root.join("same.txt").exists());
    assert!(!alias_path.join("same.txt").exists());
}
