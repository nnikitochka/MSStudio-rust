use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::projects::ProjectRepository;

const PNG: &[u8] = include_bytes!("../../../../codecs/src/image_preview/fixtures/alpha.png");

struct TestArea(PathBuf);

impl TestArea {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "msstudio-image-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(fs::canonicalize(path).unwrap()),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("test directory: {error}"),
            }
        }
    }

    fn project(&self) -> (Project, PathBuf) {
        let repo = ProjectRepository::new(self.0.join("metadata"));
        let root = self.0.join("root");
        fs::create_dir(&root).unwrap();
        let project = repo.create("Test").unwrap();
        (repo.add_root(&project.id(), "Server", &root).unwrap(), root)
    }
}

impl Drop for TestArea {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn reads_by_signature_without_updating_project_files() {
    let area = TestArea::new();
    let (project, root) = area.project();
    let root_id = project.roots()[0].id();
    for name in ["actual.png", "mismatch.txt", "no-extension"] {
        fs::write(root.join(name), PNG).unwrap();
        let id = ProjectFileId::new(root_id, name.into());
        assert_eq!(project.probe_image(&id), Ok(Some(ImagePreviewFormat::Png)));
        let decoded = project.read_image(&id).unwrap();
        assert_eq!((decoded.width, decoded.height), (3, 2));
        assert_eq!(fs::read(root.join(name)).unwrap(), PNG);
    }
    fs::write(root.join("image.jpeg"), b"ordinary text").unwrap();
    let text = ProjectFileId::new(root_id, "image.jpeg".into());
    assert_eq!(project.probe_image(&text), Ok(None));
    assert_eq!(
        project.read_image(&text).unwrap_err(),
        ImagePreviewError::UnsupportedFormat
    );
    assert_eq!(project.read_text(&text).unwrap(), "ordinary text");
}

#[test]
fn probes_only_header_and_bounds_compressed_input() {
    let area = TestArea::new();
    let (project, root) = area.project();
    let root_id = project.roots()[0].id();
    let path = root.join("large.png");
    fs::write(&path, PNG).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(MAX_IMAGE_INPUT_BYTES as u64 + 1)
        .unwrap();
    let id = ProjectFileId::new(root_id, "large.png".into());
    assert_eq!(project.probe_image(&id), Ok(Some(ImagePreviewFormat::Png)));
    assert_eq!(
        project.read_image(&id).unwrap_err(),
        ImagePreviewError::InputTooLarge
    );
}

#[test]
fn rejects_traversal_absolute_paths_and_non_regular_files() {
    let area = TestArea::new();
    let (project, root) = area.project();
    let root_id = project.roots()[0].id();
    let outside = area.0.join("outside.png");
    fs::write(&outside, PNG).unwrap();
    fs::create_dir(root.join("directory.png")).unwrap();
    for path in [PathBuf::from("../outside.png"), outside] {
        let id = ProjectFileId::new(root_id, path);
        assert_eq!(
            project.probe_image(&id).unwrap_err(),
            ImagePreviewError::Project(ProjectError::InvalidFilePath)
        );
        assert_eq!(
            project.read_image(&id).unwrap_err(),
            ImagePreviewError::Project(ProjectError::InvalidFilePath)
        );
    }
    let id = ProjectFileId::new(root_id, "directory.png".into());
    assert!(project.probe_image(&id).is_err());
    assert!(project.read_image(&id).is_err());
}

#[cfg(unix)]
#[test]
fn rejects_symlink_files_and_ancestors() {
    use std::os::unix::fs::symlink;
    let area = TestArea::new();
    let (project, root) = area.project();
    let root_id = project.roots()[0].id();
    let outside = area.0.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("source.png"), PNG).unwrap();
    symlink(outside.join("source.png"), root.join("link.png")).unwrap();
    symlink(&outside, root.join("link-dir")).unwrap();
    for path in ["link.png", "link-dir/source.png"] {
        let id = ProjectFileId::new(root_id, path.into());
        assert!(project.probe_image(&id).is_err());
        assert!(project.read_image(&id).is_err());
    }
}
