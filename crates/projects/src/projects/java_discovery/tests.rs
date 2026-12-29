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
        fs::create_dir_all(home.join("lib")).unwrap();
        fs::write(home.join("lib/modules"), b"synthetic runtime marker").unwrap();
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
    let actual_concrete: Vec<_> = results
        .iter()
        .filter(|row| !row.alias)
        .map(|row| &row.path)
        .collect();
    assert_eq!(actual_concrete, [&early, &stable, &same_version, &old]);
    #[cfg(unix)]
    assert!(
        results
            .iter()
            .any(|row| row.alias && row.path.ends_with("alias/bin/java"))
    );
    assert_eq!(results[1].label, "Java 25.0.5+2 - aarch64");
    assert_eq!(
        results[1].release.as_ref().unwrap().version,
        "25.0.5.1+2-LTS"
    );
    assert_eq!(
        results[1].release.as_ref().unwrap().vendor.as_deref(),
        Some("Fixture Stable")
    );
    assert_eq!(
        results[1].release.as_ref().unwrap().architecture.as_deref(),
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
    assert_eq!(candidate.label, "Java 1.8.0_502");
    assert!(candidate.release.unwrap().architecture.is_none());
    fs::create_dir(legacy_home.join("jre/lib/amd64")).unwrap();
    assert_eq!(
        validate_local_java(&legacy_home, &server)
            .unwrap()
            .release
            .unwrap()
            .architecture
            .as_deref(),
        Some("x86_64")
    );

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
    let paths = locations::from_env(
        Some(home.clone()),
        |name| match name {
            "PATH" => Some(
                std::env::join_paths([area.path().join("bin"), PathBuf::from("relative")]).unwrap(),
            ),
            "JAVA_HOME" => Some(OsString::from("not-absolute")),
            "SDKMAN_CANDIDATES_DIR" => Some(private.clone().into_os_string()),
            "SDKMAN_DIR" => Some(area.path().join("suppressed").into_os_string()),
            "GRADLE_USER_HOME" => Some(area.path().join("gradle-custom").into_os_string()),
            "ASDF_DATA_DIR" => Some(OsString::from("relative-asdf")),
            _ => None,
        },
        |path| path == private || path == area.path().join("gradle-custom/jdks"),
    );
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

#[test]
fn missing_sdk_manager_overrides_fall_back_to_confirmed_installations() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path().join("server");
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let home = area.path().join("home");
    let first = fixture_java(
        &home.join(".sdkman/candidates/java/temurin"),
        Some(b"JAVA_VERSION=21\nIMPLEMENTOR=Eclipse"),
    );
    let second = fixture_java(
        &home.join(".asdf/installs/java/zulu"),
        Some(b"JAVA_VERSION=17\nIMPLEMENTOR=Azul"),
    );
    let third = fixture_java(
        &home.join(if cfg!(windows) {
            "AppData/Local/mise/installs/java/corretto"
        } else {
            ".local/share/mise/installs/java/corretto"
        }),
        Some(b"JAVA_VERSION=23\nIMPLEMENTOR=Amazon"),
    );
    let locations = locations::from_env(
        Some(home),
        |key| match key {
            "SDKMAN_CANDIDATES_DIR"
            | "SDKMAN_DIR"
            | "ASDF_DATA_DIR"
            | "MISE_DATA_DIR"
            | "XDG_DATA_HOME"
            | "LOCALAPPDATA" => Some(area.path().join("missing").into_os_string()),
            _ => None,
        },
        |path| checked_directory(path, &root).is_some(),
    );
    let results = discover(locations, &root);
    for path in [first, second, third] {
        assert!(results.iter().any(|row| row.path == path), "{path:?}");
    }
}

#[test]
fn passive_description_matches_distributions_builds_and_architecture_in_idea() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path().join("server");
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let fixtures: &[(&str, &[u8], &str)] = &[
        ("short8", b"JAVA_VERSION=8u402", "Java 1.8"),
        ("graal", b"JAVA_FULL_VERSION=22.0.1-ea+40\nIMPLEMENTOR=GraalVM Community\nOS_ARCH=arm64\nGRAALVM_VERSION=25.3.4.1", "GraalVM CE 22.0.1-ea+40 - VM 25.3.4.1 - aarch64"),
        ("temurin", b"JAVA_FULL_VERSION=22.0.1+2\nJAVA_VERSION=22\nIMPLEMENTOR=Eclipse Adoptium", "Eclipse Temurin 22.0.1+2"),
        ("corretto", b"JAVA_VERSION=1.8.0_502-b02\nIMPLEMENTOR=Amazon.com Inc.", "Amazon Corretto 1.8.0_502-b2"),
        ("semeru", b"JAVA_VERSION=21.0.1-LTS\nIMPLEMENTOR=International Business Machines", "IBM Semeru 21.0.1"),
        ("adopt9", b"JAVA_VERSION=11.0.2\nIMPLEMENTOR_VERSION=AdoptOpenJDK\nJVM_VARIANT=OpenJ9", "AdoptOpenJDK (OpenJ9) 11.0.2"),
        ("zulu", b"JAVA_VERSION=17.0.1\nIMPLEMENTOR_VERSION=Zulu Build\nIMPLEMENTOR=Unknown", "Azul Zulu 17.0.1"),
        ("jbr", b"JAVA_VERSION=24\nIMPLEMENTOR_VERSION=JBR-24", "JetBrains Runtime 24"),
    ];
    for (name, data, expected) in fixtures {
        let launcher = fixture_java(&area.path().join(name), Some(data));
        let candidate = validate_local_java(&launcher, &root).unwrap();
        assert_eq!(&candidate.label, expected, "{name}");
    }
}

#[test]
fn automatic_discovery_requires_runtime_shape_but_manual_and_jlink_remain_valid() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path().join("server");
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let installs = area.path().join("installs");
    let wrapper = fixture_java(&installs.join("wrapper"), Some(b"JAVA_VERSION=99"));
    fs::remove_file(installs.join("wrapper/lib/modules")).unwrap();
    let jlink = fixture_java(&installs.join("jlink"), Some(b"JAVA_VERSION=25"));
    let exploded = fixture_java(&installs.join("exploded"), Some(b"JAVA_VERSION=17"));
    fs::remove_file(installs.join("exploded/lib/modules")).unwrap();
    fs::create_dir_all(installs.join("exploded/modules/java.base")).unwrap();
    let ibm = fixture_java(
        &installs.join("ibm"),
        Some(b"JAVA_VERSION=1.8.0_502\nIMPLEMENTOR=IBM"),
    );
    fs::remove_file(installs.join("ibm/lib/modules")).unwrap();
    fs::create_dir_all(installs.join("ibm/jre/lib")).unwrap();
    fs::write(installs.join("ibm/jre/lib/vm.jar"), b"fixture").unwrap();
    let results = discover(
        locations::Locations {
            installations: vec![installs],
            ..Default::default()
        },
        &root,
    );
    assert_eq!(
        results.iter().map(|row| &row.path).collect::<Vec<_>>(),
        [&jlink, &exploded, &ibm]
    );
    assert_eq!(validate_local_java(&wrapper, &root).unwrap().path, wrapper);
}

#[cfg(not(windows))]
#[test]
fn brew_formula_names_and_zulu_release_home_match_macos_layout() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path().join("server");
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let brew = area.path().join("opt");
    let actual = fixture_java(
        &brew.join("custom-vendor/libexec/custom.jdk/Contents/Home"),
        Some(b"JAVA_VERSION=25"),
    );
    let mut scan = Scan {
        root: &root,
        found: Vec::new(),
        seen: HashSet::new(),
        entries: MAX_ENTRIES,
        legacy_budget: MAX_LEGACY_READ,
        mac_bundles: true,
    };
    scan.brew(&brew);
    assert_eq!(scan.found[0].path, actual);
    let layout = area.path().join("sdkman-zulu");
    let alias = fixture_java(&layout, Some(b"JAVA_VERSION=24"));
    let real = area.path().join("zulu.jdk/Contents/Home");
    let launcher = fixture_java(&real, Some(b"JAVA_VERSION=21\nIMPLEMENTOR=Azul"));
    fs::remove_file(layout.join("release")).unwrap();
    std::os::unix::fs::symlink(real.join("release"), layout.join("release")).unwrap();
    assert_eq!(mac_release_home(&alias, &root), Some(launcher));
}

#[cfg(unix)]
#[test]
fn installation_aliases_keep_lexical_identity_and_validate_retargeting() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path().join("server");
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let installs = area.path().join("jdks");
    let first = fixture_java(&installs.join("a"), Some(b"JAVA_VERSION=17"));
    let second = fixture_java(&installs.join("b"), Some(b"JAVA_VERSION=21"));
    let alias = installs.join("current");
    let lexical = alias.join("bin/java");
    std::os::unix::fs::symlink(installs.join("a"), &alias).unwrap();
    let list = || {
        discover(
            locations::Locations {
                installations: vec![installs.clone()],
                ..Default::default()
            },
            &root,
        )
    };
    let list_first = list();
    assert!(list_first.iter().any(|row| row.path == first && !row.alias));
    assert!(
        list_first
            .iter()
            .any(|row| row.path == lexical && row.alias && row.label == "Java 17")
    );
    assert_eq!(resolve_alias_java(&lexical, &root), Ok(first.clone()));
    let path_only = discover(
        locations::Locations {
            exact: vec![lexical.clone()],
            ..Default::default()
        },
        &root,
    );
    assert!(path_only.iter().any(|row| row.path == lexical && row.alias));
    fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(installs.join("b"), &alias).unwrap();
    assert_eq!(resolve_alias_java(&lexical, &root), Ok(second));
    let remembered = validate_alias_java(&lexical, &root).unwrap();
    assert!(remembered.alias);
    assert_eq!(remembered.path, lexical);
    assert_eq!(remembered.label, "Java 21");
    assert_eq!(validate_local_java(&first, &root).unwrap().path, first);
    assert!(
        list()
            .iter()
            .any(|row| row.path == lexical && row.alias && row.label == "Java 21")
    );
    fs::remove_file(&alias).unwrap();
    assert_eq!(
        resolve_alias_java(&lexical, &root),
        Err(RunSettingsError::Java)
    );
    fixture_java(&root.join("untrusted"), Some(b"JAVA_VERSION=99"));
    std::os::unix::fs::symlink(root.join("untrusted"), &alias).unwrap();
    assert_eq!(
        resolve_alias_java(&lexical, &root),
        Err(RunSettingsError::Java)
    );
    assert!(!list().iter().any(|row| row.path == lexical));
    assert_eq!(
        resolve_alias_java(&first, &root),
        Err(RunSettingsError::Java)
    );
}
