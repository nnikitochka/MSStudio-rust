use super::*;
use crate::projects::tests::TestArea;
use std::fs;

#[test]
fn project_reads_only_candidate_files_without_mutating_sources() {
    let area = TestArea::new();
    let repo = area.repo();
    let root = area.dir("nbt-root");
    let project = repo.create("NBT").unwrap();
    let project = repo.add_root(&project.id(), "server", &root).unwrap();
    let root_id = project.roots()[0].id();
    let id = |name: &str| ProjectFileId::new(root_id, name.into());
    let bytes = [10, 0, 0, 0];
    for name in ["level.dat", "level.dat_old", "demo.nbt"] {
        fs::write(root.join(name), bytes).unwrap();
        assert!(project.probe_nbt(&id(name)).unwrap());
        assert_eq!(
            project.read_nbt(&id(name)).unwrap().unwrap().node_count(),
            1
        );
        assert_eq!(fs::read(root.join(name)).unwrap(), bytes);
    }
    fs::write(root.join("notes.dat"), "\nnot NBT").unwrap();
    assert!(project.probe_nbt(&id("notes.dat")).unwrap());
    assert!(project.read_nbt(&id("notes.dat")).unwrap().is_err());
    assert!(!project.probe_nbt(&id("level.mca")).unwrap());
    assert!(project.read_nbt(&id("../outside.nbt")).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("level.dat"), root.join("link.nbt")).unwrap();
        assert!(project.read_nbt(&id("link.nbt")).is_err());
    }
}

#[cfg(target_os = "linux")]
mod saving {
    use super::*;
    use crate::projects::{RecoveryRepository, RootMaintenance};
    use flate2::{Compression, GzBuilder, write::ZlibEncoder};
    use std::{
        io::Write,
        os::unix::fs::{MetadataExt, PermissionsExt, symlink},
        path::{Path, PathBuf},
    };

    // Именованный корень и один TAG_Int x: 1.
    const ORIGINAL: &[u8] = &[
        10, 0, 4, b'r', b'o', b'o', b't', 3, 0, 1, b'x', 0, 0, 0, 1, 0,
    ];

    struct Fixture {
        area: TestArea,
        root: PathBuf,
        project: Project,
        source: ProjectFileId,
    }

    impl Fixture {
        fn new(bytes: &[u8]) -> Self {
            let area = TestArea::new();
            let repo = area.repo();
            let root = area.dir("nbt-save-root");
            let project = repo.create("NBT save").unwrap();
            let project = repo.add_root(&project.id(), "server", &root).unwrap();
            let source = ProjectFileId::new(project.roots()[0].id(), "level.dat".into());
            fs::write(root.join(source.relative_path()), bytes).unwrap();
            Self {
                area,
                root,
                project,
                source,
            }
        }

        fn file(&self) -> PathBuf {
            self.root.join(self.source.relative_path())
        }

        fn open(&self) -> NbtSnapshot {
            self.project.open_nbt(&self.source).unwrap().unwrap()
        }

        fn no_temps(&self) {
            assert!(fs::read_dir(&self.root).unwrap().all(|entry| {
                !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".msstudio-write-")
            }));
        }
    }

    fn prepare(snapshot: &NbtSnapshot, value: u8) -> PreparedNbt {
        let doc = snapshot.document();
        let projection = doc.project_json().unwrap();
        assert!(projection.text.contains("\"x\": 1"));
        let text = projection
            .text
            .replace("\"x\": 1", &format!("\"x\": {value}"));
        doc.prepare_json(&text, None).unwrap()
    }

    fn unchanged(snapshot: &NbtSnapshot) -> PreparedNbt {
        let doc = snapshot.document();
        let projection = doc.project_json().unwrap();
        let prepared = doc.prepare_json(&projection.text, None).unwrap();
        assert!(prepared.bytes().is_none());
        prepared
    }

    #[test]
    fn exact_nbt_roundtrip_raw_gzip_zlib_preserves_root_and_attributes() {
        let mut gzip = GzBuilder::new()
            .filename("original-name")
            .mtime(12345)
            .write(Vec::new(), Compression::default());
        gzip.write_all(ORIGINAL).unwrap();
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::default());
        zlib.write_all(ORIGINAL).unwrap();
        for bytes in [
            ORIGINAL.to_vec(),
            gzip.finish().unwrap(),
            zlib.finish().unwrap(),
        ] {
            let f = Fixture::new(&bytes);
            fs::set_permissions(f.file(), fs::Permissions::from_mode(0o640)).unwrap();
            let metadata = fs::metadata(f.file()).unwrap();
            let snapshot = f.open();
            assert_eq!(snapshot.source(), &f.source);
            assert_eq!(snapshot.binding(), &f.project.roots()[0].binding());
            assert_eq!(snapshot.project(), f.project.id());
            let noop = f.project.save_nbt(&snapshot, unchanged(&snapshot)).unwrap();
            assert_eq!(fs::read(f.file()).unwrap(), bytes);
            assert_eq!(fs::metadata(f.file()).unwrap().ino(), metadata.ino());
            assert_eq!(noop.stamp, snapshot.stamp);
            let prepared = prepare(&noop, 2);
            let expected = prepared.bytes().unwrap().to_vec();
            let saved = f.project.save_nbt(&noop, prepared).unwrap();
            assert_eq!(fs::read(f.file()).unwrap(), expected);
            let current = f.open();
            assert_eq!(saved.stamp, current.stamp);
            assert_eq!(saved.digest, current.digest);
            assert_eq!(
                saved.document().compression(),
                snapshot.document().compression()
            );
            assert_eq!(
                saved.document().name(saved.document().root()).as_deref(),
                Some("root")
            );
            assert!(
                current
                    .document()
                    .project_json()
                    .unwrap()
                    .text
                    .contains("\"x\": 2")
            );
            let metadata_after = fs::metadata(f.file()).unwrap();
            assert_eq!(metadata_after.mode() & 0o777, 0o640);
            assert_eq!(metadata_after.uid(), metadata.uid());
            assert_eq!(metadata_after.gid(), metadata.gid());
            assert_ne!(metadata_after.ino(), metadata.ino());
            // Старый снимок нельзя снова использовать после публикации.
            assert_eq!(
                f.project
                    .save_nbt(&snapshot, prepare(&snapshot, 3))
                    .unwrap_err(),
                ProjectError::SaveConflict
            );
            assert_eq!(fs::read(f.file()).unwrap(), expected);
            f.no_temps();
        }
    }

    #[test]
    fn nbt_rejects_foreign_preparation_external_edit_and_wrong_digest() {
        let f = Fixture::new(ORIGINAL);
        let source = f.open();
        let other = f.open();
        assert_eq!(
            f.project.save_nbt(&source, prepare(&other, 2)).unwrap_err(),
            ProjectError::SaveConflict,
        );
        let wrong = [0; 32];
        assert_eq!(
            super::super::super::edit::linux::replace_nbt(
                &f.root,
                Path::new("level.dat"),
                &source.stamp,
                &wrong,
                None,
                &wrong
            )
            .unwrap_err(),
            ProjectError::SaveConflict,
        );
        let mut external = ORIGINAL.to_vec();
        external[14] = 7;
        fs::write(f.file(), &external).unwrap();
        assert_eq!(
            f.project
                .save_nbt(&source, prepare(&source, 2))
                .unwrap_err(),
            ProjectError::SaveConflict,
        );
        assert_eq!(
            f.project.save_nbt(&source, unchanged(&source)).unwrap_err(),
            ProjectError::SaveConflict,
        );
        assert_eq!(fs::read(f.file()).unwrap(), external);
        f.no_temps();
    }

    #[test]
    fn nbt_rejects_catalog_relink_and_symbolic_substitution() {
        let f = Fixture::new(ORIGINAL);
        let source = f.open();
        let next = f.area.dir("relinked");
        let target = next.join("level.dat");
        fs::write(&target, ORIGINAL).unwrap();
        let repo = f.area.repo();
        // Журнал обязан быть приватным независимо от umask процесса тестов.
        let journal_path = f.area.dir("journal");
        fs::set_permissions(&journal_path, fs::Permissions::from_mode(0o700)).unwrap();
        let journal = RecoveryRepository::new(journal_path);
        let relinked = RootMaintenance::new(&repo, &journal)
            .relink(&f.project, f.source.root_id(), &next)
            .unwrap();
        assert_eq!(
            relinked.save_nbt(&source, prepare(&source, 2)).unwrap_err(),
            ProjectError::RootBindingChanged,
        );
        assert_eq!(fs::read(f.file()).unwrap(), ORIGINAL);
        assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
        fs::remove_file(f.file()).unwrap();
        symlink(&target, f.file()).unwrap();
        assert_eq!(
            f.project
                .save_nbt(&source, prepare(&source, 2))
                .unwrap_err(),
            ProjectError::SaveConflict,
        );
        assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
        f.no_temps();
    }

    #[test]
    fn nbt_respects_hard_links_special_mode_and_advisory_locks() {
        let f = Fixture::new(ORIGINAL);
        let alias = f.root.join("alias.nbt");
        fs::hard_link(f.file(), &alias).unwrap();
        let snapshot = f.open();
        assert_eq!(
            f.project
                .save_nbt(&snapshot, prepare(&snapshot, 2))
                .unwrap_err(),
            ProjectError::SaveUnsupported,
        );
        assert_eq!(fs::read(&alias).unwrap(), ORIGINAL);
        fs::remove_file(alias).unwrap();
        fs::set_permissions(f.file(), fs::Permissions::from_mode(0o4640)).unwrap();
        let snapshot = f.open();
        assert_eq!(
            f.project
                .save_nbt(&snapshot, prepare(&snapshot, 2))
                .unwrap_err(),
            ProjectError::SaveUnsupported,
        );
        fs::set_permissions(f.file(), fs::Permissions::from_mode(0o640)).unwrap();
        let snapshot = f.open();
        let locked = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(f.file())
            .unwrap();
        locked.try_lock().unwrap();
        assert_eq!(
            f.project
                .save_nbt(&snapshot, prepare(&snapshot, 2))
                .unwrap_err(),
            ProjectError::SaveConflict,
        );
        drop(locked);
        assert_eq!(fs::read(f.file()).unwrap(), ORIGINAL);
        f.no_temps();
    }
}
