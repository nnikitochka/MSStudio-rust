use super::*;
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

struct Area(PathBuf);

impl Area {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "msstudio-nerd-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Area {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn discovery_candidates_are_deterministic_and_bounded() {
    let names = (0..100)
        .rev()
        .map(|i| format!("Example{i:03} Nerd Font Mono"))
        .chain(["Other Font".into(), PREFERRED_FAMILIES[0].into()])
        .collect::<Vec<_>>();
    let candidates = additional_families(names.iter().map(String::as_str));
    assert_eq!(candidates.len(), MAX_ADDITIONAL_FAMILIES);
    assert_eq!(candidates[0], "Example000 Nerd Font Mono");
    assert_eq!(candidates[31], "Example031 Nerd Font Mono");
}

#[test]
fn final_read_rejects_bad_names_oversized_and_invalid_fonts() {
    let area = Area::new();
    let path = area.0.join("font.ttf");
    fs::write(&path, [0, 1, 0, 0]).unwrap();
    let bytes = read_font(&path).unwrap();
    assert!(!usable_font(&bytes));
    assert!(!usable_font(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/assets/fonts/JetBrainsMonoNL-Regular.ttf"
    ))));
    assert!(read_font(Path::new("font.ttf")).is_none());
    assert!(read_font(&area.0).is_none());
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(LIMIT + 1)
        .unwrap();
    assert!(read_font(&path).is_none());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn final_read_does_not_follow_links_or_block_on_fifo() {
    use std::{
        ffi::CString,
        os::unix::{ffi::OsStrExt, fs::symlink},
    };

    let area = Area::new();
    let target = area.0.join("real.ttf");
    fs::write(&target, [0, 1, 0, 0]).unwrap();
    let link = area.0.join("link.ttf");
    symlink(&target, &link).unwrap();
    assert!(read_font(&target).is_some());
    assert!(read_font(&link).is_none());
    let fifo = area.0.join("fifo.ttf");
    let path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
    // SAFETY: NUL-terminated path points into isolated test directory.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    assert!(read_font(&fifo).is_none());
}
