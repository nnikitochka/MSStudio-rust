use std::io::{Cursor, Write};

use zip::{ZipWriter, write::SimpleFileOptions};

use super::{descriptor, *};
use crate::projects::tests::TestArea;

#[test]
fn recognizes_terrachats_paper_metadata_and_dependency_phases() {
    let raw = r"
name: TerraChat
version: 1.0
main: su.nnedition.terrachat.TerraChat
bootstrapper: su.nnedition.terrachat.Bootstrap
loader: su.nnedition.terrachat.Loader
api-version: '26.2'
authors: [nnikitochka]
description: >-
  Первый пример
  сервера.
dependencies:
  bootstrap:
    TFCore:
      load: BEFORE
      required: true
      join-classpath: true
  server:
    TFCore:
      load: AFTER
      required: false
      join-classpath: false
";
    let info = descriptor::parse(PluginPlatform::Paper, raw.as_bytes()).unwrap();
    assert!(info.valid());
    assert_eq!(info.version.as_deref(), Some("1.0"));
    assert_eq!(info.api_version.as_deref(), Some("26.2"));
    assert_eq!(info.name, "TerraChat");
    assert_eq!(info.authors, ["nnikitochka"]);
    assert_eq!(info.description.as_deref(), Some("Первый пример сервера."));
    assert_eq!(info.dependencies.len(), 2);
    assert_eq!(info.dependencies[0].phase, Some(PluginLoadPhase::Bootstrap));
    assert_eq!(info.dependencies[0].required, Some(true));
    assert_eq!(info.dependencies[0].load, Some(PluginLoadOrder::Before));
    assert_eq!(info.dependencies[0].join_classpath, Some(true));
    assert_eq!(info.dependencies[1].phase, Some(PluginLoadPhase::Server));
    assert_eq!(info.dependencies[1].required, Some(false));
    assert_eq!(info.dependencies[1].load, Some(PluginLoadOrder::After));
    assert_eq!(info.dependencies[1].join_classpath, Some(false));
}

#[test]
fn bukkit_bungee_and_velocity_keep_own_dependency_schemas() {
    let bukkit = descriptor::parse(
        PluginPlatform::Bukkit,
        b"name: Classic\nversion: 2.3.4\nmain: fixture.Main\nauthor: One\nauthors: [One, Two]\ndepend: [A]\nsoftdepend: [B]\nloadbefore: [C]",
    ).unwrap();
    assert!(bukkit.valid());
    assert_eq!(bukkit.authors, ["One", "Two"]);
    assert_eq!(
        bukkit
            .dependencies
            .iter()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>(),
        ["A", "B", "C"]
    );
    assert_eq!(bukkit.dependencies[2].load, Some(PluginLoadOrder::After));

    let bungee = descriptor::parse(
        PluginPlatform::Bungee,
        b"name: Bungee\nmain: fixture.Bungee\ndepends: [One]\nsoftDepends: [Two]\n",
    )
    .unwrap();
    assert!(bungee.valid());
    assert_eq!(bungee.dependencies[0].required, Some(true));
    assert_eq!(bungee.dependencies[1].required, Some(false));

    let velocity = descriptor::parse(
        PluginPlatform::Velocity,
        br#"{"id":"proxy", "main":"fixture.Proxy", "authors":["One"], "dependencies":[{"id":"optional","optional":true},{"id":"required"}]}"#,
    ).unwrap();
    assert!(velocity.valid());
    assert_eq!(velocity.id.as_deref(), Some("proxy"));
    assert_eq!(velocity.name, "proxy");
    assert_eq!(velocity.dependencies[0].required, Some(false));
    assert_eq!(velocity.dependencies[1].required, Some(true));
}

#[test]
fn treats_unsafe_yaml_or_invalid_required_fields_as_unrecognized() {
    for invalid in [
        &b"name: &a Foo\nversion: *a\nmain: demo.Main"[..],
        &b"name: !tag Foo\nversion: '1.0'\nmain: demo.Main"[..],
        &b"name: Foo\n'name': Shadowed\nversion: '1.0'\nmain: demo.Main"[..],
        &b"name: Foo\nversion: '1.0'\nmain: ./Other"[..],
        &b"name: Foo\nmain: demo.Main\nversion: null"[..],
    ] {
        assert!(
            descriptor::parse(PluginPlatform::Bukkit, invalid)
                .as_ref()
                .is_none_or(|value| !value.valid())
        );
    }
}

#[test]
fn exact_descriptor_paths_multi_platform_and_archive_budgets() {
    let area = TestArea::new();
    let dir = area.dir("plugins");
    let path = dir.join("fixture.jar");
    let read = |descriptors: &[(&str, &[u8])]| {
        let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, contents) in descriptors {
            archive
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            archive.write_all(contents).unwrap();
        }
        let bytes = archive.finish().unwrap().into_inner();
        std::fs::write(&path, bytes).unwrap();
        inspect(&File::open(&path).unwrap(), &mut (8 * 1024 * 1024), false)
    };
    let valid = b"name: Both\nversion: 1.0\nmain: demo.Main";
    let velocity = br#"{"id":"both","main":"demo.Proxy"}"#;
    let (plugins, complete) = read(&[
        ("paper-plugin.yml", valid),
        ("velocity-plugin.json", velocity),
        ("META-INF/plugin.yml", valid),
        ("./bungee.yml", valid),
    ])
    .unwrap();
    assert!(complete);
    assert_eq!(
        plugins.iter().map(|p| p.platform).collect::<Vec<_>>(),
        [PluginPlatform::Paper, PluginPlatform::Velocity]
    );

    let (plugins, complete) =
        read(&[("plugin.yml", valid), ("velocity-plugin.json", b"broken")]).unwrap();
    assert_eq!(plugins[0].platform, PluginPlatform::Bukkit);
    assert!(!complete);

    // Большой реальный список команд и прав, больше прежних 32 КиБ и 4096 событий.
    let mut large = "name: Large\nmain: demo.Main\nversion: 1.0\ncommands:\n".to_owned();
    for i in 0..1800 {
        large.push_str(&format!(
            "  command{i}:\n    description: example command description\n"
        ));
    }
    assert!(large.len() > 32 * 1024);
    let (plugins, complete) = read(&[("plugin.yml", large.as_bytes())]).unwrap();
    assert!(complete);
    assert_eq!(plugins[0].name, "Large");
    large.push('#');
    large.extend(std::iter::repeat_n(
        'x',
        MAX_DESCRIPTOR as usize - large.len(),
    ));
    let (plugins, complete) = read(&[("plugin.yml", large.as_bytes())]).unwrap();
    assert!(complete);
    assert_eq!(plugins[0].name, "Large");
    let oversized = vec![b'x'; MAX_DESCRIPTOR as usize + 1];
    let error = read(&[("plugin.yml", oversized.as_slice())]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
    let details = error
        .get_ref()
        .unwrap()
        .downcast_ref::<artifact_zip::EntryLimitExceeded>()
        .unwrap();
    assert_eq!(details.name, b"plugin.yml");
    assert_eq!(details.size, MAX_DESCRIPTOR + 1);
    assert_eq!(details.limit, MAX_DESCRIPTOR);
}
