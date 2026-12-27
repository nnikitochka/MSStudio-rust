//! Проверка вложенных mount без обхода содержимого перемещаемой папки.
use super::{Identity, ProjectError};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs::File,
    io::Read,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
};

const MAX_MOUNTINFO_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug)]
struct Mount {
    id: u64,
    parent: u64,
    device: (u32, u32),
    root: PathBuf,
    point: PathBuf,
}

fn integer<T: std::str::FromStr>(field: &[u8]) -> Option<T> {
    std::str::from_utf8(field).ok()?.parse().ok()
}

fn path(field: &[u8]) -> Option<PathBuf> {
    let mut bytes = Vec::with_capacity(field.len());
    let mut i = 0;
    while i < field.len() {
        if field[i] != b'\\' {
            bytes.push(field[i]);
            i += 1;
            continue;
        }
        let escaped = match field.get(i + 1..i + 4)? {
            b"040" => b' ',
            b"011" => b'\t',
            b"012" => b'\n',
            b"134" => b'\\',
            _ => return None,
        };
        bytes.push(escaped);
        i += 4;
    }
    let path = PathBuf::from(OsString::from_vec(bytes));
    path.is_absolute().then_some(path)
}

fn parse(input: &[u8]) -> Option<HashMap<u64, Mount>> {
    let mut mounts = HashMap::new();
    for line in input
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let mut fields = line.split(|&byte| byte == b' ');
        let id = integer(fields.next()?)?;
        let parent = integer(fields.next()?)?;
        let mut device = fields.next()?.split(|&byte| byte == b':');
        let device = (integer(device.next()?)?, integer(device.next()?)?);
        let root = path(fields.next()?)?;
        let point = path(fields.next()?)?;
        // В mountinfo после options/optional fields обязательно есть separator.
        fields.next()?;
        if !fields.any(|field| field == b"-")
            || mounts
                .insert(
                    id,
                    Mount {
                        id,
                        parent,
                        device,
                        root,
                        point,
                    },
                )
                .is_some()
        {
            return None;
        }
    }
    Some(mounts)
}

fn checked(input: &[u8], directory: &Path, identity: Identity) -> Result<(), ProjectError> {
    let mounts = parse(input).ok_or(ProjectError::MoveUnavailable)?;
    let current = mounts
        .get(&identity.mount)
        .ok_or(ProjectError::MoveUnavailable)?;
    if current.device != identity.device {
        return Err(ProjectError::MoveChanged);
    }
    let relative = directory
        .strip_prefix(&current.point)
        .map_err(|_| ProjectError::MoveChanged)?;
    let physical = current.root.join(relative);
    for mount in mounts.values() {
        if mount.id == current.id {
            continue;
        }
        if mount.point.starts_with(directory)
            || (mount.device == current.device && mount.root.starts_with(&physical))
        {
            return Err(ProjectError::MoveCrossMount);
        }
        // A bind alias uses a distinct MNT_ID but the same filesystem root.
        // Express the mounted slot in the parent's underlying filesystem.
        if let Some(parent) = mounts.get(&mount.parent)
            && parent.device == current.device
        {
            let relative = mount
                .point
                .strip_prefix(&parent.point)
                .map_err(|_| ProjectError::MoveUnavailable)?;
            if parent.root.join(relative).starts_with(&physical) {
                return Err(ProjectError::MoveCrossMount);
            }
        }
    }
    Ok(())
}

pub(in crate::projects) fn check_directory_mounts(
    directory: &Path,
    identity: Identity,
) -> Result<(), ProjectError> {
    let mut input = Vec::new();
    File::open("/proc/self/mountinfo")
        .map_err(|_| ProjectError::MoveUnavailable)?
        .take(MAX_MOUNTINFO_BYTES + 1)
        .read_to_end(&mut input)
        .map_err(|_| ProjectError::MoveUnavailable)?;
    if input.len() as u64 > MAX_MOUNTINFO_BYTES {
        return Err(ProjectError::MoveUnavailable);
    }
    checked(&input, directory, identity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_direct_and_bind_alias_nested_mounts_without_reading_children() {
        let identity = Identity {
            device: (8, 1),
            inode: 12,
            mount: 10,
        };
        let clean = b"10 9 8:1 / /mnt/disk rw - ext4 /dev/x rw\n11 9 8:1 /srv /bind\\040alias rw - ext4 /dev/x rw\n";
        assert_eq!(
            checked(clean, Path::new("/mnt/disk/srv/plugin"), identity),
            Ok(())
        );
        let mut nested = clean.to_vec();
        nested
            .extend_from_slice(b"12 11 0:44 / /bind\\040alias/plugin/cache rw - tmpfs tmpfs rw\n");
        assert_eq!(
            checked(&nested, Path::new("/mnt/disk/srv/plugin"), identity),
            Err(ProjectError::MoveCrossMount)
        );
        let mut nested = clean.to_vec();
        nested.extend_from_slice(b"12 10 0:44 / /mnt/disk/srv/plugin/cache rw - tmpfs tmpfs rw\n");
        assert_eq!(
            checked(&nested, Path::new("/mnt/disk/srv/plugin"), identity),
            Err(ProjectError::MoveCrossMount)
        );
        let mut external = clean.to_vec();
        external.extend_from_slice(b"12 9 8:1 /srv/plugin/cache /another rw - ext4 /dev/x rw\n");
        assert_eq!(
            checked(&external, Path::new("/mnt/disk/srv/plugin"), identity),
            Err(ProjectError::MoveCrossMount)
        );
        assert!(checked(b"garbage", Path::new("/mnt/disk/srv/plugin"), identity).is_err());
    }
}
