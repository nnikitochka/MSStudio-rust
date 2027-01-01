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

use crate::minecraft_resources::policy::{
    FONT_JSON_LIMIT as JSON_LIMIT, LEGACY_SIZES, LEGACY_SIZES_LEN, MAX_TOTAL_FONT_ENTRIES,
    legacy_page, legacy_resource, safe_path,
};
pub(super) use crate::minecraft_resources::policy::{
    MAX_FONT_ENTRIES, font_resource_limit as resource_limit,
};

use super::{
    FontBundle, FontCacheStatus, FontError, FontProvider, GlyphSizeOverride, LegacyPages, legacy,
};

pub(super) const VERSION_MARKER: &str = "msstudio-minecraft-font-version";
pub(super) const BUNDLE_LIMIT: u64 = 8 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 48_000;
const MAX_PROVIDERS: usize = 64;
const MAX_DEPTH: usize = 8;
const DEFAULT_JSON: &str = "minecraft/font/default.json";
const CLASSIC_ASCII: &str = "minecraft/textures/font/ascii.png";

pub(super) type Resources = BTreeMap<String, Arc<[u8]>>;

/// Проверка доступности без чтения PNG/Unihex: для старого пакета
/// смотрим только описание, таблицу размеров и имена страниц.
pub(super) fn probe_cache_version(
    file: impl Read + Seek,
    version: &str,
) -> Result<FontCacheStatus, FontError> {
    let mut archive =
        ZipIterable::try_new(file, Config::default()).map_err(|_| FontError::Format)?;
    if archive.len() > MAX_TOTAL_FONT_ENTRIES + 1 {
        return Err(FontError::Limit);
    }
    let entries = archive.files().map_err(|_| FontError::Format)?;
    let mut found = false;
    let mut uses_legacy = classic_version(version);
    let mut sizes = None;
    let mut pages = BTreeSet::new();
    let mut json_bytes = 0;
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(|_| FontError::Format)?;
        let Ok(name) = std::str::from_utf8(entry.name_raw()) else {
            return Err(FontError::Format);
        };
        if let Some(page) = legacy_page(name) {
            if !entry.is_file()
                || !pages.insert(page)
                || entry.size() == 0
                || !resource_limit(name)
                    .is_some_and(|max| entry.size() <= max && entry.compressed_size() <= max)
            {
                return Err(FontError::Integrity);
            }
            continue;
        }
        let is_marker = name == VERSION_MARKER;
        let is_sizes = name == LEGACY_SIZES;
        let max = if is_marker {
            if found || !entry.is_file() || entry.size() != version.len() as u64 {
                return Err(FontError::Integrity);
            }
            64
        } else if is_sizes {
            if sizes.is_some() || !entry.is_file() || entry.size() != LEGACY_SIZES_LEN as u64 {
                return Err(FontError::Integrity);
            }
            LEGACY_SIZES_LEN as u64
        } else if name.starts_with("minecraft/font/") && name.ends_with(".json") {
            json_bytes += entry.size().min(JSON_LIMIT + 1);
            if json_bytes > BUNDLE_LIMIT {
                return Err(FontError::Limit);
            }
            JSON_LIMIT
        } else {
            continue;
        };
        let size = entry.size();
        if size == 0 || size > max || entry.compressed_size() > max {
            return Err(FontError::Limit);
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
        if bytes.len() as u64 != size {
            return Err(FontError::Integrity);
        }
        if is_marker {
            if bytes != version.as_bytes() {
                return Err(FontError::Integrity);
            }
            found = true;
        } else if is_sizes {
            sizes = Some(bytes);
        } else if let Ok(definition) = descriptor(&bytes) {
            uses_legacy |= definition.providers.iter().any(|entry| {
                default_filter(&entry.filter) == Some(true)
                    && matches!(&entry.provider, ProviderSpec::LegacyUnicode { sizes, template }
                        if supported_legacy(sizes, template))
            });
        }
    }
    if !found {
        return Err(FontError::Integrity);
    }
    if uses_legacy
        && !sizes
            .is_some_and(|sizes| legacy::needed_pages(&sizes).all(|page| pages.contains(&page)))
    {
        Ok(FontCacheStatus::NeedsUpgrade)
    } else {
        Ok(FontCacheStatus::Cached)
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
        MAX_TOTAL_FONT_ENTRIES + 1
    } else {
        MAX_ARCHIVE_ENTRIES
    };
    if archive.len() > limit {
        return Err(FontError::Limit);
    }
    let entries = archive.files().map_err(|_| FontError::Format)?;
    let mut resources = Resources::new();
    let mut total = 0;
    let mut ordinary = 0;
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
        if name != VERSION_MARKER && !legacy_resource(name) {
            ordinary += 1;
            if ordinary > MAX_FONT_ENTRIES {
                return Err(FontError::Limit);
            }
        }
        let size = entry.size();
        if size == 0
            || size > max
            || entry.compressed_size() > max
            || total + size > BUNDLE_LIMIT
            || resources.len() >= MAX_TOTAL_FONT_ENTRIES + usize::from(cache)
        {
            return Err(FontError::Limit);
        }
        let name = name.to_owned();
        let mut reader = entry
            .with_reader(
                entries.reader_mut(),
                ZipReadOptions::new().enforce_header_consistency(true),
            )
            .map_err(|_| FontError::Format)?;
        let bytes = if cache && legacy_page(&name).is_some() {
            // До первого использования проверяем только IHDR. Полные PNG
            // не проходят через память при чтении готового кэша.
            let mut header = vec![0; 24];
            reader
                .read_exact(&mut header)
                .map_err(|_| FontError::Format)?;
            header
        } else {
            let mut bytes = Vec::new();
            reader
                .take(size + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| FontError::Format)?;
            if bytes.len() as u64 != size {
                return Err(FontError::Format);
            }
            bytes
        };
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
    LegacyUnicode {
        sizes: String,
        template: String,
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

fn supported_legacy(sizes: &str, template: &str) -> bool {
    sizes.strip_prefix("minecraft:").unwrap_or(sizes) == "font/glyph_sizes.bin"
        && template.strip_prefix("minecraft:").unwrap_or(template) == "font/unicode_page_%s.png"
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
    needs_legacy_upgrade: bool,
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
                ProviderSpec::LegacyUnicode { sizes, template } => {
                    if supported_legacy(&sizes, &template) {
                        self.legacy(false)?;
                    } else {
                        self.partial = true;
                    }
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

    fn legacy(&mut self, classic: bool) -> Result<(), FontError> {
        let Some(mut sizes) = (self.get)(LEGACY_SIZES)? else {
            // Старый собственный кэш содержал только bitmap-провайдеры.
            self.partial = true;
            self.needs_legacy_upgrade = true;
            return Ok(());
        };
        if sizes.len() != LEGACY_SIZES_LEN {
            return Err(FontError::Format);
        }
        let needed = legacy::needed_pages(&sizes).collect::<Vec<_>>();
        let mut pages = BTreeMap::new();
        for number in needed {
            let name = legacy::page_name(number);
            match (self.get)(&name)? {
                Some(page) if legacy::valid_page_header(&page) => {
                    pages.insert(number, page);
                }
                Some(_) | None => {
                    // Так же, как клиент, исключаем только недоступную страницу.
                    let start = usize::from(number) * 256;
                    Arc::make_mut(&mut sizes)[start..start + 256].fill(0);
                    self.partial = true;
                    self.needs_legacy_upgrade = true;
                }
            }
        }
        if !pages.is_empty() {
            self.providers.push(FontProvider::LegacyUnicode {
                sizes,
                pages: LegacyPages::memory(pages),
                classic,
            });
        }
        Ok(())
    }

    fn require(&mut self, name: &str) -> Result<Arc<[u8]>, FontError> {
        if resource_limit(name).is_none() {
            return Err(FontError::Format);
        }
        (self.get)(name)?.ok_or(FontError::Format)
    }
}

pub(super) const CLASSIC_CHARACTERS: &str = concat!(
    "ÀÁÂÈÊËÍÓÔÕÚßãõğİıŒœŞşŴŵžȇ\0\0\0\0\0\0\0",
    " !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~\0",
    "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø×ƒáíóúñÑªº¿®¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αβΓπΣσμτΦΘΩδ∞∅∈∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\0"
);

pub(super) fn classic_version(version: &str) -> bool {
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
        needs_legacy_upgrade: false,
    };
    if let Some(data) = (resolver.get)(DEFAULT_JSON)? {
        resolver.definition(DEFAULT_JSON.to_owned(), &data, 0)?;
    } else if classic_version(version) {
        // Старый клиент не имеет JSON-провайдеров: сначала ASCII-атлас,
        // затем таблица размеров и Unicode-страницы.
        let png = resolver.require(CLASSIC_ASCII)?;
        if !png.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(FontError::Format);
        }
        let chars = if version == "1.12.2" {
            // Таблица FontRenderer (bip.a(char, boolean)) из 1.12.2.
            CLASSIC_CHARACTERS.chars().collect::<Vec<_>>()
        } else {
            resolver.partial = true;
            (0..256)
                .map(|cell| {
                    if (32..127).contains(&cell) {
                        char::from(cell as u8)
                    } else {
                        '\0'
                    }
                })
                .collect::<Vec<_>>()
        };
        let chars = chars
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
        resolver.legacy(true)?;
    } else {
        return Err(FontError::Unsupported);
    }
    if resolver.providers.iter().all(|provider| {
        !matches!(
            provider,
            FontProvider::Bitmap { .. }
                | FontProvider::Unihex { .. }
                | FontProvider::LegacyUnicode { .. }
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
        needs_legacy_upgrade: resolver.needs_legacy_upgrade,
        obfuscation: Default::default(),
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
            resource_limit("minecraft/textures/font/unicode_page_000.png"),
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
