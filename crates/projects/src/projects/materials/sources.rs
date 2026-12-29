//! Доступ к ограниченному набору JAR и выбор точного API-источника.
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use crate::project_files::{registered_child_directories, safe_open};

use sha2::{Digest, Sha256};

use super::{
    CatalogKind, MaterialError, MaterialSource, MaterialSourceKind, ServerCore, ServerCoreKind,
    class,
};
use crate::projects::{artifact_stamp::FileStamp, artifact_zip, server_core};

const MAX_READ: u64 = 64 * 1024 * 1024;
const MAX_LIBRARY_LIST: u64 = 128 * 1024;
const LIBRARIES: &[u8] = b"META-INF/libraries.list";
const MAX_METADATA: u64 = 16 * 1024;
const MAX_GRADLE_ENTRIES: usize = 24;
type Data = (MaterialSource, Vec<String>);

#[derive(Clone, Copy)]
struct Family {
    group: &'static str,
    artifact: &'static str,
    properties: &'static [u8],
}

impl Family {
    fn for_core(kind: ServerCoreKind) -> Option<Self> {
        let (group, artifact, properties): (_, _, &[u8]) = match kind {
            ServerCoreKind::CraftBukkit => (
                "org.bukkit",
                "bukkit",
                b"META-INF/maven/org.bukkit/bukkit/pom.properties",
            ),
            ServerCoreKind::Spigot => (
                "org.spigotmc",
                "spigot-api",
                b"META-INF/maven/org.spigotmc/spigot-api/pom.properties",
            ),
            ServerCoreKind::Paper => (
                "io.papermc.paper",
                "paper-api",
                b"META-INF/maven/io.papermc.paper/paper-api/pom.properties",
            ),
            ServerCoreKind::Leaf => (
                "cn.dreeam.leaf",
                "leaf-api",
                b"META-INF/maven/cn.dreeam.leaf/leaf-api/pom.properties",
            ),
            ServerCoreKind::Purpur => (
                "org.purpurmc.purpur",
                "purpur-api",
                b"META-INF/maven/org.purpurmc.purpur/purpur-api/pom.properties",
            ),
            ServerCoreKind::Folia => (
                "dev.folia",
                "folia-api",
                b"META-INF/maven/dev.folia/folia-api/pom.properties",
            ),
            _ => return None,
        };
        Some(Self {
            group,
            artifact,
            properties,
        })
    }

    fn mvn_path(self, version: &str) -> PathBuf {
        PathBuf::from(self.group.replace('.', "/"))
            .join(self.artifact)
            .join(version)
    }

    fn version(self, core: &ServerCore) -> Option<String> {
        let mc = core.minecraft_version.as_deref()?;
        // Только точная стабильная версия: не диапазон/префикс/путь из JAR.
        if self.group.is_empty()
            || mc.len() > 40
            || !mc
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            || !mc.contains('.')
        {
            return None;
        }
        Some(format!("{mc}-R0.1-SNAPSHOT"))
    }

    fn valid_declared_version(self, mc: &str, version: &str) -> bool {
        if version == format!("{mc}-R0.1-SNAPSHOT") {
            return true;
        }
        if !matches!(
            self.group,
            "io.papermc.paper" | "cn.dreeam.leaf" | "org.purpurmc.purpur" | "dev.folia"
        ) {
            return false;
        }
        let Some((build, channel)) = version
            .strip_prefix(&format!("{mc}.build."))
            .and_then(|value| value.split_once('-'))
        else {
            return false;
        };
        !build.is_empty()
            && build.len() <= 12
            && build.bytes().all(|b| b.is_ascii_digit())
            && matches!(channel, "stable" | "alpha" | "beta")
    }

    fn matches(self, bytes: &[u8], version: &str) -> bool {
        let Ok(text) = std::str::from_utf8(bytes) else {
            return false;
        };
        let (mut group, mut artifact, mut found_version) = (None, None, None);
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return false;
            };
            let slot = match key.trim() {
                "groupId" => &mut group,
                "artifactId" => &mut artifact,
                "version" => &mut found_version,
                _ => continue,
            };
            if slot.replace(value.trim()).is_some() {
                return false;
            }
        }
        found_version == Some(version)
            && group.is_none_or(|value| value == self.group)
            && artifact.is_none_or(|value| value == self.artifact)
    }
}

fn invalid(_: io::Error) -> MaterialError {
    MaterialError::InvalidSource
}

fn read_names(
    file: &File,
    remaining: &mut u64,
    api: Option<(Family, &str)>,
    spec: class::ClassSpec,
) -> Result<Option<Vec<String>>, MaterialError> {
    let mut entries = artifact_zip::read_selected(file, remaining, |name| {
        if name == spec.entry {
            Some((spec.entry, class::MAX_CLASS))
        } else {
            api.filter(|(family, _)| name == family.properties)
                .map(|(family, _)| (family.properties, MAX_METADATA))
        }
    })
    .map_err(invalid)?;
    if let Some((family, version)) = api
        && !entries
            .get(family.properties)
            .is_some_and(|bytes| family.matches(bytes, version))
    {
        return Err(MaterialError::InvalidSource);
    }
    entries
        .remove(spec.entry)
        .map(|bytes| class::names(&bytes, spec).ok_or(MaterialError::InvalidSource))
        .transpose()
}

#[derive(Debug)]
struct DeclaredLibrary {
    version: String,
    checksum: [u8; 32],
}

fn declared_library(
    bytes: &[u8],
    family: Family,
    core: &ServerCore,
) -> Result<Option<DeclaredLibrary>, MaterialError> {
    let Some(mc) = core
        .minecraft_version
        .as_deref()
        .filter(|_| family.version(core).is_some())
    else {
        return Ok(None);
    };
    let text = std::str::from_utf8(bytes).map_err(|_| MaterialError::InvalidSource)?;
    let mut found = None;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let mut parts = line.split('\t');
        let Some((digest, coordinate, path)) = parts
            .next()
            .zip(parts.next())
            .zip(parts.next())
            .map(|((a, b), c)| (a, b, c))
        else {
            return Err(MaterialError::InvalidSource);
        };
        if parts.next().is_some() {
            return Err(MaterialError::InvalidSource);
        }
        let mut coordinate = coordinate.split(':');
        if coordinate.next() != Some(family.group) || coordinate.next() != Some(family.artifact) {
            continue;
        }
        let version = coordinate.next().ok_or(MaterialError::InvalidSource)?;
        if coordinate.next().is_some()
            || !family.valid_declared_version(mc, version)
            || path
                != format!(
                    "{}/{}/{version}/{}-{version}.jar",
                    family.group.replace('.', "/"),
                    family.artifact,
                    family.artifact
                )
            || found.is_some()
        {
            return Err(MaterialError::InvalidSource);
        }
        let checksum = parse_digest(digest)?;
        found = Some(DeclaredLibrary {
            version: version.to_owned(),
            checksum,
        });
    }
    Ok(found)
}

pub(super) fn parse_digest(digest: &str) -> Result<[u8; 32], MaterialError> {
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(MaterialError::InvalidSource);
    }
    let mut checksum = [0; 32];
    for (i, byte) in checksum.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&digest[2 * i..2 * i + 2], 16)
            .map_err(|_| MaterialError::InvalidSource)?;
    }
    Ok(checksum)
}

pub(super) fn read(
    root: &Path,
    home: Option<&Path>,
    core: &ServerCore,
    require_declared: bool,
    catalog: CatalogKind,
) -> Result<Data, MaterialError> {
    let family = Family::for_core(core.kind);
    if family.is_none() && core.kind != ServerCoreKind::Paperclip {
        return Err(MaterialError::UnsupportedCore);
    }
    let spec = class::ClassSpec::for_kind(catalog);
    let file = safe_open::open_regular_file(root, &core.jar).map_err(invalid)?;
    let before = FileStamp::for_file(&file).map_err(invalid)?;
    let mut remaining = MAX_READ;
    // Подтверждаем заново на том же fd, с которого читаем класс/список.
    let checked =
        server_core::jar::inspect(&file, &mut remaining, core.jar.clone()).map_err(invalid)?;
    if checked.as_ref() != Some(core) {
        return Err(MaterialError::InvalidSource);
    }
    let data = if core.kind == ServerCoreKind::Paperclip {
        super::legacy_paperclip::read(root, core, &file, &mut remaining, catalog)?
    } else if let Some(names) = read_names(&file, &mut remaining, None, spec)? {
        (
            MaterialSource {
                kind: MaterialSourceKind::Core,
                jar: root.join(&core.jar),
                api_version: None,
            },
            names,
        )
    } else {
        let entries = artifact_zip::read_selected(&file, &mut remaining, |name| {
            (name == LIBRARIES).then_some((LIBRARIES, MAX_LIBRARY_LIST))
        })
        .map_err(invalid)?;
        let family = family.ok_or(MaterialError::UnsupportedCore)?;
        let declared = entries
            .get(LIBRARIES)
            .map(|bytes| declared_library(bytes, family, core))
            .transpose()?
            .flatten();
        // Форки и контекстное дополнение не могут использовать предположительную
        // версию API из имени ядра или глобального кэша.
        if (require_declared
            || matches!(
                core.kind,
                ServerCoreKind::Leaf | ServerCoreKind::Purpur | ServerCoreKind::Folia
            ))
            && declared.is_none()
        {
            return Err(MaterialError::NoSource);
        }
        from_api(
            root,
            if require_declared { None } else { home },
            family,
            core,
            declared.as_ref(),
            remaining,
            catalog,
        )?
    };
    let current = safe_open::open_regular_file(root, &core.jar).map_err(invalid)?;
    if before != FileStamp::for_file(&file).map_err(invalid)?
        || before != FileStamp::for_file(&current).map_err(invalid)?
    {
        return Err(MaterialError::InvalidSource);
    }
    Ok(data)
}

pub(super) fn pinned_names(
    file: &File,
    remaining: &mut u64,
    catalog: CatalogKind,
) -> Result<Vec<String>, MaterialError> {
    read_names(file, remaining, None, class::ClassSpec::for_kind(catalog))?
        .ok_or(MaterialError::NoSource)
}

pub(super) fn checksum_matches(
    mut file: &File,
    stamp: &FileStamp,
    remaining: &mut u64,
    expected: &[u8; 32],
) -> Result<bool, MaterialError> {
    if stamp.len() > (*remaining).min(artifact_zip::MAX_JAR_SIZE) {
        return Err(MaterialError::InvalidSource);
    }
    file.seek(SeekFrom::Start(0)).map_err(invalid)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0; 32 * 1024];
    let mut length = stamp.len();
    while length > 0 {
        let count = length.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..count]).map_err(invalid)?;
        hasher.update(&buffer[..count]);
        length -= count as u64;
        *remaining -= count as u64;
    }
    if FileStamp::for_file(file).map_err(invalid)? != *stamp {
        return Err(MaterialError::InvalidSource);
    }
    Ok(&hasher.finalize()[..] == expected)
}

struct CandidateReader<'a> {
    family: Family,
    version: &'a str,
    remaining: u64,
    found: Option<(Data, FileStamp)>,
    checksum: Option<&'a [u8; 32]>,
    catalog: CatalogKind,
}

impl CandidateReader<'_> {
    fn consider(
        &mut self,
        root: &Path,
        relative: &Path,
        kind: MaterialSourceKind,
    ) -> Result<(), MaterialError> {
        let file = match safe_open::open_regular_file(root, relative) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(invalid(error)),
        };
        let before = FileStamp::for_file(&file).map_err(invalid)?;
        let api = if let Some(checksum) = self.checksum {
            if !checksum_matches(&file, &before, &mut self.remaining, checksum)? {
                // У кэшей SNAPSHOT возможна другая ревизия. Берём только
                // байты с объявленным хешем; реальная библиотека сборки
                // при несовпадении означает отказ, не скрытый fallback.
                return if kind == MaterialSourceKind::BuildLibrary {
                    Err(MaterialError::InvalidSource)
                } else {
                    Ok(())
                };
            }
            None
        } else {
            Some((self.family, self.version))
        };
        let names = read_names(
            &file,
            &mut self.remaining,
            api,
            class::ClassSpec::for_kind(self.catalog),
        )?
        .ok_or(if self.catalog == CatalogKind::Materials {
            MaterialError::InvalidSource
        } else {
            MaterialError::NoSource
        })?;
        if before
            != FileStamp::for_file(&safe_open::open_regular_file(root, relative).map_err(invalid)?)
                .map_err(invalid)?
        {
            return Err(MaterialError::InvalidSource);
        }
        if let Some(((_, previous), _)) = &self.found {
            if previous != &names {
                return Err(MaterialError::Ambiguous);
            }
        } else {
            self.found = Some((
                (
                    MaterialSource {
                        kind,
                        jar: root.join(relative),
                        api_version: Some(self.version.to_owned()),
                    },
                    names,
                ),
                before,
            ));
        }
        Ok(())
    }

    fn finish(self) -> Result<Data, MaterialError> {
        let ((source, names), stamp) = self.found.ok_or(MaterialError::NoSource)?;
        let parent = source.jar.parent().ok_or(MaterialError::InvalidSource)?;
        let name = source.jar.file_name().ok_or(MaterialError::InvalidSource)?;
        let current = safe_open::open_regular_file(parent, Path::new(name)).map_err(invalid)?;
        if stamp != FileStamp::for_file(&current).map_err(invalid)? {
            return Err(MaterialError::InvalidSource);
        }
        Ok((source, names))
    }
}

fn from_api(
    root: &Path,
    home: Option<&Path>,
    family: Family,
    core: &ServerCore,
    declared: Option<&DeclaredLibrary>,
    remaining: u64,
    catalog: CatalogKind,
) -> Result<Data, MaterialError> {
    let version = declared
        .map(|library| library.version.clone())
        .or_else(|| family.version(core))
        .ok_or(MaterialError::NoSource)?;
    let jar = format!("{}-{version}.jar", family.artifact);
    let mvn = family.mvn_path(&version).join(&jar);
    let mut reader = CandidateReader {
        family,
        version: &version,
        remaining,
        found: None,
        checksum: declared.map(|library| &library.checksum),
        catalog,
    };
    reader.consider(
        root,
        &Path::new("libraries").join(&mvn),
        MaterialSourceKind::BuildLibrary,
    )?;
    if reader.found.is_some() {
        return reader.finish();
    }
    let home = home
        .filter(|home| home.is_absolute())
        .ok_or(MaterialError::NoSource)?;
    reader.consider(
        home,
        &Path::new(".m2/repository").join(&mvn),
        MaterialSourceKind::Maven,
    )?;
    let gradle = home
        .join(".gradle/caches/modules-2/files-2.1")
        .join(family.group)
        .join(family.artifact)
        .join(&version);
    let hashes = registered_child_directories(&gradle, MAX_GRADLE_ENTRIES).map_err(invalid)?;
    for hash in hashes {
        if hash
            .as_os_str()
            .to_str()
            .is_some_and(|name| name.len() == 40 && name.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            reader.consider(&gradle, &hash.join(&jar), MaterialSourceKind::Gradle)?;
        }
    }
    reader.finish()
}
