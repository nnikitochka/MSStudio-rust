use std::fs::{self, OpenOptions};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::file_identity;
use crate::projects::{
    Project, ProjectError, ProjectFileId, ProjectRepository, RecoveryDraft, RecoveryRepository,
};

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
                "msstudio-win-save-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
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
        if let Ok(temp) = fs::canonicalize(std::env::temp_dir())
            && self.area.parent() == Some(temp.as_path())
            && self
                .area
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("msstudio-win-save-"))
            && fs::canonicalize(&self.area).is_ok_and(|actual| actual == self.area)
        {
            let _ = fs::remove_dir_all(&self.area);
        }
    }
}

#[test]
fn windows_save_exact_bytes_noop_and_restart_recovery() {
    let f = Fixture::new();
    let base = "\u{feff}title: привет\r\n# emoji 🐱\r\n";
    let next = "\u{feff}title: Привет!\r\n# emoji 🐱\r\n";
    fs::write(f.file(), base).unwrap();
    let original = file_identity(&fs::File::open(f.file()).unwrap()).unwrap();
    f.project.save_text(&f.id, base, base).unwrap();
    assert_eq!(
        file_identity(&fs::File::open(f.file()).unwrap()).unwrap(),
        original
    );
    assert!(f.list().is_empty());
    assert!(!f.recovery.storage_path().exists());
    f.record(base, next, None).unwrap();
    assert_eq!(f.actual(), base);
    let reopened = RecoveryRepository::new(f.recovery.storage_path().into());
    assert_eq!(
        reopened.list(&f.project).unwrap(),
        std::slice::from_ref(&f.id)
    );
    assert_eq!(
        reopened.recover(&f.project, &f.id, Some(base)).unwrap(),
        Some(RecoveryDraft {
            baseline: base.into(),
            text: next.into()
        })
    );
    f.commit(base, next).unwrap();
    assert_eq!(fs::read(f.file()).unwrap(), next.as_bytes());
    assert!(f.list().is_empty());
    f.no_server_temps();
}

#[test]
fn windows_save_conflicting_external_edit_removal_and_stale_draft_keep_data() {
    let f = Fixture::new();
    f.record("base", "first", None).unwrap();
    assert_eq!(
        f.record("base", "foreign", None),
        Err(ProjectError::RecoveryConflict)
    );
    f.record("base", "latest", Some("first")).unwrap();
    assert_eq!(
        f.commit("base", "first"),
        Err(ProjectError::RecoveryConflict)
    );
    fs::write(f.file(), "external").unwrap();
    assert_eq!(f.commit("base", "latest"), Err(ProjectError::SaveConflict));
    assert_eq!(f.actual(), "external");
    assert_eq!(f.recover(Some("external")).unwrap().text, "latest");
    fs::remove_file(f.file()).unwrap();
    assert_eq!(f.commit("base", "latest"), Err(ProjectError::SaveConflict));
    assert_eq!(f.recover(None).unwrap().text, "latest");
    assert!(!f.file().exists());
    f.no_server_temps();
}

#[test]
fn windows_save_idempotent_after_publish_before_draft_cleanup() {
    let f = Fixture::new();
    f.record("base", "new", None).unwrap();
    f.project.save_text(&f.id, "base", "new").unwrap();
    let identity = file_identity(&fs::File::open(f.file()).unwrap()).unwrap();
    assert!(f.recover(Some("new")).is_none());
    assert_eq!(
        file_identity(&fs::File::open(f.file()).unwrap()).unwrap(),
        identity
    );
    assert!(f.list().is_empty());
}

#[test]
fn windows_save_rejects_links_streams_and_locks() {
    let f = Fixture::new();
    let outside = f.area.join("outside.txt");
    fs::hard_link(f.file(), &outside).unwrap();
    assert_eq!(
        f.project.save_text(&f.id, "base", "new"),
        Err(ProjectError::SaveUnsupported)
    );
    assert_eq!(fs::read_to_string(&outside).unwrap(), "base");
    fs::remove_file(&outside).unwrap();
    let mut stream = f.file().into_os_string();
    stream.push(":secret");
    let stream = PathBuf::from(stream);
    fs::write(&stream, "preserve stream").unwrap();
    assert_eq!(
        f.project.save_text(&f.id, "base", "new"),
        Err(ProjectError::SaveUnsupported)
    );
    assert_eq!(fs::read_to_string(&stream).unwrap(), "preserve stream");
    fs::remove_file(&stream).unwrap();
    f.record("base", "new", None).unwrap();
    let held = OpenOptions::new()
        .read(true)
        .write(true)
        .open(f.file())
        .unwrap();
    held.lock().unwrap();
    assert_eq!(f.commit("base", "new"), Err(ProjectError::SaveConflict));
    drop(held);
    assert_eq!(f.actual(), "base");
    assert_eq!(f.recover(Some("base")).unwrap().text, "new");
    f.commit("base", "new").unwrap();
    f.no_server_temps();
}

#[test]
fn windows_save_rejects_reparse_target_when_symlinks_are_available() {
    let f = Fixture::new();
    let outside = f.area.join("outside.txt");
    fs::write(&outside, "base").unwrap();
    fs::remove_file(f.file()).unwrap();
    match std::os::windows::fs::symlink_file(&outside, f.file()) {
        Ok(()) => {}
        Err(error) if error.raw_os_error() == Some(1314) => return,
        Err(error) => panic!("create test symlink: {error}"),
    }
    assert_eq!(
        f.project.save_text(&f.id, "base", "new"),
        Err(ProjectError::SaveConflict)
    );
    assert_eq!(fs::read_to_string(&outside).unwrap(), "base");
}

#[test]
fn windows_save_private_storage_rejects_insecure_and_overlapping_paths() {
    let f = Fixture::new();
    let unsafe_dir = f.area.join("not-private");
    fs::create_dir(&unsafe_dir).unwrap();
    let insecure = RecoveryRepository::new(unsafe_dir.clone());
    assert!(
        insecure
            .record_draft(&f.project, &f.id, "base", "draft", None)
            .is_err()
    );
    assert_eq!(fs::read_dir(&unsafe_dir).unwrap().count(), 0);
    let overlapping = RecoveryRepository::new(f.area.join("SERVER").join("recovery"));
    assert_eq!(
        overlapping.record_draft(&f.project, &f.id, "base", "draft", None),
        Err(ProjectError::RootOverlapsStorage)
    );
    assert!(!overlapping.storage_path().exists());
    f.record("base", "draft", None).unwrap();
    assert_eq!(fs::read_dir(&f.root).unwrap().count(), 1);
    assert_eq!(f.recover(Some("base")).unwrap().text, "draft");
}

#[test]
fn windows_save_concurrent_drafts_and_capacity() {
    let f = Fixture::new();
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| f.record("base", "left", None));
        let b = scope.spawn(|| f.record("base", "right", None));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert!(a.is_ok() ^ b.is_ok(), "a={a:?}, b={b:?}");
    assert_eq!(
        f.recover(Some("base")).unwrap().text,
        if a.is_ok() { "left" } else { "right" }
    );
    for i in 0..31 {
        let id = ProjectFileId::new(f.id.root_id(), format!("file{i}.txt").into());
        f.recovery
            .record_draft(&f.project, &id, "one", "two", None)
            .unwrap();
    }
    assert_eq!(f.list().len(), 32);
    let id = ProjectFileId::new(f.id.root_id(), "limit.txt".into());
    assert_eq!(
        f.recovery.record_draft(&f.project, &id, "one", "two", None),
        Err(ProjectError::RecoveryLimit)
    );
    assert_eq!(f.list().len(), 32);
    assert_eq!(f.actual(), "base");
}
