use std::{fs, fs::File, io::Write};

use zip::{ZipWriter, write::SimpleFileOptions};

use super::*;
use crate::{project_files::ProjectTree, projects::tests::TestArea};

const BUKKIT: &[u8] = b"name: Initial\nversion: '1.0'\nmain: demo.Plugin\n";

fn jar(path: &Path, entries: &[(&str, &[u8])]) {
    let mut zip = ZipWriter::new(File::create(path).unwrap());
    for (name, value) in entries {
        zip.start_file(
            *name,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        zip.write_all(value).unwrap();
    }
    zip.finish().unwrap();
}

fn stored_cache(root: &Path) -> Cache {
    decode(&read_cache(root).unwrap().unwrap()).unwrap()
}

fn write_fixture_cache(root: &Path, cache: &Cache) {
    fs::write(
        root.join(CACHE_DIR).join(CACHE_FILE),
        local_metadata::encode_json(cache, MAX_CACHE_BYTES).unwrap(),
    )
    .unwrap();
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
    assert_eq!(stored_cache(&root).artifacts(&root), deleted);
}

#[cfg(unix)]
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
    assert_eq!(stored_cache(&root).artifacts(&root), inspected);
    let future = br#"{"version":1234,"future_payload":{"not_ours":true}}"#;
    fs::write(&file, future).unwrap();
    assert_eq!(refresh(&root), inspected);
    assert_eq!(fs::read(&file).unwrap(), future);
    assert_eq!(fs::read(&plugin).unwrap(), expected);
}

#[cfg(unix)]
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

#[cfg(unix)]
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

#[test]
fn sha256_uses_the_whole_archive_and_does_not_consume_a_rejected_budget() {
    let area = TestArea::new();
    let (root, plugin) = fixture(&area);
    // Даже не относящиеся к дескриптору байты входят в SHA-256.
    jar(
        &plugin,
        &[("plugin.yml", BUKKIT), ("payload.bin", &[42; 80 * 1024])],
    );
    let info = refresh(&root);
    assert!(info.plugins_complete());
    let cache = stored_cache(&root);
    let plugin_bytes = fs::read(&plugin).unwrap();
    let core_bytes = fs::read(root.join("core.jar")).unwrap();
    assert_eq!(
        cache.plugin_jars[0].file.sha256,
        Sha256::digest(plugin_bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    assert_eq!(
        cache.core.jars[0].file.sha256,
        Sha256::digest(core_bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );

    let raw = root.join("raw");
    fs::write(&raw, b"abc").unwrap();
    let mut budget = 2;
    let mut file = File::open(raw).unwrap();
    assert_eq!(
        fingerprint(&mut file, 3, &mut budget, &AtomicBool::new(false))
            .unwrap_err()
            .kind(),
        io::ErrorKind::FileTooLarge
    );
    assert_eq!(budget, 2);
    budget = 3;
    assert_eq!(
        fingerprint(&mut file, 3, &mut budget, &AtomicBool::new(false)).unwrap(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(budget, 0);
}

#[cfg(unix)]
#[test]
fn copied_and_renamed_jars_keep_the_parsed_metadata_until_the_bytes_change() {
    use std::os::unix::fs::MetadataExt;
    let area = TestArea::new();
    let (root, plugin) = fixture(&area);
    let payload = &[41; 80 * 1024];
    jar(&plugin, &[("plugin.yml", BUKKIT), ("payload.bin", payload)]);
    refresh(&root);
    let mut previous = stored_cache(&root);
    let original_sha = previous.plugin_jars[0].file.sha256.clone();

    // Маркеры позволяют отличить повторный разбор от попадания в кэш.
    previous.plugin_jars[0].manifests[0].name = "CachedPlugin".into();
    previous.core.jars[0]
        .core
        .as_mut()
        .unwrap()
        .implementation_version = Some("CachedCore".into());
    write_fixture_cache(&root, &previous);
    let marker = fs::read(root.join(CACHE_DIR).join(CACHE_FILE)).unwrap();

    let copied = area.dir("copy");
    let copied_plugins = area.dir("copy/plugins");
    let copied_cache = area.dir("copy/.msstudio");
    let new_plugin = copied_plugins.join("copied.jar");
    fs::copy(&plugin, &new_plugin).unwrap();
    fs::copy(root.join("core.jar"), copied.join("new-core.jar")).unwrap();
    fs::write(copied_cache.join(CACHE_FILE), marker).unwrap();
    let stamp = fs::metadata(&new_plugin).unwrap();
    assert_ne!(stamp.ino(), fs::metadata(&plugin).unwrap().ino());

    let copied_artifacts = refresh(&copied);
    assert_eq!(
        copied_artifacts.plugins()[0].manifests[0].name,
        "CachedPlugin"
    );
    assert_eq!(
        copied_artifacts.plugins()[0].relative_path,
        Path::new("plugins/copied.jar")
    );
    assert!(
        matches!(copied_artifacts.core(), CoreDetection::Detected { core }
        if core.implementation_version.as_deref() == Some("CachedCore")
            && core.jar == Path::new("new-core.jar"))
    );
    let stable = stored_cache(&copied);
    assert_eq!(stable.plugin_jars[0].file.sha256, original_sha);
    assert_eq!(
        stable.core.jars[0].file.sha256,
        previous.core.jars[0].file.sha256
    );

    // Тот же inode, длина, mtime и дескриптор; меняется лишь содержимое
    // другой записи. Старый снимок уже нельзя выдавать.
    let payload = &[42; 80 * 1024];
    jar(
        &new_plugin,
        &[("plugin.yml", BUKKIT), ("payload.bin", payload)],
    );
    let file = File::options().write(true).open(&new_plugin).unwrap();
    file.set_times(fs::FileTimes::new().set_modified(stamp.modified().unwrap()))
        .unwrap();
    let after = file.metadata().unwrap();
    assert_eq!(after.len(), stamp.len());
    assert_eq!(after.ino(), stamp.ino());
    assert_eq!(after.modified().unwrap(), stamp.modified().unwrap());
    let updated = refresh(&copied);
    assert_eq!(updated.plugins()[0].manifests[0].name, "Initial");
    assert_ne!(
        stored_cache(&copied).plugin_jars[0].file.sha256,
        original_sha
    );
    assert_eq!(updated.core(), copied_artifacts.core());
}

#[test]
fn previous_format_and_malformed_digest_are_rebuilt_in_place() {
    let area = TestArea::new();
    let (root, _) = fixture(&area);
    let expected = refresh(&root);
    let cache_path = root.join(CACHE_DIR).join(CACHE_FILE);
    let unrelated = root.join(CACHE_DIR).join("unrelated");
    fs::write(&unrelated, b"keep").unwrap();
    let version_one = br#"{"version":1,"core":{"detection":{"status":"unknown"},"jars":[]},"plugins_complete":true,"plugin_jars":[]}"#;
    fs::write(&cache_path, version_one).unwrap();
    assert_eq!(refresh(&root), expected);
    let mut cache = stored_cache(&root);
    assert_eq!(cache.version, FORMAT_VERSION);
    cache.plugin_jars[0].file.sha256.replace_range(..1, "X");
    cache.plugin_jars[0].manifests[0].name = "Stale".into();
    write_fixture_cache(&root, &cache);
    assert_eq!(refresh(&root), expected);
    assert!(stored_cache(&root).plugin_jars[0].file.valid());
    assert_eq!(fs::read(unrelated).unwrap(), b"keep");
}

#[cfg(unix)]
#[test]
fn same_fd_hash_is_not_published_if_the_jar_changes_or_is_replaced() {
    let area = TestArea::new();
    let (root, plugin) = fixture(&area);
    let mut budget = 1024 * 1024;
    for replace in [false, true] {
        let candidate = listing(&root, true, &|| false).unwrap().remove(0);
        let result = candidate.inspect(&root, &mut budget, &AtomicBool::new(false), |_, _| {
            if replace {
                // На исходном fd остаются прежние байты, но путь уже другой.
                fs::rename(&plugin, root.join("old.jar")).unwrap();
                jar(&plugin, &[("plugin.yml", BUKKIT)]);
            } else {
                fs::write(&plugin, b"changed during metadata read").unwrap();
            }
            Ok(())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        jar(&plugin, &[("plugin.yml", BUKKIT)]);
    }
}

#[test]
fn oversized_jar_is_not_reported_from_a_previously_complete_cache() {
    let area = TestArea::new();
    let (root, plugin) = fixture(&area);
    assert!(refresh(&root).plugins_complete());
    File::options()
        .write(true)
        .open(&plugin)
        .unwrap()
        .set_len(artifact_zip::MAX_JAR_SIZE + 1)
        .unwrap();
    let current = refresh(&root);
    assert!(current.plugins().is_empty());
    assert!(!current.plugins_complete());
    assert!(stored_cache(&root).plugin_jars.is_empty());
    assert!(matches!(current.core(), CoreDetection::Detected { .. }));
}

#[test]
fn ambiguity_is_proven_by_two_cores_even_if_another_jar_is_unreadable() {
    let area = TestArea::new();
    let (root, _) = fixture(&area);
    let broken = root.join("broken.jar");
    fs::write(&broken, b"not a zip").unwrap();
    assert_eq!(refresh(&root).core(), &CoreDetection::Incomplete);
    fs::copy(root.join("core.jar"), root.join("second.jar")).unwrap();
    assert_eq!(refresh(&root).core(), &CoreDetection::Ambiguous);
}

#[cfg(windows)]
#[test]
fn windows_cache_rejects_linked_files_and_preserves_future_versions() {
    let area = TestArea::new();
    let (root, plugin) = fixture(&area);
    let inspected = refresh(&root);
    let directory = root.join(CACHE_DIR);
    let cache = directory.join(CACHE_FILE);
    assert_eq!(stored_cache(&root).artifacts(&root), inspected);
    let expected = fs::read(&plugin).unwrap();
    fs::write(&cache, b"{truncated").unwrap();
    assert_eq!(refresh(&root), inspected);
    assert_eq!(stored_cache(&root).artifacts(&root), inspected);
    let future = br#"{"version":1234,"future_payload":{"not_ours":true}}"#;
    fs::write(&cache, future).unwrap();
    assert_eq!(refresh(&root), inspected);
    assert_eq!(fs::read(&cache).unwrap(), future);
    fs::remove_file(&cache).unwrap();
    let outside = area.dir("outside").join("cache.json");
    fs::write(&outside, b"must not touch").unwrap();
    fs::hard_link(&outside, &cache).unwrap();
    assert!(read_cache(&root).is_err());
    assert_eq!(refresh(&root), inspected);
    assert_eq!(fs::read(&outside).unwrap(), b"must not touch");
    assert_eq!(fs::read(&cache).unwrap(), b"must not touch");
    assert_eq!(fs::read(&plugin).unwrap(), expected);
}

#[cfg(windows)]
#[test]
fn windows_cache_rejects_a_hardlinked_lock_without_creating_data() {
    let area = TestArea::new();
    let (root, _) = fixture(&area);
    let directory = area.dir("origin/.msstudio");
    let outside = area.dir("outside").join("protected");
    fs::write(&outside, b"must not touch").unwrap();
    fs::hard_link(&outside, directory.join("artifacts.lock")).unwrap();
    assert_eq!(refresh(&root).plugins().len(), 1);
    assert!(!directory.join(CACHE_FILE).exists());
    assert_eq!(fs::read(&outside).unwrap(), b"must not touch");
}

#[cfg(windows)]
#[test]
fn windows_stamp_rejects_changes_and_same_size_replacement() {
    let area = TestArea::new();
    let (root, plugin) = fixture(&area);
    let mut budget = 1024 * 1024;
    let candidate = listing(&root, true, &|| false).unwrap().remove(0);
    let result = candidate.inspect(&root, &mut budget, &AtomicBool::new(false), |_, _| {
        fs::write(&plugin, b"changed during metadata read").unwrap();
        Ok(())
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);

    jar(&plugin, &[("plugin.yml", BUKKIT)]);
    let original = File::open(&plugin).unwrap();
    let before = FileStamp::for_file(&original).unwrap();
    let modified = original.metadata().unwrap().modified().unwrap();
    drop(original);
    let replacement = root.join("replacement.tmp");
    fs::copy(&plugin, &replacement).unwrap();
    let replacement_file = fs::OpenOptions::new()
        .write(true)
        .open(&replacement)
        .unwrap();
    replacement_file
        .set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap();
    drop(replacement_file);
    fs::rename(&replacement, &plugin).unwrap();
    let after = FileStamp::for_file(&File::open(&plugin).unwrap()).unwrap();
    assert_eq!(before.len(), after.len());
    assert_ne!(before, after);
}

#[test]
fn oversized_plugin_reports_exact_descriptor_without_hiding_other_plugins() {
    let area = TestArea::new();
    let (root, _) = fixture(&area);
    let oversized = root.join("plugins/too-large.jar");
    jar(&oversized, &[("plugin.yml", &vec![b'x'; 1024 * 1024 + 1])]);
    let candidates = listing(&root, true, &|| false).unwrap();
    let mut warnings = Vec::new();
    let (jars, complete) = inspect_plugins(
        &root,
        &candidates,
        None,
        false,
        &AtomicBool::new(false),
        |path, limit| {
            warnings.push((path.to_owned(), limit.name, limit.size, limit.limit));
        },
    );
    assert!(!complete);
    assert_eq!(jars.len(), 1);
    assert_eq!(jars[0].manifests[0].name, "Initial");
    assert_eq!(
        warnings,
        [(oversized, b"plugin.yml".as_slice(), 1048577, 1048576)]
    );
}

#[test]
fn cancelled_inspection_neither_replaces_the_cache_nor_publishes_artifacts() {
    let area = TestArea::new();
    let (root, plugin) = fixture(&area);
    refresh(&root);
    let path = root.join(CACHE_DIR).join(CACHE_FILE);
    let original = fs::read(&path).unwrap();
    jar(
        &plugin,
        &[(
            "plugin.yml",
            b"name: Changed\nversion: 2\nmain: demo.Plugin\n",
        )],
    );
    let cancel = AtomicBool::new(true);
    assert!(refresh_cancellable(&root, &cancel).is_none());
    assert_eq!(fs::read(&path).unwrap(), original);
    let mut budget = 1024;
    let mut file = File::open(&plugin).unwrap();
    assert_eq!(
        fingerprint(&mut file, 16, &mut budget, &cancel)
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
    cancel.store(false, Ordering::Relaxed);
    assert_eq!(
        refresh_cancellable(&root, &cancel).unwrap().plugins()[0].manifests[0].name,
        "Changed"
    );
}

#[test]
fn old_paperclip_publishes_resource_version_and_refreshes_override_on_cache_hits() {
    let area = TestArea::new();
    let root = area.dir("old-paperclip");
    let declared = format!("version=1.16.5\npatchedHash={}\n", "a".repeat(64));
    jar(
        &root.join("renamed.jar"),
        &[
            (
                "META-INF/MANIFEST.MF",
                b"Manifest-Version: 1.0\nMain-Class: com.destroystokyo.paperclip.Paperclip\n\n",
            ),
            ("com/destroystokyo/paperclip/Paperclip.class", b"fixture"),
            ("patch.properties", declared.as_bytes()),
        ],
    );
    let version = |result: &CoreDetection| {
        let CoreDetection::Detected { core } = result else {
            panic!("expected launcher");
        };
        assert_eq!(core.kind, server_core::ServerCoreKind::Paperclip);
        core.minecraft_version.clone()
    };
    assert_eq!(version(refresh(&root).core()).as_deref(), Some("1.16.5"));
    let mut previous = stored_cache(&root);
    previous.version = 3;
    let old_core = previous.core.jars[0].core.as_mut().unwrap();
    old_core.minecraft_version = None;
    old_core.evidence = server_core::CoreEvidence::Launcher;
    fs::write(
        root.join(CACHE_DIR).join(CACHE_FILE),
        serde_json::to_vec(&previous).unwrap(),
    )
    .unwrap();
    assert_eq!(version(refresh(&root).core()).as_deref(), Some("1.16.5"));
    assert_eq!(stored_cache(&root).version, FORMAT_VERSION);
    let unchanged = fs::read(root.join(CACHE_DIR).join(CACHE_FILE)).unwrap();
    fs::write(root.join("paperclip.properties"), b"version=1.2.3").unwrap();
    assert_eq!(version(refresh(&root).core()), None);
    assert_eq!(version(&server_core::detect(&root)), None);
    fs::remove_file(root.join("paperclip.properties")).unwrap();
    assert_eq!(version(refresh(&root).core()).as_deref(), Some("1.16.5"));
    assert_eq!(
        unchanged,
        fs::read(root.join(CACHE_DIR).join(CACHE_FILE)).unwrap()
    );
}
