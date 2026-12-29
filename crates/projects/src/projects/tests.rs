use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

pub(super) struct TestArea(PathBuf);

impl TestArea {
    pub(super) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "msstudio-projects-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(fs::canonicalize(path).unwrap()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("test directory: {error}"),
            }
        }
    }

    pub(super) fn repo(&self) -> ProjectRepository {
        ProjectRepository::new(self.0.join("metadata"))
    }

    pub(super) fn dir(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }
}

impl Drop for TestArea {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn bounded_hocon_reader_preserves_disk_encoding_and_rejects_escape() {
    let area = TestArea::new();
    let repo = area.repo();
    let root = area.dir("bounded");
    let text = "\u{feff}title=у\r\n";
    fs::write(root.join("a.conf"), text).unwrap();
    let project = repo.create("Bounded").unwrap();
    let project = repo.add_root(&project.id(), "Build", &root).unwrap();
    let source = |path: &str| ProjectFileId::new(project.roots()[0].id(), path.into());
    fs::write(root.join("invalid.conf"), [0xff, 0xff]).unwrap();
    assert_eq!(
        project.read_text_limited_metered(&source("invalid.conf"), 2),
        (Err(ProjectError::InvalidText), 2)
    );
    assert_eq!(
        project
            .read_text_limited(&source("a.conf"), text.len())
            .unwrap(),
        text
    );
    assert_eq!(
        project.read_text_limited(&source("a.conf"), text.len() - 1),
        Err(ProjectError::FileTooLarge)
    );
    assert_eq!(
        project.read_text_limited(&source("../a.conf"), usize::MAX),
        Err(ProjectError::InvalidFilePath)
    );
}

#[test]
fn persists_named_projects_and_independent_roots_across_reopen() {
    let area = TestArea::new();
    let repo = area.repo();
    assert!(repo.list().unwrap().is_empty());
    assert!(!repo.storage_path().exists());
    let project = repo.create("  TerraCube  ").unwrap();
    let other = repo.create("Another").unwrap();
    let game = area.dir("game");
    let proxy = area.dir("proxy");
    fs::write(game.join("server.properties"), "motd=Game").unwrap();
    fs::write(proxy.join("server.properties"), "motd=Proxy").unwrap();
    let project = repo.add_root(&project.id(), "Игровая", &game).unwrap();
    let project = repo.add_root(&project.id(), "Прокси", &proxy).unwrap();
    let other = repo.add_root(&other.id(), "Игра", &game).unwrap();
    drop(repo);

    let reopened = area.repo();
    assert_eq!(reopened.list().unwrap(), [other.clone(), project.clone()]);
    assert_eq!(reopened.open(&project.id()).unwrap(), project);
    assert_eq!(project.name(), "TerraCube");
    assert_ne!(project.roots()[0].id(), project.roots()[1].id());
    assert_ne!(project.roots()[0].id(), other.roots()[0].id());
    let ids: Vec<_> = project
        .roots()
        .iter()
        .map(|root| ProjectFileId::new(root.id(), "server.properties".into()))
        .collect();
    assert_ne!(ids[0], ids[1]);
    assert_eq!(project.read_text(&ids[0]).unwrap(), "motd=Game");
    assert_eq!(project.read_text(&ids[1]).unwrap(), "motd=Proxy");
    assert_eq!(
        project.read_text(&ProjectFileId::new(
            other.roots()[0].id(),
            "server.properties".into()
        )),
        Err(ProjectError::RootNotFound),
    );
    assert_eq!(
        project
            .scan_root(&ids[0].root_id())
            .unwrap()
            .entries()
            .len(),
        1
    );
    assert_eq!(fs::read_dir(game).unwrap().count(), 1);
    assert_eq!(fs::read_dir(proxy).unwrap().count(), 1);
}

#[test]
fn rejects_duplicates_invalid_names_and_overlapping_storage() {
    let area = TestArea::new();
    let repo = area.repo();
    assert_eq!(repo.create(" "), Err(ProjectError::InvalidName));
    assert!(!repo.storage_path().exists());
    let project = repo.create("Сервер").unwrap();
    assert_eq!(
        repo.create("сервер"),
        Err(ProjectError::DuplicateProjectName)
    );
    let root = area.dir("server");
    let other = area.dir("other");
    let project = repo.add_root(&project.id(), "Лобби", &root).unwrap();
    assert_eq!(
        repo.add_root(&project.id(), "лобби", &other),
        Err(ProjectError::DuplicateRootName),
    );
    assert_eq!(
        repo.add_root(&project.id(), "Другое", &root),
        Err(ProjectError::DuplicateRootPath),
    );
    assert_eq!(
        repo.add_root(&project.id(), "Нет", &area.0.join("missing")),
        Err(ProjectError::InvalidRoot),
    );
    assert_eq!(
        repo.add_root(&project.id(), "Общий", &area.0),
        Err(ProjectError::RootOverlapsStorage),
    );
    assert_eq!(
        repo.add_root(&project.id(), "Метаданные", repo.storage_path()),
        Err(ProjectError::RootOverlapsStorage),
    );
    assert_eq!(repo.open(&project.id()).unwrap(), project);
}

#[test]
fn disallows_adding_more_than_the_root_limit() {
    let area = TestArea::new();
    let repo = area.repo();
    let mut project = repo.create("Project").unwrap();
    for i in 0..MAX_ROOTS {
        let name = format!("root-{i}");
        let root = area.dir(&name);
        project = repo.add_root(&project.id(), &name, &root).unwrap();
    }
    assert_eq!(
        repo.add_root(&project.id(), "Another", &area.dir("extra")),
        Err(ProjectError::RootLimit),
    );
    assert_eq!(repo.open(&project.id()).unwrap(), project);
}

#[test]
fn missing_root_does_not_remove_project_or_other_roots() {
    let area = TestArea::new();
    let repo = area.repo();
    let project = repo.create("Project").unwrap();
    let gone = area.dir("gone");
    let live = area.dir("live");
    let project = repo.add_root(&project.id(), "Gone", &gone).unwrap();
    let project = repo.add_root(&project.id(), "Live", &live).unwrap();
    fs::remove_dir(gone).unwrap();
    let reopened = area.repo().open(&project.id()).unwrap();
    assert_eq!(reopened, project);
    assert!(matches!(
        reopened.scan_root(&project.roots()[0].id()),
        Err(ProjectError::Io(io::ErrorKind::NotFound))
    ));
    assert!(
        reopened
            .scan_root(&project.roots()[1].id())
            .unwrap()
            .entries()
            .is_empty()
    );
}

#[test]
fn rejects_corrupt_metadata_and_unknown_version_without_overwriting() {
    let area = TestArea::new();
    let repo = area.repo();
    repo.create("Project").unwrap();
    let catalog = repo.storage_path().join("projects.json");
    for invalid in [b"invalid".as_slice(), br#"{"version":123,"projects":[]}"#,
        br#"{"version":1,"projects":[{"id":1,"name":"A","roots":[]},{"id":1,"name":"B","roots":[]}]}"#] {
        fs::write(&catalog, invalid).unwrap();
        assert_eq!(repo.list(), Err(ProjectError::InvalidMetadata));
        assert_eq!(repo.create("New"), Err(ProjectError::InvalidMetadata));
        assert_eq!(fs::read(&catalog).unwrap(), invalid);
    }
    let file = fs::File::create(&catalog).unwrap();
    file.set_len(1024 * 1024 + 1).unwrap();
    assert_eq!(repo.list(), Err(ProjectError::MetadataTooLarge));
}

#[test]
fn concurrent_creation_serializes_without_lost_projects_or_ids() {
    let area = TestArea::new();
    let repo = area.repo();
    let reader = {
        let repo = repo.clone();
        std::thread::spawn(move || {
            let mut last_count = 0;
            for _ in 0..64 {
                let count = repo.list().unwrap().len();
                assert!(count >= last_count);
                last_count = count;
                std::thread::yield_now();
            }
        })
    };
    let threads: Vec<_> = (0..8)
        .map(|i| {
            let repo = repo.clone();
            std::thread::spawn(move || repo.create(&format!("Project {i}")).unwrap().id())
        })
        .collect();
    let mut ids: Vec<_> = threads
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    reader.join().unwrap();
    assert_eq!(ids.len(), 8);
    assert_eq!(repo.list().unwrap().len(), 8);
    assert_eq!(fs::read_dir(repo.storage_path()).unwrap().count(), 2);
}

#[cfg(unix)]
#[test]
fn failed_save_preserves_the_previous_catalog() {
    use std::os::unix::fs::PermissionsExt;

    let area = TestArea::new();
    let repo = area.repo();
    let project = repo.create("Existing").unwrap();
    let catalog = repo.storage_path().join("projects.json");
    let previous = fs::read(&catalog).unwrap();
    fs::set_permissions(repo.storage_path(), fs::Permissions::from_mode(0o500)).unwrap();
    let denied = fs::File::create(repo.storage_path().join("probe")).is_err();
    let update = repo.create("New");
    fs::set_permissions(repo.storage_path(), fs::Permissions::from_mode(0o700)).unwrap();
    if denied {
        assert_eq!(
            update,
            Err(ProjectError::Io(io::ErrorKind::PermissionDenied))
        );
        assert_eq!(fs::read(catalog).unwrap(), previous);
        assert_eq!(repo.list().unwrap(), [project]);
    }
}

#[test]
fn bounds_reading_and_rejects_binary_and_traversal() {
    let area = TestArea::new();
    let repo = area.repo();
    let project = repo.create("Project").unwrap();
    let root = area.dir("server");
    let outside = area.dir("outside");
    fs::write(outside.join("private.yml"), b"outside").unwrap();
    let project = repo.add_root(&project.id(), "Server", &root).unwrap();
    let id = project.roots()[0].id();
    let open = |name| project.read_text(&ProjectFileId::new(id, PathBuf::from(name)));

    fs::write(root.join("config.xml"), "<settings />").unwrap();
    fs::write(
        root.join("large.yml"),
        vec![b'a'; MAX_FILE_BYTES as usize + 1],
    )
    .unwrap();
    fs::write(root.join("limit.yml"), vec![b'a'; MAX_FILE_BYTES as usize]).unwrap();
    fs::write(root.join("binary.yml"), [0xff]).unwrap();
    fs::write(root.join("embedded-nul.yml"), b"text\0").unwrap();
    fs::write(root.join("server.jar"), b"PK\x03\x04\0").unwrap();
    fs::write(root.join("utf16.txt"), [0xff, 0xfe, b'a', 0]).unwrap();
    fs::write(root.join("control.data"), b"pretend text\x1b").unwrap();
    fs::write(root.join("control.yaml"), "pretend text\u{7f}\u{9b}").unwrap();
    fs::create_dir(root.join("directory.yml")).unwrap();
    assert_eq!(open("config.xml").unwrap(), "<settings />");
    assert_eq!(open("limit.yml").unwrap().len(), MAX_FILE_BYTES as usize);
    assert_eq!(open("large.yml"), Err(ProjectError::FileTooLarge));
    assert_eq!(open("binary.yml"), Err(ProjectError::InvalidText));
    assert_eq!(open("embedded-nul.yml"), Err(ProjectError::InvalidText));
    for path in ["server.jar", "utf16.txt", "control.data", "control.yaml"] {
        let source = ProjectFileId::new(id, path.into());
        let (result, bytes) = project.read_text_metered(&source);
        assert_eq!(result, Err(ProjectError::InvalidText));
        assert_eq!(bytes as u64, fs::metadata(root.join(path)).unwrap().len());
    }
    assert!(open("directory.yml").is_err());
    assert_eq!(
        open("../outside/private.yml"),
        Err(ProjectError::InvalidFilePath)
    );
    assert_eq!(
        project.read_text(&ProjectFileId::new(id, outside.join("private.yml"))),
        Err(ProjectError::InvalidFilePath),
    );
    assert_eq!(fs::read(root.join("config.xml")).unwrap(), b"<settings />");
}

#[test]
fn reads_utf8_by_content_including_extensionless_and_empty_files() {
    let area = TestArea::new();
    let repo = area.repo();
    let project = repo.create("Project").unwrap();
    let root = area.dir("server");
    let project = repo.add_root(&project.id(), "Server", &root).unwrap();
    let id = project.roots()[0].id();
    let text = "\u{feff}текст 🚀\r\n\tразделители\u{b}\u{c}\u{85}\r\n";
    for (name, data) in [
        ("motd", text),
        ("README.md", "# Описание\n"),
        ("start.sh", "#!/bin/sh\n"),
        ("notes.foo", text),
        (".env", "NAME=local\n"),
        ("empty", ""),
        ("text-named-binary.bin", "это текст\n"),
    ] {
        let source = ProjectFileId::new(id, name.into());
        fs::write(root.join(name), data).unwrap();
        let (result, bytes) = project.read_text_metered(&source);
        assert_eq!(result.unwrap(), data, "{name}");
        assert_eq!(bytes, data.len(), "{name}");
    }
}

#[cfg(unix)]
#[test]
fn rejects_symlink_roots_children_and_files_and_preserves_non_utf8_paths() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;

    let area = TestArea::new();
    let repo = area.repo();
    let project = repo.create("Project").unwrap();
    let outside = area.dir("outside");
    fs::write(outside.join("private.yml"), b"outside").unwrap();
    let root = area.0.join(std::ffi::OsStr::from_bytes(b"server-\xff"));
    fs::create_dir(&root).unwrap();
    symlink(&outside, root.join("linked-dir")).unwrap();
    symlink(outside.join("private.yml"), root.join("linked.yml")).unwrap();
    symlink(&outside, area.0.join("root-link")).unwrap();
    assert_eq!(
        repo.add_root(&project.id(), "Link", &area.0.join("root-link")),
        Err(ProjectError::InvalidRoot),
    );
    let name = std::ffi::OsStr::from_bytes(b"config-\xff.yml");
    fs::write(root.join(name), b"inside").unwrap();
    let project = repo.add_root(&project.id(), "Server", &root).unwrap();
    let reopened = area.repo().open(&project.id()).unwrap();
    let id = reopened.roots()[0].id();
    assert_eq!(reopened.roots()[0].path(), root);
    assert_eq!(
        reopened
            .read_text(&ProjectFileId::new(id, name.into()))
            .unwrap(),
        "inside"
    );
    for path in ["linked.yml", "linked-dir/private.yml"] {
        assert!(
            reopened
                .read_text(&ProjectFileId::new(id, path.into()))
                .is_err()
        );
    }
    assert_eq!(reopened.scan_root(&id).unwrap().entries().len(), 1);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn replaced_registered_ancestor_cannot_redirect_scan_or_read() {
    use std::os::unix::fs::symlink;

    let area = TestArea::new();
    let repo = area.repo();
    let project = repo.create("Project").unwrap();
    let root = area.dir("ancestor/server");
    let outside = area.dir("outside/server");
    fs::write(root.join("config.yml"), b"inside").unwrap();
    fs::write(outside.join("config.yml"), b"outside").unwrap();
    let project = repo.add_root(&project.id(), "Server", &root).unwrap();
    let id = project.roots()[0].id();
    fs::rename(area.0.join("ancestor"), area.0.join("moved")).unwrap();
    symlink(area.0.join("outside"), area.0.join("ancestor")).unwrap();
    assert!(project.scan_root(&id).is_err());
    assert!(
        project
            .read_text(&ProjectFileId::new(id, "config.yml".into()))
            .is_err()
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn refuses_named_pipe_without_waiting_for_a_writer() {
    use rustix::fs::{CWD, FileType, Mode, mknodat};

    let area = TestArea::new();
    let repo = area.repo();
    let project = repo.create("Project").unwrap();
    let root = area.dir("server");
    let pipe = root.join("pipe.yml");
    mknodat(CWD, &pipe, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0).unwrap();
    let project = repo.add_root(&project.id(), "Server", &root).unwrap();
    let id = project.roots()[0].id();
    assert!(
        project
            .read_text(&ProjectFileId::new(id, "pipe.yml".into()))
            .is_err()
    );
    assert!(project.scan_root(&id).unwrap().entries().is_empty());
}

#[test]
fn root_maintenance_preserves_identity_and_never_reuses_ids() {
    let area = TestArea::new();
    let repo = area.repo();
    let old = area.dir("old");
    let other = area.dir("other");
    let moved = area.0.join("moved");
    fs::write(old.join("config.yml"), "keep: true").unwrap();
    fs::write(other.join("config.yml"), "other: true").unwrap();
    let project = repo.create("Builds").unwrap();
    let project = repo.add_root(&project.id(), "Main", &old).unwrap();
    let project = repo.add_root(&project.id(), "Other", &other).unwrap();
    let root = project.roots()[0].id();
    let other_id = project.roots()[1].id();
    let old_binding = project.roots()[0].binding();
    let journal = RecoveryRepository::new(area.0.join("drafts"));
    let service = RootMaintenance::new(&repo, &journal);
    // Legacy metadata lacked the high-water field.
    let catalog = repo.storage_path().join("projects.json");
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&fs::read(&catalog).unwrap()).unwrap();
    legacy.as_object_mut().unwrap().remove("root_high_water");
    fs::write(&catalog, serde_json::to_vec(&legacy).unwrap()).unwrap();
    fs::rename(&old, &moved).unwrap();
    assert_eq!(
        service.relink(&project, root, &other),
        Err(ProjectError::DuplicateRootPath)
    );
    assert_eq!(
        service.relink(&project, root, &old),
        Err(ProjectError::InvalidRoot)
    );
    assert_eq!(
        service.relink(&project, root, repo.storage_path()),
        Err(ProjectError::RootOverlapsStorage)
    );
    assert_eq!(repo.open(&project.id()).unwrap(), project);
    let repaired = service.relink(&project, root, &moved).unwrap();
    assert_eq!(repaired.roots()[0].id(), root);
    assert_eq!(repaired.roots()[0].name(), "Main");
    assert_eq!(repaired.roots()[0].path(), moved);
    assert_eq!(repaired.roots()[1], project.roots()[1]);
    assert_eq!(
        repaired.check_binding(&old_binding),
        Err(ProjectError::RootBindingChanged)
    );
    assert_eq!(
        service.remove(&project, root),
        Err(ProjectError::RootBindingChanged)
    );
    assert_eq!(service.relink(&repaired, root, &moved).unwrap(), repaired);
    let repaired = service.remove(&repaired, other_id).unwrap();
    let empty = service.remove(&repaired, root).unwrap();
    assert!(empty.roots().is_empty());
    drop(repo);
    let repo = area.repo();
    let new = repo.add_root(&empty.id(), "Again", &other).unwrap();
    assert!(new.roots()[0].id() > other_id);
    assert_eq!(
        fs::read_to_string(moved.join("config.yml")).unwrap(),
        "keep: true"
    );
    assert_eq!(
        fs::read_to_string(other.join("config.yml")).unwrap(),
        "other: true"
    );
    assert!(!old.exists());
}

#[cfg(target_os = "linux")]
#[test]
fn root_maintenance_never_detaches_existing_durable_draft() {
    let area = TestArea::new();
    let repo = area.repo();
    let old = area.dir("old");
    fs::write(old.join("config.yml"), "before").unwrap();
    let project = repo.create("Build").unwrap();
    let project = repo.add_root(&project.id(), "Main", &old).unwrap();
    let root = project.roots()[0].id();
    let file = ProjectFileId::new(root, "config.yml".into());
    let journal = RecoveryRepository::new(area.0.join("drafts"));
    journal
        .record_draft(&project, &file, "before", "draft", None)
        .unwrap();
    let moved = area.0.join("moved");
    fs::rename(&old, &moved).unwrap();
    let service = RootMaintenance::new(&repo, &journal);
    assert_eq!(
        service.relink(&project, root, &moved),
        Err(ProjectError::RootHasDrafts)
    );
    assert_eq!(
        service.remove(&project, root),
        Err(ProjectError::RootHasDrafts)
    );
    assert_eq!(repo.open(&project.id()).unwrap(), project);
    assert_eq!(
        journal
            .recover(&project, &file, None)
            .unwrap()
            .unwrap()
            .text,
        "draft"
    );
    assert_eq!(
        fs::read_to_string(moved.join("config.yml")).unwrap(),
        "before"
    );
    fs::rename(&moved, &old).unwrap();
    repo.with_project(&project.id(), |current| {
        journal.commit_draft(current, &file, "before", "draft")
    })
    .unwrap();
    fs::rename(&old, &moved).unwrap();
    let linked = service.relink(&project, root, &moved).unwrap();
    assert_eq!(linked.read_text(&file).unwrap(), "draft");
    assert!(journal.list(&linked).unwrap().is_empty());
}

#[test]
fn run_settings_are_per_root_cas_and_legacy_absence_is_preserved() {
    let area = TestArea::new();
    let repo = area.repo();
    let project = repo.create("Run").unwrap();
    let project = repo
        .add_root(&project.id(), "Game", &area.dir("game"))
        .unwrap();
    let project = repo
        .add_root(&project.id(), "Proxy", &area.dir("proxy"))
        .unwrap();
    let a = project.roots()[0].binding();
    let b = project.roots()[1].binding();
    assert_eq!(repo.load_run_settings(project.id(), &a).unwrap(), None);
    assert_eq!(repo.load_run_settings(project.id(), &b).unwrap(), None);
    assert!(ServerRunSettings::legacy().jvm_arguments().is_empty());
    let saved = ServerRunSettings {
        program: vec!["--label two words".into(), "dup".into(), "dup".into()],
        ..Default::default()
    };
    let snapshot = repo
        .save_run_settings(project.id(), &a, None, saved.clone())
        .unwrap();
    assert_eq!(snapshot.roots()[1].run_settings(), None);
    assert_eq!(
        area.repo().load_run_settings(project.id(), &a).unwrap(),
        Some(saved.clone())
    );
    assert_eq!(
        area.repo()
            .save_run_settings(project.id(), &a, None, ServerRunSettings::legacy()),
        Err(ProjectError::RunSettingsChanged)
    );
    let second = ServerRunSettings::legacy();
    repo.save_run_settings(project.id(), &b, None, second.clone())
        .unwrap();
    assert_eq!(
        repo.load_run_settings(project.id(), &a).unwrap(),
        Some(saved.clone())
    );
    assert_eq!(
        repo.load_run_settings(project.id(), &b).unwrap(),
        Some(second)
    );
    let journal = RecoveryRepository::new(area.0.join("drafts"));
    let moved = area.dir("moved");
    let repaired = RootMaintenance::new(&repo, &journal)
        .relink(&repo.open(&project.id()).unwrap(), a.id(), &moved)
        .unwrap();
    assert_eq!(
        repo.load_run_settings(project.id(), &a),
        Err(ProjectError::RootBindingChanged)
    );
    assert_eq!(
        repo.save_run_settings(project.id(), &a, Some(&saved), ServerRunSettings::legacy()),
        Err(ProjectError::RootBindingChanged)
    );
    assert_eq!(repaired.roots()[0].run_settings(), Some(&saved));
}

#[cfg(unix)]
#[test]
fn run_settings_java_is_explicit_local_executable_and_reads_bounded_release() {
    use std::os::unix::fs::PermissionsExt;
    let area = TestArea::new();
    let root = area.dir("server");
    let home = area.dir("jdk");
    fs::create_dir(home.join("bin")).unwrap();
    let java = home.join("bin/java");
    fs::write(&java, b"#!/bin/sh\nexit 99\n").unwrap();
    assert_eq!(
        validate_local_java(&home, &root),
        Err(RunSettingsError::Java)
    );
    fs::set_permissions(&java, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        home.join("release"),
        b"JAVA_VERSION=\"21.0.4\"\nIMPLEMENTOR=\"Test Vendor\"\n",
    )
    .unwrap();
    let candidate = validate_local_java(&home, &root).unwrap();
    assert_eq!(candidate.path, java);
    assert_eq!(candidate.label, "Java 21.0.4");
    fs::write(home.join("release"), vec![b'x'; 17 * 1024]).unwrap();
    assert_eq!(validate_local_java(&java, &root).unwrap().label, "jdk (?)");
    assert_eq!(
        validate_local_java(&java, &home),
        Err(RunSettingsError::Java)
    );
    assert_eq!(
        validate_local_java(Path::new("jdk/bin/java"), &root),
        Err(RunSettingsError::Java)
    );
    let repo = area.repo();
    let project = repo.create("Run").unwrap();
    let project = repo.add_root(&project.id(), "Game", &root).unwrap();
    let binding = project.roots()[0].binding();
    let settings = ServerRunSettings {
        java: JavaRuntime::Local(java.clone()),
        ..Default::default()
    };
    repo.save_run_settings(project.id(), &binding, None, settings.clone())
        .unwrap();
    fs::remove_file(java).unwrap();
    assert_eq!(
        repo.load_run_settings(project.id(), &binding).unwrap(),
        Some(settings.clone())
    );
    assert_eq!(
        repo.save_run_settings(project.id(), &binding, Some(&settings), settings.clone()),
        Err(ProjectError::InvalidRunSettings)
    );
}
