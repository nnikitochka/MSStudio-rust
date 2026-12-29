use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

// Каждый тест обходит собственную папку, а не дерево проекта или домашний каталог.
struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "msstudio-project-scan-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("test directory: {error}"),
            }
        }
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn dir(&self, path: &str) {
        fs::create_dir(self.path().join(path)).unwrap();
    }

    fn file(&self, path: &str) {
        fs::write(self.path().join(path), b"\xff not a valid configuration").unwrap();
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.path());
    }
}

#[test]
fn cancelled_nested_scan_returns_no_partial_tree_and_next_scan_is_complete() {
    use std::cell::Cell;

    let fixture = TestDir::new();
    fixture.dir("plugins");
    fixture.dir("plugins/Example");
    for i in 0..256 {
        fixture.file(&format!("plugins/Example/{i}.yml"));
    }

    // Отмена во время обхода единственной широкой вложенной ветви, не до запуска.
    // Детерминированная подача сигнала вместо sleep и гонки со скоростью диска.
    let probes = Cell::new(0);
    let cancel = || {
        probes.set(probes.get() + 1);
        probes.get() == 32
    };
    let interrupted = ProjectTree::scan_registered_root(fixture.path(), &cancel).unwrap_err();
    assert_eq!(interrupted.kind(), io::ErrorKind::Interrupted);
    let full = ProjectTree::scan_registered_root(fixture.path(), &|| false).unwrap();
    let NodeKind::Directory { children } = full.entries()[0].kind() else {
        panic!("plugins");
    };
    let NodeKind::Directory { children } = children[0].kind() else {
        panic!("Example");
    };
    assert!(!full.is_partial());
    assert_eq!(children.len(), 256);
}

#[test]
fn live_partial_snapshot_keeps_only_the_unreadable_previous_branch() {
    let fixture = TestDir::new();
    fixture.dir("unreadable");
    fixture.file("unreadable/known.yml");
    fixture.dir("accessible");
    fixture.file("accessible/old.yml");
    let mut previous = ProjectTree::scan(fixture.path()).unwrap();
    let known = previous
        .entries
        .iter_mut()
        .find(|node| node.name() == "unreadable")
        .unwrap();
    let NodeKind::Directory { children: old } = &mut known.kind else {
        panic!("directory")
    };
    let mut old = Some(std::mem::take(old));

    fs::remove_file(fixture.path().join("unreadable/known.yml")).unwrap();
    fs::remove_file(fixture.path().join("accessible/old.yml")).unwrap();
    fixture.file("accessible/new.yml");
    let mut latest = ProjectTree::scan(fixture.path()).unwrap();
    // Воспроизводим именно отказ сканера, независимо от euid тестов.
    latest.issues.push(ScanIssue {
        relative_path: "unreadable".into(),
        kind: ScanIssueKind::Io(io::ErrorKind::PermissionDenied),
    });
    let accepted = latest.preserve_unreadable(|path| {
        assert_eq!(path, Path::new("unreadable"));
        old.take()
    });
    assert!(accepted && latest.is_partial());
    let children = |index: usize| {
        let NodeKind::Directory { children } = &latest.entries()[index].kind else {
            panic!("directory")
        };
        children
            .iter()
            .map(|node| node.relative_path().to_path_buf())
            .collect::<Vec<_>>()
    };
    assert_eq!(children(0), [PathBuf::from("accessible/new.yml")]);
    assert_eq!(children(1), [PathBuf::from("unreadable/known.yml")]);

    latest.issues.push(ScanIssue {
        relative_path: PathBuf::new(),
        kind: ScanIssueKind::Io(io::ErrorKind::PermissionDenied),
    });
    assert!(!latest.preserve_unreadable(|_| panic!("root unknown")));
}
#[test]
fn nested_tree_is_sorted_and_uses_stable_relative_paths() {
    let fixture = TestDir::new();
    fixture.file("z.bin");
    fixture.dir("zzz");
    fixture.file("server.ProPERties");
    fixture.dir("plugins");
    fixture.dir("plugins/Essentials");
    fixture.file("plugins/Essentials/настройки.YmL");
    fixture.file("plugins/Essentials/config.TOML");
    fixture.file("plugins/vanilla.json");
    let tree = ProjectTree::scan(fixture.path()).unwrap();

    assert_eq!(tree.root(), fixture.path());
    assert!(!tree.is_partial());
    assert_eq!(
        tree.entries()
            .iter()
            .map(ProjectNode::name)
            .collect::<Vec<_>>(),
        ["plugins", "zzz", "server.ProPERties", "z.bin"],
    );
    assert!(matches!(
        tree.entries()[2].kind(),
        NodeKind::File(FileKind::Properties)
    ));
    assert!(matches!(
        tree.entries()[3].kind(),
        NodeKind::File(FileKind::Other)
    ));

    let NodeKind::Directory { children } = tree.entries()[0].kind() else {
        panic!("plugins is a directory");
    };
    assert!(matches!(children[1].kind(), NodeKind::File(FileKind::Json)));
    let NodeKind::Directory { children } = children[0].kind() else {
        panic!("plugins/Essentials is a directory");
    };
    assert_eq!(children.len(), 2);
    assert_eq!(
        children[1].relative_path(),
        Path::new("plugins/Essentials/настройки.YmL"),
    );
    assert!(matches!(children[0].kind(), NodeKind::File(FileKind::Toml)));
    assert!(matches!(children[1].kind(), NodeKind::File(FileKind::Yaml)));
}

#[test]
fn categorizes_common_config_extensions_without_guessing_other_types() {
    for (name, kind) in [
        ("PaPeR.YaML", FileKind::Yaml),
        ("settings.Json5", FileKind::Json5),
        ("settings.InI", FileKind::Ini),
        ("velocity.CONF", FileKind::Hocon),
        ("server.HOCON", FileKind::Hocon),
        ("start.SH", FileKind::Shell),
        ("start.BaT", FileKind::Batch),
        ("settings.CFG", FileKind::Conf),
        ("README.md", FileKind::Text),
        ("latest.LOG", FileKind::Text),
        ("ops.json.backup", FileKind::Other),
        ("motd", FileKind::Other),
        (".yml", FileKind::Other),
    ] {
        assert_eq!(FileKind::from_path(Path::new(name)), kind);
    }
}

#[test]
fn reports_invalid_roots_and_accepts_empty_projects() {
    let fixture = TestDir::new();
    let tree = ProjectTree::scan(fixture.path()).unwrap();
    assert!(tree.entries().is_empty());
    assert!(!tree.is_partial());
    assert_eq!(
        ProjectTree::scan(fixture.path().join("missing"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound,
    );
    fixture.file("regular.yml");
    assert_eq!(
        ProjectTree::scan(fixture.path().join("regular.yml"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotADirectory,
    );
    assert!(ProjectTree::scan("").is_err());
}

#[test]
fn bounds_entry_count_and_distinguishes_an_exact_fit() {
    let fixture = TestDir::new();
    fixture.file("a.properties");
    fixture.file("b.yml");
    let limits = || ScanLimits {
        entries: 2,
        depth: 4,
        issues: 2,
    };
    let tree = ProjectTree::scan_with_limits(fixture.path(), limits()).unwrap();
    assert_eq!(tree.entries().len(), 2);
    assert!(!tree.is_partial());

    fixture.file("c.toml");
    let tree = ProjectTree::scan_with_limits(fixture.path(), limits()).unwrap();
    assert_eq!(tree.entries().len(), 2);
    assert!(tree.is_partial());
    assert_eq!(
        tree.issues(),
        &[ScanIssue {
            relative_path: PathBuf::new(),
            kind: ScanIssueKind::EntryLimit
        }],
    );
}

#[test]
fn bounds_recursion_and_retained_issues() {
    let fixture = TestDir::new();
    for path in ["a", "a/deep", "b", "b/deep", "c", "c/deep"] {
        fixture.dir(path);
    }
    let tree = ProjectTree::scan_with_limits(
        fixture.path(),
        ScanLimits {
            entries: 10,
            depth: 0,
            issues: 1,
        },
    )
    .unwrap();
    assert_eq!(tree.entries().len(), 3);
    assert!(tree.is_partial());
    assert_eq!(tree.issues().len(), 1);
    assert_eq!(tree.issues()[0].kind, ScanIssueKind::DepthLimit);
    assert_eq!(tree.omitted_issues(), 2);
    for entry in tree.entries() {
        assert!(matches!(entry.kind(), NodeKind::Directory { children } if children.is_empty()));
    }
}

#[cfg(unix)]
#[test]
fn skips_cyclic_broken_file_and_directory_symlinks() {
    use std::os::unix::fs::symlink;

    let fixture = TestDir::new();
    let unrelated = TestDir::new();
    unrelated.file("outside.yaml");
    fixture.file("inside.yml");
    fixture.dir("plugins");
    symlink(fixture.path(), fixture.path().join("plugins/loop")).unwrap();
    symlink(unrelated.path(), fixture.path().join("outside")).unwrap();
    symlink(
        unrelated.path().join("outside.yaml"),
        fixture.path().join("alias.yaml"),
    )
    .unwrap();
    symlink("missing", fixture.path().join("broken")).unwrap();

    let tree = ProjectTree::scan(fixture.path()).unwrap();
    assert_eq!(tree.entries().len(), 2);
    assert_eq!(tree.entries()[0].name(), "plugins");
    assert!(
        matches!(tree.entries()[0].kind(), NodeKind::Directory { children } if children.is_empty())
    );
    assert_eq!(tree.entries()[1].name(), "inside.yml");
    assert!(!tree.is_partial());
    assert!(ProjectTree::scan(fixture.path().join("outside")).is_err());
    assert!(ProjectTree::scan(fixture.path().join("outside/.")).is_err());
}

#[cfg(unix)]
#[test]
fn skipped_entries_still_count_towards_the_scan_budget() {
    use std::os::unix::fs::symlink;

    let fixture = TestDir::new();
    for name in ["one", "two", "three"] {
        symlink("missing", fixture.path().join(name)).unwrap();
    }

    let tree = ProjectTree::scan_with_limits(
        fixture.path(),
        ScanLimits {
            entries: 2,
            depth: 4,
            issues: 2,
        },
    )
    .unwrap();
    assert!(tree.entries().is_empty());
    assert!(tree.is_partial());
    assert_eq!(tree.issues()[0].kind, ScanIssueKind::EntryLimit);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn replacing_a_listed_directory_with_a_link_cannot_escape_the_project() {
    use std::os::unix::fs::symlink;

    let fixture = TestDir::new();
    let unrelated = TestDir::new();
    unrelated.file("outside.yaml");
    fixture.dir("plugins");
    let mut directory = Directory::open_root(fixture.path()).unwrap();
    let entry = directory.next_entry().unwrap().unwrap();
    assert!(matches!(entry.kind, EntryKind::Directory));

    fs::remove_dir(fixture.path().join("plugins")).unwrap();
    symlink(unrelated.path(), fixture.path().join("plugins")).unwrap();
    assert!(directory.open_child(&entry.name).is_err());
}

#[cfg(unix)]
#[test]
fn unreadable_directory_is_reported_but_unreadable_file_contents_are_not_needed() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = TestDir::new();
    fixture.dir("blocked");
    fixture.file("only-name.YAML");
    let blocked = fixture.path().join("blocked");
    let denied = fs::Permissions::from_mode(0o000);
    fs::set_permissions(&blocked, denied.clone()).unwrap();
    fs::set_permissions(fixture.path().join("only-name.YAML"), denied).unwrap();
    // У root доступ может сохраняться даже при mode 000.
    let denied_by_os = fs::read_dir(&blocked).is_err();
    let scan = ProjectTree::scan(fixture.path());
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700)).unwrap();
    let tree = scan.unwrap();
    assert_eq!(tree.entries().len(), 2);
    assert!(matches!(
        tree.entries()[1].kind(),
        NodeKind::File(FileKind::Yaml)
    ));
    if denied_by_os {
        assert_eq!(
            tree.issues(),
            &[ScanIssue {
                relative_path: PathBuf::from("blocked"),
                kind: ScanIssueKind::Io(io::ErrorKind::PermissionDenied),
            }],
        );
    }
}

#[cfg(unix)]
#[test]
fn preserves_non_utf8_names_without_lossy_conversion() {
    use std::os::unix::ffi::OsStrExt;

    let fixture = TestDir::new();
    let name = OsStr::from_bytes(b"config-\xff.YML");
    fs::write(fixture.path().join(name), []).unwrap();
    let tree = ProjectTree::scan(fixture.path()).unwrap();
    assert_eq!(tree.entries()[0].name(), name);
    assert!(matches!(
        tree.entries()[0].kind(),
        NodeKind::File(FileKind::Yaml)
    ));
}

#[test]
fn root_build_cache_is_hidden_with_the_platform_case_rules() {
    for (name, hidden) in [(".msstudio", true), (".MSSTUDIO", cfg!(windows))] {
        let fixture = TestDir::new();
        fixture.dir(name);
        fixture.file(&format!("{name}/artifacts.json"));
        fixture.dir(".msstudio-neighbor");
        fixture.file(".msstudio-neighbor/user.yml");
        let tree = ProjectTree::scan(fixture.path()).unwrap();
        assert_eq!(
            tree.entries().iter().any(|entry| entry.name() == name),
            !hidden
        );
        assert!(
            tree.entries()
                .iter()
                .any(|entry| entry.name() == ".msstudio-neighbor")
        );

        let files =
            registered_directory_files(fixture.path(), Some(OsStr::new(name)), 10, 10, |_| true);
        if hidden {
            assert_eq!(files.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        } else {
            assert_eq!(files.unwrap(), [PathBuf::from("artifacts.json")]);
        }
    }
}
