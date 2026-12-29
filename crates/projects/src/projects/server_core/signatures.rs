use std::path::PathBuf;

use serde::Deserialize;

use super::{
    CoreEvidence as Evidence, ServerCore, ServerCoreKind as Kind, clean_text, jar::JarMetadata,
};

const BUKKIT_MAIN: &str = "org/bukkit/craftbukkit/Main.class";
const PAPERCLIP_MAIN: &str = "io/papermc/paperclip/Main.class";
const PAPERCLIP_LEGACY: &str = "io/papermc/paperclip/Paperclip.class";
const PAPERCLIP_OLD: &str = "com/destroystokyo/paperclip/Paperclip.class";
const LEAPER_MAIN: &str = "cn/dreeam/leaper/Main.class";
const VANILLA_BUNDLER: &str = "net/minecraft/bundler/Main.class";
const VANILLA_MAIN: &str = "net/minecraft/server/Main.class";
const VANILLA_LEGACY: &str = "net/minecraft/server/MinecraftServer.class";
const VELOCITY_MAIN: &str = "com/velocitypowered/proxy/Velocity.class";
const BUNGEE_MAIN: &str = "net/md_5/bungee/Bootstrap.class";
const FABRIC_INSTALLER: &str = "net/fabricmc/installer/ServerLauncher.class";
const FABRIC_LAUNCHER: &str = "net/fabricmc/loader/impl/launch/server/FabricServerLauncher.class";
const FABRIC_OLD: &str = "net/fabricmc/loader/launch/server/FabricServerLauncher.class";
const FORGE_LAUNCHER: &str = "net/minecraftforge/fml/relauncher/ServerLaunchWrapper.class";
const FORGE_OLD: &str = "cpw/mods/fml/relauncher/ServerLaunchWrapper.class";

const PLUGINS: &[&str] = &[
    "plugin.yml",
    "paper-plugin.yml",
    "velocity-plugin.json",
    "bungee.yml",
];

pub(super) static MARKERS: &[&str] = &[
    BUKKIT_MAIN,
    PAPERCLIP_MAIN,
    PAPERCLIP_LEGACY,
    PAPERCLIP_OLD,
    LEAPER_MAIN,
    VANILLA_BUNDLER,
    VANILLA_MAIN,
    VANILLA_LEGACY,
    VELOCITY_MAIN,
    BUNGEE_MAIN,
    FABRIC_INSTALLER,
    FABRIC_LAUNCHER,
    FABRIC_OLD,
    FORGE_LAUNCHER,
    FORGE_OLD,
    PLUGINS[0],
    PLUGINS[1],
    PLUGINS[2],
    PLUGINS[3],
];

#[derive(Default, Deserialize)]
struct GameVersion {
    id: Option<String>,
    protocol_version: Option<u32>,
    java_version: Option<u16>,
}

fn class_path(main: &str) -> Option<String> {
    let main = clean_text(main)?;
    // Имя из манифеста — только ключ поиска внутри ZIP, никогда не путь ФС.
    main.split('.')
        .all(|piece| {
            !piece.is_empty()
                && piece
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$'))
        })
        .then(|| format!("{}.class", main.replace('.', "/")))
}

pub(super) fn is_legacy_paperclip(main: &str) -> bool {
    class_path(main)
        .as_deref()
        .is_some_and(|class| matches!(class, PAPERCLIP_LEGACY | PAPERCLIP_OLD))
}

pub(super) fn recognize(meta: JarMetadata, jar: PathBuf) -> Option<ServerCore> {
    if PLUGINS.iter().any(|marker| meta.has(marker)) {
        return None;
    }
    let main = class_path(meta.field("main-class")?)?;
    let bundle = meta.versions.as_deref().and_then(bundle_entry);
    let bundled_main = meta
        .bundled_main
        .as_deref()
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .map(str::trim);
    if !meta.has(&main) {
        return None;
    }
    let (kind, evidence) = match main.as_str() {
        BUKKIT_MAIN => (bukkit(&meta)?, Evidence::ServerManifest),
        PAPERCLIP_MAIN | PAPERCLIP_LEGACY | PAPERCLIP_OLD => {
            let kind = if bundled_main == Some("org.bukkit.craftbukkit.Main") {
                bundle.and_then(bundled_bukkit)
            } else {
                None
            };
            match kind {
                Some(kind) => (kind, Evidence::BundledDistribution),
                None => (Kind::Paperclip, Evidence::Launcher),
            }
        }
        LEAPER_MAIN
            if bundled_main == Some("org.bukkit.craftbukkit.Main")
                && bundle.and_then(bundled_bukkit) == Some(Kind::Leaf) =>
        {
            (Kind::Leaf, Evidence::BundledDistribution)
        }
        VANILLA_BUNDLER
            if bundled_main == Some("net.minecraft.server.Main")
                && bundle.is_some_and(|(version, path)| bundle_name(version, path, "server")) =>
        {
            (Kind::Vanilla, Evidence::BundledDistribution)
        }
        VANILLA_MAIN | VANILLA_LEGACY => (Kind::Vanilla, Evidence::Launcher),
        VELOCITY_MAIN => (Kind::Velocity, Evidence::Launcher),
        BUNGEE_MAIN => (bungee(&meta)?, Evidence::ServerManifest),
        FABRIC_INSTALLER | FABRIC_LAUNCHER | FABRIC_OLD => (Kind::Fabric, Evidence::Launcher),
        FORGE_LAUNCHER | FORGE_OLD => (Kind::Forge, Evidence::Launcher),
        _ => return None,
    };
    let minecraft = matches!(
        kind,
        Kind::Vanilla
            | Kind::Paper
            | Kind::Paperclip
            | Kind::Purpur
            | Kind::Leaf
            | Kind::Folia
            | Kind::Spigot
            | Kind::CraftBukkit
    );
    let game = minecraft
        .then(|| {
            meta.version
                .as_deref()
                .and_then(|bytes| serde_json::from_slice::<GameVersion>(bytes).ok())
        })
        .flatten()
        .unwrap_or_default();
    let version = game.id.as_deref().and_then(clean_text);
    let bundled_version = if evidence == Evidence::BundledDistribution {
        bundle.map(|entry| entry.0)
    } else {
        None
    };
    // Два источника не должны противоречить друг другу. Версия сборки ядра
    // отдельно и берётся только из собственного серверного манифеста,
    // не из имени JAR и не из манифеста внешней обёртки.
    let conflict = matches!((version, bundled_version), (Some(a), Some(b)) if a != b);
    let minecraft_version = if conflict {
        None
    } else {
        version.or(bundled_version).map(str::to_owned)
    };
    let direct = evidence == Evidence::ServerManifest || kind == Kind::Velocity;
    Some(ServerCore {
        kind,
        evidence,
        jar,
        minecraft_version,
        implementation_version: direct
            .then(|| {
                meta.field("implementation-version")
                    .and_then(clean_text)
                    .map(str::to_owned)
            })
            .flatten(),
        build_number: direct
            .then(|| {
                meta.field("build-number")
                    .and_then(|value| value.parse().ok())
            })
            .flatten(),
        git_commit: direct
            .then(|| {
                meta.field("git-commit")
                    .and_then(clean_text)
                    .map(str::to_owned)
            })
            .flatten(),
        protocol_version: game.protocol_version.filter(|_| !conflict),
        minecraft_java_version: game
            .java_version
            .filter(|v| !conflict && (1..=999).contains(v)),
    })
}

fn bukkit(meta: &JarMetadata) -> Option<Kind> {
    let brand = meta.field("brand-id");
    let version = meta.field("implementation-version").unwrap_or_default();
    match brand {
        Some("papermc:paper") => Some(Kind::Paper),
        Some("papermc:folia") => Some(Kind::Folia),
        Some("purpurmc:purpur") => Some(Kind::Purpur),
        Some("winds-studio:leaf") => Some(Kind::Leaf),
        // Не принимаем неизвестный форк за исходный CraftBukkit.
        Some(_) => None,
        None if version.starts_with("git-Spigot-") => Some(Kind::Spigot),
        None if version.starts_with("git-Bukkit-") || version.starts_with("git-CraftBukkit-") => {
            Some(Kind::CraftBukkit)
        }
        None if version.starts_with("git-Paper-") => Some(Kind::Paper),
        None if version.starts_with("git-Purpur-") => Some(Kind::Purpur),
        None => None,
    }
}

fn bungee(meta: &JarMetadata) -> Option<Kind> {
    let title = meta.field("implementation-title").unwrap_or_default();
    let version = meta.field("implementation-version").unwrap_or_default();
    if matches!(title, "Waterfall" | "Waterfall-Bootstrap") || version.starts_with("git:Waterfall")
    {
        Some(Kind::Waterfall)
    } else if matches!(title, "BungeeCord" | "BungeeCord-Bootstrap")
        || version.starts_with("git:BungeeCord")
    {
        Some(Kind::BungeeCord)
    } else {
        None
    }
}

fn bundle_entry(bytes: &[u8]) -> Option<(&str, &str)> {
    let mut lines = std::str::from_utf8(bytes).ok()?.lines();
    let mut fields = lines.next()?.split('\t');
    let checksum = fields.next()?;
    let version = clean_text(fields.next()?)?;
    let path = fields.next()?;
    (fields.next().is_none()
        && lines.all(|line| line.trim().is_empty())
        && checksum.len() == 64
        && checksum.bytes().all(|byte| byte.is_ascii_hexdigit())
        && version.len() <= 64
        && version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b'+')))
    .then_some((version, path))
}

fn bundle_name(version: &str, path: &str, kind: &str) -> bool {
    path == format!("{version}/{kind}-{version}.jar")
}

fn bundled_bukkit((version, path): (&str, &str)) -> Option<Kind> {
    [
        ("paper", Kind::Paper),
        ("purpur", Kind::Purpur),
        ("folia", Kind::Folia),
        ("leaf", Kind::Leaf),
    ]
    .into_iter()
    .find_map(|(name, kind)| bundle_name(version, path, name).then_some(kind))
}
