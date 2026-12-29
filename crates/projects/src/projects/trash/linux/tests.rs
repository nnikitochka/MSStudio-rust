use super::*;
use crate::projects::tests::TestArea;
use std::fs as stdfs;

#[test]
fn last_moment_substitution_is_rolled_back_without_unlinking_any_file() {
    let area = TestArea::new();
    let root = area.dir("root");
    let data = area.dir("data");
    let repo = area.repo();
    let project = repo.create("test").unwrap();
    let project = repo.add_root(&project.id(), "root", &root).unwrap();
    let trash = TrashRepository::home_only(data.clone());
    let file = root.join("x");
    let original = root.join("original");
    stdfs::write(&file, b"original bytes").unwrap();
    let stamp = prepare(&trash, &root, Path::new("x"), &project).unwrap();
    let result = move_checked(
        &trash,
        &root,
        Path::new("x"),
        &stamp,
        &project,
        |from, name, to, dest| {
            stdfs::rename(&file, &original).unwrap();
            stdfs::write(&file, b"replacement bytes").unwrap();
            fs::renameat_with(from, name, to, dest, RenameFlags::NOREPLACE)
        },
    );
    assert_eq!(
        result,
        Err(DeleteFailure::Refused(ProjectError::DeleteChanged))
    );
    assert_eq!(stdfs::read(&file).unwrap(), b"replacement bytes");
    assert_eq!(stdfs::read(&original).unwrap(), b"original bytes");
    assert_eq!(
        stdfs::read_dir(data.join("Trash/files")).unwrap().count(),
        0
    );
    assert_eq!(stdfs::read_dir(data.join("Trash/info")).unwrap().count(), 0);
}

#[test]
fn ambiguous_rename_error_keeps_data_and_restore_record() {
    let area = TestArea::new();
    let root = area.dir("root");
    let data = area.dir("data");
    let repo = area.repo();
    let project = repo.create("test").unwrap();
    let project = repo.add_root(&project.id(), "root", &root).unwrap();
    let trash = TrashRepository::home_only(data.clone());
    stdfs::write(root.join("x"), b"kept bytes").unwrap();
    let stamp = prepare(&trash, &root, Path::new("x"), &project).unwrap();
    let result = move_checked(
        &trash,
        &root,
        Path::new("x"),
        &stamp,
        &project,
        |from, name, to, dest| {
            fs::renameat_with(from, name, to, dest, RenameFlags::NOREPLACE)?;
            Err(Errno::IO)
        },
    );
    let Err(DeleteFailure::Uncertain { trash_path }) = result else {
        panic!("expected uncertain")
    };
    assert_eq!(stdfs::read(&trash_path).unwrap(), b"kept bytes");
    let mut name = trash_path.file_name().unwrap().to_os_string();
    name.push(".trashinfo");
    assert!(data.join("Trash/info").join(name).is_file());
}

#[test]
fn occupied_rollback_destination_keeps_both_versions_and_restore_record() {
    let area = TestArea::new();
    let root = area.dir("root");
    let data = area.dir("data");
    let repo = area.repo();
    let project = repo.create("test").unwrap();
    let project = repo.add_root(&project.id(), "root", &root).unwrap();
    let trash = TrashRepository::home_only(data.clone());
    let file = root.join("x");
    let original = root.join("original");
    stdfs::write(&file, b"original").unwrap();
    let stamp = prepare(&trash, &root, Path::new("x"), &project).unwrap();
    let result = move_checked(
        &trash,
        &root,
        Path::new("x"),
        &stamp,
        &project,
        |from, name, to, dest| {
            stdfs::rename(&file, &original).unwrap();
            stdfs::write(&file, b"replacement").unwrap();
            fs::renameat_with(from, name, to, dest, RenameFlags::NOREPLACE)?;
            stdfs::write(&file, b"new external file").unwrap();
            Ok(())
        },
    );
    let Err(DeleteFailure::Uncertain { trash_path }) = result else {
        panic!("expected uncertain")
    };
    assert_eq!(stdfs::read(&file).unwrap(), b"new external file");
    assert_eq!(stdfs::read(&original).unwrap(), b"original");
    assert_eq!(stdfs::read(&trash_path).unwrap(), b"replacement");
    let mut name = trash_path.file_name().unwrap().to_os_string();
    name.push(".trashinfo");
    assert!(data.join("Trash/info").join(name).is_file());
}

#[test]
fn occupied_trash_slot_never_overwrites_existing_data() {
    let area = TestArea::new();
    let root = area.dir("root");
    let data = area.dir("data");
    let repo = area.repo();
    let project = repo.create("test").unwrap();
    let project = repo.add_root(&project.id(), "root", &root).unwrap();
    let trash = TrashRepository::home_only(data.clone());
    let file = root.join("x");
    stdfs::write(&file, b"source").unwrap();
    let stamp = prepare(&trash, &root, Path::new("x"), &project).unwrap();
    let result = move_checked(
        &trash,
        &root,
        Path::new("x"),
        &stamp,
        &project,
        |from, name, to, dest| {
            let fd = fs::openat(
                to,
                dest,
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW,
                PRIVATE_FILE,
            )?;
            File::from(fd).write_all(b"existing trash data").unwrap();
            fs::renameat_with(from, name, to, dest, RenameFlags::NOREPLACE)
        },
    );
    let Err(DeleteFailure::Uncertain { trash_path }) = result else {
        panic!("expected uncertain collision")
    };
    assert_eq!(stdfs::read(&file).unwrap(), b"source");
    assert_eq!(stdfs::read(&trash_path).unwrap(), b"existing trash data");
}

#[test]
#[ignore = "requires isolated user/mount namespace, see verification report"]
fn volume_trash_on_private_tmpfs_uses_relative_path_without_cross_device_copy() {
    use std::process::Command;
    assert_eq!(
        std::env::var("MSSTUDIO_PRIVATE_TEST_MOUNT_NS").as_deref(),
        Ok("1")
    );
    let area = TestArea::new();
    let volume = area.dir("volume");
    assert!(
        Command::new("mount")
            .args(["-t", "tmpfs", "-o", "size=8m,mode=0700", "tmpfs"])
            .arg(&volume)
            .status()
            .unwrap()
            .success()
    );
    struct Mount(PathBuf);
    impl Drop for Mount {
        fn drop(&mut self) {
            assert!(
                std::process::Command::new("umount")
                    .arg(&self.0)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }
    let _mount = Mount(volume.clone());
    let root = volume.join("server");
    stdfs::create_dir(&root).unwrap();
    let data = area.dir("data");
    let repo = area.repo();
    let project = repo.create("test").unwrap();
    let project = repo.add_root(&project.id(), "root", &root).unwrap();
    stdfs::write(root.join("x"), b"volume data").unwrap();
    assert_eq!(
        prepare(
            &TrashRepository::home_only(data.clone()),
            &root,
            Path::new("x"),
            &project
        ),
        Err(ProjectError::DeleteTrashUnavailable)
    );
    assert!(root.join("x").is_file());
    let native = TrashRepository {
        data_home: data.clone(),
        volume_trash: true,
    };
    let stamp = prepare(&native, &root, Path::new("x"), &project).unwrap();
    assert!(!data.join("Trash").exists());
    let volume_trash = volume.join(format!(".Trash-{}", rustix::process::geteuid().as_raw()));
    assert!(!volume_trash.exists());
    let receipt = move_file(&native, &root, Path::new("x"), &stamp, &project)
        .unwrap()
        .unwrap();
    assert!(!root.join("x").exists() && !data.join("Trash").exists());
    let moved = stdfs::read_dir(volume_trash.join("files"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(stdfs::read(&moved).unwrap(), b"volume data");
    let mut info = moved.file_name().unwrap().to_os_string();
    info.push(".trashinfo");
    assert!(
        stdfs::read_to_string(volume_trash.join("info").join(info))
            .unwrap()
            .starts_with("[Trash Info]\nPath=server/x\nDeletionDate=")
    );
    receipt.restore(&root, Path::new("x")).unwrap();
    assert_eq!(stdfs::read(root.join("x")).unwrap(), b"volume data");
    assert_eq!(
        stdfs::read_dir(volume_trash.join("files")).unwrap().count(),
        0
    );
    assert_eq!(
        stdfs::read_dir(volume_trash.join("info")).unwrap().count(),
        0
    );
}
