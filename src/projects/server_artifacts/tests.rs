use std::{fs, fs::File, io::Write};

use zip::{ZipWriter, write::SimpleFileOptions};

use super::*;
use crate::{project_files::ProjectTree, projects::tests::TestArea};

const BUKKIT: &[u8] = b"name: Initial\nversion: '1.0'\nmain: demo.Plugin\n";

fn jar(path: &Path, entries: &[(&str, &[u8])]) {
    let mut zip = ZipWriter::new(File::create(path).unwrap());
    for (name, value) in entries {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(value).unwrap();
    }
    zip.finish().unwrap();
}

fn fixture(area: &TestArea) -> (PathBuf, PathBuf) {
    let root = area.dir("origin");
    let plugins = area.dir("origin/plugins");
    jar(
        &root.join("core.jar"),
        &[
            (
                "META-INF/MANIFEST.MF",
                b"Manifest-Version: 1.0\r\nMain-Class: net.minecraft.server.Main\r\n\r\n",
            ),
            ("net/minecraft/server/Main.class", b"fixture"),
        ],
    );
    let plugin = plugins.join("renamed.jar");
    jar(&plugin, &[("plugin.yml", BUKKIT)]);
    (root, plugin)
}

#[test]
fn build_uses_same_cache_for_core_and_plugins_after_move() {
    use crate::projects::ServerCoreKind;
    let area = TestArea::new();
    let (root, _) = fixture(&area);
    let first = refresh(&root);
    assert!(
        matches!(first.core(), CoreDetection::Detected { core } if core.kind == ServerCoreKind::Vanilla)
    );
    assert_eq!(first.plugins()[0].manifests[0].name, "Initial");
    assert!(first.plugins_complete());
    let path = root.join(CACHE_DIR).join(CACHE_FILE);
    let bytes = fs::read(&path).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains(root.to_str().unwrap()));

    // Сохраняем отличимое, допустимое тестовое значение только в кэше.
    // После переезда попадание в кэш доказано не одинаковым результатом
    // сканирования, а отсутствием повторного чтения дескриптора JAR.
    let mut cache = decode(&bytes).unwrap();
    cache.plugin_jars[0].manifests[0].name = "CachedOnly".to_owned();
    let marker = local_metadata::encode_json(&cache, MAX_CACHE_BYTES).unwrap();
    fs::write(&path, &marker).unwrap();
    let moved = root.with_file_name("new-name-for-the-same-assembly");
    fs::rename(&root, &moved).unwrap();
    assert!(matches!(
        refresh(&moved).core(),
        CoreDetection::Detected { .. }
    ));
    let resumed = refresh(&moved);
    assert_eq!(resumed.plugins()[0].manifests[0].name, "CachedOnly");
    assert_eq!(
        fs::read(moved.join(CACHE_DIR).join(CACHE_FILE)).unwrap(),
        marker
    );
    assert!(
        !ProjectTree::scan(&moved)
            .unwrap()
            .entries()
            .iter()
            .any(|entry| entry.name() == CACHE_DIR)
    );

    // Настоящая запись проекта может ссылаться на этот же кэш после
    // повторной регистрации, независимо от старых идентификаторов каталога.
    let repo = area.repo();
    let id = repo.create("new catalog").unwrap().id();
    let project = repo.add_root(&id, "moved", &moved).unwrap();
    let project = repo.refresh_server_artifacts(project, None);
    assert_eq!(project.roots()[0].artifacts(), Some(&resumed));
}

#[test]
fn deletion_rename_same_size_replacement_and_changed_core_refresh_only_facts() {
    let area = TestArea::new();
    let (root, plugin) = fixture(&area);
    let original = refresh(&root);
    assert_eq!(original.plugins().len(), 1);
    let previous = fs::metadata(&plugin).unwrap();
    let replacement = root.join("plugins/replacement.tmp");
    jar(
        &replacement,
        &[(
            "plugin.yml",
            b"name: Updated\nversion: '2.0'\nmain: demo.Plugin\n",
        )],
    );
    let file = File::options().write(true).open(&replacement).unwrap();
    file.set_times(fs::FileTimes::new().set_modified(previous.modified().unwrap()))
        .unwrap();
    assert_eq!(file.metadata().unwrap().len(), previous.len());
    drop(file);
    fs::rename(replacement, &plugin).unwrap();
    let changed = refresh(&root);
    assert_eq!(changed.plugins()[0].manifests[0].name, "Updated");
    assert_eq!(
        changed.plugins()[0].manifests[0].version.as_deref(),
        Some("2.0")
    );

    let disabled = plugin.with_extension("jar.disabled");
    fs::rename(&plugin, &disabled).unwrap();
    let changed = refresh(&root);
    assert_eq!(
        changed.plugins()[0].file_state,
        PluginFileState::DisabledSuffix
    );
    assert_eq!(
        changed.plugins()[0].relative_path,
        Path::new("plugins/renamed.jar.disabled")
    );
    fs::remove_file(disabled).unwrap();
    fs::remove_file(root.join("core.jar")).unwrap();
    let deleted = refresh(&root);
    assert_eq!(deleted.core(), &CoreDetection::Unknown);
    assert!(deleted.plugins_complete());
    assert!(deleted.plugins().is_empty());
    assert_eq!(cached(&root), Some(deleted));
}

#[test]
fn handles_corruption_readonly_and_future_versions_without_touching_user_files() {
    use std::os::unix::fs::PermissionsExt;
    let area = TestArea::new();
    let (root, plugin) = fixture(&area);
    let cache_dir = root.join(CACHE_DIR);
    fs::create_dir(&cache_dir).unwrap();
    fs::set_permissions(&cache_dir, fs::Permissions::from_mode(0o500)).unwrap();
    let expected = fs::read(&plugin).unwrap();
    let inspected = refresh(&root);
    assert_eq!(inspected.plugins().len(), 1);
    assert!(!cache_dir.join(CACHE_FILE).exists());
    fs::set_permissions(&cache_dir, fs::Permissions::from_mode(0o700)).unwrap();

    let file = cache_dir.join(CACHE_FILE);
    fs::write(&file, b"{truncated").unwrap();
    assert_eq!(refresh(&root), inspected);
    assert_eq!(cached(&root), Some(inspected.clone()));
    let future = br#"{"version":1234,"future_payload":{"not_ours":true}}"#;
    fs::write(&file, future).unwrap();
    assert_eq!(refresh(&root), inspected);
    assert_eq!(fs::read(&file).unwrap(), future);
    assert_eq!(fs::read(&plugin).unwrap(), expected);
}

#[test]
fn unsafe_cache_links_are_neither_followed_nor_replaced() {
    use std::os::unix::fs::symlink;
    let area = TestArea::new();
    let (root, _) = fixture(&area);
    let other = area.dir("other");
    let protected = other.join(CACHE_FILE);
    fs::write(&protected, "other file").unwrap();
    let local = root.join(CACHE_DIR);
    symlink(&other, &local).unwrap();
    assert_eq!(refresh(&root).plugins().len(), 1);
    assert_eq!(fs::read_to_string(&protected).unwrap(), "other file");
    assert!(!other.join("artifacts.lock").exists());
    fs::remove_file(&local).unwrap();
    fs::create_dir(&local).unwrap();
    symlink(&protected, local.join(CACHE_FILE)).unwrap();
    assert_eq!(refresh(&root).plugins().len(), 1);
    assert!(
        fs::symlink_metadata(local.join(CACHE_FILE))
            .unwrap()
            .is_symlink()
    );
    assert_eq!(fs::read_to_string(&protected).unwrap(), "other file");
    fs::remove_file(local.join(CACHE_FILE)).unwrap();
    let lock = local.join("artifacts.lock");
    symlink(&protected, &lock).unwrap();
    assert_eq!(refresh(&root).plugins().len(), 1);
    assert!(!local.join(CACHE_FILE).exists());
    assert!(fs::symlink_metadata(lock).unwrap().is_symlink());
}

#[test]
fn only_top_level_regular_jars_and_incomplete_errors_are_reported() {
    use std::os::unix::fs::symlink;
    let area = TestArea::new();
    let (root, _) = fixture(&area);
    let nested = area.dir("origin/plugins/nested");
    jar(&nested.join("nested.jar"), &[("plugin.yml", BUKKIT)]);
    jar(&root.join("plugin-at-root.jar"), &[("plugin.yml", BUKKIT)]);
    symlink(nested.join("nested.jar"), root.join("plugins/link.jar")).unwrap();
    fs::write(root.join("plugins/broken.jar"), "not zip").unwrap();
    let current = refresh(&root);
    assert!(matches!(current.core(), CoreDetection::Detected { .. }));
    assert_eq!(current.plugins().len(), 1);
    assert!(!current.plugins_complete());

    let old = root.join("former-plugins");
    fs::rename(root.join("plugins"), &old).unwrap();
    symlink(old, root.join("plugins")).unwrap();
    let current = refresh(&root);
    assert!(current.plugins().is_empty());
    assert!(!current.plugins_complete());
}

#[test]
fn cache_compare_and_swap_does_not_replace_newer_snapshot() {
    let area = TestArea::new();
    let (root, _) = fixture(&area);
    refresh(&root);
    let original = read_cache(&root).unwrap().unwrap();
    write_cache(&root, Some(&original), b"newer bytes").unwrap();
    write_cache(&root, Some(&original), b"stale bytes").unwrap();
    assert_eq!(read_cache(&root).unwrap().unwrap(), b"newer bytes");
}

#[test]
fn bungee_fallback_depends_on_detected_core_and_does_not_override_explicit_descriptor() {
    use crate::projects::{PluginPlatform, ServerCoreKind};
    let area = TestArea::new();
    let (root, plugin) = fixture(&area);
    // Формат plugin.yml здесь пригоден для обоих серверов, но их схемы
    // зависимостей различны. Сами байты плагина дальше не меняются.
    jar(
        &plugin,
        &[(
            "plugin.yml",
            b"name: Shared\nversion: '1.0'\nmain: demo.Plugin\ndepend: [Game]\ndepends: [Proxy]\n",
        )],
    );
    let game = refresh(&root);
    assert_eq!(
        game.plugins()[0].manifests[0].platform,
        PluginPlatform::Bukkit
    );
    assert_eq!(game.plugins()[0].manifests[0].dependencies[0].name, "Game");

    jar(
        &root.join("core.jar"),
        &[
            ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\nMain-Class: net.md_5.bungee.Bootstrap\r\nImplementation-Title: BungeeCord\r\n\r\n"),
            ("net/md_5/bungee/Bootstrap.class", b"fixture"),
        ],
    );
    let proxy = refresh(&root);
    assert!(
        matches!(proxy.core(), CoreDetection::Detected { core } if core.kind == ServerCoreKind::BungeeCord)
    );
    assert_eq!(
        proxy.plugins()[0].manifests[0].platform,
        PluginPlatform::Bungee
    );
    assert_eq!(
        proxy.plugins()[0].manifests[0].dependencies[0].name,
        "Proxy"
    );
    assert_eq!(refresh(&root), proxy);

    jar(
        &plugin,
        &[
            ("plugin.yml", BUKKIT),
            (
                "bungee.yml",
                b"name: ExplicitProxy\nmain: demo.Proxy\ndepends: [Explicit]\n",
            ),
        ],
    );
    let explicit = refresh(&root);
    let manifests = &explicit.plugins()[0].manifests;
    assert_eq!(manifests.len(), 2);
    assert_eq!(manifests[0].platform, PluginPlatform::Bukkit);
    assert_eq!(manifests[1].name, "ExplicitProxy");
    assert_eq!(manifests[1].dependencies[0].name, "Explicit");
}
