use super::*;
use crate::projects::tests::TestArea;
use flate2::{Compression, write::GzEncoder};
use std::{
    fs::FileTimes,
    time::{Duration, UNIX_EPOCH},
};

fn fixture(area: &TestArea) -> (ProjectRepository, LogScope, PathBuf) {
    let repo = area.repo();
    let root = area.dir("server");
    let project = repo.create("Logs").unwrap();
    let project = repo.add_root(&project.id(), "A", &root).unwrap();
    (
        repo,
        LogScope {
            project: project.id(),
            binding: project.roots()[0].binding(),
        },
        root,
    )
}
fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}
#[test]
fn listing_missing_direct_regular_case_and_stable_order() {
    let area = TestArea::new();
    let (repo, scope, root) = fixture(&area);
    let logs = LogsRepository::new(&repo);
    let cancel = AtomicBool::new(false);
    assert!(logs.list(&scope, &cancel).unwrap().missing);
    let dir = root.join("logs");
    fs::create_dir(&dir).unwrap();
    for (name, t) in [
        ("2026-12-24-2.LOG.GZ", 2),
        ("2026-12-24-1.log.gz", 2),
        ("latest.log", 3),
        ("ignore.txt", 4),
    ] {
        let file = File::create(dir.join(name)).unwrap();
        file.set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(t)))
            .unwrap();
    }
    fs::create_dir(dir.join("nested.log")).unwrap();
    fs::write(dir.join("nested.log/inside.log"), "nested").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.join("latest.log"), dir.join("fake.log")).unwrap();
    #[cfg(windows)]
    let linked =
        std::os::windows::fs::symlink_file(dir.join("latest.log"), dir.join("fake.log")).is_ok();
    let rows = logs.list(&scope, &cancel).unwrap().rows;
    let names: Vec<_> = rows.iter().map(|r| r.name.as_ref()).collect();
    assert_eq!(
        names,
        ["latest.log", "2026-12-24-1.log.gz", "2026-12-24-2.LOG.GZ"]
    );
    assert_eq!(rows[1].date.as_deref(), Some("2026.12.24"));
    assert_eq!(rows[2].sequence.as_deref(), Some("(2)"));
    #[cfg(windows)]
    for row in &rows {
        let file = safe_open::open_rotatable_file(&root, &row.relative).unwrap();
        assert_eq!(
            row.identity,
            Some(LogIdentity(FileStamp::for_file(&file).unwrap()))
        );
    }
    #[cfg(unix)]
    assert_eq!(
        logs.open(scope.clone(), PathBuf::from("logs/fake.log"), None, &cancel)
            .unwrap_err(),
        LogError::Io(io::ErrorKind::InvalidInput)
    );
    #[cfg(windows)]
    if linked {
        assert!(
            logs.open(scope.clone(), "logs/fake.log".into(), None, &cancel)
                .is_err()
        );
    }
    assert_eq!(
        logs.open(scope, PathBuf::from("logs/../latest.log"), None, &cancel)
            .unwrap_err(),
        LogError::Invalid
    );
}

#[test]
fn read_pages_preserve_utf8_and_reuse_archive_without_resident_copy() {
    let area = TestArea::new();
    let (repo, scope, root) = fixture(&area);
    let dir = root.join("logs");
    fs::create_dir(&dir).unwrap();
    let mut original = "a".repeat(LOG_PAGE_BYTES - 1);
    original.push('🦀');
    original.push_str(&"β".repeat(LOG_PAGE_BYTES));
    let plain = dir.join("latest.log");
    fs::write(&plain, original.as_bytes()).unwrap();
    let archive = dir.join("old.log.gz");
    fs::write(&archive, gzip(original.as_bytes())).unwrap();
    let logs = LogsRepository::new(&repo);
    let cancel = AtomicBool::new(false);
    for relative in ["logs/latest.log", "logs/old.log.gz"] {
        let (handle, mut page) = logs
            .open(scope.clone(), relative.into(), None, &cancel)
            .unwrap();
        let original_handle = handle.clone();
        let mut rebuilt = String::new();
        loop {
            assert!(!page.lossy);
            assert!(page.text.len() <= LOG_PAGE_BYTES);
            rebuilt.push_str(&page.text);
            let Some(next) = page.next else {
                break;
            };
            page = logs.page(&handle, next, &cancel).unwrap();
        }
        assert_eq!(rebuilt, original);
        let (reused, _) = logs
            .open(scope.clone(), relative.into(), Some(handle), &cancel)
            .unwrap();
        assert!(Arc::ptr_eq(&original_handle, &reused));
    }
    let (handle, _) = logs
        .open(scope.clone(), "logs/latest.log".into(), None, &cancel)
        .unwrap();
    fs::write(&plain, "changed").unwrap();
    assert_eq!(
        logs.page(&handle, 0, &cancel).unwrap_err(),
        LogError::Changed
    );
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        logs.open(scope, "logs/old.log.gz".into(), None, &cancel)
            .unwrap_err(),
        LogError::Cancelled
    );
    assert!(!fs::read_dir(repo.storage_path()).unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".log-cache-")
    }));
}

#[test]
fn log_reader_allows_rotation_but_rejects_replaced_snapshot() {
    let area = TestArea::new();
    let (repo, scope, root) = fixture(&area);
    let dir = root.join("logs");
    fs::create_dir(&dir).unwrap();
    let relative = Path::new("logs/latest.log");
    let current = root.join(relative);
    let old = "[08:00:00 INFO]: previous\n";
    let new = "[08:00:00 INFO]: replaced\n";
    assert_eq!(old.len(), new.len());
    fs::write(&current, old).unwrap();
    let logs = LogsRepository::new(&repo);
    let cancel = AtomicBool::new(false);
    let listing = logs.list(&scope, &cancel).unwrap();
    let (viewer, _) = logs
        .open(scope.clone(), relative.into(), None, &cancel)
        .unwrap();
    let held = safe_open::open_rotatable_file(scope.binding.path(), relative).unwrap();
    let mtime = held.metadata().unwrap().modified().unwrap();

    // The logger can rotate while our read handle continues to stream the
    // old file. The same length and mtime of the new file don't bless it.
    fs::rename(&current, dir.join("rotated.log")).unwrap();
    let mut replacement = File::create(&current).unwrap();
    replacement.write_all(new.as_bytes()).unwrap();
    replacement
        .set_times(FileTimes::new().set_modified(mtime))
        .unwrap();
    drop(replacement);
    let mut read = String::new();
    (&held).read_to_string(&mut read).unwrap();
    assert_eq!(read, old);
    assert_eq!(
        logs.page(&viewer, 0, &cancel).unwrap_err(),
        LogError::Changed
    );
    assert_eq!(
        logs.analyze(&scope, &listing.rows[0], &cancel),
        Err(LogError::Changed)
    );
    let search = logs
        .search(&scope, &listing, "replaced".into(), &cancel)
        .unwrap();
    assert_eq!(search.failed, 1);
    assert!(search.hits.is_empty());
    let (_, updated) = logs
        .open(scope, relative.into(), Some(viewer), &cancel)
        .unwrap();
    assert_eq!(updated.text.as_ref(), new);
}

#[cfg(windows)]
#[test]
fn listing_reads_multiple_native_directory_buffers_without_duplicates() {
    let area = TestArea::new();
    let (repo, scope, root) = fixture(&area);
    let dir = root.join("logs");
    fs::create_dir(&dir).unwrap();
    let suffix = "x".repeat(128);
    let expected = 400;
    for index in 0..expected {
        fs::write(dir.join(format!("{index:04}-{suffix}.log")), b"test log").unwrap();
    }
    let listing = LogsRepository::new(&repo)
        .list(&scope, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(listing.rows.len(), expected);
    assert!(!listing.limited);
    let names = listing
        .rows
        .iter()
        .map(|row| row.name.as_ref())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(names.len(), expected);
    assert!(listing.rows.iter().all(|row| row.size == 8));
}

#[test]
fn sequential_pages_never_skip_malformed_bytes() {
    let area = TestArea::new();
    let (repo, scope, root) = fixture(&area);
    let dir = root.join("logs");
    fs::create_dir(&dir).unwrap();
    let mut bytes = vec![b'x'; LOG_PAGE_BYTES - 2];
    bytes.extend([0x80; 10]);
    bytes.extend(b"tail");
    fs::write(dir.join("bad.log"), &bytes).unwrap();
    let logs = LogsRepository::new(&repo);
    let cancel = AtomicBool::new(false);
    let (handle, page) = logs
        .open(scope, "logs/bad.log".into(), None, &cancel)
        .unwrap();
    let next = page.next.unwrap();
    let second = logs.page(&handle, next, &cancel).unwrap();
    assert_eq!(second.offset, next);
    assert!(second.lossy);
    assert_eq!(second.total, bytes.len() as u64);
    assert_eq!(second.next, None);
}

#[test]
fn rolling_plain_and_gzip_windows_have_exact_overlap_context_and_changed_guards() {
    use super::super::large_text::{
        LARGE_WINDOW_BYTES, LARGE_WINDOW_KEEP_BYTES, LARGE_WINDOW_LINES,
    };
    let area = TestArea::new();
    let (repo, scope, root) = fixture(&area);
    let dir = root.join("logs");
    fs::create_dir(&dir).unwrap();
    let mut original = "[12:00:00 ERROR]: β🚀\r\n\tat demo.World.run(World.java:12)\n"
        .repeat(800)
        .into_bytes();
    original.extend(vec![b'x'; LARGE_WINDOW_BYTES * 2]);
    original.extend([0xf0, 0x9f, 0x80, b'x']);
    original.extend("🚀\r\ntail".as_bytes());
    fs::write(dir.join("latest.log"), &original).unwrap();
    fs::write(dir.join("old.log.gz"), gzip(&original)).unwrap();
    let logs = LogsRepository::new(&repo);
    let cancel = AtomicBool::new(false);
    let slice =
        |w: &LogWindow| (w.offset - w.context_start) as usize..(w.end - w.context_start) as usize;
    for name in ["logs/latest.log", "logs/old.log.gz"] {
        let (handle, mut window) = logs
            .open_window_hit(scope.clone(), name.into(), None, None, &cancel)
            .unwrap();
        assert_eq!(window.offset, 0);
        assert!(window.seek);
        let original_handle = handle.clone();
        let mut covered = 0;
        loop {
            let content = &window.bytes[slice(&window)];
            assert_eq!(
                content,
                &original[window.offset as usize..window.end as usize]
            );
            assert!(
                content.len() <= LARGE_WINDOW_BYTES
                    && content.iter().filter(|&&b| b == b'\n').count() <= LARGE_WINDOW_LINES
            );
            assert!(window.offset <= covered);
            covered = window.end;
            assert!(window.offset - window.context_start <= LOG_PRECEDING_CONTEXT);
            assert!(
                window.context_start + window.bytes.len() as u64 - window.end
                    <= LOG_FOLLOWING_CONTEXT
            );
            if window.end == window.total {
                break;
            }
            let end = window.end;
            // A small anchor-preserving old-edge interval; raw planner
            // aligns boundaries without dropping any malformed byte.
            let keep = end
                .saturating_sub((LARGE_WINDOW_KEEP_BYTES / 8) as u64)
                .max(window.offset);
            let next = logs
                .window(
                    &handle,
                    LargeWindowPosition::Shift {
                        anchor: keep,
                        keep_start: keep,
                        keep_end: end,
                        forward: true,
                    },
                    &cancel,
                )
                .unwrap();
            assert!(
                !next.seek && next.end > end && next.offset <= keep && next.anchor >= next.offset
            );
            window = next;
        }
        assert_eq!(covered, original.len() as u64);
        let eof = logs
            .window(&handle, LargeWindowPosition::Seek(window.total), &cancel)
            .unwrap();
        assert_eq!(eof.anchor, eof.total);
        assert_eq!(eof.end, eof.total);
        let start = eof.offset;
        let end = (start + 32).min(eof.end);
        let back = logs
            .window(
                &handle,
                LargeWindowPosition::Shift {
                    anchor: start,
                    keep_start: start,
                    keep_end: end,
                    forward: false,
                },
                &cancel,
            )
            .unwrap();
        assert!(back.offset < start && back.end >= end);
        let (reused, _) = logs
            .open_window_hit(scope.clone(), name.into(), Some(handle), None, &cancel)
            .unwrap();
        assert!(Arc::ptr_eq(&original_handle, &reused));
    }
    let (handle, _) = logs
        .open_window_hit(scope.clone(), "logs/latest.log".into(), None, None, &cancel)
        .unwrap();
    fs::write(dir.join("latest.log"), b"changed").unwrap();
    assert_eq!(
        logs.window(&handle, LargeWindowPosition::Seek(0), &cancel)
            .unwrap_err(),
        LogError::Changed
    );
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        logs.open_window_hit(scope, "logs/old.log.gz".into(), None, None, &cancel)
            .unwrap_err(),
        LogError::Cancelled
    );
}

#[test]
fn archive_limits_crc_and_cancellation() {
    let cancel = AtomicBool::new(false);
    let compressed = gzip(b"abcdef");
    let mut output = Vec::new();
    assert_eq!(
        unpack_archive(&compressed[..], &mut output, 6, &cancel),
        Ok(6)
    );
    assert_eq!(output, b"abcdef");
    let mut output = Vec::new();
    assert_eq!(
        unpack_archive(&compressed[..], &mut output, 5, &cancel),
        Err(LogError::Limit)
    );
    let mut bad = compressed;
    let end = bad.len() - 5;
    bad[end] ^= 0xff;
    assert_eq!(
        unpack_archive(&bad[..], Vec::new(), 10, &cancel),
        Err(LogError::Archive)
    );
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        unpack_archive(&bad[..], Vec::new(), 10, &cancel),
        Err(LogError::Cancelled)
    );
}
