use std::{ffi::OsString, fs, io::Write, path::Path};

use super::*;

fn fixture_java(home: &Path, release: Option<&[u8]>) -> PathBuf {
    fs::create_dir_all(home.join("bin")).unwrap();
    let java = home.join("bin").join(java_name());
    // If run on Unix, the marker would make the safety regression visible.
    fs::write(&java, b"#!/bin/sh\ntouch \"$0.was-run\"\nexit 99\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&java, fs::Permissions::from_mode(0o700)).unwrap();
    }
    if let Some(fields) = release {
        fs::write(home.join("release"), fields).unwrap();
    }
    java.canonicalize().unwrap()
}

#[test]
fn discovery_orders_version_components_keeps_distinct_installs_and_excludes_server() {
    let area = tempfile::tempdir().unwrap();
    let server = area.path().join("server");
    let installs = area.path().join("installs");
    let untrusted = fixture_java(&server.join("jdk"), Some(b"JAVA_VERSION=\"99\""));
    let stable = fixture_java(
        &installs.join("a-stable"),
        Some(b"JAVA_FULL_VERSION=\"25.0.5.1+2-LTS\"\nJAVA_VERSION=\"25\"\nIMPLEMENTOR=\"Fixture Stable\"\nOS_ARCH=\"aarch64\""),
    );
    let early = fixture_java(
        &installs.join("b-ea"),
        Some(b"JAVA_VERSION=\"25.0.5.1-ea+14\""),
    );
    let old = fixture_java(
        &installs.join("c-previous"),
        Some(b"JAVA_VERSION=\"25.0.4\""),
    );
    let same_version = fixture_java(
        &installs.join("d-other-vendor"),
        Some(b"JAVA_VERSION=\"25.0.5.1+2-LTS\""),
    );
    let extra_depth = fixture_java(
        &installs.join("deeper/not-an-install-location"),
        Some(b"JAVA_VERSION=\"100\""),
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(installs.join("a-stable"), installs.join("alias")).unwrap();

    let results = discover(
        locations::Locations {
            exact: vec![stable.clone(), untrusted.clone(), PathBuf::from("relative")],
            installations: vec![installs],
            ..Default::default()
        },
        &server.canonicalize().unwrap(),
    );
    let actual: Vec<_> = results.iter().map(|candidate| &candidate.path).collect();
    assert_eq!(actual, [&stable, &same_version, &early, &old]);
    assert_eq!(results[0].label, "Fixture Stable 25.0.5.1+2-LTS");
    assert_eq!(
        results[0].release.as_ref().unwrap().architecture.as_deref(),
        Some("aarch64")
    );
    for path in [stable, early, old, same_version, extra_depth, untrusted] {
        assert!(
            !path
                .with_extension(if cfg!(windows) {
                    "exe.was-run"
                } else {
                    "was-run"
                })
                .exists()
        );
    }
}

#[test]
fn java8_without_release_uses_only_main_manifest_and_preserves_manual_unknown() {
    let area = tempfile::tempdir().unwrap();
    let server = area.path().join("server");
    fs::create_dir(&server).unwrap();
    let server = server.canonicalize().unwrap();
    let legacy_home = area.path().join("legacy-eight");
    let java = fixture_java(&legacy_home, None);
    fs::create_dir_all(legacy_home.join("jre/lib")).unwrap();
    let file = fs::File::create(legacy_home.join("jre/lib/rt.jar")).unwrap();
    let mut jar = zip::ZipWriter::new(file);
    jar.start_file(
        "META-INF/MANIFEST.MF",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    jar.write_all(b"Manifest-Version: 1.0\r\nImplementation-Version: 1.8.0_502\r\nImplementation-Vendor: Example\r\n  Legacy\r\n\r\nName: Sample.class\r\nImplementation-Version: 99\r\n").unwrap();
    jar.finish().unwrap();
    let candidate = validate_local_java(&legacy_home, &server).unwrap();
    assert_eq!(candidate.path, java);
    assert_eq!(candidate.label, "Example Legacy 1.8.0_502");
    assert!(candidate.release.unwrap().architecture.is_none());

    let unknown = area.path().join("unknown");
    let manual = fixture_java(&unknown, Some(b"JAVA_VERSION=not-a-version"));
    let result = validate_local_java(&unknown, &server).unwrap();
    assert_eq!(result.path, manual);
    assert_eq!(result.label, "unknown (?)");
    assert!(result.release.is_none());
}

#[test]
fn bundle_home_shape_and_unconfirmed_path_shim_are_distinct() {
    let area = tempfile::tempdir().unwrap();
    let server = area.path().join("server");
    fs::create_dir(&server).unwrap();
    let server = server.canonicalize().unwrap();
    let bundle = area.path().join("vendor-openjdk.jdk");
    let known = fixture_java(
        &bundle.join("Contents/Home"),
        Some(b"JAVA_VERSION=21\nIMPLEMENTOR=Vendor"),
    );
    assert_eq!(resolve_java_home(&bundle, &server, true), Ok(known));
    assert_eq!(
        resolve_java_home(&bundle, &server, false),
        Err(RunSettingsError::Java)
    );

    let shim = fixture_java(&area.path().join("shim"), None);
    let list = discover(
        locations::Locations {
            exact: vec![shim.clone()],
            ..Default::default()
        },
        &server,
    );
    assert!(list.is_empty());
    assert_eq!(validate_local_java(&shim, &server).unwrap().path, shim);
}

#[test]
fn release_size_and_indirection_are_rejected_without_affecting_explicit_path() {
    let area = tempfile::tempdir().unwrap();
    let server = area.path().join("server");
    fs::create_dir(&server).unwrap();
    let server = server.canonicalize().unwrap();
    let home = area.path().join("bad-metadata");
    let java = fixture_java(&home, Some(b"JAVA_VERSION=21"));
    let release = home.join("release");
    let mut large = b"JAVA_VERSION=21\n".to_vec();
    large.resize(17 * 1024, b'x');
    fs::write(&release, large).unwrap();
    assert!(
        validate_local_java(&java, &server)
            .unwrap()
            .release
            .is_none()
    );

    #[cfg(unix)]
    {
        fs::remove_file(&release).unwrap();
        let other = area.path().join("outside");
        fs::write(&other, b"JAVA_VERSION=21").unwrap();
        std::os::unix::fs::symlink(other, &release).unwrap();
        assert!(
            validate_local_java(&java, &server)
                .unwrap()
                .release
                .is_none()
        );
    }
}

#[test]
fn explicit_manager_locations_override_default_and_relative_paths_are_ignored() {
    let area = tempfile::tempdir().unwrap();
    let home = area.path().join("home");
    let private = area.path().join("custom-sdkman");
    let paths = locations::from_env(Some(home.clone()), |name| match name {
        "PATH" => Some(
            std::env::join_paths([area.path().join("bin"), PathBuf::from("relative")]).unwrap(),
        ),
        "JAVA_HOME" => Some(OsString::from("not-absolute")),
        "SDKMAN_CANDIDATES_DIR" => Some(private.clone().into_os_string()),
        "SDKMAN_DIR" => Some(area.path().join("suppressed").into_os_string()),
        "GRADLE_USER_HOME" => Some(area.path().join("gradle-custom").into_os_string()),
        "ASDF_DATA_DIR" => Some(OsString::from("relative-asdf")),
        _ => None,
    });
    assert_eq!(paths.exact, [area.path().join("bin").join(java_name())]);
    assert!(paths.installations.contains(&private.join("java")));
    assert!(
        !paths
            .installations
            .contains(&home.join(".sdkman/candidates/java"))
    );
    assert!(
        paths
            .installations
            .contains(&area.path().join("gradle-custom/jdks"))
    );
    for dir in [".jdks", ".asdf/installs/java", ".jabba/jdk"] {
        assert!(paths.installations.contains(&home.join(dir)), "{dir}");
    }
}

// Ручной замер production discovery на настоящей локальной установке.
// Отдельный ignored entry point, без запуска найденных бинарников.
#[test]
#[ignore = "локальный ручной замер Java discovery"]
fn measure_passive_discovery() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let mut elapsed = Vec::new();
    for iteration in 0..25 {
        let start = std::time::Instant::now();
        let rows = discover_java(&root);
        let took = start.elapsed();
        if iteration == 0 {
            eprintln!("first {took:?}: {}", rows.len());
            for row in &rows {
                eprintln!("{} — {:?}", row.label, row.path);
            }
        }
        std::hint::black_box(rows);
        elapsed.push(took);
    }
    elapsed.sort_unstable();
    eprintln!(
        "n={}, min={:?}, median={:?}, p95={:?}, max={:?}",
        elapsed.len(),
        elapsed[0],
        elapsed[12],
        elapsed[23],
        elapsed[24]
    );
}
