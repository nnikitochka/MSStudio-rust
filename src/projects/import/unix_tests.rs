#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::fs;

use super::unix::{self, StagedFile};
use crate::{project_files::safe_open::open_registered_root, projects::tests::TestArea};

#[test]
fn failed_late_noreplace_rolls_back_earlier_publication() {
    let area = TestArea::new();
    let repository = area.repo();
    let project = repository.create("Import rollback").unwrap();
    let root = area.dir("server");
    let _project = repository.add_root(&project.id(), "Main", &root).unwrap();
    let sources = area.dir("sources");
    let one = sources.join("one.txt");
    let two = sources.join("two.txt");
    fs::write(&one, b"one").unwrap();
    fs::write(&two, b"two").unwrap();

    let directory = open_registered_root(&root).unwrap();
    let mut plan = Vec::new();
    for path in [&one, &two] {
        let (mut source, stamp) = unix::open_source(path).unwrap();
        let original = path.file_name().unwrap().to_owned();
        let staged = StagedFile::copy(&directory, &mut source, &stamp).unwrap();
        plan.push((original, None, staged));
    }

    // Имитируем файл, созданный конкурентом после подготовки всех копий.
    let racer = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join("two.txt"))
        .unwrap();
    drop(racer);
    let result = unix::install_batch(&mut plan);
    assert_eq!(
        result,
        Err(crate::projects::ProjectError::ImportDestinationChanged)
    );
    assert!(!root.join("one.txt").exists());
    assert!(root.join("two.txt").is_file());
    assert_eq!(fs::read(&one).unwrap(), b"one");
    assert_eq!(fs::read(&two).unwrap(), b"two");
}
