use super::*;

#[test]
fn java_runtime_keeps_legacy_encoding_and_stores_alias_as_a_distinct_choice() {
    let path = PathBuf::from("chosen-java");
    for (json, runtime) in [
        (serde_json::json!("path"), JavaRuntime::Path),
        (
            serde_json::json!({"local": "chosen-java"}),
            JavaRuntime::Local(path.clone()),
        ),
        (
            serde_json::json!({"alias": "chosen-java"}),
            JavaRuntime::Alias(path),
        ),
    ] {
        assert_eq!(serde_json::to_value(&runtime).unwrap(), json);
        assert_eq!(
            serde_json::from_value::<JavaRuntime>(json).unwrap(),
            runtime
        );
    }
}

#[cfg(unix)]
#[test]
fn saved_java_alias_follows_a_valid_retarget_but_never_falls_back() {
    use crate::projects::{ProjectError, resolve_alias_java, tests::TestArea};
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    let area = TestArea::new();
    let root = area.dir("server").canonicalize().unwrap();
    let jdk = area.dir("jdks").canonicalize().unwrap();
    let install = |home: &Path, version: u8| {
        fs::create_dir_all(home.join("bin")).unwrap();
        fs::create_dir_all(home.join("lib")).unwrap();
        fs::write(home.join("lib/modules"), b"synthetic JVM modules").unwrap();
        fs::write(
            home.join("release"),
            format!("JAVA_VERSION=\"{version}\"\nIMPLEMENTOR=\"Fixture\"\n"),
        )
        .unwrap();
        let executable = home.join("bin/java");
        fs::write(&executable, b"synthetic executable; not run").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        executable
    };
    let old = install(&jdk.join("jdk17"), 17);
    let new = install(&jdk.join("jdk25"), 25);
    let _inside_server = install(&root.join("bundled-jdk"), 21);
    let alias = jdk.join("current");
    let selection = alias.join("bin/java");
    symlink("jdk17", &alias).unwrap();
    assert_eq!(resolve_alias_java(&selection, &root), Ok(old.clone()));
    assert_eq!(resolve_alias_java(&old, &root), Err(RunSettingsError::Java));

    let repo = area.repo();
    let project = repo.create("Aliases").unwrap();
    let project = repo.add_root(&project.id(), "Game", &root).unwrap();
    let binding = project.roots()[0].binding();
    let settings = ServerRunSettings {
        java: JavaRuntime::Alias(selection.clone()),
        ..Default::default()
    };
    repo.save_run_settings(project.id(), &binding, None, settings.clone())
        .unwrap();

    let local_using_unresolved_link = ServerRunSettings {
        java: JavaRuntime::Local(selection.clone()),
        ..settings.clone()
    };
    assert_eq!(
        repo.save_run_settings(
            project.id(),
            &binding,
            Some(&settings),
            local_using_unresolved_link,
        ),
        Err(ProjectError::InvalidRunSettings)
    );

    fs::remove_file(&alias).unwrap();
    symlink("jdk25", &alias).unwrap();
    assert_eq!(resolve_alias_java(&selection, &root), Ok(new));
    assert_eq!(
        repo.load_run_settings(project.id(), &binding).unwrap(),
        Some(settings.clone())
    );
    repo.save_run_settings(project.id(), &binding, Some(&settings), settings.clone())
        .unwrap();

    for target in [Some(root.join("bundled-jdk")), None] {
        fs::remove_file(&alias).unwrap();
        if let Some(target) = target {
            symlink(target, &alias).unwrap();
        }
        assert_eq!(
            resolve_alias_java(&selection, &root),
            Err(RunSettingsError::Java)
        );
        assert_eq!(
            repo.save_run_settings(project.id(), &binding, Some(&settings), settings.clone()),
            Err(ProjectError::InvalidRunSettings)
        );
        assert_eq!(
            repo.load_run_settings(project.id(), &binding).unwrap(),
            Some(settings.clone())
        );
    }
}
