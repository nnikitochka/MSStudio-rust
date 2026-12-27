//! Разрешение только графа провайдеров default font, без распаковки на диск.
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Seek},
    sync::Arc,
};

use serde::Deserialize;
use zip::{
    read::{Config, ZipReadOptions},
    unstable::read::ZipIterable,
};

use super::{FontBundle, FontError, FontProvider, GlyphSizeOverride};

pub(super) const VERSION_MARKER: &str = "msstudio-minecraft-font-version";
pub(super) const BUNDLE_LIMIT: u64 = 8 * 1024 * 1024;
const JSON_LIMIT: u64 = 128 * 1024;
const IMAGE_LIMIT: u64 = 512 * 1024;
const HEX_LIMIT: u64 = 4 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 48_000;
pub(super) const MAX_FONT_ENTRIES: usize = 96;
const MAX_PROVIDERS: usize = 64;
const MAX_DEPTH: usize = 8;
const DEFAULT_JSON: &str = "minecraft/font/default.json";
const CLASSIC_ASCII: &str = "minecraft/textures/font/ascii.png";

pub(super) type Resources = BTreeMap<String, Arc<[u8]>>;

fn safe_path(path: &str) -> bool {
    path.len() <= 192
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
                })
        })
}

pub(super) fn resource_limit(name: &str) -> Option<u64> {
    if !safe_path(name) {
        return None;
    }
    if name.starts_with("minecraft/font/") && name.ends_with(".json") {
        Some(JSON_LIMIT)
    } else if name.starts_with("minecraft/textures/font/")
        && name.ends_with(".png")
        && !name.contains("/unicode_page_")
    {
        Some(IMAGE_LIMIT)
    } else if name.starts_with("minecraft/font/") && name.ends_with(".zip") {
        Some(HEX_LIMIT)
    } else {
        None
    }
}

pub(super) fn probe_cache_version(file: impl Read + Seek, version: &str) -> Result<(), FontError> {
    let mut archive =
        ZipIterable::try_new(file, Config::default()).map_err(|_| FontError::Format)?;
    if archive.len() > MAX_FONT_ENTRIES + 1 {
        return Err(FontError::Limit);
    }
    let entries = archive.files().map_err(|_| FontError::Format)?;
    let mut found = false;
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(|_| FontError::Format)?;
        if entry.name_raw() != VERSION_MARKER.as_bytes() {
            continue;
        }
        let size = version.len() as u64;
        if found || !entry.is_file() || entry.size() != size || entry.compressed_size() > 64 {
            return Err(FontError::Integrity);
        }
        let mut bytes = Vec::new();
        entry
            .with_reader(
                entries.reader_mut(),
                ZipReadOptions::new().enforce_header_consistency(true),
            )
            .map_err(|_| FontError::Format)?
            .take(size + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| FontError::Format)?;
        if bytes != version.as_bytes() {
            return Err(FontError::Integrity);
        }
        found = true;
    }
    if found {
        Ok(())
    } else {
        Err(FontError::Integrity)
    }
}

pub(super) fn read_archive(
    file: impl Read + Seek,
    cache: bool,
    check: impl Fn() -> Result<(), FontError>,
) -> Result<Resources, FontError> {
    // Потоковый каталог ZIP: количество элементов не становится размером
    // таблицы с индексом всего клиентского JAR. Значения других ресурсов
    // (в т.ч. звуковые файлы) не извлекаются.
    let mut archive =
        ZipIterable::try_new(file, Config::default()).map_err(|_| FontError::Format)?;
    let limit = if cache {
        MAX_FONT_ENTRIES + 1
    } else {
        MAX_ARCHIVE_ENTRIES
    };
    if archive.len() > limit {
        return Err(FontError::Limit);
    }
    let entries = archive.files().map_err(|_| FontError::Format)?;
    let mut resources = Resources::new();
    let mut total = 0;
    while let Some(entry) = entries.next() {
        check()?;
        let entry = entry.map_err(|_| FontError::Format)?;
        let Ok(raw) = std::str::from_utf8(entry.name_raw()) else {
            if cache {
                return Err(FontError::Format);
            }
            continue;
        };
        let name = if cache {
            raw
        } else if let Some(name) = raw.strip_prefix("assets/") {
            name
        } else {
            continue;
        };
        let max = if cache && name == VERSION_MARKER {
            Some(64)
        } else {
            resource_limit(name)
        };
        let Some(max) = max else {
            if cache {
                return Err(FontError::Format);
            }
            continue;
        };
        if !entry.is_file() || resources.contains_key(name) {
            return Err(FontError::Format);
        }
        let size = entry.size();
        if size == 0
            || size > max
            || entry.compressed_size() > max
            || total + size > BUNDLE_LIMIT
            || resources.len() >= MAX_FONT_ENTRIES + usize::from(cache)
        {
            return Err(FontError::Limit);
        }
        let name = name.to_owned();
        let mut bytes = Vec::new();
        entry
            .with_reader(
                entries.reader_mut(),
                ZipReadOptions::new().enforce_header_consistency(true),
            )
            .map_err(|_| FontError::Format)?
            .take(size + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| FontError::Format)?;
        if bytes.len() as u64 != size {
            return Err(FontError::Format);
        }
        total += size;
        resources.insert(name, Arc::from(bytes));
    }
    Ok(resources)
}

#[derive(Deserialize)]
struct Descriptor {
    providers: Vec<DescriptorProvider>,
}

#[derive(Deserialize)]
struct DescriptorProvider {
    #[serde(default)]
    filter: BTreeMap<String, bool>,
    #[serde(flatten)]
    provider: ProviderSpec,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ProviderSpec {
    Reference {
        id: String,
    },
    Space {
        advances: BTreeMap<char, f32>,
    },
    Bitmap {
        file: String,
        #[serde(default = "default_height")]
        height: u16,
        ascent: i16,
        chars: Vec<String>,
    },
    Unihex {
        hex_file: String,
        #[serde(default)]
        size_overrides: Vec<OverrideSpec>,
    },
    #[serde(other)]
    Unsupported,
}

#[derive(Deserialize)]
struct OverrideSpec {
    from: char,
    to: char,
    left: u8,
    right: u8,
}

fn default_height() -> u16 {
    8
}

fn location(id: &str) -> Result<&str, FontError> {
    let path = id.strip_prefix("minecraft:").unwrap_or(id);
    safe_path(path).then_some(path).ok_or(FontError::Format)
}

fn default_filter(filter: &BTreeMap<String, bool>) -> Option<bool> {
    if filter
        .keys()
        .any(|key| !matches!(key.as_str(), "uniform" | "jp"))
    {
        return None;
    }
    Some(filter.values().all(|&value| !value))
}

fn descriptor(bytes: &[u8]) -> Result<Descriptor, FontError> {
    if bytes.len() as u64 > JSON_LIMIT {
        return Err(FontError::Limit);
    }
    if let Ok(result) = serde_json::from_slice(bytes) {
        return Ok(result);
    }
    // Mojang включал завершающую запятую в официальном unifont.json
    // (напр. 1.21.4). Разрешаем только эту lenient-конструкцию Gson,
    // не меняя строки, escapes и остальные правила serde_json.
    let mut fixed = bytes.to_vec();
    let mut quoted = false;
    let mut escape = false;
    let mut previous = None;
    for (index, &byte) in bytes.iter().enumerate() {
        if quoted {
            if escape {
                escape = false;
            } else if byte == b'\\' {
                escape = true;
            } else if byte == b'"' {
                quoted = false;
                previous = Some(byte);
            }
        } else if byte == b'"' {
            quoted = true;
        } else if !byte.is_ascii_whitespace() {
            if byte == b','
                && previous.is_some_and(|p| !matches!(p, b'[' | b'{' | b':' | b','))
                && bytes[index + 1..]
                    .iter()
                    .find(|byte| !byte.is_ascii_whitespace())
                    .is_some_and(|byte| matches!(byte, b']' | b'}'))
            {
                fixed[index] = b' ';
            }
            previous = Some(byte);
        }
    }
    serde_json::from_slice(&fixed).map_err(|_| FontError::Format)
}

struct Resolver<F> {
    get: F,
    active: BTreeSet<String>,
    visits: usize,
    providers: Vec<FontProvider>,
    partial: bool,
}

impl<F: FnMut(&str) -> Result<Option<Arc<[u8]>>, FontError>> Resolver<F> {
    fn definition(&mut self, path: String, data: &[u8], depth: usize) -> Result<(), FontError> {
        if depth >= MAX_DEPTH || !self.active.insert(path.clone()) {
            return Err(FontError::Limit);
        }
        let definition = descriptor(data)?;
        for entry in definition.providers {
            self.visits += 1;
            if self.visits > MAX_PROVIDERS {
                return Err(FontError::Limit);
            }
            match default_filter(&entry.filter) {
                Some(true) => {}
                Some(false) => continue,
                None => {
                    self.partial = true;
                    continue;
                }
            }
            match entry.provider {
                ProviderSpec::Reference { id } => {
                    let path = format!("minecraft/font/{}.json", location(&id)?);
                    let input = self.require(&path)?;
                    self.definition(path, &input, depth + 1)?;
                }
                ProviderSpec::Space { advances } => {
                    if advances.len() > 256
                        || advances
                            .values()
                            .any(|value| !value.is_finite() || !(0. ..=128.).contains(value))
                    {
                        return Err(FontError::Format);
                    }
                    self.providers.push(FontProvider::Space { advances });
                }
                ProviderSpec::Bitmap {
                    file,
                    height,
                    ascent,
                    chars,
                } => {
                    let columns = chars.first().map_or(0, |row| row.chars().count());
                    if !(1..=64).contains(&height)
                        || !(-64..=height as i16).contains(&ascent)
                        || columns == 0
                        || columns > 128
                        || chars.len() > 128
                        || chars.len() * columns > 4096
                        || chars.iter().any(|row| row.chars().count() != columns)
                    {
                        return Err(FontError::Format);
                    }
                    let name = format!("minecraft/textures/{}", location(&file)?);
                    let png = self.require(&name)?;
                    if !name.ends_with(".png") || !png.starts_with(b"\x89PNG\r\n\x1a\n") {
                        return Err(FontError::Format);
                    }
                    self.providers.push(FontProvider::Bitmap {
                        png,
                        height,
                        ascent,
                        chars,
                    });
                }
                ProviderSpec::Unihex {
                    hex_file,
                    size_overrides,
                } => {
                    if size_overrides.len() > 64 {
                        return Err(FontError::Limit);
                    }
                    let size_overrides = size_overrides
                        .into_iter()
                        .map(|range| {
                            if range.from > range.to || range.left > range.right || range.right > 31
                            {
                                return Err(FontError::Format);
                            }
                            Ok(GlyphSizeOverride {
                                from: range.from,
                                to: range.to,
                                left: range.left,
                                right: range.right,
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    let name = format!("minecraft/{}", location(&hex_file)?);
                    let zip = self.require(&name)?;
                    if !name.ends_with(".zip") || !zip.starts_with(b"PK\x03\x04") {
                        return Err(FontError::Format);
                    }
                    self.providers.push(FontProvider::Unihex {
                        zip,
                        size_overrides,
                    });
                }
                ProviderSpec::Unsupported => self.partial = true,
            }
        }
        self.active.remove(&path);
        Ok(())
    }

    fn require(&mut self, name: &str) -> Result<Arc<[u8]>, FontError> {
        if resource_limit(name).is_none() {
            return Err(FontError::Format);
        }
        (self.get)(name)?.ok_or(FontError::Format)
    }
}

fn classic_version(version: &str) -> bool {
    let mut parts = version.split('.');
    parts.next() == Some("1")
        && parts
            .next()
            .and_then(|part| part.parse::<u8>().ok())
            .is_some_and(|minor| (7..=12).contains(&minor))
        && parts
            .next()
            .is_none_or(|part| part.bytes().all(|byte| byte.is_ascii_digit()))
        && parts.next().is_none()
}

fn space() -> FontProvider {
    FontProvider::Space {
        advances: BTreeMap::from([(' ', 4.)]),
    }
}

pub(super) fn resolve(
    version: &str,
    get: impl FnMut(&str) -> Result<Option<Arc<[u8]>>, FontError>,
) -> Result<FontBundle, FontError> {
    let mut resolver = Resolver {
        get,
        active: BTreeSet::new(),
        visits: 0,
        providers: Vec::new(),
        partial: false,
    };
    if let Some(data) = (resolver.get)(DEFAULT_JSON)? {
        resolver.definition(DEFAULT_JSON.to_owned(), &data, 0)?;
    } else if classic_version(version) {
        // У старых версий нет font/default.json. Берём только подтверждённый
        // ASCII-лист 16×16; страницы legacy Unicode не грузим пакетом.
        let png = resolver.require(CLASSIC_ASCII)?;
        if !png.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(FontError::Format);
        }
        let chars = (0..256)
            .map(|cell| {
                if (32..127).contains(&cell) {
                    char::from(cell as u8)
                } else {
                    '\0'
                }
            })
            .collect::<Vec<_>>()
            .as_chunks::<16>()
            .0
            .iter()
            .map(|row| row.iter().collect())
            .collect();
        resolver.providers.extend([
            space(),
            FontProvider::Bitmap {
                png,
                height: 8,
                ascent: 7,
                chars,
            },
        ]);
        resolver.partial = true;
    } else {
        return Err(FontError::Unsupported);
    }
    if resolver.providers.iter().all(|provider| {
        !matches!(
            provider,
            FontProvider::Bitmap { .. } | FontProvider::Unihex { .. }
        )
    }) {
        return Err(FontError::Unsupported);
    }
    if !resolver.providers.iter().any(|provider| {
        matches!(provider, FontProvider::Space { advances } if advances.contains_key(&' '))
    }) {
        resolver.providers.insert(0, space());
    }
    Ok(FontBundle {
        version: version.to_owned(),
        providers: resolver.providers,
        partial: resolver.partial,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_order_filtered_references_and_real_lenient_shape() {
        let png = b"\x89PNG\r\n\x1a\nstub";
        let zip = b"PK\x03\x04stub";
        let values = BTreeMap::<_, &[u8]>::from([
            (
                DEFAULT_JSON,
                br#"{"providers":[{"type":"space","advances":{" ":4}},{"type":"reference","id":"minecraft:include/default","filter":{"uniform":false}},{"type":"reference","id":"minecraft:not_needed","filter":{"jp":true}},]}"#.as_slice(),
            ),
            (
                "minecraft/font/include/default.json",
                br#"{"providers":[{"type":"bitmap","file":"minecraft:font/ascii.png","ascent":7,"chars":["ab","cd"]},{"type":"unihex","hex_file":"minecraft:font/unifont.zip","size_overrides":[{"from":"a","to":"c","left":1,"right":3,}]},]}"#.as_slice(),
            ),
            (CLASSIC_ASCII, png),
            ("minecraft/font/unifont.zip", zip),
        ]);
        let bundle = resolve("1.21.4", |name| {
            Ok(values.get(name).map(|data| Arc::from(*data)))
        })
        .unwrap();
        assert_eq!(bundle.providers.len(), 3);
        assert!(matches!(bundle.providers[0], FontProvider::Space { .. }));
        assert!(matches!(bundle.providers[1], FontProvider::Bitmap { .. }));
        assert!(
            matches!(&bundle.providers[2], FontProvider::Unihex { size_overrides, .. } if size_overrides[0].right == 3)
        );
        assert!(!bundle.partial);
    }

    #[test]
    fn graph_cycles_bad_paths_and_invalid_trailing_commas_fail_closed() {
        assert_eq!(
            resolve("1.21.4", |_| Ok(Some(Arc::from(
                br#"{"providers":[{"type":"reference","id":"minecraft:default"}]}"#.as_slice()
            ))))
            .unwrap_err(),
            FontError::Limit
        );
        assert_eq!(
            resolve("1.21.4", |_| Ok(Some(Arc::from(
                br#"{"providers":[{"type":"reference","id":"minecraft:../../x"}]}"#.as_slice()
            ))))
            .unwrap_err(),
            FontError::Format
        );
        assert!(descriptor(br#"{"providers":[,]}"#).is_err());
        assert!(descriptor(br#"{"providers":[{"type":"unknown"},,]}"#).is_err());
        assert!(descriptor(br#"{"providers":[{"type":"space","advances":{",":4}},]}"#).is_ok());
        assert_eq!(resource_limit("minecraft/textures/font/../bad.png"), None);
        assert_eq!(
            resource_limit("minecraft/textures/font/unicode_page_00.png"),
            None
        );
        assert_eq!(resource_limit("minecraft/sounds/never.ogg"), None);
    }

    #[test]
    fn classic_ascii_is_bounded_and_declared_partial() {
        let bundle = resolve("1.12.2", |name| {
            Ok((name == CLASSIC_ASCII).then(|| Arc::from(b"\x89PNG\r\n\x1a\nstub".as_slice())))
        })
        .unwrap();
        assert!(bundle.partial);
        assert!(
            matches!(&bundle.providers[1], FontProvider::Bitmap { chars, .. }
            if chars.len() == 16 && chars[4].chars().nth(1) == Some('A'))
        );
        assert_eq!(
            resolve("26.4", |_| Ok(None)).unwrap_err(),
            FontError::Unsupported
        );
    }
}
