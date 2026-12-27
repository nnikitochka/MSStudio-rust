#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::{ffi::OsStr, fs, os::unix::fs::PermissionsExt};

use rustix::fs::Mode;

use super::platform::{self, StagedFile};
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
        let (mut source, stamp) = platform::open_source(path).unwrap();
        let original = path.file_name().unwrap().to_owned();
        let staged = StagedFile::copy(&directory, &mut source, &stamp).unwrap();
        plan.push((original, None, Mode::RUSR | Mode::WUSR, staged));
    }

    // Имитируем файл, созданный конкурентом после подготовки всех копий.
    let racer = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join("two.txt"))
        .unwrap();
    drop(racer);
    let result = platform::install_batch(&mut plan);
    assert_eq!(
        result,
        Err(crate::projects::ProjectError::ImportDestinationChanged)
    );
    assert!(!root.join("one.txt").exists());
    assert!(root.join("two.txt").is_file());
    assert_eq!(fs::read(&one).unwrap(), b"one");
    assert_eq!(fs::read(&two).unwrap(), b"two");
}

#[test]
fn import_permissions_are_applied_only_when_published() {
    let area = TestArea::new();
    let repo = area.repo();
    let project = repo.create("Import modes").unwrap();
    let root = area.dir("server");
    let project = repo.add_root(&project.id(), "Main", &root).unwrap();
    let root_id = project.roots()[0].id();
    let source = area.dir("sources").join("secret.sh");
    let destination = root.join("secret.sh");
    fs::write(&source, b"#!/bin/sh\n").unwrap();
    fs::set_permissions(&source, fs::Permissions::from_mode(0o4750)).unwrap();

    let directory = open_registered_root(&root).unwrap();
    let (mut input, stamp) = platform::open_source(&source).unwrap();
    let mut staged = StagedFile::copy(&directory, &mut input, &stamp).unwrap();
    let staging = fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
    assert_eq!(
        fs::metadata(&staging).unwrap().permissions().mode() & 0o7777,
        0o600
    );
    staged
        .install(
            OsStr::new("secret.sh"),
            None,
            Mode::from_bits_truncate(0o750),
        )
        .unwrap();
    assert_eq!(
        fs::metadata(&destination).unwrap().permissions().mode() & 0o7777,
        0o750
    );

    fs::set_permissions(&destination, fs::Permissions::from_mode(0o600)).unwrap();
    let conflicts = project
        .import_conflicts(root_id, None, std::slice::from_ref(&source))
        .unwrap();
    project
        .import_files(
            root_id,
            None,
            std::slice::from_ref(&source),
            crate::projects::ImportMode::Replace(conflicts),
        )
        .unwrap();
    assert_eq!(
        fs::metadata(&destination).unwrap().permissions().mode() & 0o7777,
        0o600
    );
    assert_eq!(
        fs::metadata(&source).unwrap().permissions().mode() & 0o7777,
        0o4750
    );

    fs::remove_file(&destination).unwrap();
    project
        .import_files(
            root_id,
            None,
            &[source],
            crate::projects::ImportMode::NoReplace,
        )
        .unwrap();
    assert_eq!(
        fs::metadata(&destination).unwrap().permissions().mode() & 0o7777,
        0o750
    );
}

#[test]
fn rollback_preserves_external_write_and_original_backup() {
    let area = TestArea::new();
    let root = area.dir("server");
    let source = area.dir("sources").join("settings.yml");
    let destination = root.join("settings.yml");
    fs::write(&source, b"next").unwrap();
    fs::write(&destination, b"old").unwrap();
    let directory = open_registered_root(&root).unwrap();
    let (_, original) = platform::open_source(&destination).unwrap();
    let (mut source, stat) = platform::open_source(&source).unwrap();
    let mut staged = StagedFile::copy(&directory, &mut source, &stat).unwrap();
    let name = OsStr::new("settings.yml");
    staged
        .install(
            name,
            Some(platform::Stamp::of(&original)),
            Mode::RUSR | Mode::WUSR,
        )
        .unwrap();
    // Изменяем тот же inode в месте назначения между публикацией и откатом.
    fs::write(&destination, b"external save").unwrap();
    assert!(!staged.rollback(name));
    drop(staged);
    assert_eq!(fs::read(&destination).unwrap(), b"external save");
    let backup = fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path != &destination)
        .unwrap();
    assert_eq!(fs::read(backup).unwrap(), b"old");
}

#[test]
fn rollback_preserves_external_write_to_newly_published_file() {
    let area = TestArea::new();
    let root = area.dir("server");
    let source = area.dir("sources").join("new.yml");
    let destination = root.join("new.yml");
    fs::write(&source, b"new").unwrap();
    let directory = open_registered_root(&root).unwrap();
    let (mut source, stat) = platform::open_source(&source).unwrap();
    let mut staged = StagedFile::copy(&directory, &mut source, &stat).unwrap();
    let name = OsStr::new("new.yml");
    staged.install(name, None, Mode::RUSR | Mode::WUSR).unwrap();
    fs::write(&destination, b"edited").unwrap();
    assert!(!staged.rollback(name));
    drop(staged);
    assert_eq!(fs::read(&destination).unwrap(), b"edited");
}
