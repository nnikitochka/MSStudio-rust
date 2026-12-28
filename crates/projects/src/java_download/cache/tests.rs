use super::*;

fn fixture(area: &tempfile::TempDir) -> Cache {
    Cache {
        base: Some(area.path().join("data")),
        platform: "linux-x86_64".into(),
    }
}

#[test]
fn cache_is_lazy_private_scoped_persistent_and_corruption_is_miss() {
    let area = tempfile::tempdir().unwrap();
    let cache = fixture(&area);
    let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
    assert!(cache.read(Key::Jdk, 100, now).is_none());
    assert!(!cache.base.as_ref().unwrap().exists());
    cache.write(Key::Jdk, b"official payload", 100, now);
    let reopened = fixture(&area);
    let value = reopened.read(Key::Jdk, 100, now + FRESH).unwrap();
    assert_eq!(value.payload, b"official payload");
    assert_eq!(value.age, FRESH);
    assert!(
        reopened
            .read(Key::Jdk, 100, now - Duration::from_secs(1))
            .is_none()
    );
    assert!(
        reopened
            .read(Key::Jdk, 100, now + MAX_STALE + Duration::from_secs(1))
            .is_none()
    );
    assert!(reopened.read(Key::Jdk, 2, now).is_none());
    assert!(reopened.read(Key::JreFeatures, 100, now).is_none());
    let other = Cache {
        base: cache.base.clone(),
        platform: "windows-x86_64".into(),
    };
    assert!(other.read(Key::Jdk, 100, now).is_none());

    let directory = cache.directory(false).unwrap().path().to_owned();
    let file = directory.join(Key::Jdk.filename().unwrap());
    let wrong_key = directory.join(Key::JreFeatures.filename().unwrap());
    fs::copy(&file, wrong_key).unwrap();
    assert!(reopened.read(Key::JreFeatures, 100, now).is_none());
    let mut data = fs::read(&file).unwrap();
    *data.last_mut().unwrap() ^= 1;
    fs::write(&file, data).unwrap();
    assert!(reopened.read(Key::Jdk, 100, now).is_none());
    cache.write(Key::Jdk, b"recovered", 100, now);
    assert_eq!(
        reopened.read(Key::Jdk, 100, now).unwrap().payload,
        b"recovered"
    );
}

#[test]
fn cache_caps_jre_versions_preserves_jdk_and_keeps_other_files() {
    let area = tempfile::tempdir().unwrap();
    let cache = fixture(&area);
    let now = SystemTime::now();
    cache.write(Key::Jdk, b"jdk", 20, now);
    cache.write(Key::JreFeatures, b"features", 20, now);
    let directory = cache.directory(false).unwrap().path().to_owned();
    fs::write(directory.join("unrelated.txt"), b"do not touch").unwrap();
    for feature in 8..=20 {
        cache.write(Key::Jre(feature), b"jre", 20, now);
    }
    assert_eq!(
        (1..=99)
            .filter(|&v| cache.read(Key::Jre(v), 20, now).is_some())
            .count(),
        MAX_JRE_ENTRIES
    );
    assert_eq!(cache.read(Key::Jre(20), 20, now).unwrap().payload, b"jre");
    assert_eq!(cache.read(Key::Jdk, 20, now).unwrap().payload, b"jdk");
    assert_eq!(
        fs::read(directory.join("unrelated.txt")).unwrap(),
        b"do not touch"
    );
}

#[cfg(unix)]
#[test]
fn cache_does_not_follow_links_in_app_owned_components_or_records() {
    let area = tempfile::tempdir().unwrap();
    let cache = fixture(&area);
    let now = SystemTime::now();
    let base = cache.base.as_ref().unwrap();
    fs::create_dir(base).unwrap();
    let foreign = area.path().join("foreign");
    fs::create_dir(&foreign).unwrap();
    std::os::unix::fs::symlink(&foreign, base.join("msstudio")).unwrap();
    cache.write(Key::Jdk, b"no", 100, now);
    assert!(fs::read_dir(&foreign).unwrap().next().is_none());
    fs::remove_file(base.join("msstudio")).unwrap();
    cache.write(Key::Jdk, b"ok", 100, now);
    let path = cache
        .directory(false)
        .unwrap()
        .path()
        .join(Key::Jdk.filename().unwrap());
    let foreign_file = foreign.join("file");
    fs::write(&foreign_file, b"untouched").unwrap();
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&foreign_file, &path).unwrap();
    assert!(cache.read(Key::Jdk, 100, now).is_none());
    cache.write(Key::Jdk, b"cannot replace", 100, now);
    assert_eq!(fs::read(foreign_file).unwrap(), b"untouched");
    assert!(fs::symlink_metadata(path).unwrap().file_type().is_symlink());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn cache_refuses_other_user_writable_dirs_and_hardlinked_records() {
    use std::os::unix::fs::PermissionsExt;
    let area = tempfile::tempdir().unwrap();
    let cache = fixture(&area);
    let now = SystemTime::now();
    cache.write(Key::Jdk, b"official", 100, now);
    let directory = cache.directory(false).unwrap().path().to_owned();
    let path = directory.join(Key::Jdk.filename().unwrap());
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(cache.read(Key::Jdk, 100, now).is_none());
    cache.write(Key::Jdk, b"reject", 100, now);
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(cache.read(Key::Jdk, 100, now).unwrap().payload, b"official");
    let outside = area.path().join("linked");
    fs::hard_link(&path, &outside).unwrap();
    assert!(cache.read(Key::Jdk, 100, now).is_none());
}
