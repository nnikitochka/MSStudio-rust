use super::{DirectoryWatcher, WatchDirectory, WatchScope};
use std::time::Duration;
#[test]
fn hocon_content_reports_only_the_changed_file_after_creation() {
    use super::HoconChanges;
    let area = crate::projects::tests::TestArea::new();
    let repo = area.repo();
    let root = area.dir("build");
    std::fs::create_dir(root.join("nested")).unwrap();
    std::fs::write(root.join("nested/nearby.yml"), "old").unwrap();
    std::fs::write(root.join("nested/input.json"), "{}").unwrap();
    let project = repo.create("Hocon").unwrap();
    let project = repo.add_root(&project.id(), "Build", &root).unwrap();
    let scope = WatchScope {
        project: project.id(),
        binding: project.roots()[0].binding(),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watcher = DirectoryWatcher::new(WatchDirectory::Build, move || {
        let _ = tx.send(());
    })
    .unwrap();
    watcher.sync(Some(scope));
    let take = || {
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        watcher.take().unwrap()
    };
    assert!(take().available);

    let relative = std::path::PathBuf::from("nested/values.CoNf");
    let file = root.join(&relative);
    std::fs::write(&file, "old=1").unwrap();
    let event = take();
    assert!(event.available && !event.hocon_only);
    assert!(
        matches!(event.hocon, HoconChanges::Rescan)
            || event.hocon == HoconChanges::Paths(vec![relative.clone()])
    );

    // Соседний изменённый YAML не должен ни сбросить индекс, ни запросить дерево.
    std::fs::write(root.join("nested/nearby.yml"), "new").unwrap();
    std::fs::write(&file, "new=2").unwrap();
    let event = take();
    assert!(
        event.available && !event.artifacts && event.hocon_only,
        "{event:?}"
    );
    assert_eq!(event.hocon, HoconChanges::Paths(vec![relative.clone()]));

    watcher.set_hocon_inputs(true);
    let imported = std::path::PathBuf::from("nested/input.json");
    std::fs::write(root.join(&imported), "{\"value\":1}").unwrap();
    let event = take();
    assert!(event.available && event.hocon_only && !event.artifacts);
    assert_eq!(event.hocon, HoconChanges::Paths(vec![imported]));
    watcher.set_hocon_inputs(false);

    std::fs::remove_file(file).unwrap();
    let event = take();
    assert!(!event.hocon_only);
    assert!(
        matches!(event.hocon, HoconChanges::Rescan)
            || event.hocon == HoconChanges::Paths(vec![relative])
    );
}

#[test]
fn hocon_hint_batch_is_bounded_and_rescan_dominates() {
    use super::HoconChanges;
    let mut hints = HoconChanges::None;
    for _ in 0..3 {
        hints.add("same.conf".into());
    }
    assert_eq!(hints, HoconChanges::Paths(vec!["same.conf".into()]));
    for i in 0..150 {
        hints.add(format!("entry_{i}.conf").into());
    }
    hints.merge(HoconChanges::Paths(vec!["new.conf".into()]));
    assert_eq!(hints, HoconChanges::Rescan);
}

#[cfg(target_os = "linux")]
#[test]
fn build_watches_names_across_root_but_ordinary_writes_do_not_publish() {
    let area = crate::projects::tests::TestArea::new();
    let root = area.dir("server");
    let nested = root.join("world/region");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir(root.join("plugins")).unwrap();
    std::fs::create_dir(root.join(".msstudio")).unwrap();
    let outside = area.dir("outside");
    std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
    let region = nested.join("region.mca");
    std::fs::write(&region, "old").unwrap();
    std::fs::write(root.join("server.properties"), "old").unwrap();

    let repo = area.repo();
    let project = repo.create("Build").unwrap();
    let project = repo.add_root(&project.id(), "A", &root).unwrap();
    let scope = WatchScope {
        project: project.id(),
        binding: project.roots()[0].binding(),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watcher = DirectoryWatcher::new(WatchDirectory::Build, move || {
        let _ = tx.send(());
    })
    .unwrap();
    let wait = |watcher: &DirectoryWatcher, artifacts| {
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let event = watcher.take().unwrap();
        assert!(event.available);
        assert_eq!(event.artifacts, artifacts);
    };
    watcher.sync(Some(scope));
    wait(&watcher, true);
    for _ in 0..10 {
        std::fs::write(&region, "new").unwrap();
        std::fs::write(root.join("server.properties"), "new").unwrap();
        std::fs::write(root.join(".msstudio/artifacts.json"), "cache").unwrap();
        std::fs::write(outside.join("outside.yml"), "outside").unwrap();
    }
    assert!(rx.recv_timeout(Duration::from_millis(450)).is_err());

    std::fs::create_dir(nested.join("new")).unwrap();
    wait(&watcher, false);
    std::fs::write(nested.join("new/local.yml"), "x").unwrap();
    wait(&watcher, false);
    std::fs::rename(nested.join("new"), nested.join("moved")).unwrap();
    wait(&watcher, false);
    std::fs::remove_dir_all(nested.join("moved")).unwrap();
    wait(&watcher, false);

    // Метаданные проверяются лишь для непосредственных JAR.
    std::fs::write(root.join("server.jar"), "fake").unwrap();
    wait(&watcher, true);
    std::fs::write(root.join("plugins/alpha.jar"), "fake").unwrap();
    wait(&watcher, true);
    std::fs::write(root.join("plugins/alpha.jar"), "changed").unwrap();
    wait(&watcher, true);
    std::fs::write(nested.join("ignored.jar"), "fake").unwrap();
    wait(&watcher, false);
    std::fs::write(nested.join("ignored.jar"), "changed").unwrap();
    assert!(rx.recv_timeout(Duration::from_millis(450)).is_err());
}

#[test]
fn create_rotate_delete_and_missing_dir_rearm() {
    let area = crate::projects::tests::TestArea::new();
    let root = area.dir("server");
    let repo = area.repo();
    let project = repo.create("Logs").unwrap();
    let project = repo.add_root(&project.id(), "A", &root).unwrap();
    let scope = WatchScope {
        project: project.id(),
        binding: project.roots()[0].binding(),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watcher = DirectoryWatcher::new(WatchDirectory::Logs, move || {
        let _ = tx.send(());
    })
    .unwrap();
    let wait = |watcher: &DirectoryWatcher| {
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(watcher.take().unwrap().available);
    };
    watcher.sync(Some(scope.clone()));
    wait(&watcher);
    let dir = root.join("logs");
    std::fs::create_dir(&dir).unwrap();
    wait(&watcher);
    std::fs::write(dir.join("latest.log"), "a").unwrap();
    wait(&watcher);
    std::fs::rename(dir.join("latest.log"), dir.join("old.log")).unwrap();
    wait(&watcher);
    std::fs::remove_file(dir.join("old.log")).unwrap();
    wait(&watcher);
    std::fs::remove_dir(&dir).unwrap();
    wait(&watcher);
    let moved = area.dir("moved");
    std::fs::rename(&root, moved.join("old-root")).unwrap();
    wait(&watcher);
    std::fs::create_dir(&root).unwrap();
    wait(&watcher);
    std::fs::create_dir(&dir).unwrap();
    wait(&watcher);
    std::fs::write(dir.join("again.log"), "z").unwrap();
    wait(&watcher);
    watcher.sync(None);
    assert!(rx.recv_timeout(Duration::from_millis(350)).is_err());
}

#[test]
fn transient_failure_recovers_and_scope_switch_discards_old_notifications() {
    #[cfg(target_os = "linux")]
    use super::linux::Watches;
    #[cfg(target_os = "macos")]
    use super::macos::Watches;
    #[cfg(windows)]
    use super::windows::Watches;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let area = crate::projects::tests::TestArea::new();
    let a = area.dir("a");
    let b = area.dir("b");
    let repo = area.repo();
    let first = repo.create("First").unwrap();
    let first = repo.add_root(&first.id(), "A", &a).unwrap();
    let second = repo.create("Second").unwrap();
    let second = repo.add_root(&second.id(), "B", &b).unwrap();
    let scope_a = WatchScope {
        project: first.id(),
        binding: first.roots()[0].binding(),
    };
    let scope_b = WatchScope {
        project: second.id(),
        binding: second.roots()[0].binding(),
    };
    let attempts = Arc::new(AtomicUsize::new(0));
    let counter = attempts.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watcher = DirectoryWatcher::with_arm(
        WatchDirectory::Logs,
        move || {
            let _ = tx.send(());
        },
        move |path, kind, signal, old, force| {
            let attempt = counter.fetch_add(1, Ordering::SeqCst);
            if matches!(attempt, 0 | 2) {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            Watches::arm(path, kind, signal, old, force)
        },
    )
    .unwrap();
    let wait = |watcher: &DirectoryWatcher, expected: &WatchScope, available| {
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let event = watcher.take().unwrap();
        assert_eq!(&event.scope, expected);
        assert_eq!(event.available, available);
    };
    watcher.sync(Some(scope_a.clone()));
    wait(&watcher, &scope_a, false);
    wait(&watcher, &scope_a, true);
    std::fs::create_dir(a.join("logs")).unwrap();
    wait(&watcher, &scope_a, false);
    wait(&watcher, &scope_a, true);
    watcher.sync(Some(scope_b.clone()));
    std::fs::write(a.join("logs/old.log"), "old").unwrap();
    wait(&watcher, &scope_b, true);
    assert!(rx.recv_timeout(Duration::from_millis(450)).is_err());
    std::fs::create_dir(b.join("logs")).unwrap();
    wait(&watcher, &scope_b, true);
    std::fs::write(b.join("logs/new.log"), "new").unwrap();
    wait(&watcher, &scope_b, true);
    assert!(attempts.load(Ordering::SeqCst) >= 5);
}

#[test]
fn persistent_async_failure_has_finite_recovery_budget() {
    #[cfg(target_os = "linux")]
    use super::linux::Watches;
    #[cfg(target_os = "macos")]
    use super::macos::Watches;
    use super::native::{Hint, Signal};
    #[cfg(windows)]
    use super::windows::Watches;
    use std::{
        cell::RefCell,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };
    let area = crate::projects::tests::TestArea::new();
    let root = area.dir("server");
    let repo = area.repo();
    let project = repo.create("Build").unwrap();
    let project = repo.add_root(&project.id(), "A", &root).unwrap();
    let scope = WatchScope {
        project: project.id(),
        binding: project.roots()[0].binding(),
    };
    let attempts = Arc::new(AtomicUsize::new(0));
    let counter = attempts.clone();
    let mut bad_source: Option<Signal> = None;
    let mut watcher = DirectoryWatcher::with_arm(
        WatchDirectory::Build,
        || {},
        move |path, kind, signal, old, force| {
            if let Some(old) = bad_source.take() {
                old.close();
            }
            counter.fetch_add(1, Ordering::SeqCst);
            // The test drives asynchronous failure hints, not ambient filesystem
            // notifications. Real registration/rearm are covered separately.
            let registered = RefCell::new(Vec::new());
            let register = || {
                let token = signal();
                registered.borrow_mut().push(token.clone());
                token
            };
            let armed = Watches::arm(path, kind, &register, old, force)?;
            for token in registered.into_inner() {
                token.close();
            }
            let fault = signal();
            fault.send(Hint::FAILED);
            bad_source = Some(fault);
            Ok(armed)
        },
    )
    .unwrap();
    let idle = watcher.observe_idle();
    watcher.sync(Some(scope.clone()));
    // Serial 0 is the initial empty subscription. The worker must return to
    // an indefinite wait for the real selected scope after the final failure.
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        let serial = idle
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .unwrap();
        if serial == 1 {
            break;
        }
    }
    let event = watcher.take().expect("final recovery state");
    assert_eq!(event.scope, scope);
    assert!(!event.available);
    assert_eq!(attempts.load(Ordering::SeqCst), 4);
}

#[cfg(target_os = "linux")]
#[test]
fn ancestor_replacement_never_traverses_symlink_and_recovers_real_root() {
    let area = crate::projects::tests::TestArea::new();
    let parent = area.dir("parent");
    let root = parent.join("server");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join("world")).unwrap();
    let outside = area.dir("outside");
    std::fs::create_dir(outside.join("server")).unwrap();
    let repo = area.repo();
    let project = repo.create("Build").unwrap();
    let project = repo.add_root(&project.id(), "A", &root).unwrap();
    let scope = WatchScope {
        project: project.id(),
        binding: project.roots()[0].binding(),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watcher = DirectoryWatcher::new(WatchDirectory::Build, move || {
        let _ = tx.send(());
    })
    .unwrap();
    let wait = |watcher: &DirectoryWatcher| {
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        watcher.take().unwrap()
    };
    watcher.sync(Some(scope));
    assert!(wait(&watcher).available);
    let moved = parent.with_file_name("moved");
    std::fs::rename(&parent, &moved).unwrap();
    std::os::unix::fs::symlink(&outside, &parent).unwrap();
    let _ = wait(&watcher);
    std::fs::write(outside.join("server/outside.yml"), "x").unwrap();
    assert!(rx.recv_timeout(Duration::from_millis(900)).is_err());
    std::fs::remove_file(&parent).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    assert!(wait(&watcher).available);
    std::fs::write(root.join("local.yml"), "x").unwrap();
    assert!(wait(&watcher).available);
}

#[cfg(target_os = "linux")]
#[test]
fn metadata_repair_signal_is_not_filtered() {
    use std::os::unix::fs::PermissionsExt;
    let area = crate::projects::tests::TestArea::new();
    let root = area.dir("server");
    let repo = area.repo();
    let project = repo.create("Build").unwrap();
    let project = repo.add_root(&project.id(), "A", &root).unwrap();
    let scope = WatchScope {
        project: project.id(),
        binding: project.roots()[0].binding(),
    };
    std::fs::create_dir(root.join("plugins")).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watcher = DirectoryWatcher::new(WatchDirectory::Build, move || {
        let _ = tx.send(());
    })
    .unwrap();
    watcher.sync(Some(scope));
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(watcher.take().unwrap().available);
    std::fs::set_permissions(root.join("plugins"), std::fs::Permissions::from_mode(0o700)).unwrap();
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let event = watcher.take().unwrap();
    assert!(event.available && event.artifacts);
}

#[cfg(target_os = "linux")]
#[test]
fn ordinary_rename_batch_does_not_rearm_but_new_directory_does() {
    use super::linux::Watches;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let area = crate::projects::tests::TestArea::new();
    let root = area.dir("server");
    let world = root.join("world");
    std::fs::create_dir(&world).unwrap();
    for i in 0..250 {
        std::fs::create_dir(world.join(format!("d{i}"))).unwrap();
    }
    let path = world.join("source.yml");
    std::fs::write(&path, "value: 1").unwrap();
    let repo = area.repo();
    let project = repo.create("Build").unwrap();
    let project = repo.add_root(&project.id(), "A", &root).unwrap();
    let scope = WatchScope {
        project: project.id(),
        binding: project.roots()[0].binding(),
    };
    let attempts = Arc::new(AtomicUsize::new(0));
    let counter = attempts.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watcher = DirectoryWatcher::with_arm(
        WatchDirectory::Build,
        move || {
            let _ = tx.send(());
        },
        move |path, kind, signal, old, force| {
            counter.fetch_add(1, Ordering::SeqCst);
            Watches::arm(path, kind, signal, old, force)
        },
    )
    .unwrap();
    let wait = |watcher: &DirectoryWatcher| {
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        watcher.take().unwrap()
    };
    watcher.sync(Some(scope));
    assert!(wait(&watcher).available);
    let moved = world.join("renamed.yml");
    for _ in 0..40 {
        std::fs::rename(&path, &moved).unwrap();
        std::fs::rename(&moved, &path).unwrap();
    }
    let event = wait(&watcher);
    assert!(event.available && !event.artifacts);
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    let outside = area.dir("outside/incoming");
    let incoming = world.join("incoming");
    std::fs::rename(&outside, &incoming).unwrap();
    let event = wait(&watcher);
    assert!(event.available && !event.artifacts);
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    std::fs::write(incoming.join("new.yml"), "x").unwrap();
    assert!(wait(&watcher).available);
}

#[test]
fn json_burst_invalidates_graph_without_reindexing_all_hocon_files() {
    use super::HoconChanges;
    let mut hints = HoconChanges::None;
    for index in 0..180 {
        hints.add(format!("data/{index}.json").into());
    }
    assert_eq!(hints, HoconChanges::GraphRescan(vec![]));
    hints.merge(HoconChanges::Paths(vec![
        "changed.conf".into(),
        "data.json".into(),
    ]));
    assert_eq!(
        hints,
        HoconChanges::GraphRescan(vec!["changed.conf".into()])
    );
}

#[test]
fn enabled_script_write_is_incremental_and_does_not_reload_the_tree() {
    use super::HoconChanges;
    let area = crate::projects::tests::TestArea::new();
    let repo = area.repo();
    let root = area.dir("script-watch");
    let relative = std::path::PathBuf::from("plugins/Skript/scripts/nested/Active.SK");
    let disabled = relative.with_file_name("-disabled.sk");
    std::fs::create_dir_all(root.join(relative.parent().unwrap())).unwrap();
    std::fs::write(root.join(&relative), "one").unwrap();
    std::fs::write(root.join(&disabled), "old").unwrap();
    let project = repo.create("Script watch").unwrap();
    let project = repo.add_root(&project.id(), "Game", &root).unwrap();
    let (wake, events) = std::sync::mpsc::channel();
    let mut watch = DirectoryWatcher::new(WatchDirectory::Build, move || {
        let _ = wake.send(());
    })
    .unwrap();
    watch.enable_script_inputs();
    watch.sync(Some(WatchScope {
        project: project.id(),
        binding: project.roots()[0].binding(),
    }));
    let take = || {
        events.recv_timeout(Duration::from_secs(5)).unwrap();
        watch.take().unwrap()
    };
    assert!(take().available);
    std::fs::write(root.join(disabled), "ignored").unwrap();
    std::fs::write(root.join(&relative), "two").unwrap();
    let event = take();
    assert!(
        event.available && event.hocon_only && !event.artifacts,
        "{event:?}"
    );
    assert_eq!(event.hocon, HoconChanges::Paths(vec![relative]));
}

#[cfg(windows)]
#[test]
fn hidden_script_directory_attribute_event_is_a_scoped_prefix_hint() {
    use super::HoconChanges;
    use std::os::windows::{ffi::OsStrExt, fs::MetadataExt};
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, SetFileAttributesW};
    let area = crate::projects::tests::TestArea::new();
    let repo = area.repo();
    let root = area.dir("skript_hidden_watch");
    let prefix = std::path::PathBuf::from("plugins/Skript/scripts/Group");
    let folder = root.join(&prefix);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("test.sk"), "test").unwrap();
    let project = repo.create("Script visibility").unwrap();
    let project = repo.add_root(&project.id(), "Game", &root).unwrap();
    let (wake, events) = std::sync::mpsc::channel();
    let mut watch = DirectoryWatcher::new(WatchDirectory::Build, move || {
        let _ = wake.send(());
    })
    .unwrap();
    watch.enable_script_inputs();
    watch.sync(Some(WatchScope {
        project: project.id(),
        binding: project.roots()[0].binding(),
    }));
    let take = || {
        events.recv_timeout(Duration::from_secs(5)).unwrap();
        watch.take().unwrap()
    };
    assert!(take().available);
    let attrs = std::fs::metadata(&folder).unwrap().file_attributes();
    let filename: Vec<u16> = folder.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: filename is the synthetic directory, NUL-terminated and live.
    assert_ne!(
        unsafe { SetFileAttributesW(filename.as_ptr(), attrs | FILE_ATTRIBUTE_HIDDEN) },
        0
    );
    let event = take();
    assert!(
        event.available && event.hocon_only && !event.artifacts,
        "{event:?}"
    );
    let HoconChanges::Paths(paths) = event.hocon else {
        panic!("expected a scoped attribute hint")
    };
    assert!(paths.iter().any(|path| path == &prefix));
    assert_ne!(unsafe { SetFileAttributesW(filename.as_ptr(), attrs) }, 0);
}
