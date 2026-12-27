use super::*;

fn absolute(name: &str) -> PathBuf {
    #[cfg(windows)]
    let root = "C:\\";
    #[cfg(not(windows))]
    let root = "/";
    PathBuf::from(root).join(name)
}

#[test]
fn explicit_unix_paths_take_precedence_without_system_access() {
    let config = absolute("isolated-config");
    assert_eq!(
        resolve_unix_directory(Some(config.clone()), Some("relative-home".into()), || {
            panic!("absolute XDG avoids system fallback")
        }),
        Some(config)
    );
    let home = absolute("isolated-home");
    let expected = home.join(".config");
    assert_eq!(
        resolve_unix_directory(Some("relative-override".into()), Some(home), || {
            Some(expected.clone())
        }),
        Some(expected)
    );
}

#[test]
fn broken_unix_paths_cannot_fall_back_to_real_home() {
    for (explicit, home) in [
        (None, Some("relative-home".into())),
        (None, Some(PathBuf::new())),
        (Some(PathBuf::new()), None),
        (Some("relative-override".into()), None),
        (
            Some("relative-override".into()),
            Some("relative-home".into()),
        ),
    ] {
        assert_eq!(
            resolve_unix_directory(explicit, home, || panic!("unsafe fallback")),
            None
        );
    }
    assert_eq!(
        resolve_unix_directory(None, None, || panic!("unsafe fallback")),
        None
    );
    assert_eq!(
        resolve_unix_directory(None, Some(absolute("home")), || Some("relative".into())),
        None
    );
}

#[test]
fn explicit_windows_storage_and_profile_paths_take_precedence() {
    for suffix in ["AppData/Roaming", "AppData/Local"] {
        let explicit = absolute("isolated-appdata");
        let profile = absolute("isolated-profile");
        assert_eq!(
            resolve_windows_directory(
                Some(explicit.clone()),
                Some(profile.clone()),
                suffix,
                || { panic!("absolute APPDATA avoids system fallback") }
            ),
            Some(explicit)
        );
        assert_eq!(
            resolve_windows_directory(
                Some("relative".into()),
                Some(profile.clone()),
                suffix,
                || { panic!("explicit USERPROFILE avoids system fallback") }
            ),
            Some(profile.join(suffix))
        );
        assert_eq!(
            resolve_windows_directory(None, Some(profile.clone()), suffix, || {
                panic!("explicit USERPROFILE avoids system fallback")
            }),
            Some(profile.join(suffix))
        );
    }
}

#[test]
fn windows_known_folder_fallback_is_not_used_for_broken_isolation() {
    for (explicit, profile) in [
        (None, Some(PathBuf::new())),
        (None, Some("relative-profile".into())),
        (Some(PathBuf::new()), None),
        (Some("relative-override".into()), None),
        (
            Some("relative-override".into()),
            Some("relative-profile".into()),
        ),
    ] {
        assert_eq!(
            resolve_windows_directory(explicit, profile, "AppData/Local", || panic!(
                "unsafe fallback"
            )),
            None
        );
    }
    assert_eq!(
        resolve_windows_directory(None, None, "AppData/Local", || Some(absolute("standard"))),
        Some(absolute("standard"))
    );
    assert_eq!(
        resolve_windows_directory(None, None, "AppData/Local", || Some("relative".into())),
        None
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn real_unix_paths_respect_isolated_environment() {
    use std::process::Command;

    const TEST_CASE: &str = "MSSTUDIO_USER_PATHS_TEST_CASE";
    let home = absolute("test-home");
    let pref = absolute("test-config");
    let data = absolute("test-data");
    let (home_pref, home_data) = if cfg!(target_os = "macos") {
        (
            home.join("Library/Preferences"),
            home.join("Library/Application Support"),
        )
    } else {
        (home.join(".config"), home.join(".local/share"))
    };
    if let Some(case) = env::var_os(TEST_CASE) {
        match case.to_str().unwrap() {
            "home" | "relative-xdg" => {
                assert_eq!(preference_dir(), Some(home_pref));
                assert_eq!(data_local_dir(), Some(home_data));
            }
            "override" => {
                assert_eq!(preference_dir(), Some(pref));
                assert_eq!(
                    data_local_dir(),
                    if cfg!(target_os = "macos") {
                        Some(home_data)
                    } else {
                        Some(data)
                    }
                );
            }
            "empty-home" | "relative-home" | "missing-home" => {
                assert_eq!(preference_dir(), None);
                assert_eq!(data_local_dir(), None);
            }
            "isolated-override" => {
                assert_eq!(preference_dir(), Some(pref));
                assert_eq!(
                    data_local_dir(),
                    if cfg!(target_os = "macos") {
                        None
                    } else {
                        Some(data)
                    }
                );
            }
            _ => panic!("unexpected case"),
        }
        return;
    }

    for case in [
        "home",
        "relative-xdg",
        "override",
        "empty-home",
        "relative-home",
        "missing-home",
        "isolated-override",
    ] {
        let mut command = Command::new(env::current_exe().unwrap());
        command.env_clear().env(TEST_CASE, case).args([
            "--exact",
            "user_paths::tests::real_unix_paths_respect_isolated_environment",
            "--nocapture",
        ]);
        match case {
            "home" => {
                command.env("HOME", &home);
            }
            "relative-xdg" => {
                command
                    .env("HOME", &home)
                    .env("XDG_CONFIG_HOME", "relative")
                    .env("XDG_DATA_HOME", "");
            }
            "override" => {
                command
                    .env("HOME", &home)
                    .env("XDG_CONFIG_HOME", &pref)
                    .env("XDG_DATA_HOME", &data);
            }
            "empty-home" => {
                command.env("HOME", "").env("XDG_DATA_HOME", "relative");
            }
            "relative-home" => {
                command
                    .env("HOME", "relative")
                    .env("XDG_CONFIG_HOME", "relative");
            }
            "missing-home" => {}
            "isolated-override" => {
                command
                    .env("HOME", "relative")
                    .env("XDG_CONFIG_HOME", &pref)
                    .env("XDG_DATA_HOME", &data);
            }
            _ => unreachable!(),
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        // Неправильный test-filter не должен маскироваться успешным пустым прогоном.
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{case}: {stdout} {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
