use super::*;
use crate::projects::tests::TestArea;
use sha2::{Digest, Sha256};
use std::{fs, io::Write};
use zip::{ZipWriter, write::SimpleFileOptions};

fn u16(out: &mut Vec<u8>, value: u16) {
    out.extend(value.to_be_bytes());
}

fn utf8(out: &mut Vec<u8>, value: &[u8]) {
    out.push(1);
    u16(out, value.len() as u16);
    out.extend(value);
}

fn material_class(owner: &str, names: &[&str]) -> Vec<u8> {
    let mut out = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 65];
    u16(&mut out, 8 + names.len() as u16);
    utf8(&mut out, owner.as_bytes()); // 1
    out.extend([7, 0, 1]); // 2 = this_class
    utf8(&mut out, b"java/lang/Enum"); // 3
    out.extend([7, 0, 3]); // 4 = super_class
    utf8(&mut out, b"Lorg/bukkit/Material;"); // 5
    utf8(&mut out, b"$VALUES"); // 6
    utf8(&mut out, b"[Lorg/bukkit/Material;"); // 7
    for name in names {
        utf8(&mut out, name.as_bytes());
    }
    for value in [0x4031, 2, 4, 0, names.len() as u16 + 1] {
        u16(&mut out, value);
    }
    for i in 0..names.len() {
        for value in [0x4019, 8 + i as u16, 5, 0] {
            u16(&mut out, value);
        }
    }
    for value in [0x101a, 6, 7, 0, 0, 0] {
        u16(&mut out, value);
    } // helper + 0 methods/attributes
    out
}

fn write_jar(path: &Path, entries: &[(&str, &[u8])]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = ZipWriter::new(fs::File::create(path).unwrap());
    for (name, bytes) in entries {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

fn direct(root: &Path, class: &[u8], version: Option<&str>) {
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\nMain-Class: org.bukkit.craftbukkit.Main\nImplementation-Version: git-Spigot-test\n\n"),
        ("org/bukkit/craftbukkit/Main.class", b"marker"),
        ("org/bukkit/Material.class", class),
    ];
    let json = version.map(|v| format!(r#"{{"id":"{v}"}}"#));
    if let Some(json) = &json {
        entries.push(("version.json", json.as_bytes()));
    }
    write_jar(&root.join("server.jar"), &entries);
}

fn wrapper(root: &Path, mc: &str, libraries: Option<&str>) {
    let version = format!("{}\t{mc}\t{mc}/paper-{mc}.jar\n", "a".repeat(64));
    let mut entries: Vec<(&str, &[u8])> = vec![
        (
            "META-INF/MANIFEST.MF",
            b"Manifest-Version: 1.0\nMain-Class: io.papermc.paperclip.Main\n\n",
        ),
        ("io/papermc/paperclip/Main.class", b"marker"),
        ("META-INF/main-class", b"org.bukkit.craftbukkit.Main"),
        ("META-INF/versions.list", version.as_bytes()),
    ];
    if let Some(list) = libraries {
        entries.push(("META-INF/libraries.list", list.as_bytes()));
    }
    write_jar(&root.join("server.jar"), &entries);
}

fn api_jar(path: &Path, metadata: Option<&str>, names: &[&str]) {
    let class = material_class("org/bukkit/Material", names);
    let mut entries: Vec<(&str, &[u8])> = vec![("org/bukkit/Material.class", &class)];
    if let Some(metadata) = metadata {
        entries.push((
            "META-INF/maven/io.papermc.paper/paper-api/pom.properties",
            metadata.as_bytes(),
        ));
    }
    write_jar(path, &entries);
}

#[test]
fn exact_enum_old_and_modern_names_excludes_helper_fields() {
    let area = TestArea::new();
    let old = area.dir("old");
    direct(
        &old,
        &material_class("org/bukkit/Material", &["INK_SACK", "STONE", "WOOD"]),
        None,
    );
    let catalog = resolve(&old, None).unwrap();
    assert_eq!(catalog.names, ["INK_SACK", "STONE", "WOOD"]);
    assert_eq!(catalog.minecraft_version, None);
    assert_eq!(catalog.source.kind, MaterialSourceKind::Core);
    let modern = area.dir("modern");
    direct(
        &modern,
        &material_class(
            "org/bukkit/Material",
            &["STONE", "OAK_PLANKS", "LEGACY_WOOD"],
        ),
        Some("1.16.2"),
    );
    let catalog = resolve(&modern, None).unwrap();
    assert_eq!(catalog.names, ["LEGACY_WOOD", "OAK_PLANKS", "STONE"]);
    assert_eq!(catalog.minecraft_version.as_deref(), Some("1.16.2"));
}

#[test]
fn refuses_malformed_wrong_duplicate_and_oversized_classes() {
    let bytes = material_class("org/bukkit/Material", &["STONE"]);
    for len in 0..bytes.len() {
        assert!(class::names(&bytes[..len]).is_none());
    }
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(class::names(&trailing).is_none());
    assert!(class::names(&material_class("org/bukkit/NotMaterial", &["STONE"])).is_none());
    assert!(class::names(&material_class("org/bukkit/Material", &["STONE", "STONE"])).is_none());
    assert!(class::names(&material_class("org/bukkit/Material", &["bad"])).is_none());
    assert!(class::names(&vec![0; class::MAX_CLASS as usize + 1]).is_none());
    let area = TestArea::new();
    let root = area.dir("bad");
    direct(&root, &bytes[..bytes.len() - 1], None);
    assert_eq!(resolve(&root, None), Err(MaterialError::InvalidSource));
}

#[test]
fn exact_api_metadata_and_ambiguous_cache_sets() {
    let area = TestArea::new();
    let root = area.dir("paper");
    let home = area.dir("home");
    wrapper(&root, "1.21.4", None);
    let other = home.join(".m2/repository/io/papermc/paper/paper-api/1.21.7-R0.1-SNAPSHOT/paper-api-1.21.7-R0.1-SNAPSHOT.jar");
    api_jar(
        &other,
        Some("version=1.21.7-R0.1-SNAPSHOT"),
        &["BIRCH_PLANKS"],
    );
    assert_eq!(resolve(&root, Some(&home)), Err(MaterialError::NoSource));
    let jar = "paper-api-1.21.4-R0.1-SNAPSHOT.jar";
    let mvn = home
        .join(".m2/repository/io/papermc/paper/paper-api/1.21.4-R0.1-SNAPSHOT")
        .join(jar);
    api_jar(&mvn, Some("version=1.21.7-R0.1-SNAPSHOT"), &["STONE"]);
    assert_eq!(
        resolve(&root, Some(&home)),
        Err(MaterialError::InvalidSource)
    );
    api_jar(&mvn, Some("version=1.21.4-R0.1-SNAPSHOT"), &["STONE"]);
    assert_eq!(
        resolve(&root, Some(&home)).unwrap().source.kind,
        MaterialSourceKind::Maven
    );
    let gradle = home
        .join(".gradle/caches/modules-2/files-2.1/io.papermc.paper/paper-api/1.21.4-R0.1-SNAPSHOT")
        .join("a".repeat(40))
        .join(jar);
    api_jar(&gradle, Some("version=1.21.4-R0.1-SNAPSHOT"), &["DIRT"]);
    assert_eq!(resolve(&root, Some(&home)), Err(MaterialError::Ambiguous));
    let local = root
        .join("libraries/io/papermc/paper/paper-api/1.21.4-R0.1-SNAPSHOT")
        .join(jar);
    api_jar(
        &local,
        Some("version=1.21.4-R0.1-SNAPSHOT"),
        &["STONE", "DIRT"],
    );
    assert_eq!(
        resolve(&root, Some(&home)).unwrap().source.kind,
        MaterialSourceKind::BuildLibrary
    );
}

#[test]
fn declared_modern_paper_build_requires_exact_checksum_not_nearest() {
    let area = TestArea::new();
    let root = area.dir("paper");
    let home = area.dir("home");
    let version = "26.2.build.135-stable";
    let relative = format!("io/papermc/paper/paper-api/{version}/paper-api-{version}.jar");
    let path = home.join(".m2/repository").join(&relative);
    api_jar(&path, None, &["DIAMOND_BLOCK"]);
    let digest = Sha256::digest(fs::read(&path).unwrap())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    wrapper(
        &root,
        "26.2",
        Some(&format!(
            "{digest}\tio.papermc.paper:paper-api:{version}\t{relative}\n"
        )),
    );
    assert_eq!(
        resolve(&root, Some(&home)).unwrap().names,
        ["DIAMOND_BLOCK"]
    );
    api_jar(&path, None, &["STONE"]);
    assert_eq!(resolve(&root, Some(&home)), Err(MaterialError::NoSource));
    let library_path = root.join("libraries").join(&relative);
    api_jar(&library_path, None, &["STONE"]);
    assert_eq!(
        resolve(&root, Some(&home)),
        Err(MaterialError::InvalidSource)
    );
}

#[test]
fn ambiguous_core_and_vanilla_do_not_use_cache() {
    let area = TestArea::new();
    let root = area.dir("build");
    direct(
        &root,
        &material_class("org/bukkit/Material", &["STONE"]),
        None,
    );
    fs::copy(root.join("server.jar"), root.join("another.jar")).unwrap();
    assert_eq!(resolve(&root, None), Err(MaterialError::Ambiguous));
    fs::remove_file(root.join("another.jar")).unwrap();
    write_jar(
        &root.join("server.jar"),
        &[
            (
                "META-INF/MANIFEST.MF",
                b"Manifest-Version: 1.0\nMain-Class: net.minecraft.server.Main\n\n",
            ),
            ("net/minecraft/server/Main.class", b"marker"),
        ],
    );
    assert_eq!(resolve(&root, None), Err(MaterialError::UnsupportedCore));
}

#[test]
fn completion_requires_core_declared_bytes_not_matching_version_alone() {
    let area = TestArea::new();
    let root = area.dir("build");
    let version = "1.21.4-R0.1-SNAPSHOT";
    let relative = format!("io/papermc/paper/paper-api/{version}/paper-api-{version}.jar");
    let library_path = root.join("libraries").join(&relative);
    api_jar(
        &library_path,
        Some(&format!("version={version}\n")),
        &["STONE"],
    );
    wrapper(&root, "1.21.4", None);
    assert_eq!(
        resolve_with_policy(&root, None, true),
        Err(MaterialError::NoSource)
    );

    let digest = Sha256::digest(fs::read(&library_path).unwrap())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    wrapper(
        &root,
        "1.21.4",
        Some(&format!(
            "{digest}\tio.papermc.paper:paper-api:{version}\t{relative}\n"
        )),
    );
    assert_eq!(
        resolve_with_policy(&root, None, true).unwrap().names,
        ["STONE"]
    );
    api_jar(&library_path, None, &["DIAMOND_BLOCK"]);
    assert_eq!(
        resolve_with_policy(&root, None, true),
        Err(MaterialError::InvalidSource)
    );
}
