use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

struct Fixture {
    area: PathBuf,
    root: PathBuf,
    project: Project,
    id: ProjectFileId,
    recovery: RecoveryRepository,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let area = loop {
            let path = std::env::temp_dir().join(format!(
                "msstudio-edit-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            match fs::create_dir(&path) {
                Ok(()) => break fs::canonicalize(path).unwrap(),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("test directory: {error}"),
            }
        };
        let root = area.join("server");
        fs::create_dir(&root).unwrap();
        let repository = ProjectRepository::new(area.join("catalog"));
        let project = repository.create("Server").unwrap();
        let project = repository.add_root(&project.id(), "Game", &root).unwrap();
        let id = ProjectFileId::new(project.roots()[0].id(), "config.yml".into());
        let recovery = RecoveryRepository::new(area.join("recovery"));
        fs::write(root.join(id.relative_path()), "base").unwrap();
        Self {
            area,
            root,
            project,
            id,
            recovery,
        }
    }

    fn file(&self) -> PathBuf {
        self.root.join(self.id.relative_path())
    }

    fn actual(&self) -> String {
        fs::read_to_string(self.file()).unwrap()
    }

    fn record(
        &self,
        baseline: &str,
        text: &str,
        previous: Option<&str>,
    ) -> Result<(), ProjectError> {
        self.recovery
            .record_draft(&self.project, &self.id, baseline, text, previous)
    }

    fn commit(&self, baseline: &str, text: &str) -> Result<(), ProjectError> {
        self.recovery
            .commit_draft(&self.project, &self.id, baseline, text)
    }

    fn recover(&self, disk: Option<&str>) -> Option<RecoveryDraft> {
        self.recovery
            .recover(&self.project, &self.id, disk)
            .unwrap()
    }

    fn list(&self) -> Vec<ProjectFileId> {
        self.recovery.list(&self.project).unwrap()
    }

    fn draft_path(&self) -> PathBuf {
        let mut drafts = fs::read_dir(self.recovery.storage_path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|entry| entry.extension().is_some_and(|ext| ext == "draft"));
        let path = drafts.next().expect("one draft");
        assert!(drafts.next().is_none());
        path
    }

    fn no_server_temps(&self) {
        assert!(fs::read_dir(&self.root).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".msstudio-write-")
        }));
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.area);
    }
}

#[test]
fn saves_exact_bom_crlf_and_preserves_mode_owner_and_noop_inode() {
    let f = Fixture::new();
    let base = "\u{feff}title: привет\r\n# emoji 🐱\r\n";
    let next = "\u{feff}title: Привет!\r\n# emoji 🐱\r\n";
    fs::write(f.file(), base).unwrap();
    fs::set_permissions(f.file(), fs::Permissions::from_mode(0o640)).unwrap();
    let original = fs::metadata(f.file()).unwrap();
    f.project.save_text(&f.id, base, base).unwrap();
    assert_eq!(fs::metadata(f.file()).unwrap().ino(), original.ino());
    f.record(base, next, None).unwrap();
    assert_eq!(f.actual(), base);
    f.commit(base, next).unwrap();
    assert_eq!(fs::read(f.file()).unwrap(), next.as_bytes());
    let saved = fs::metadata(f.file()).unwrap();
    assert_eq!(saved.mode() & 0o777, 0o640);
    assert_eq!(saved.uid(), original.uid());
    assert_eq!(saved.gid(), original.gid());
    assert!(f.list().is_empty());
    assert!(f.recover(Some(next)).is_none());
    f.no_server_temps();
}

#[test]
fn restores_persisted_draft_and_rejects_stale_cleanup_or_competing_draft() {
    let f = Fixture::new();
    assert!(f.list().is_empty());
    assert!(!f.recovery.storage_path().exists());
    f.record("base", "first", None).unwrap();
    let repository = RecoveryRepository::new(f.recovery.storage_path().into());
    assert_eq!(
        repository.list(&f.project).unwrap(),
        std::slice::from_ref(&f.id)
    );
    assert_eq!(
        repository.recover(&f.project, &f.id, Some("base")).unwrap(),
        Some(RecoveryDraft {
            baseline: "base".into(),
            text: "first".into()
        })
    );
    assert_eq!(
        f.record("base", "foreign", None),
        Err(ProjectError::RecoveryConflict)
    );
    f.record("base", "latest", Some("first")).unwrap();
    assert_eq!(
        f.commit("base", "first"),
        Err(ProjectError::RecoveryConflict)
    );
    assert_eq!(f.actual(), "base");
    assert_eq!(f.recover(Some("base")).unwrap().text, "latest");
    f.commit("base", "latest").unwrap();
    assert_eq!(f.actual(), "latest");
    assert!(f.list().is_empty());
}

#[test]
fn external_edits_and_removed_files_keep_recovery_and_never_overwrite() {
    let f = Fixture::new();
    f.record("base", "new", None).unwrap();
    fs::write(f.file(), "external").unwrap();
    assert_eq!(f.commit("base", "new"), Err(ProjectError::SaveConflict));
    assert_eq!(f.actual(), "external");
    assert_eq!(f.recover(Some("external")).unwrap().text, "new");
    fs::remove_file(f.file()).unwrap();
    assert_eq!(f.commit("base", "new"), Err(ProjectError::SaveConflict));
    assert!(!f.file().exists());
    assert_eq!(f.recover(None).unwrap().text, "new");
    assert_eq!(f.list(), std::slice::from_ref(&f.id));
    f.no_server_temps();
}

#[test]
fn idempotent_restart_after_original_replaced_before_journal_cleanup() {
    let f = Fixture::new();
    f.record("base", "already saved", None).unwrap();
    // Моделируем прерывание между записью оригинала и очисткой черновика.
    f.project.save_text(&f.id, "base", "already saved").unwrap();
    let inode = fs::metadata(f.file()).unwrap().ino();
    assert!(f.recover(Some("already saved")).is_none());
    assert_eq!(fs::metadata(f.file()).unwrap().ino(), inode);
    assert!(f.list().is_empty());

    f.record("already saved", "second", None).unwrap();
    f.project
        .save_text(&f.id, "already saved", "second")
        .unwrap();
    let inode = fs::metadata(f.file()).unwrap().ino();
    f.commit("already saved", "second").unwrap();
    assert_eq!(fs::metadata(f.file()).unwrap().ino(), inode);
    assert!(f.list().is_empty());
}

#[test]
fn refuses_target_and_parent_symlinks_hardlinks_and_special_files() {
    let f = Fixture::new();
    let outside = f.area.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("config.yml"), "base").unwrap();
    fs::remove_file(f.file()).unwrap();
    symlink(outside.join("config.yml"), f.file()).unwrap();
    assert_eq!(
        f.project.save_text(&f.id, "base", "attack"),
        Err(ProjectError::SaveConflict)
    );
    fs::remove_file(f.file()).unwrap();
    fs::hard_link(outside.join("config.yml"), f.file()).unwrap();
    assert_eq!(
        f.project.save_text(&f.id, "base", "attack"),
        Err(ProjectError::SaveUnsupported)
    );
    fs::remove_file(f.file()).unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        f.file(),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        0,
    )
    .unwrap();
    assert_eq!(
        f.project.save_text(&f.id, "base", "attack"),
        Err(ProjectError::SaveConflict)
    );
    fs::remove_file(f.file()).unwrap();
    symlink(&outside, f.root.join("nested")).unwrap();
    let nested = ProjectFileId::new(f.id.root_id(), "nested/config.yml".into());
    assert_eq!(
        f.project.save_text(&nested, "base", "attack"),
        Err(ProjectError::SaveConflict)
    );
    let old_root = f.area.join("old-root");
    fs::rename(&f.root, &old_root).unwrap();
    symlink(&outside, &f.root).unwrap();
    assert_eq!(
        f.project.save_text(&f.id, "base", "attack"),
        Err(ProjectError::SaveConflict)
    );
    assert_eq!(
        fs::read_to_string(outside.join("config.yml")).unwrap(),
        "base"
    );
}

#[test]
fn private_directory_files_are_durable_and_not_in_server_or_session() {
    let f = Fixture::new();
    f.record("base", "draft", None).unwrap();
    let path = f.recovery.storage_path();
    assert_eq!(fs::metadata(path).unwrap().mode() & 0o777, 0o700);
    for entry in fs::read_dir(path).unwrap() {
        let entry = entry.unwrap();
        assert_eq!(entry.metadata().unwrap().mode() & 0o777, 0o600);
    }
    assert_eq!(fs::read_dir(&f.root).unwrap().count(), 1);
    let overlapping = RecoveryRepository::new(f.root.join("recovery"));
    assert_eq!(
        overlapping.record_draft(&f.project, &f.id, "base", "draft", None),
        Err(ProjectError::RootOverlapsStorage)
    );
    assert!(!overlapping.storage_path().exists());
    let unsafe_dir = f.area.join("unsafe");
    symlink(path, &unsafe_dir).unwrap();
    let redirected = RecoveryRepository::new(unsafe_dir);
    assert!(
        redirected
            .record_draft(&f.project, &f.id, "base", "foreign", None)
            .is_err()
    );
    assert_eq!(f.recover(Some("base")).unwrap().text, "draft");
}

#[test]
fn invalid_inputs_limits_and_unrelated_paths_do_not_create_files() {
    let f = Fixture::new();
    for invalid in [Path::new("../config.yml"), Path::new("/tmp/config.yml")] {
        let id = ProjectFileId::new(f.id.root_id(), invalid.into());
        assert_eq!(
            f.project.save_text(&id, "base", "new"),
            Err(ProjectError::InvalidFilePath)
        );
    }
    let unknown = ProjectFileId::new(f.id.root_id(), "new.yml".into());
    assert_eq!(
        f.project.save_text(&unknown, "", "new"),
        Err(ProjectError::SaveConflict)
    );
    assert!(!f.root.join("new.yml").exists());
    let binary = ProjectFileId::new(f.id.root_id(), "theme.bin".into());
    fs::write(f.root.join("theme.bin"), b"\x03bad").unwrap();
    assert_eq!(
        f.project.save_text(&binary, "base", "good"),
        Err(ProjectError::SaveConflict)
    );
    assert_eq!(
        f.project.save_text(&binary, "\x03bad", "good"),
        Err(ProjectError::InvalidText)
    );
    assert_eq!(fs::read(f.root.join("theme.bin")).unwrap(), b"\x03bad");
    assert_eq!(
        f.project.save_text(&f.id, "base", "new\x1b"),
        Err(ProjectError::InvalidText)
    );
    assert_eq!(
        f.record("base", &"x".repeat(MAX_FULL_EDIT_BYTES + 1), None),
        Err(ProjectError::FileTooLarge)
    );
    assert_eq!(
        f.record("base", "bad\0value", None),
        Err(ProjectError::InvalidText)
    );
    assert!(!f.recovery.storage_path().exists());
    assert_eq!(f.actual(), "base");
}

#[test]
fn reopens_and_autosaves_unknown_text_with_exact_bom_and_crlf() {
    let f = Fixture::new();
    let id = ProjectFileId::new(f.id.root_id(), "notes.custom".into());
    let target = f.root.join(id.relative_path());
    let original = "\u{feff}Примечания\r\n";
    let update = "\u{feff}Новые строки 🚀\r\nГотово\r\n";
    fs::write(&target, original).unwrap();
    let repo = ProjectRepository::new(f.area.join("catalog"));
    let project = repo.open(&f.project.id()).unwrap();
    let baseline = project.read_text(&id).unwrap();
    f.recovery
        .record_draft(&project, &id, &baseline, update, None)
        .unwrap();
    assert_eq!(fs::read(&target).unwrap(), original.as_bytes());
    assert_eq!(f.list().as_slice(), std::slice::from_ref(&id));

    let reopened = repo.open(&project.id()).unwrap();
    let recovery = RecoveryRepository::new(f.recovery.storage_path().into());
    let draft = recovery
        .recover(&reopened, &id, Some(original))
        .unwrap()
        .unwrap();
    assert_eq!(draft.text, update);
    assert_eq!(draft.baseline, original);
    recovery
        .commit_draft(&reopened, &id, &draft.baseline, &draft.text)
        .unwrap();
    assert_eq!(fs::read(&target).unwrap(), update.as_bytes());
    assert_eq!(reopened.read_text(&id).unwrap(), update);
    assert!(recovery.list(&reopened).unwrap().is_empty());
    f.no_server_temps();
}

#[test]
fn native_non_utf8_names_roundtrip_in_recovery() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let f = Fixture::new();
    let name = OsString::from_vec(b"config-\xff.yml".to_vec());
    let id = ProjectFileId::new(f.id.root_id(), (&name).into());
    fs::write(f.root.join(&name), "before").unwrap();
    f.recovery
        .record_draft(&f.project, &id, "before", "after", None)
        .unwrap();
    assert_eq!(f.list(), std::slice::from_ref(&id));
    f.recovery
        .commit_draft(&f.project, &id, "before", "after")
        .unwrap();
    assert_eq!(fs::read_to_string(f.root.join(&name)).unwrap(), "after");
    assert!(f.list().is_empty());
}

#[test]
fn preserves_existing_drafts_when_at_capacity() {
    let f = Fixture::new();
    for n in 0..32 {
        let id = ProjectFileId::new(f.id.root_id(), format!("file{n}.yml").into());
        f.recovery
            .record_draft(&f.project, &id, "a", "b", None)
            .unwrap();
    }
    assert_eq!(f.list().len(), 32);
    assert_eq!(
        f.record("base", "other", None),
        Err(ProjectError::RecoveryLimit)
    );
    let id = ProjectFileId::new(f.id.root_id(), "file0.yml".into());
    f.recovery
        .record_draft(&f.project, &id, "a", "c", Some("b"))
        .unwrap();
    assert_eq!(f.list().len(), 32);
    assert_eq!(
        f.recovery
            .recover(&f.project, &id, None)
            .unwrap()
            .unwrap()
            .text,
        "c"
    );
}

#[test]
fn concurrent_drafts_for_same_document_cannot_silently_replace_each_other() {
    let f = Fixture::new();
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| f.record("base", "left", None));
        let b = scope.spawn(|| f.record("base", "right", None));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert!(a.is_ok() ^ b.is_ok());
    let recovered = f.recover(Some("base")).unwrap().text;
    assert_eq!(recovered, if a.is_ok() { "left" } else { "right" });
    assert_eq!(f.actual(), "base");
}

#[test]
fn advisory_lock_failure_preserves_draft_for_later_retry() {
    let f = Fixture::new();
    f.record("base", "pending", None).unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(f.file())
        .unwrap();
    lock.lock().unwrap();
    assert_eq!(f.commit("base", "pending"), Err(ProjectError::SaveConflict));
    assert_eq!(f.recover(Some("base")).unwrap().text, "pending");
    assert_eq!(f.actual(), "base");
    f.no_server_temps();
    drop(lock);
    f.commit("base", "pending").unwrap();
    assert_eq!(f.actual(), "pending");
}

#[test]
fn refuses_to_lose_extended_attributes() {
    let f = Fixture::new();
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(f.file())
        .unwrap();
    use rustix::fs::{XattrFlags, fgetxattr, fsetxattr};
    match fsetxattr(&file, "user.msstudio-test", b"preserve", XattrFlags::CREATE) {
        Ok(()) => {}
        Err(rustix::io::Errno::NOTSUP) => return,
        Err(error) => panic!("test xattr: {error}"),
    }
    f.record("base", "new", None).unwrap();
    assert_eq!(f.commit("base", "new"), Err(ProjectError::SaveUnsupported));
    assert_eq!(f.actual(), "base");
    let mut buffer = [0; 16];
    let length = fgetxattr(&file, "user.msstudio-test", &mut buffer[..]).unwrap();
    assert_eq!(&buffer[..length], b"preserve");
    assert_eq!(f.recover(Some("base")).unwrap().text, "new");
    f.no_server_temps();
}

// Shape-safe exact-length UTF-8/CRLF document. The first multibyte scalar
// deliberately spans the raw 64 KiB compare boundary, with escape-sensitive
// characters and BOM retained. All subsequent lines are bounded.
fn large_snapshot(len: usize) -> String {
    assert!(len > MAX_FILE_BYTES as usize);
    let mut bytes = String::with_capacity(len);
    bytes.push('\u{feff}');
    bytes.extend(std::iter::repeat_n('x', 65_535 - bytes.len()));
    bytes.push_str("🦊\\\"\r\n");
    let row = format!("{}\r\n", "\\\"".repeat(2048));
    while len - bytes.len() >= row.len() {
        bytes.push_str(&row);
    }
    bytes.extend(std::iter::repeat_n('z', len - bytes.len()));
    assert_eq!(bytes.len(), len);
    bytes
}

#[test]
fn legacy_v1_remains_compatible_at_old_exact_limit() {
    let f = Fixture::new();
    let base = "x".repeat(MAX_FILE_BYTES as usize);
    let text = "y".repeat(MAX_FILE_BYTES as usize);
    fs::write(f.file(), &base).unwrap();
    f.record(&base, &text, None).unwrap();
    let path = f.draft_path();
    let old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(old["version"], 1);
    assert_eq!(old["baseline"].as_str(), Some(base.as_str()));
    assert_eq!(old["text"].as_str(), Some(text.as_str()));
    // Legacy compact JSON from another installation is also readable.
    fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
    assert_eq!(
        f.recovery.draft_lengths(&f.project, &f.id).unwrap(),
        Some((base.len(), text.len()))
    );
    assert_eq!(f.recover(Some(&base)).unwrap().text, text);
    f.commit(&base, &text).unwrap();
    assert_eq!(f.actual(), text);
    assert!(f.list().is_empty());
}

#[test]
fn raw_v2_maximum_snapshots_quota_and_streamed_save_conflicts() {
    let f = Fixture::new();
    let base = large_snapshot(MAX_FULL_EDIT_BYTES);
    let mut text = base.clone();
    text.replace_range(text.len() - 1.., "n");
    fs::write(f.file(), &base).unwrap();
    assert_eq!(f.recovery.draft_lengths(&f.project, &f.id).unwrap(), None);
    f.recovery
        .check_full_edit_capacity(&f.project, &f.id, base.len(), text.len())
        .unwrap();
    assert!(f.list().is_empty());
    assert_eq!(fs::read_dir(f.recovery.storage_path()).unwrap().count(), 1);
    // Record is durable without writing the server, as when a worker stops
    // between autosave's Record and Commit phases.
    f.record(&base, &text, None).unwrap();
    let path = f.draft_path();
    let size = fs::metadata(&path).unwrap().len();
    assert!(size > (2 * MAX_FULL_EDIT_BYTES) as u64);
    assert!(size <= (2 * MAX_FULL_EDIT_BYTES + 64 * 1024 + 20) as u64);
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    let mut file = fs::File::open(&path).unwrap();
    let mut header = [0; 20];
    file.read_exact(&mut header).unwrap();
    assert_eq!(&header[..8], b"MSDRAFT\x02");
    let identity_len = u32::from_le_bytes(header[8..12].try_into().unwrap()) as u64;
    assert_eq!(
        u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize,
        base.len()
    );
    assert_eq!(
        u32::from_le_bytes(header[16..20].try_into().unwrap()) as usize,
        text.len()
    );
    assert_eq!(size, 20 + identity_len + (base.len() + text.len()) as u64);
    file.seek(SeekFrom::Start(20 + identity_len + 65_532))
        .unwrap();
    let mut scalar = [0; 7];
    file.read_exact(&mut scalar).unwrap();
    assert_eq!(&scalar, &base.as_bytes()[65_532..65_539]);
    assert_eq!(
        f.recovery.draft_lengths(&f.project, &f.id).unwrap(),
        Some((base.len(), text.len()))
    );
    assert_eq!(f.list(), std::slice::from_ref(&f.id));
    // Same location can replace its own record; another large draft cannot
    // exceed the shared 64 MiB total. Advisory check does not reserve anything.
    f.recovery
        .check_full_edit_capacity(&f.project, &f.id, base.len(), text.len())
        .unwrap();
    let other = ProjectFileId::new(f.id.root_id(), "other.yml".into());
    assert_eq!(
        f.recovery
            .check_full_edit_capacity(&f.project, &other, base.len(), text.len()),
        Err(ProjectError::RecoveryLimit)
    );
    assert_eq!(
        f.recovery
            .record_draft(&f.project, &other, &base, &text, None),
        Err(ProjectError::RecoveryLimit)
    );
    assert_eq!(f.draft_path(), path);
    assert_eq!(f.actual(), base);
    // Fresh repository recovers exact snapshots; no JSON escaping or loss.
    let restarted = RecoveryRepository::new(f.recovery.storage_path().into());
    let recovered = restarted
        .recover(&f.project, &f.id, Some(&base))
        .unwrap()
        .unwrap();
    assert_eq!(recovered.baseline, base);
    assert_eq!(recovered.text, text);
    drop(recovered);
    // Concurrent stale record/commit must not overwrite exact current draft.
    assert_eq!(
        restarted.record_draft(&f.project, &f.id, &base, &base, None),
        Err(ProjectError::RecoveryConflict)
    );
    assert_eq!(f.commit(&base, &base), Err(ProjectError::RecoveryConflict));
    f.record(&base, &text, None).unwrap();
    // External same-length write near EOF exercises streaming compare rather than size alone.
    let mut original = fs::OpenOptions::new().write(true).open(f.file()).unwrap();
    original.seek(SeekFrom::End(-2)).unwrap();
    original.write_all(b"q").unwrap();
    original.sync_all().unwrap();
    assert_eq!(f.commit(&base, &text), Err(ProjectError::SaveConflict));
    assert_eq!(f.draft_path(), path);
    assert_eq!(fs::metadata(f.file()).unwrap().len(), base.len() as u64);
    assert_ne!(f.actual(), base);
    f.no_server_temps();
    // Simulated restart after original replacement, before cleanup: streamed
    // no-op CAS checks text, keeps inode, then deletes only confirmed draft.
    fs::write(f.file(), &base).unwrap();
    f.project.save_text(&f.id, &base, &text).unwrap();
    let inode = fs::metadata(f.file()).unwrap().ino();
    f.commit(&base, &text).unwrap();
    assert_eq!(fs::metadata(f.file()).unwrap().ino(), inode);
    assert_eq!(f.actual(), text);
    assert!(f.list().is_empty());
    f.no_server_temps();
}

#[test]
fn raw_v2_corrupt_lengths_version_identity_utf8_and_trailing_are_never_overwritten() {
    let f = Fixture::new();
    let base = large_snapshot(MAX_FILE_BYTES as usize + 11);
    let mut text = base.clone();
    text.replace_range(text.len() - 1.., "n");
    f.record(&base, &text, None).unwrap();
    let path = f.draft_path();
    let valid = fs::read(&path).unwrap();
    let header_len = u32::from_le_bytes(valid[8..12].try_into().unwrap()) as usize;
    let payload = 20 + header_len;
    let reject = |bytes: Vec<u8>, expected: ProjectError| {
        fs::write(&path, &bytes).unwrap();
        assert_eq!(
            f.recovery.recover(&f.project, &f.id, Some("base")),
            Err(expected)
        );
        assert_eq!(f.record(&base, &text, Some(&text)), Err(expected));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(f.actual(), "base");
    };
    let mut wrong = valid.clone();
    wrong[7] = 3;
    reject(wrong, ProjectError::InvalidMetadata);
    let mut wrong = valid.clone();
    wrong[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    reject(wrong, ProjectError::RecoveryLimit);
    let mut wrong = valid.clone();
    wrong[12..16].copy_from_slice(&((MAX_FULL_EDIT_BYTES as u32) + 1).to_le_bytes());
    reject(wrong, ProjectError::RecoveryLimit);
    let mut wrong = valid.clone();
    wrong[16..20].copy_from_slice(&0u32.to_le_bytes());
    reject(wrong, ProjectError::InvalidMetadata);
    reject(
        valid[..valid.len() - 1].to_vec(),
        ProjectError::InvalidMetadata,
    );
    let mut wrong = valid.clone();
    wrong.push(b' ');
    reject(wrong, ProjectError::InvalidMetadata);
    let mut wrong = valid.clone();
    wrong[payload - 1] = b'!';
    reject(wrong, ProjectError::InvalidMetadata);
    let mut wrong = valid.clone();
    wrong[payload + 65_536] = 0xff;
    reject(wrong, ProjectError::InvalidText);
    // Header remains usable to protect location even when body is corrupt.
    assert_eq!(f.list(), std::slice::from_ref(&f.id));
    assert_eq!(
        f.recovery.draft_lengths(&f.project, &f.id).unwrap(),
        Some((base.len(), text.len()))
    );
    let mut wrong = valid.clone();
    wrong[payload + base.len()] = 0;
    reject(wrong, ProjectError::InvalidText);
    fs::write(&path, &valid).unwrap();
    assert_eq!(f.recover(None).unwrap().text, text);
}

#[test]
fn recovery_streaming_update_prevents_stale_revision_and_shape_invalid_large_record() {
    let f = Fixture::new();
    let base = large_snapshot(MAX_FILE_BYTES as usize + 1);
    let mut first = base.clone();
    first.replace_range(first.len() - 1.., "a");
    let mut second = base.clone();
    second.replace_range(second.len() - 1.., "b");
    fs::write(f.file(), &base).unwrap();
    f.record(&base, &first, None).unwrap();
    f.record(&base, &second, Some(&first)).unwrap();
    assert_eq!(
        f.record(&base, &first, Some(&base)),
        Err(ProjectError::RecoveryConflict)
    );
    assert_eq!(f.commit(&base, &first), Err(ProjectError::RecoveryConflict));
    assert_eq!(f.recover(Some(&base)).unwrap().text, second);
    let too_many_lines = "\n".repeat(MAX_FILE_BYTES as usize + 1);
    assert!(f.record(&base, &too_many_lines, Some(&second)).is_err());
    assert_eq!(f.recover(Some(&base)).unwrap().text, second);
    // The failed stale/shape writes left the exact accepted draft in place.
    f.project.save_text(&f.id, &base, &second).unwrap();
    let inode = fs::metadata(f.file()).unwrap().ino();
    assert!(f.recover(Some(&second)).is_none());
    assert_eq!(fs::metadata(f.file()).unwrap().ino(), inode);
    assert_eq!(f.actual(), second);
    assert!(f.list().is_empty());
}

#[test]
fn raw_v2_record_cannot_be_substituted_for_another_identity() {
    let f = Fixture::new();
    let base = large_snapshot(MAX_FILE_BYTES as usize + 11);
    let text = large_snapshot(MAX_FILE_BYTES as usize + 22);
    f.record(&base, &text, None).unwrap();
    let first = f.draft_path();
    let other = ProjectFileId::new(f.id.root_id(), "other.yml".into());
    f.recovery
        .record_draft(&f.project, &other, &base, &text, None)
        .unwrap();
    let second = fs::read_dir(f.recovery.storage_path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path != &first && path.extension().is_some_and(|ext| ext == "draft"))
        .unwrap();
    let first_record = fs::read(&first).unwrap();
    let second_record = fs::read(&second).unwrap();
    fs::write(&second, &first_record).unwrap();
    assert_eq!(
        f.recovery.draft_lengths(&f.project, &other),
        Err(ProjectError::InvalidMetadata)
    );
    assert_eq!(
        f.recovery.recover(&f.project, &other, None),
        Err(ProjectError::InvalidMetadata)
    );
    assert_eq!(
        f.recovery
            .check_full_edit_capacity(&f.project, &other, base.len(), text.len()),
        Err(ProjectError::InvalidMetadata)
    );
    assert_eq!(
        f.recovery
            .record_draft(&f.project, &other, &base, &text, None),
        Err(ProjectError::InvalidMetadata)
    );
    assert_eq!(fs::read(&second).unwrap(), first_record);
    assert_eq!(fs::read(&first).unwrap(), first_record);
    fs::write(&second, second_record).unwrap();
    assert_eq!(
        f.recovery
            .recover(&f.project, &other, None)
            .unwrap()
            .unwrap()
            .text,
        text
    );
    assert_eq!(f.actual(), "base");
    assert!(!f.root.join(other.relative_path()).exists());
}

#[test]
fn full_capacity_admission_refuses_unwritable_journal_without_draft_reservation() {
    let f = Fixture::new();
    let size = MAX_FILE_BYTES as usize + 1;
    f.recovery
        .check_full_edit_capacity(&f.project, &f.id, size, size)
        .unwrap();
    assert!(f.list().is_empty());
    let directory = f.recovery.storage_path();
    fs::set_permissions(directory, fs::Permissions::from_mode(0o500)).unwrap();
    let admission = f
        .recovery
        .check_full_edit_capacity(&f.project, &f.id, size, size);
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(admission.is_err());
    assert!(f.list().is_empty());
    assert_eq!(f.actual(), "base");
}
