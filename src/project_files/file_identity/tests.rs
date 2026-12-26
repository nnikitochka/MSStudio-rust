use super::*;
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

struct Area(PathBuf);

impl Area {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "msstudio-file-identity-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Area {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn same_open_file_after_rename_and_distinct_copies_with_same_bytes() {
    let area = Area::new();
    let original = area.0.join("original.yml");
    let renamed = area.0.join("renamed.yml");
    let copied = area.0.join("copied.yml");
    let bytes = b"key: value\n";
    fs::write(&original, bytes).unwrap();

    let opened = File::open(&original).unwrap();
    let identity = FileIdentity::from_file(&opened).unwrap();
    fs::rename(&original, &renamed).unwrap();
    assert_eq!(FileIdentity::from_file(&opened).unwrap(), identity);
    assert_eq!(
        FileIdentity::from_file(&File::open(&renamed).unwrap()).unwrap(),
        identity
    );

    fs::copy(&renamed, &copied).unwrap();
    fs::write(&original, bytes).unwrap();
    for path in [&copied, &original] {
        assert_eq!(fs::read(path).unwrap(), bytes);
        assert_ne!(
            FileIdentity::from_file(&File::open(path).unwrap()).unwrap(),
            identity
        );
    }
    assert_eq!(FileIdentity::from_file(&opened).unwrap(), identity);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn unix_metadata_and_stat_match_existing_handle() {
    let area = Area::new();
    let path = area.0.join("file");
    fs::write(&path, b"text").unwrap();
    let file = File::open(path).unwrap();
    let expected = FileIdentity::from_file(&file).unwrap();
    assert_eq!(
        FileIdentity::from_stat(&rustix::fs::fstat(&file).unwrap()),
        expected
    );
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{AtFlags, StatxFlags};
        let statx = rustix::fs::statx(
            &file,
            "",
            AtFlags::EMPTY_PATH,
            StatxFlags::BASIC_STATS | StatxFlags::MNT_ID,
        )
        .unwrap();
        assert_eq!(FileIdentity::from_fd(&file).unwrap(), expected);
        assert_eq!(
            FileIdentity::from_linux_parts(
                (statx.stx_dev_major, statx.stx_dev_minor),
                statx.stx_ino
            ),
            expected
        );
    }
}

#[test]
fn windows_volume_and_high_file_id_bits_are_not_truncated() {
    let a = [1u8; 16];
    let mut b = a;
    b[15] = 2;
    assert_ne!(
        FileIdentity::from_windows_id(1, a),
        FileIdentity::from_windows_id(1, b)
    );
    assert_ne!(
        FileIdentity::from_windows_id(1, a),
        FileIdentity::from_windows_id(1u64 << 32 | 1, a)
    );
}
