use std::ffi::OsString;

pub(super) struct Entry {
    pub(super) name: OsString,
    pub(super) kind: EntryKind,
}

pub(super) enum EntryKind {
    Directory,
    File,
    Ignored,
}

pub(super) use platform::Directory;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod platform {
    use std::ffi::{OsStr, OsString};
    use std::io;
    use std::os::unix::ffi::OsStringExt;
    use std::path::Path;

    use rustix::fs::{self, AtFlags, Dir, FileType, Mode};

    use super::{Entry, EntryKind};

    use crate::project_files::safe_open::{OPEN_DIRECTORY, open_registered_root};

    pub(in crate::project_files) struct Directory(Dir);

    impl Directory {
        pub(in crate::project_files) fn open_root(path: &Path) -> io::Result<Self> {
            let fd = fs::open(path, OPEN_DIRECTORY, Mode::empty())?;
            Ok(Self(Dir::new(fd)?))
        }

        pub(in crate::project_files) fn open_registered_root(path: &Path) -> io::Result<Self> {
            Ok(Self(Dir::new(open_registered_root(path)?)?))
        }

        pub(in crate::project_files) fn open_child(&self, name: &OsStr) -> io::Result<Self> {
            // Имя получено из этого каталога. Даже если его подменят ссылкой
            // между перечислением и открытием, ядро не перейдёт по ссылке.
            let fd = fs::openat(self.0.fd()?, name, OPEN_DIRECTORY, Mode::empty())?;
            Ok(Self(Dir::new(fd)?))
        }

        pub(in crate::project_files) fn next_entry(&mut self) -> Option<io::Result<Entry>> {
            let entry = loop {
                match self.0.read()? {
                    Ok(entry) if matches!(entry.file_name().to_bytes(), b"." | b"..") => {}
                    other => break other,
                }
            };
            Some((|| {
                let entry = entry?;
                let name = entry.file_name();
                let mut file_type = entry.file_type();
                // Некоторые ФС не возвращают тип вместе с именем.
                if file_type == FileType::Unknown {
                    let metadata = fs::statat(self.0.fd()?, name, AtFlags::SYMLINK_NOFOLLOW)?;
                    file_type = FileType::from_raw_mode(metadata.st_mode);
                }
                let kind = match file_type {
                    FileType::Directory => EntryKind::Directory,
                    FileType::RegularFile => EntryKind::File,
                    _ => EntryKind::Ignored,
                };
                Ok(Entry {
                    name: OsString::from_vec(name.to_bytes().to_vec()),
                    kind,
                })
            })())
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod platform {
    use std::ffi::OsStr;
    use std::fs::{self, Metadata, ReadDir};
    use std::io;
    use std::path::{Path, PathBuf};

    use super::{Entry, EntryKind};

    pub(in crate::project_files) struct Directory {
        path: PathBuf,
        entries: ReadDir,
    }

    impl Directory {
        pub(in crate::project_files) fn open_root(path: &Path) -> io::Result<Self> {
            check_directory(path)?;
            Self::read(fs::canonicalize(path)?)
        }

        pub(in crate::project_files) fn open_registered_root(path: &Path) -> io::Result<Self> {
            crate::project_files::safe_open::check_registered_root(path)?;
            Self::read(path.to_path_buf())
        }

        pub(in crate::project_files) fn open_child(&self, name: &OsStr) -> io::Result<Self> {
            let path = self.path.join(name);
            check_directory(&path)?;
            if fs::canonicalize(&path)? != path {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            // std не связывает эту проверку с read_dir атомарно.
            Self::read(path)
        }

        pub(in crate::project_files) fn next_entry(&mut self) -> Option<io::Result<Entry>> {
            self.entries.next().map(|entry| {
                let entry = entry?;
                let metadata = entry.metadata()?;
                let kind = if is_indirect(&metadata) {
                    EntryKind::Ignored
                } else if metadata.is_dir() {
                    EntryKind::Directory
                } else if metadata.is_file() {
                    EntryKind::File
                } else {
                    EntryKind::Ignored
                };
                Ok(Entry {
                    name: entry.file_name(),
                    kind,
                })
            })
        }

        fn read(path: PathBuf) -> io::Result<Self> {
            let entries = fs::read_dir(&path)?;
            Ok(Self { path, entries })
        }
    }

    fn check_directory(path: &Path) -> io::Result<()> {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_dir() || is_indirect(&metadata) {
            return Err(io::Error::from(io::ErrorKind::NotADirectory));
        }
        Ok(())
    }

    use crate::project_files::safe_open::is_indirect;
}

#[cfg(windows)]
mod platform {
    use super::{Entry, EntryKind};
    use crate::project_files::safe_open::windows::{PinnedDir, entries::DirEntries, valid_name};
    use std::{ffi::OsStr, io, path::Path};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    };

    pub(in crate::project_files) struct Directory {
        path: PinnedDir,
        entries: DirEntries,
    }

    impl Directory {
        pub(in crate::project_files) fn open_root(path: &Path) -> io::Result<Self> {
            Self::read(PinnedDir::open(path)?)
        }

        pub(in crate::project_files) fn open_registered_root(path: &Path) -> io::Result<Self> {
            Self::open_root(path)
        }

        pub(in crate::project_files) fn open_child(&self, name: &OsStr) -> io::Result<Self> {
            Self::read(self.path.child(name)?)
        }

        pub(in crate::project_files) fn next_entry(&mut self) -> Option<io::Result<Entry>> {
            self.entries.next().map(|entry| {
                let entry = entry?;
                let kind = if !valid_name(&entry.name)
                    || entry.attributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE)
                        != 0
                {
                    EntryKind::Ignored
                } else if entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                    EntryKind::Directory
                } else {
                    EntryKind::File
                };
                Ok(Entry {
                    name: entry.name,
                    kind,
                })
            })
        }

        fn read(path: PinnedDir) -> io::Result<Self> {
            let entries = DirEntries::new(&path);
            Ok(Self { path, entries })
        }
    }
}
