use super::*;

fn current_file() -> PathBuf {
    std::env::current_exe().unwrap().canonicalize().unwrap()
}

#[test]
fn targets_dispatch_once_with_exact_checked_path_and_report_request_only() {
    let path = current_file();
    for (target, outcome) in [
        (
            ExternalOpenTarget::AssociatedApplication,
            ExternalOpenOutcome::RequestDispatched,
        ),
        (
            ExternalOpenTarget::FileManager,
            ExternalOpenOutcome::RevealRequested,
        ),
    ] {
        let checks = std::cell::Cell::new(0);
        let result = dispatch(
            &|| {
                checks.set(checks.get() + 1);
                Ok(path.clone())
            },
            target,
            |actual_path, actual_target| {
                assert_eq!(actual_path.as_os_str(), path.as_os_str());
                assert_eq!(actual_target, target);
                Ok(())
            },
        );
        assert_eq!(checks.get(), 1);
        assert_eq!(result, Ok(outcome));
    }
}

#[test]
fn resolver_failure_and_invalid_file_paths_never_reach_the_launcher() {
    let target = ExternalOpenTarget::FileManager;
    assert_eq!(
        dispatch(
            &|| Err(ExternalOpenError::FileUnavailable),
            target,
            |_, _| panic!("unavailable file"),
        ),
        Err(ExternalOpenError::FileUnavailable),
    );
    for path in [
        PathBuf::from("https://example.invalid/file.yml"),
        PathBuf::from("relative.yml"),
        PathBuf::from("file:///example.yml"),
    ] {
        assert_eq!(
            dispatch(&|| Ok(path.clone()), target, |_, _| panic!(
                "unsupported path"
            ),),
            Err(ExternalOpenError::PathUnsupported)
        );
    }

    let path = current_file().parent().unwrap().to_path_buf();
    assert_eq!(
        dispatch(&|| Ok(path.clone()), target, |_, _| panic!("directory"),),
        Err(ExternalOpenError::FileUnavailable),
    );
}

#[cfg(unix)]
#[test]
fn changed_symlink_target_is_not_canonicalized_into_another_file() {
    use std::{os::unix::fs::symlink, time::SystemTime};

    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("msstudio-open-test-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let root = dir.canonicalize().unwrap();
    let actual = root.join("actual.yml");
    let link = root.join("selected.yml");
    fs::write(&actual, "fixture").unwrap();
    symlink(&actual, &link).unwrap();
    let result = dispatch(
        &|| Ok(link.clone()),
        ExternalOpenTarget::FileManager,
        |_, _| panic!("redirected file"),
    );
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(result, Err(ExternalOpenError::FileUnavailable));
}

#[test]
fn a_dispatch_failure_is_not_a_success_or_a_retry() {
    let path = current_file();
    for target in [
        ExternalOpenTarget::AssociatedApplication,
        ExternalOpenTarget::FileManager,
    ] {
        let checks = std::cell::Cell::new(0);
        let result = dispatch(
            &|| {
                checks.set(checks.get() + 1);
                Ok(path.clone())
            },
            target,
            |_, _| Err(ExternalOpenError::HandlerFailed),
        );
        assert_eq!(checks.get(), 1);
        assert_eq!(result, Err(ExternalOpenError::HandlerFailed));
    }
}

#[test]
fn errors_are_mapped_without_assuming_the_target_was_opened() {
    let missing_spawn = opener::OpenError::Spawn {
        cmds: "missing handler".into(),
        source: io::ErrorKind::NotFound.into(),
    };
    assert_eq!(
        map_error(missing_spawn),
        ExternalOpenError::HandlerUnavailable
    );
    for kind in [
        io::ErrorKind::NotFound,
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::TimedOut,
    ] {
        assert_eq!(
            map_error(opener::OpenError::Io(kind.into())),
            ExternalOpenError::HandlerFailed
        );
    }
    assert_eq!(
        map_error(opener::OpenError::Io(io::ErrorKind::Unsupported.into())),
        ExternalOpenError::HandlerUnavailable
    );
}

#[cfg(target_os = "linux")]
#[test]
fn xdg_path_guard_applies_only_to_the_file_or_fallback_parent() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    for unsafe_name in ["newline\n", r"back\slash"] {
        let path = Path::new("/server").join(unsafe_name);
        assert_eq!(
            check_xdg_path(&path, ExternalOpenTarget::AssociatedApplication, None),
            Err(ExternalOpenError::PathUnsupported)
        );
        assert_eq!(
            check_xdg_path(&path, ExternalOpenTarget::FileManager, None),
            Ok(())
        );
        let nested = path.join("file.yml");
        assert_eq!(
            check_xdg_path(&nested, ExternalOpenTarget::FileManager, None),
            Err(ExternalOpenError::PathUnsupported)
        );
    }
    let raw = Path::new("/server").join(OsStr::from_bytes(b"\xff config %.yml"));
    for target in [
        ExternalOpenTarget::AssociatedApplication,
        ExternalOpenTarget::FileManager,
    ] {
        assert_eq!(check_xdg_path(&raw, target, None), Ok(()));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn glob_alias_is_rejected_only_for_xdg_target_with_browser_template() {
    use std::ffi::OsStr;

    for name in ["a[1].yml", "a?.yml", "a*.yml"] {
        let path = Path::new("/server").join(name);
        let template = Some(OsStr::new("browser %s"));
        assert_eq!(
            check_xdg_path(&path, ExternalOpenTarget::AssociatedApplication, template),
            Err(ExternalOpenError::PathUnsupported)
        );
        assert_eq!(
            check_xdg_path(&path, ExternalOpenTarget::AssociatedApplication, None),
            Ok(())
        );
        assert_eq!(
            check_xdg_path(
                &path,
                ExternalOpenTarget::AssociatedApplication,
                Some(OsStr::new("browser"))
            ),
            Ok(())
        );
        assert_eq!(
            check_xdg_path(&path, ExternalOpenTarget::FileManager, template),
            Ok(())
        );
        assert_eq!(
            check_xdg_path(
                &path.join("file.yml"),
                ExternalOpenTarget::FileManager,
                template
            ),
            Err(ExternalOpenError::PathUnsupported)
        );
    }
    assert_eq!(
        check_xdg_path(
            Path::new("/server/config with spaces.yml"),
            ExternalOpenTarget::AssociatedApplication,
            Some(OsStr::new("browser %s"))
        ),
        Ok(())
    );
}

#[cfg(windows)]
#[test]
fn windows_associated_keeps_verbatim_and_reveal_uses_exact_dos_path() {
    let path = current_file();
    assert_eq!(
        windows::prepare_path(&path, ExternalOpenTarget::AssociatedApplication),
        Ok(path.clone())
    );
    let reveal = windows::prepare_path(&path, ExternalOpenTarget::FileManager).unwrap();
    assert!(!reveal.as_os_str().to_string_lossy().starts_with(r"\\?\"));
    assert_eq!(reveal.canonicalize().unwrap(), path);
}

#[cfg(windows)]
#[test]
fn windows_unsupported_forms_and_reveal_length_do_not_normalize_to_another_file() {
    let long = PathBuf::from(format!(r"\\?\C:\{}\file.yml", "long\\".repeat(60)));
    assert_eq!(
        windows::prepare_path(&long, ExternalOpenTarget::AssociatedApplication),
        Ok(long.clone())
    );
    assert_eq!(
        windows::prepare_path(&long, ExternalOpenTarget::FileManager),
        Err(ExternalOpenError::PathUnsupported)
    );
    for path in [
        Path::new(r"\\?\UNC\server\share\file.yml"),
        Path::new(r"\\.\COM1"),
        Path::new(r"C:\file.yml"),
    ] {
        for target in [
            ExternalOpenTarget::AssociatedApplication,
            ExternalOpenTarget::FileManager,
        ] {
            assert_eq!(
                windows::prepare_path(path, target),
                Err(ExternalOpenError::PathUnsupported)
            );
        }
    }
}
