use std::{
    fs::{self, File},
    io::Write,
};

use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::*;
use crate::projects::tests::TestArea;

fn write_jar(path: &Path, entries: &[(&str, &[u8])]) {
    let mut zip = ZipWriter::new(File::create(path).unwrap());
    for (name, value) in entries {
        zip.start_file(
            name.to_string(),
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        )
        .unwrap();
        zip.write_all(value).unwrap();
    }
    zip.finish().unwrap();
}

fn manifest(main: &str, fields: &str) -> String {
    format!("Manifest-Version: 1.0\r\nMain-Class: {main}\r\n{fields}\r\n")
}

fn simple_jar(path: &Path, main: &str, fields: &str) {
    write_jar(
        path,
        &[
            ("META-INF/MANIFEST.MF", manifest(main, fields).as_bytes()),
            (&format!("{}.class", main.replace('.', "/")), b"test class"),
        ],
    );
}

fn core(root: &Path) -> ServerCore {
    let result = detect(root);
    let CoreDetection::Detected { core } = result else {
        panic!("expected detected core, got {result:?}");
    };
    core
}

#[test]
fn distinguishes_bundled_forks_on_contents_not_filename() {
    let area = TestArea::new();
    for (dir, main, expected) in [
        ("paper", "io.papermc.paperclip.Main", ServerCoreKind::Paper),
        (
            "purpur",
            "io.papermc.paperclip.Main",
            ServerCoreKind::Purpur,
        ),
        ("folia", "io.papermc.paperclip.Main", ServerCoreKind::Folia),
        ("leaf", "cn.dreeam.leaper.Main", ServerCoreKind::Leaf),
    ] {
        let root = area.dir(dir);
        let class = format!("{}.class", main.replace('.', "/"));
        let list = format!("{}\t26.2\t26.2/{dir}-26.2.jar\n", "a".repeat(64));
        write_jar(
            &root.join("renamed.jar"),
            &[
                ("META-INF/MANIFEST.MF", manifest(main, "").as_bytes()),
                (&class, b"test class"),
                ("META-INF/versions.list", list.as_bytes()),
                ("META-INF/main-class", b"org.bukkit.craftbukkit.Main"),
                (
                    "version.json",
                    br#"{"id":"26.2","java_version":25,"protocol_version":776}"#,
                ),
            ],
        );
        let core = core(&root);
        assert_eq!(core.kind, expected);
        assert_eq!(core.minecraft_version.as_deref(), Some("26.2"));
        assert_eq!(core.jar, PathBuf::from("renamed.jar"));
        assert_eq!(core.minecraft_java_version, Some(25));
        assert_eq!(core.protocol_version, Some(776));
        assert_eq!(core.implementation_version, None);
    }
}

#[test]
fn detects_vanilla_bundle_but_not_unrelated_archive_named_server() {
    let area = TestArea::new();
    let root = area.dir("vanilla");
    let list = format!("{}\t1.21.4\t1.21.4/server-1.21.4.jar", "0".repeat(64));
    let path = root.join("server.jar");
    write_jar(
        &path,
        &[
            (
                "META-INF/MANIFEST.MF",
                manifest("net.minecraft.bundler.Main", "").as_bytes(),
            ),
            ("net/minecraft/bundler/Main.class", b"test class"),
            ("META-INF/versions.list", list.as_bytes()),
            ("META-INF/main-class", b"net.minecraft.server.Main"),
        ],
    );
    let entry = core(&root);
    assert_eq!(entry.kind, ServerCoreKind::Vanilla);
    assert_eq!(entry.minecraft_version.as_deref(), Some("1.21.4"));

    simple_jar(&path, "org.example.Something", "");
    assert_eq!(detect(&root), CoreDetection::Unknown);
}

#[test]
fn java_build_tool_version_is_not_a_runtime_requirement() {
    let area = TestArea::new();
    let root = area.dir("proxy");
    simple_jar(
        &root.join("a.jar"),
        "com.velocitypowered.proxy.Velocity",
        "Implementation-Version: 3.2.0-SNAPSHOT (git-7f776abf-b252)\r\nBuild-Jdk-Spec: 21\r\n",
    );
    let velocity = core(&root);
    assert_eq!(velocity.kind, ServerCoreKind::Velocity);
    assert_eq!(
        velocity.implementation_version.as_deref(),
        Some("3.2.0-SNAPSHOT (git-7f776abf-b252)")
    );
    assert_eq!(velocity.minecraft_java_version, None);
    assert_eq!(velocity.minecraft_version, None);

    simple_jar(
        &root.join("a.jar"),
        "net.md_5.bungee.Bootstrap",
        "Implementation-Version: git:BungeeCord-Bootstrap:1.18-R0.1-SNAPSHOT:74\r\n 37f9f:unknown\r\n",
    );
    let bungee = core(&root);
    assert_eq!(bungee.kind, ServerCoreKind::BungeeCord);
    assert_eq!(
        bungee.implementation_version.as_deref(),
        Some("git:BungeeCord-Bootstrap:1.18-R0.1-SNAPSHOT:7437f9f:unknown")
    );
}

#[test]
fn recognizes_legacy_runtimes_but_does_not_infer_minestom_from_library() {
    let area = TestArea::new();
    let root = area.dir("test");
    let path = root.join("server.jar");
    for (main, fields, expected) in [
        (
            "org.bukkit.craftbukkit.Main",
            "Implementation-Version: git-Spigot-793b-185\r\n",
            ServerCoreKind::Spigot,
        ),
        (
            "org.bukkit.craftbukkit.Main",
            "Implementation-Version: git-Bukkit-123\r\n",
            ServerCoreKind::CraftBukkit,
        ),
        (
            "org.bukkit.craftbukkit.Main",
            "Brand-Id: winds-studio:leaf\r\nBuild-Number: 103\r\nGit-Commit: 370ed0c\r\n",
            ServerCoreKind::Leaf,
        ),
        (
            "net.md_5.bungee.Bootstrap",
            "Implementation-Version: git:Waterfall-Bootstrap:123\r\n",
            ServerCoreKind::Waterfall,
        ),
        (
            "net.fabricmc.installer.ServerLauncher",
            "",
            ServerCoreKind::Fabric,
        ),
        (
            "net.minecraftforge.fml.relauncher.ServerLaunchWrapper",
            "",
            ServerCoreKind::Forge,
        ),
        (
            "io.papermc.paperclip.Paperclip",
            "",
            ServerCoreKind::Paperclip,
        ),
    ] {
        simple_jar(&path, main, fields);
        let entry = core(&root);
        assert_eq!(entry.kind, expected);
        if expected == ServerCoreKind::Leaf {
            assert_eq!(entry.build_number, Some(103));
            assert_eq!(entry.git_commit.as_deref(), Some("370ed0c"));
        }
    }

    write_jar(
        &path,
        &[("net/minestom/server/MinecraftServer.class", b"test class")],
    );
    assert_eq!(detect(&root), CoreDetection::Unknown);
    write_jar(
        &path,
        &[
            ("net/minestom/server/MinecraftServer.class", b"test class"),
            (
                "META-INF/MANIFEST.MF",
                manifest("example.Server", "").as_bytes(),
            ),
            ("example/Server.class", b"test class"),
        ],
    );
    assert_eq!(detect(&root), CoreDetection::Unknown);
}

#[test]
fn plugin_descriptors_subdirectories_and_ambiguous_candidates() {
    let area = TestArea::new();
    let root = area.dir("game");
    let plugins = area.dir("game/plugins");
    simple_jar(
        &plugins.join("proxy.jar"),
        "com.velocitypowered.proxy.Velocity",
        "",
    );
    write_jar(
        &root.join("plugin.jar"),
        &[
            (
                "META-INF/MANIFEST.MF",
                manifest("com.velocitypowered.proxy.Velocity", "").as_bytes(),
            ),
            ("com/velocitypowered/proxy/Velocity.class", b"test class"),
            ("plugin.yml", b"name: Example"),
        ],
    );
    assert_eq!(detect(&root), CoreDetection::Unknown);

    simple_jar(
        &root.join("one.jar"),
        "com.velocitypowered.proxy.Velocity",
        "",
    );
    assert_eq!(core(&root).kind, ServerCoreKind::Velocity);
    simple_jar(&root.join("two.jar"), "net.minecraft.server.Main", "");
    assert_eq!(detect(&root), CoreDetection::Ambiguous);
}

#[test]
fn bounds_corruption_expansion_and_number_of_archives() {
    let area = TestArea::new();
    let root = area.dir("budget");
    let path = root.join("server.jar");
    fs::write(&path, b"truncated PK").unwrap();
    assert_eq!(detect(&root), CoreDetection::Incomplete);
    write_jar(&path, &[("META-INF/MANIFEST.MF", &vec![b'a'; 128 * 1024])]);
    assert_eq!(detect(&root), CoreDetection::Incomplete);

    File::create(&path)
        .unwrap()
        .set_len(129 * 1024 * 1024)
        .unwrap();
    assert_eq!(detect(&root), CoreDetection::Incomplete);

    simple_jar(&path, "net.minecraft.server.Main", "");
    let file = File::open(&path).unwrap();
    let mut bytes = 8;
    assert!(jar::inspect(&file, &mut bytes, "server.jar".into()).is_err());
    assert_eq!(bytes, 0);

    for n in 0..MAX_JARS {
        fs::write(root.join(format!("{n}.jar")), b"unread").unwrap();
    }
    assert_eq!(detect(&root), CoreDetection::Incomplete);
}

#[cfg(unix)]
#[test]
fn rejects_symlinked_jar_and_replaced_registered_root() {
    use std::os::unix::fs::symlink;
    let area = TestArea::new();
    let other = area.dir("other");
    let root = area.dir("root");
    let jar = other.join("server.jar");
    simple_jar(&jar, "net.minecraft.server.Main", "");
    symlink(jar, root.join("server.jar")).unwrap();
    assert_eq!(detect(&root), CoreDetection::Unknown);
    fs::remove_dir_all(&root).unwrap();
    symlink(other, &root).unwrap();
    assert_eq!(detect(&root), CoreDetection::Incomplete);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn caches_per_root_revalidates_replaced_jar_and_does_not_change_catalog() {
    let area = TestArea::new();
    let repo = area.repo();
    let root = area.dir("root");
    let path = root.join("server.jar");
    let project = repo.create("test").unwrap();
    let project = repo.add_root(&project.id(), "root", &root).unwrap();
    let id = project.id();
    let root_id = project.roots()[0].id();
    assert!(repo.open(&id).unwrap().roots()[0].core().is_none());

    simple_jar(&path, "net.minecraft.server.Main", "");
    let catalog = repo.storage_path().join("projects.json");
    let original_catalog = fs::read(&catalog).unwrap();
    let project = repo.refresh_server_artifacts(project, Some(root_id));
    let cache = root.join(".msstudio/artifacts.json");
    let stored = fs::read(&cache).unwrap();
    assert_eq!(fs::read(&catalog).unwrap(), original_catalog);
    assert!(
        std::str::from_utf8(&stored)
            .unwrap()
            .contains("\"kind\": \"vanilla\"")
    );

    let marker = File::open(&cache).unwrap();
    let before = marker.metadata().unwrap().modified().unwrap();
    let project = repo.refresh_server_artifacts(project, None);
    assert_eq!(fs::read(&cache).unwrap(), stored);
    assert_eq!(fs::metadata(&cache).unwrap().modified().unwrap(), before);

    simple_jar(&path, "com.velocitypowered.proxy.Velocity", "");
    let project = repo.refresh_server_artifacts(project, None);
    let detected = project.roots()[0].core();
    assert!(
        matches!(detected, Some(CoreDetection::Detected { core }) if core.kind == ServerCoreKind::Velocity)
    );
    assert_eq!(fs::read(&catalog).unwrap(), original_catalog);

    fs::remove_file(path).unwrap();
    let project = repo.refresh_server_artifacts(project, None);
    assert_eq!(project.roots()[0].core(), Some(&CoreDetection::Unknown));
    assert_eq!(fs::read(&catalog).unwrap(), original_catalog);
}

#[test]
fn older_paperclip_rejects_conflicting_or_ambiguous_patch_versions() {
    let area = TestArea::new();
    let root = area.dir("ambiguous-launcher");
    let sha = "a".repeat(64);
    for (patch, game, expected) in [
        (
            format!("version=1.16.5\npatchedHash={sha}"),
            "{}",
            Some("1.16.5"),
        ),
        (
            format!("version=1.16.5\npatchedHash={sha}"),
            r#"{"id":"1.16.4"}"#,
            None,
        ),
        (
            format!("version=1.16.5\nversion=1.16.6\npatchedHash={sha}"),
            "{}",
            None,
        ),
        (
            String::from("version=1.16.5\npatchedHash=invalid"),
            "{}",
            None,
        ),
    ] {
        let main = "io.papermc.paperclip.Paperclip";
        write_jar(
            &root.join("not-a-version.jar"),
            &[
                ("META-INF/MANIFEST.MF", manifest(main, "").as_bytes()),
                ("io/papermc/paperclip/Paperclip.class", b"fixture"),
                ("patch.properties", patch.as_bytes()),
                ("version.json", game.as_bytes()),
            ],
        );
        assert_eq!(core(&root).minecraft_version.as_deref(), expected);
    }
}
