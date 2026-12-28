use std::{ffi::OsStr, io};

// Leave foreign records alone even when the path to the common parent was
// renamed. A same-user actor can mutate its own directories; do not recurse
// into an unrelated object substituted between enumeration and open.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn unix(
    stage: &rustix::fd::OwnedFd,
    parent: &rustix::fd::OwnedFd,
    name: &OsStr,
) -> io::Result<()> {
    use crate::project_files::{file_identity::FileIdentity, safe_open::OPEN_DIRECTORY};
    use rustix::fs::{self, AtFlags, Dir, FileType, Mode};

    fn remove_contents(
        stage: &rustix::fd::OwnedFd,
        depth: usize,
        budget: &mut usize,
    ) -> io::Result<()> {
        if depth > 45 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let base = fs::fstat(stage)?;
        let mut entries = Dir::read_from(stage)?;
        while let Some(entry) = entries.read() {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            *budget = budget.checked_sub(1).ok_or(io::ErrorKind::InvalidData)?;
            let before = fs::statat(stage, name, AtFlags::SYMLINK_NOFOLLOW)?;
            if before.st_dev != base.st_dev {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let before_id = FileIdentity::from_stat(&before);
            let directory = FileType::from_raw_mode(before.st_mode) == FileType::Directory;
            if directory {
                let child = fs::openat(stage, name, OPEN_DIRECTORY, Mode::empty())?;
                if FileIdentity::from_stat(&fs::fstat(&child)?) != before_id {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                remove_contents(&child, depth + 1, budget)?;
            }
            if FileIdentity::from_stat(&fs::statat(stage, name, AtFlags::SYMLINK_NOFOLLOW)?)
                != before_id
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            fs::unlinkat(
                stage,
                name,
                if directory {
                    AtFlags::REMOVEDIR
                } else {
                    AtFlags::empty()
                },
            )?;
        }
        Ok(())
    }

    let owned = FileIdentity::from_stat(&fs::fstat(stage)?);
    let at_name = || {
        fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)
            .map(|stat| FileIdentity::from_stat(&stat))
    };
    if at_name()? != owned {
        return Err(io::ErrorKind::InvalidData.into());
    }
    remove_contents(stage, 0, &mut 24_000)?;
    if at_name()? == owned {
        fs::unlinkat(parent, name, AtFlags::REMOVEDIR)?;
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn windows(
    stage: crate::project_files::safe_open::windows::PinnedDir,
    parent: &crate::project_files::safe_open::windows::PinnedDir,
    name: &OsStr,
) -> io::Result<()> {
    use crate::project_files::safe_open::windows::{
        FileOptions, PinnedDir, entries::DirEntries, file_identity, remove_file,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    };

    fn remove_contents(stage: &PinnedDir, depth: usize, budget: &mut usize) -> io::Result<()> {
        if depth > 45 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        for entry in DirEntries::new(stage) {
            let entry = entry?;
            *budget = budget.checked_sub(1).ok_or(io::ErrorKind::InvalidData)?;
            if entry.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let directory = entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
            if directory {
                let child = stage.child(&entry.name)?;
                if file_identity(child.handle())?.id != entry.file_id {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                remove_contents(&child, depth + 1, budget)?;
            }
            let file = stage.open_entry(
                &entry.name,
                FileOptions::new()
                    .access_mode(DELETE)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE),
                directory,
            )?;
            if file_identity(&file)?.id != entry.file_id {
                return Err(io::ErrorKind::InvalidData.into());
            }
            remove_file(&file)?;
        }
        Ok(())
    }

    let owned = file_identity(stage.handle())?;
    remove_contents(&stage, 0, &mut 24_000)?;
    drop(stage);
    let file = parent.open_entry(
        name,
        FileOptions::new()
            .access_mode(DELETE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE),
        true,
    )?;
    if file_identity(&file)? != owned {
        return Err(io::ErrorKind::InvalidData.into());
    }
    remove_file(&file)
}
