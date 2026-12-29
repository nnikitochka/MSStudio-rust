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

fn class_file(owner: &str, parent: &str, flags: u16, fields: &[(&str, &str, u16)]) -> Vec<u8> {
    let mut out = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 65];
    u16(&mut out, 5 + 2 * fields.len() as u16);
    utf8(&mut out, owner.as_bytes()); // 1
    out.extend([7, 0, 1]); // 2 = this_class
    utf8(&mut out, parent.as_bytes()); // 3
    out.extend([7, 0, 3]); // 4 = super_class
    for (name, descriptor, _) in fields {
        utf8(&mut out, name.as_bytes());
        utf8(&mut out, descriptor.as_bytes());
    }
    for value in [flags, 2, 4, 0, fields.len() as u16] {
        u16(&mut out, value);
    }
    for (i, (_, _, flags)) in fields.iter().enumerate() {
        let name_index = 5 + 2 * i as u16;
        for value in [*flags, name_index, name_index + 1, 0] {
            u16(&mut out, value);
        }
    }
    for value in [0, 0] {
        u16(&mut out, value);
    } // 0 methods/attributes
    out
}

fn enum_class(owner: &str, descriptor: &str, names: &[&str]) -> Vec<u8> {
    let mut fields = names
        .iter()
        .map(|name| (*name, descriptor, 0x4019))
        .collect::<Vec<_>>();
    let values_descriptor = format!("[{descriptor}");
    fields.push(("$VALUES", &values_descriptor, 0x101a));
    class_file(owner, "java/lang/Enum", 0x4031, &fields)
}

fn material_class(owner: &str, names: &[&str]) -> Vec<u8> {
    enum_class(owner, "Lorg/bukkit/Material;", names)
}

fn catalog_names(kind: CatalogKind, bytes: &[u8]) -> Option<Vec<String>> {
    class::names(bytes, class::ClassSpec::for_kind(kind))
}

fn material_names(bytes: &[u8]) -> Option<Vec<String>> {
    catalog_names(CatalogKind::Materials, bytes)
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
    direct_classes(root, &[("org/bukkit/Material.class", class)], version);
}

fn direct_classes(root: &Path, classes: &[(&str, &[u8])], version: Option<&str>) {
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\nMain-Class: org.bukkit.craftbukkit.Main\nImplementation-Version: git-Spigot-test\n\n"),
        ("org/bukkit/craftbukkit/Main.class", b"marker"),
    ];
    entries.extend_from_slice(classes);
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
        assert!(material_names(&bytes[..len]).is_none());
    }
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(material_names(&trailing).is_none());
    assert!(material_names(&material_class("org/bukkit/NotMaterial", &["STONE"])).is_none());
    assert!(material_names(&material_class("org/bukkit/Material", &["STONE", "STONE"])).is_none());
    assert!(material_names(&material_class("org/bukkit/Material", &["bad"])).is_none());
    assert!(material_names(&vec![0; class::MAX_CLASS as usize + 1]).is_none());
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
        resolve_with_policy(&root, None, true, CatalogKind::Materials),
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
        resolve_with_policy(&root, None, true, CatalogKind::Materials)
            .unwrap()
            .names,
        ["STONE"]
    );
    api_jar(&library_path, None, &["DIAMOND_BLOCK"]);
    assert_eq!(
        resolve_with_policy(&root, None, true, CatalogKind::Materials),
        Err(MaterialError::InvalidSource)
    );
}

#[test]
fn exact_dynamic_class_shapes_and_public_constants() {
    let area = TestArea::new();
    let particle_owner = "org/bukkit/Particle";
    let particle_desc = "Lorg/bukkit/Particle;";
    let effect_owner = "org/bukkit/potion/PotionEffectType";
    let effect_desc = "Lorg/bukkit/potion/PotionEffectType;";
    let sound_owner = "org/bukkit/Sound";
    let sound_desc = "Lorg/bukkit/Sound;";
    let old = area.dir("old-api");
    let particle = enum_class(particle_owner, particle_desc, &["REDSTONE", "SMOKE_NORMAL"]);
    let effects = class_file(
        effect_owner,
        "java/lang/Object",
        0x0421,
        &[
            ("SLOW_DIGGING", effect_desc, 0x0019),
            ("SPEED", effect_desc, 0x0019),
            ("CACHE", effect_desc, 0x001a),    // private static final
            ("ID", "I", 0x0019),               // unrelated public static final
            ("INSTANCE", effect_desc, 0x0001), // instance field
        ],
    );
    let sound = enum_class(sound_owner, sound_desc, &["ENTITY_PIG_AMBIENT"]);
    direct_classes(
        &old,
        &[
            ("org/bukkit/Particle.class", &particle),
            ("org/bukkit/potion/PotionEffectType.class", &effects),
            ("org/bukkit/Sound.class", &sound),
        ],
        Some("1.13.1"),
    );
    assert_eq!(
        resolve_with_policy(&old, None, true, CatalogKind::Particles)
            .unwrap()
            .names,
        ["REDSTONE", "SMOKE_NORMAL"]
    );
    assert_eq!(
        resolve_with_policy(&old, None, true, CatalogKind::PotionEffects)
            .unwrap()
            .names,
        ["SLOW_DIGGING", "SPEED"]
    );
    assert_eq!(
        resolve_with_policy(&old, None, true, CatalogKind::BukkitSounds)
            .unwrap()
            .names,
        ["ENTITY_PIG_AMBIENT"]
    );
    assert_eq!(
        resolve_with_policy(&old, None, true, CatalogKind::Materials),
        Err(MaterialError::NoSource)
    );

    let modern = area.dir("modern-api");
    let particle = enum_class(particle_owner, particle_desc, &["DUST", "SMOKE"]);
    let effects = class_file(
        effect_owner,
        "java/lang/Object",
        0x0421,
        &[
            ("MINING_FATIGUE", effect_desc, 0x0019),
            ("SPEED", effect_desc, 0x0019),
        ],
    );
    let sound = class_file(
        sound_owner,
        "java/lang/Object",
        0x0601,
        &[
            ("BLOCK_VAULT_OPEN_SHUTTER", sound_desc, 0x0019),
            ("IGNORED", "Ljava/lang/String;", 0x0019),
        ],
    );
    direct_classes(
        &modern,
        &[
            ("org/bukkit/Particle.class", &particle),
            ("org/bukkit/potion/PotionEffectType.class", &effects),
            ("org/bukkit/Sound.class", &sound),
        ],
        Some("26.2"),
    );
    let catalog = resolve_with_policy(&modern, None, true, CatalogKind::Particles).unwrap();
    assert_eq!(catalog.names, ["DUST", "SMOKE"]);
    assert_eq!(catalog.minecraft_version.as_deref(), Some("26.2"));
    assert_eq!(catalog.source.kind, MaterialSourceKind::Core);
    assert_eq!(
        resolve_with_policy(&modern, None, true, CatalogKind::PotionEffects)
            .unwrap()
            .names,
        ["MINING_FATIGUE", "SPEED"]
    );
    assert_eq!(
        resolve_with_policy(&modern, None, true, CatalogKind::BukkitSounds)
            .unwrap()
            .names,
        ["BLOCK_VAULT_OPEN_SHUTTER"]
    );
}

#[test]
fn dynamic_catalog_rejects_wrong_owner_shape_flags_descriptor_and_duplicates() {
    let owner = "org/bukkit/Particle";
    let desc = "Lorg/bukkit/Particle;";
    let kind = CatalogKind::Particles;
    let valid = enum_class(owner, desc, &["DUST"]);
    for len in 0..valid.len() {
        assert!(catalog_names(kind, &valid[..len]).is_none());
    }
    let mut trailing = valid.clone();
    trailing.push(0);
    assert!(catalog_names(kind, &trailing).is_none());
    assert!(catalog_names(CatalogKind::Materials, &valid).is_none());
    for bad in [
        class_file(owner, "java/lang/Object", 0x4031, &[("DUST", desc, 0x4019)]),
        class_file(owner, "java/lang/Enum", 0x4030, &[("DUST", desc, 0x4019)]),
        class_file(owner, "java/lang/Enum", 0x4031, &[("DUST", desc, 0x401b)]),
        class_file(owner, "java/lang/Enum", 0x4031, &[("DUST", "I", 0x4019)]),
        enum_class(owner, desc, &["DUST", "DUST"]),
        enum_class(owner, desc, &["invalid_name"]),
    ] {
        assert!(catalog_names(kind, &bad).is_none());
    }
    let owner = "org/bukkit/potion/PotionEffectType";
    let desc = "Lorg/bukkit/potion/PotionEffectType;";
    let kind = CatalogKind::PotionEffects;
    let valid = class_file(owner, "java/lang/Object", 0x0421, &[("SPEED", desc, 0x19)]);
    assert_eq!(catalog_names(kind, &valid).unwrap(), ["SPEED"]);
    for len in 0..valid.len() {
        assert!(catalog_names(kind, &valid[..len]).is_none());
    }
    for bad in [
        class_file(owner, "java/lang/Object", 0x0601, &[("SPEED", desc, 0x19)]),
        class_file(owner, "java/lang/Object", 0x0021, &[("SPEED", desc, 0x19)]),
        class_file(
            owner,
            "java/lang/Object",
            0x0421,
            &[("SPEED", desc, 0x4019)],
        ),
        class_file(owner, "java/lang/Object", 0x0421, &[("SPEED", desc, 0x1b)]),
        class_file(owner, "java/lang/Object", 0x0421, &[("SPEED", "I", 0x19)]),
        class_file(
            owner,
            "java/lang/Object",
            0x0421,
            &[("SPEED", desc, 0x19), ("SPEED", desc, 0x19)],
        ),
    ] {
        assert!(catalog_names(kind, &bad).is_none());
    }
    let owner = "org/bukkit/Sound";
    let desc = "Lorg/bukkit/Sound;";
    let invalid = class_file(
        owner,
        "java/lang/Object",
        0x0421,
        &[("TEST_SOUND", desc, 0x19)],
    );
    assert!(catalog_names(CatalogKind::BukkitSounds, &invalid).is_none());

    let area = TestArea::new();
    let root = area.dir("wrong-owner");
    direct_classes(
        &root,
        &[("org/bukkit/Particle.class", &invalid)],
        Some("1.21.4"),
    );
    assert_eq!(
        resolve_with_policy(&root, None, true, CatalogKind::Particles),
        Err(MaterialError::InvalidSource)
    );
}

#[test]
fn declared_dynamic_api_only_uses_exact_local_bytes_and_missing_class_is_unavailable() {
    let area = TestArea::new();
    let root = area.dir("paper-dynamic");
    let home = area.dir("home");
    let version = "1.21.4-R0.1-SNAPSHOT";
    let relative = format!("io/papermc/paper/paper-api/{version}/paper-api-{version}.jar");
    let library_path = root.join("libraries").join(&relative);
    let global_path = home.join(".m2/repository").join(&relative);
    let particle = enum_class("org/bukkit/Particle", "Lorg/bukkit/Particle;", &["DUST"]);
    let potion = class_file(
        "org/bukkit/potion/PotionEffectType",
        "java/lang/Object",
        0x0421,
        &[("SPEED", "Lorg/bukkit/potion/PotionEffectType;", 0x19)],
    );
    write_jar(
        &library_path,
        &[
            ("org/bukkit/Particle.class", &particle),
            ("org/bukkit/potion/PotionEffectType.class", &potion),
        ],
    );
    let digest = Sha256::digest(fs::read(&library_path).unwrap())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    wrapper(&root, "1.21.4", None);
    assert_eq!(
        resolve_with_policy(&root, None, true, CatalogKind::Particles),
        Err(MaterialError::NoSource)
    );
    wrapper(
        &root,
        "1.21.4",
        Some(&format!(
            "{digest}\tio.papermc.paper:paper-api:{version}\t{relative}\n"
        )),
    );
    let catalog = resolve_with_policy(&root, None, true, CatalogKind::Particles).unwrap();
    assert_eq!(catalog.names, ["DUST"]);
    assert_eq!(catalog.source.kind, MaterialSourceKind::BuildLibrary);
    assert_eq!(catalog.source.api_version.as_deref(), Some(version));
    assert_eq!(
        resolve_with_policy(&root, None, true, CatalogKind::PotionEffects)
            .unwrap()
            .names,
        ["SPEED"]
    );
    assert_eq!(
        resolve_with_policy(&root, None, true, CatalogKind::BukkitSounds),
        Err(MaterialError::NoSource)
    );
    fs::create_dir_all(global_path.parent().unwrap()).unwrap();
    fs::copy(&library_path, &global_path).unwrap();
    fs::remove_file(&library_path).unwrap();
    // Даже при доступном глобальном кэше с тем же SHA-256 контекст
    // строгой политики не может поменять источник на домашний JAR.
    assert_eq!(
        resolve_with_policy(&root, Some(&home), true, CatalogKind::Particles),
        Err(MaterialError::NoSource)
    );
    write_jar(
        &library_path,
        &[(
            "org/bukkit/Particle.class",
            &enum_class("org/bukkit/Particle", "Lorg/bukkit/Particle;", &["SMOKE"]),
        )],
    );
    assert_eq!(
        resolve_with_policy(&root, None, true, CatalogKind::Particles),
        Err(MaterialError::InvalidSource)
    );
}

fn file_sha256(path: &Path) -> String {
    Sha256::digest(fs::read(path).unwrap())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn paperclip(root: &Path, properties: &[u8]) {
    write_jar(
        &root.join("server.jar"),
        &[
            (
                "META-INF/MANIFEST.MF",
                b"Manifest-Version: 1.0\nMain-Class: io.papermc.paperclip.Paperclip\n\n",
            ),
            ("io/papermc/paperclip/Paperclip.class", b"marker"),
            ("patch.properties", properties),
        ],
    );
}

#[test]
fn legacy_paperclip_reads_only_pinned_local_runtime_and_rechecks_cached_result() {
    let area = TestArea::new();
    let root = area.dir("fixture");
    let relative = "cache/patched_1.16.5.jar";
    let jar = root.join(relative);
    api_jar(&jar, None, &["BOOK", "WOOD"]);
    let digest = file_sha256(&jar).to_ascii_uppercase();
    let properties = format!("# fixture\r\nversion=1.16.5\r\npatchedHash={digest}\r\n");
    paperclip(&root, properties.as_bytes());
    let load = |root: &Path| resolve_with_policy(root, None, true, CatalogKind::Materials);
    for _ in 0..2 {
        let catalog = load(&root).unwrap();
        assert_eq!(catalog.names, ["BOOK", "WOOD"]);
        assert_eq!(catalog.source.jar, jar);
        assert_eq!(catalog.core, ServerCoreKind::Paperclip);
    }

    let second = area.dir("second-root");
    paperclip(&second, properties.as_bytes());
    api_jar(&second.join("cache/unrelated.jar"), None, &["BOOK", "WOOD"]);
    assert_eq!(load(&second), Err(MaterialError::NoSource));

    // Та же версия, но уже другие байты по тому же пути.
    api_jar(&jar, None, &["STONE"]);
    assert_eq!(load(&root), Err(MaterialError::InvalidSource));
    let next = file_sha256(&jar);
    let properties = format!("version=1.16.5\npatchedHash={next}\n");
    paperclip(&root, properties.as_bytes());
    assert_eq!(load(&root).unwrap().names, ["STONE"]);
    fs::write(root.join("paperclip.properties"), b"version=1.2.3").unwrap();
    assert_eq!(load(&root), Err(MaterialError::NoSource));

    #[cfg(unix)]
    {
        // Объявляем именно эту контрольную сумму: отказ обязан произойти
        // из-за ссылки, а не случайно из-за разных байтов.
        paperclip(&second, properties.as_bytes());
        std::os::unix::fs::symlink(&jar, second.join(relative)).unwrap();
        assert_eq!(load(&second), Err(MaterialError::InvalidSource));
        let linked_parent = area.dir("linked-cache");
        paperclip(&linked_parent, properties.as_bytes());
        std::os::unix::fs::symlink(root.join("cache"), linked_parent.join("cache")).unwrap();
        assert!(load(&linked_parent).is_err());
    }
}

#[test]
fn legacy_paperclip_rejects_ambiguous_properties_paths_and_excessive_sizes() {
    let area = TestArea::new();
    let root = area.dir("invalid");
    let jar = root.join("cache/patched_1.2.jar");
    api_jar(&jar, None, &["TEST"]);
    let digest = file_sha256(&jar);
    let load = || resolve_with_policy(&root, None, true, CatalogKind::Materials);
    for body in [
        format!("version=../1.2\npatchedHash={digest}"),
        format!("version=1.2\nversion=1.2\npatchedHash={digest}"),
        format!("version=1.2\npatchedHash={digest}\npatchedHash={digest}"),
        format!("version=1.2\npatchedHash={digest}\nver\\u0073ion=1.3"),
        "version=1.2\npatchedHash=invalid".to_owned(),
        format!(
            "version=1.2\npatchedHash={digest}\n#{}",
            "x".repeat(16 * 1024)
        ),
    ] {
        paperclip(&root, body.as_bytes());
        assert_eq!(load(), Err(MaterialError::InvalidSource));
    }
    paperclip(
        &root,
        format!("version=1.2\npatchedHash={digest}").as_bytes(),
    );
    fs::OpenOptions::new()
        .write(true)
        .open(jar)
        .unwrap()
        .set_len(crate::projects::artifact_zip::MAX_JAR_SIZE + 1)
        .unwrap();
    assert_eq!(load(), Err(MaterialError::InvalidSource));
}
