use std::{
    cell::Cell,
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};

use super::*;
use crate::{project_files::NodeKind, projects::ProjectRepository};

struct Fixture {
    area: PathBuf,
    repo: ProjectRepository,
    project: Project,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let area = loop {
            let path = std::env::temp_dir().join(format!(
                "msstudio-config-search-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            match fs::create_dir(&path) {
                Ok(()) => break fs::canonicalize(path).unwrap(),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(err) => panic!("{err}"),
            }
        };
        let repo = ProjectRepository::new(area.join("metadata"));
        let project = repo.create("Тест").unwrap();
        Self {
            area,
            repo,
            project,
        }
    }

    fn add_root(&mut self, name: &str) -> PathBuf {
        let path = self.area.join(name);
        fs::create_dir(&path).unwrap();
        self.project = self.repo.add_root(&self.project.id(), name, &path).unwrap();
        path
    }

    fn scope(&self, incomplete: usize) -> SearchScope {
        fn collect(
            nodes: &[crate::project_files::ProjectNode],
            root: crate::projects::ServerRootId,
            out: &mut Vec<ProjectFileId>,
        ) {
            for node in nodes {
                match node.kind() {
                    NodeKind::Directory { children } => collect(children, root, out),
                    NodeKind::File(_) => {
                        out.push(ProjectFileId::new(root, node.relative_path().into()))
                    }
                }
            }
        }

        let mut files = Vec::new();
        for root in self.project.roots() {
            let tree = self.project.scan_root(&root.id()).unwrap();
            collect(tree.entries(), root.id(), &mut files);
        }
        SearchScope::from_sources(self.project.clone(), &files, incomplete)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.area);
    }
}

#[test]
fn matches_across_registered_roots_preserving_file_id_and_unicode_ranges() {
    let mut fixture = Fixture::new();
    let game = fixture.add_root("game");
    let proxy = fixture.add_root("proxy");
    fs::create_dir(game.join("nested")).unwrap();
    fs::write(
        game.join("nested/config.YAML"),
        "заголовок: МИР и мир\r\n\r\nпусто\r\n",
    )
    .unwrap();
    fs::create_dir(proxy.join("nested")).unwrap();
    fs::write(proxy.join("nested/config.YAML"), "Привет=мИр\n").unwrap();

    let scope = fixture.scope(0);
    let report = search(&scope, "мир", || false).unwrap();
    assert_eq!(report.examined_files, 2);
    assert_eq!(report.hits.len(), 3);
    assert!(!report.is_partial());
    let first = &report.hits[0];
    assert_eq!(first.line, 1);
    assert_eq!(first.column, "заголовок: ".chars().count() + 1);
    assert_eq!(&first.snippet[first.snippet_range.clone()], "МИР");
    assert_eq!(
        first.line_range,
        "заголовок: ".len().."заголовок: МИР".len()
    );
    assert_eq!(
        &report.hits[1].snippet[report.hits[1].snippet_range.clone()],
        "мир"
    );
    assert_ne!(first.file.root_id(), report.hits[2].file.root_id());
    assert_eq!(
        first.file.relative_path(),
        report.hits[2].file.relative_path()
    );
}

#[test]
fn expanded_unicode_lowercase_maps_back_to_original_and_snippet_is_bounded() {
    let line = format!("{}İдо🙂тЕКст{}", "Я".repeat(200), "β".repeat(200));
    let mut matches = Vec::new();
    visit_line_matches(&line, "i\u{307}до🙂текст", |column, range| {
        matches.push((column, range));
        true
    });
    let (column, range) = matches.pop().unwrap();
    assert_eq!(column, 201);
    assert_eq!(&line[range.clone()], "İдо🙂тЕКст");
    let (preview, selected) = snippet(&line, &range);
    assert!(preview.starts_with('…') && preview.ends_with('…'));
    assert_eq!(&preview[selected], "İдо🙂тЕКст");
    assert!(preview.chars().count() < 130);

    // Один исходный символ может расшириться на несколько кодовых точек.
    let mut pieces = Vec::new();
    visit_line_matches("İ", "\u{307}", |_, range| {
        pieces.push(range);
        true
    });
    assert_eq!(pieces.len(), 1);
    assert_eq!(pieces[0], 0.."İ".len());
}

#[test]
fn searches_config_formats_but_not_logs_worlds_or_binary_extensions() {
    let mut fixture = Fixture::new();
    let root = fixture.add_root("game");
    for extension in [
        "properties",
        "yml",
        "yaml",
        "toml",
        "json",
        "json5",
        "ini",
        "conf",
        "HOCON",
        "SH",
        "BAT",
        "cfg",
        "XML",
        "txt",
        "log",
        "md",
        "jar",
        "mca",
        "custom",
    ] {
        fs::write(root.join(format!("settings.{extension}")), "needle").unwrap();
    }
    fs::write(root.join("settings"), "needle").unwrap();
    fs::create_dir(root.join("logs")).unwrap();
    fs::write(root.join("logs/settings.txt"), "needle").unwrap();
    for world in ["world", "my-custom-world"] {
        fs::create_dir_all(root.join(world).join("stats")).unwrap();
        fs::write(root.join(world).join("stats/player.json"), "needle").unwrap();
        fs::write(root.join(world).join("paper-world.yml"), "needle").unwrap();
    }
    fs::write(root.join("my-custom-world/level.dat"), [0u8]).unwrap();

    let scope = fixture.scope(0);
    assert_eq!(scope.file_count(), 16);
    let report = search(&scope, "NEEDLE", || false).unwrap();
    assert_eq!(report.hits.len(), 16);
    assert_eq!(
        report
            .hits
            .iter()
            .filter(|hit| {
                hit.file
                    .relative_path()
                    .file_name()
                    .is_some_and(|name| name == "paper-world.yml")
            })
            .count(),
        2
    );
    assert!(
        !report
            .hits
            .iter()
            .any(|hit| { hit.file.relative_path().components().count() > 2 })
    );
}

#[test]
fn unreadable_or_oversized_content_and_partial_roots_have_honest_report() {
    let mut fixture = Fixture::new();
    let root = fixture.add_root("game");
    fs::write(root.join("valid.ini"), "needle").unwrap();
    fs::write(root.join("embedded-nul.ini"), b"needle\0more").unwrap();
    fs::write(root.join("invalid.ini"), b"needle\xff").unwrap();
    let oversized = fs::File::create(root.join("large.yml")).unwrap();
    oversized.set_len(1024 * 1024 + 1).unwrap();
    let scope = fixture.scope(1);
    let report = search(&scope, "needle", || false).unwrap();
    assert_eq!(report.hits.len(), 1);
    assert_eq!(report.skipped_files, 3);
    assert_eq!(report.incomplete_roots, 1);
    assert!(report.is_partial());
}

#[cfg(unix)]
#[test]
fn replaced_file_and_subtree_symlinks_are_not_read() {
    use std::os::unix::fs::symlink;
    let mut fixture = Fixture::new();
    let root = fixture.add_root("game");
    let outside = fixture.area.join("private");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("config.yml"), "needle").unwrap();
    fs::write(root.join("config.yml"), "local").unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/config.yml"), "local").unwrap();
    let scope = fixture.scope(0);

    fs::remove_file(root.join("config.yml")).unwrap();
    symlink(outside.join("config.yml"), root.join("config.yml")).unwrap();
    fs::remove_dir_all(root.join("nested")).unwrap();
    symlink(&outside, root.join("nested")).unwrap();
    let report = search(&scope, "needle", || false).unwrap();
    assert!(report.hits.is_empty());
    assert_eq!(report.skipped_files, 2);
    assert!(report.is_partial());
}

#[test]
fn bounds_hits_and_can_stop_during_file_search() {
    let mut fixture = Fixture::new();
    let root = fixture.add_root("game");
    fs::write(root.join("test.yml"), "needle\n".repeat(1000)).unwrap();
    let scope = fixture.scope(0);
    let report = search(&scope, "needle", || false).unwrap();
    assert_eq!(report.hits.len(), MAX_MATCHES);
    assert!(report.limit_reached);
    let visits = Cell::new(0);
    assert!(
        search(&scope, "not-present", || {
            visits.set(visits.get() + 1);
            visits.get() >= 5
        })
        .is_none()
    );
}

#[test]
fn worker_coalesces_queries_and_discards_canceled_results() {
    let mut fixture = Fixture::new();
    let root = fixture.add_root("game");
    fs::write(root.join("test.yml"), "старый\nновый").unwrap();
    let scope = fixture.scope(0);
    let (wake, ready) = mpsc::sync_channel(4);
    let mut worker = SearchWorker::new(Ok(fixture.repo.clone()), move || {
        let _ = wake.try_send(());
    });
    let old = worker.submit(scope.clone(), "старый".into()).unwrap();
    let new = worker.submit(scope.clone(), "новый".into()).unwrap();
    assert_ne!(old, new);
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    let completion = worker.take_completion().unwrap();
    assert_eq!(completion.request, new);
    assert_eq!(completion.project, fixture.project.id());
    assert_eq!(completion.report.unwrap().hits[0].line, 2);
    assert!(worker.take_completion().is_none());

    worker.submit(scope.clone(), "старый".into()).unwrap();
    worker.cancel();
    assert!(
        ready
            .recv_timeout(DEBOUNCE + Duration::from_millis(100))
            .is_err()
    );
    assert!(worker.take_completion().is_none());

    let request = worker.submit(scope, "старый".into()).unwrap();
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(worker.take_completion().unwrap().request, request);
}

#[test]
fn search_uses_fresh_contents_of_snapshotted_paths() {
    let mut fixture = Fixture::new();
    let root = fixture.add_root("game");
    let path = root.join("config.toml");
    fs::write(&path, "original = true").unwrap();
    let scope = fixture.scope(0);
    fs::write(&path, "changed = true").unwrap();
    fs::write(root.join("new-file.toml"), "changed = true").unwrap();
    let report = search(&scope, "changed", || false).unwrap();
    assert_eq!(report.hits.len(), 1);
    assert_eq!(
        report.hits[0].file.relative_path(),
        Path::new("config.toml")
    );
    assert_eq!(
        search(&fixture.scope(0), "changed", || false)
            .unwrap()
            .hits
            .len(),
        2
    );
}

#[test]
fn failed_reads_cannot_bypass_total_io_budget() {
    let mut fixture = Fixture::new();
    let root = fixture.add_root("game");
    // Отказ после чтения большого бинарного файла с NUL не должен
    // позволить прочитать больше общего бюджета.
    for index in 0..70 {
        let file = fs::File::create(root.join(format!("{index:02}.yml"))).unwrap();
        file.set_len(MAX_FILE_BYTES).unwrap();
    }
    let report = search(&fixture.scope(0), "needle", || false).unwrap();
    assert!(report.limit_reached);
    assert_eq!(report.examined_files, MAX_TOTAL_BYTES / MAX_ATTEMPT_BYTES);
    assert_eq!(report.skipped_files, report.examined_files);
}

#[test]
fn tiny_invalid_files_do_not_consume_a_full_file_budget() {
    let mut fixture = Fixture::new();
    let root = fixture.add_root("game");
    for index in 0..70 {
        fs::write(root.join(format!("{index:02}.yml")), b"bad\0text").unwrap();
    }
    fs::write(root.join("last.yml"), "needle").unwrap();
    let report = search(&fixture.scope(0), "needle", || false).unwrap();
    assert!(!report.limit_reached);
    assert_eq!(report.skipped_files, 70);
    assert_eq!(report.hits.len(), 1);
}

#[test]
fn search_worker_rejects_scope_after_another_instance_relinks_or_removes() {
    use crate::projects::{RecoveryRepository, RootMaintenance};
    let mut fixture = Fixture::new();
    let old = fixture.add_root("old");
    fs::write(old.join("config.yml"), "secret-old").unwrap();
    let new = fixture.area.join("new");
    fs::create_dir(&new).unwrap();
    fs::write(new.join("config.yml"), "secret-new").unwrap();
    let scope = fixture.scope(0);
    let another = ProjectRepository::new(fixture.repo.storage_path().to_path_buf());
    let recovery = RecoveryRepository::new(fixture.area.join("drafts"));
    let service = RootMaintenance::new(&another, &recovery);
    let root = fixture.project.roots()[0].id();
    let linked = service.relink(&fixture.project, root, &new).unwrap();
    let (wake, ready) = mpsc::sync_channel(4);
    let mut worker = SearchWorker::new(Ok(fixture.repo.clone()), move || {
        let _ = wake.try_send(());
    });
    worker.submit(scope.clone(), "secret".into()).unwrap();
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(matches!(
        worker.take_completion().unwrap().report,
        Err(ProjectError::RootBindingChanged)
    ));
    fixture.project = linked;
    let scope = fixture.scope(0);
    service.remove(&fixture.project, root).unwrap();
    worker.submit(scope, "secret".into()).unwrap();
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(matches!(
        worker.take_completion().unwrap().report,
        Err(ProjectError::RootBindingChanged)
    ));
}

#[test]
fn content_scope_excludes_the_reserved_root_cache_even_in_explicit_sources() {
    let mut fixture = Fixture::new();
    fixture.add_root("game");
    let root = fixture.project.roots()[0].id();
    let sources = [
        ".msstudio/artifacts.json",
        ".MSSTUDIO/artifacts.json",
        ".msstudio-neighbor/config.yml",
        "plugins/.msstudio/config.yml",
    ]
    .map(|path| ProjectFileId::new(root, path.into()));
    let scope = SearchScope::from_sources(fixture.project.clone(), &sources, 0);
    assert!(!scope.files.contains(&sources[0]));
    assert_eq!(scope.files.contains(&sources[1]), !cfg!(windows));
    assert!(scope.files.contains(&sources[2]));
    assert!(scope.files.contains(&sources[3]));
}
