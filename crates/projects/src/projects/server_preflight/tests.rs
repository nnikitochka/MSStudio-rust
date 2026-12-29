use std::cell::Cell;

use super::*;

#[test]
fn port_gate_never_calls_world_before_resolving_current_evidence() {
    let calls = Cell::new(0);
    let lock = || {
        calls.set(calls.get() + 1);
        Check::Conflict("world")
    };
    assert_eq!(
        ordered_checks(Check::Conflict(101), Some(&101), lock, Some(&"world")),
        (Check::Conflict(101), Check::Skipped)
    );
    assert_eq!(
        ordered_checks(Check::Possible(102), Some(&101), lock, None),
        (Check::Possible(102), Check::Skipped)
    );
    assert_eq!(calls.get(), 0);
    assert_eq!(
        ordered_checks(Check::Possible(101), Some(&101), lock, None),
        (Check::Accepted(101), Check::Conflict("world"))
    );
    assert_eq!(
        ordered_checks(Check::<u16>::NotObserved, None, lock, None),
        (Check::NotObserved, Check::Conflict("world"))
    );
    assert_eq!(calls.get(), 2);
}

#[test]
fn accepting_a_world_warning_preserves_only_a_freshly_accepted_port() {
    let tcp = TcpConflict {
        port: 25565,
        address: None,
        owner: None,
        evidence_inode: 42,
    };
    let dir = tempfile::tempdir().unwrap();
    let file = std::fs::File::create(dir.path().join("fixture")).unwrap();
    let world = WorldConflict {
        path: "world".into(),
        owner: None,
        evidence_file: FileIdentity::from_file(&file).unwrap(),
    };
    let first = ServerPreflight {
        tcp: Check::Possible(tcp.clone()),
        world: Check::Skipped,
        ..Default::default()
    };
    let approval = first.accept_current_warning().unwrap();
    assert_eq!(approval.tcp.as_ref(), Some(&tcp));
    assert!(approval.world.is_none());
    let (tcp_result, world_result) = ordered_checks(
        Check::Possible(tcp.clone()),
        approval.tcp.as_ref(),
        || Check::Possible(world.clone()),
        approval.world.as_ref(),
    );
    let second = ServerPreflight {
        tcp: tcp_result,
        world: world_result,
        ..Default::default()
    };
    assert_eq!(second.acknowledged(), approval);
    let approval = second.accept_current_warning().unwrap();
    assert_eq!(approval.tcp.as_ref(), Some(&tcp));
    assert_eq!(approval.world.as_ref(), Some(&world));
    let (tcp_result, world_result) = ordered_checks(
        Check::Possible(tcp.clone()),
        approval.tcp.as_ref(),
        || Check::Possible(world.clone()),
        approval.world.as_ref(),
    );
    let ready = ServerPreflight {
        tcp: tcp_result,
        world: world_result,
        ..Default::default()
    };
    assert!(!ready.needs_input());
    let changed = ServerPreflight {
        tcp: Check::Conflict(tcp),
        world: Check::Skipped,
        ..Default::default()
    };
    assert_eq!(changed.acknowledged(), LaunchWarning::default());
    assert!(changed.accept_current_warning().is_none());
}

fn report(kind: GraphIssueKind, signature: u8, complete: bool) -> PluginIssueReport {
    use crate::plugin_graph::{GraphSignature, LaunchIssue};
    PluginIssueReport {
        signature: GraphSignature([signature; 32]),
        complete,
        runtime_known: true,
        issues: vec![LaunchIssue {
            kind,
            source: "Example".into(),
            target: "Provider".into(),
            source_jar: None,
            target_jar: None,
            phase: None,
            declarations: Vec::new(),
        }],
    }
}

#[test]
fn plugin_stage_does_not_read_manifests_before_both_other_checks() {
    let called = Cell::new(0);
    let probe = || {
        called.set(called.get() + 1);
        Check::Possible("plugins")
    };
    assert_eq!(
        ordered_plugin_check(&Check::Possible(123), &Check::<i32>::Skipped, None, probe),
        Check::Skipped
    );
    assert_eq!(
        ordered_plugin_check(&Check::Accepted(123), &Check::Conflict(321), None, probe),
        Check::Skipped
    );
    assert_eq!(called.get(), 0);
    assert_eq!(
        ordered_plugin_check(
            &Check::Accepted(123),
            &Check::Accepted(321),
            Some(&"plugins"),
            probe
        ),
        Check::Accepted("plugins")
    );
    assert_eq!(called.get(), 1);
}

#[test]
fn long_plugin_scan_requires_fresh_system_checks_when_ready_to_launch() {
    let calls = Cell::new(0);
    let probe = || {
        calls.set(calls.get() + 1);
        (Check::Conflict(123), Check::<i32>::Skipped)
    };
    let clear = || (Check::<i32>::NotObserved, Check::<i32>::NotObserved);
    assert_eq!(
        refresh_system_after_plugins(true, clear(), Check::Accepted("plugins"), probe),
        (Check::Conflict(123), Check::Skipped, Check::Skipped)
    );
    assert_eq!(
        refresh_system_after_plugins(true, clear(), Check::Possible("plugins"), probe),
        (
            Check::NotObserved,
            Check::NotObserved,
            Check::Possible("plugins")
        )
    );
    assert_eq!(
        refresh_system_after_plugins(false, clear(), Check::<&str>::Unknown, probe),
        (Check::NotObserved, Check::NotObserved, Check::Unknown)
    );
    assert_eq!(calls.get(), 1);
}

#[test]
fn plugin_report_is_advisory_and_acceptance_is_scoped_to_exact_evidence() {
    let diagnosed = Arc::new(report(GraphIssueKind::LegacyHardCycle, 1, true));
    let result = ServerPreflight {
        plugins: Check::Possible(Arc::clone(&diagnosed)),
        ..Default::default()
    };
    assert!(result.needs_input());
    assert!(!result.blocked());
    assert_eq!(result.acknowledged(), LaunchWarning::default());
    let approved = result.accept_current_warning().unwrap();
    assert_eq!(approved.plugins.as_ref(), Some(&diagnosed));
    let check = |next| {
        ordered_plugin_check(
            &Check::<i32>::NotObserved,
            &Check::<i32>::NotObserved,
            approved.plugins.as_ref(),
            || Check::Possible(next),
        )
    };
    assert_eq!(check(Arc::clone(&diagnosed)), Check::Accepted(diagnosed));
    let changed = Arc::new(report(GraphIssueKind::LegacyHardCycle, 2, true));
    assert_eq!(check(Arc::clone(&changed)), Check::Possible(changed));
    let changed = Arc::new(report(GraphIssueKind::MissingRequired, 1, true));
    assert_eq!(check(Arc::clone(&changed)), Check::Possible(changed));
}

#[test]
fn incomplete_snapshot_cannot_turn_unknown_dependencies_into_missing_plugins() {
    assert_eq!(
        classify_plugins(report(GraphIssueKind::UnknownRequired, 1, false)),
        Check::Unknown
    );
    assert_eq!(
        classify_plugins(report(GraphIssueKind::MissingRequired, 1, false)),
        Check::Unknown
    );
    assert!(matches!(
        classify_plugins(report(GraphIssueKind::PaperOrderCycle, 1, false)),
        Check::Possible(value) if !value.complete
    ));
    assert!(matches!(
        classify_plugins(report(GraphIssueKind::PaperOptionalOrderCycle, 1, true)),
        Check::Possible(value) if value.complete
    ));
    let mut clean = report(GraphIssueKind::MissingRequired, 1, true);
    clean.issues.clear();
    assert_eq!(classify_plugins(clean.clone()), Check::NotObserved);
    clean.runtime_known = false;
    assert_eq!(classify_plugins(clean), Check::Unknown);
}

#[test]
fn nonstandard_plugin_paths_are_not_guessed() {
    for args in [
        vec!["--plugins".into(), "custom".into()],
        vec!["--add-plugin=external.jar".into()],
        vec!["@arguments".into()],
    ] {
        assert!(!settings::standard_plugin_directory(
            &args,
            LaunchContract::VerifiedPaper
        ));
    }
    assert!(settings::standard_plugin_directory(
        &["--port=25567".into(), "--nogui".into()],
        LaunchContract::VerifiedPaper
    ));
    assert!(settings::standard_plugin_directory(
        &[],
        LaunchContract::ConventionalBukkit
    ));
    assert!(!settings::standard_plugin_directory(
        &[],
        LaunchContract::ConventionalVanilla
    ));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn fresh_plugin_snapshot_gates_continue_and_optional_missing_is_not_a_warning() {
    use crate::projects::{ServerCoreKind, ServerRunSettings, tests::TestArea};
    use std::{fs, io::Write, path::Path};
    use zip::{ZipWriter, write::SimpleFileOptions};
    fn jar(path: &Path, entries: &[(&str, &[u8])]) {
        let mut writer = ZipWriter::new(fs::File::create(path).unwrap());
        for (name, bytes) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }
    let area = TestArea::new();
    let root = area.dir("origin");
    let plugins = area.dir("origin/plugins");
    jar(&root.join("server.jar"), &[
        ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\nMain-Class: org.bukkit.craftbukkit.Main\r\nBrand-Id: papermc:paper\r\n\r\n"),
        ("version.json", br#"{"id":"1.21.11","java_version":21,"protocol_version":774}"#),
        ("org/bukkit/craftbukkit/Main.class", b"fixture"),
    ]);
    fs::write(root.join("server.properties"), b"server-port=0\n").unwrap();
    let alpha = plugins.join("alpha.jar");
    let beta = plugins.join("beta.jar");
    let descriptor = |required: &str| {
        format!(
            "name: Alpha\nmain: fixture.Alpha\nversion: '1'\ndepend: [Beta, {required}]\nsoftdepend: [OptionalGhost]\n"
        )
    };
    jar(
        &alpha,
        &[("plugin.yml", descriptor("MissingOld").as_bytes())],
    );
    jar(
        &beta,
        &[(
            "plugin.yml",
            b"name: Beta\nmain: fixture.Beta\nversion: '1'\ndepend: [Alpha]\n",
        )],
    );
    let repo = area.repo();
    let created = repo.create("test").unwrap();
    let project = repo.add_root(&created.id(), "fixture", &root).unwrap();
    let binding = project.roots()[0].binding();
    let artifacts = super::super::server_artifacts::refresh(&root);
    let crate::projects::CoreDetection::Detected { core } = artifacts.core() else {
        panic!("synthetic core not detected");
    };
    assert_eq!(core.kind, ServerCoreKind::Paper);
    let mut legacy_settings = ServerRunSettings::default();
    legacy_settings.jvm = vec![
        "-Dpaper.useLegacyPluginLoading=true".into(),
        "-Dpaper.useLegacyPluginLoading=FALSE".into(),
    ];
    let target = |settings| {
        ServerLaunch::new(
            project.id(),
            binding.clone(),
            core,
            "fixture".into(),
            settings,
        )
        .unwrap()
    };
    assert!(!legacy_paper(&target(Some(legacy_settings.clone()))));
    legacy_settings
        .jvm
        .push("-Dpaper.useLegacyPluginLoading=TrUe".into());
    assert!(legacy_paper(&target(Some(legacy_settings))));
    let target = target(None);
    assert!(
        known_jvm(&target),
        "изолированный тест требует обычных аргументов JVM"
    );
    let cancel = AtomicBool::new(false);
    let check = |approval: &LaunchWarning, inspect_plugins: bool| {
        repo.probe_server_launch(&target, approval, inspect_plugins, &cancel)
            .unwrap()
    };
    assert_eq!(
        check(&LaunchWarning::default(), false).plugins,
        Check::Unknown
    );
    let first = check(&LaunchWarning::default(), true);
    let Check::Possible(issues) = &first.plugins else {
        panic!("expected report, got {:?}", first.plugins);
    };
    assert!(
        issues
            .issues
            .iter()
            .any(|issue| issue.target == "MissingOld"
                && issue.kind == GraphIssueKind::MissingRequired)
    );
    assert!(issues.issues.iter().any(|issue| matches!(
        issue.kind,
        GraphIssueKind::PaperOrderCycle | GraphIssueKind::HardDependencyCycle
    )));
    assert!(
        issues
            .issues
            .iter()
            .all(|issue| issue.target != "OptionalGhost")
    );
    let approval = first.accept_current_warning().unwrap();
    assert!(matches!(check(&approval, true).plugins, Check::Accepted(_)));

    // Меняем архив после подтверждения. Новая сигнатура и новые причины
    // требуют другой явной команды пользователя, а не переиспользования решения.
    jar(
        &alpha,
        &[("plugin.yml", descriptor("MissingNew").as_bytes())],
    );
    let changed = check(&approval, true);
    assert!(matches!(&changed.plugins, Check::Possible(issues) if
        issues.issues.iter().any(|issue| issue.target == "MissingNew")));
    assert!(changed.acknowledged().plugins.is_none());

    jar(
        &alpha,
        &[(
            "plugin.yml",
            b"name: Alpha\nmain: fixture.Alpha\nversion: '1'\nsoftdepend: [OptionalGhost]\n",
        )],
    );
    jar(
        &beta,
        &[(
            "plugin.yml",
            b"name: Beta\nmain: fixture.Beta\nversion: '1'\n",
        )],
    );
    assert_eq!(check(&approval, true).plugins, Check::NotObserved);
    assert!(
        !repo.storage_path().join("plugin-graph.json").exists()
            && !repo.storage_path().join("plugin-graph.lock").exists(),
        "кэш доски не нужен запуску"
    );
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        repo.probe_server_launch(&target, &LaunchWarning::default(), true, &cancel),
        Err(ProjectError::Io(std::io::ErrorKind::Interrupted))
    );
}
