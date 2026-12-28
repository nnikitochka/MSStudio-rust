//! Метаданные устанавливаемой Java: данные, а не команды.
use std::{
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::Path,
};

use crate::project_files::safe_open::open_regular_file;

use super::super::{artifact_stamp::FileStamp, artifact_zip};

const MAX_METADATA: usize = 16 * 1024;
const MANIFEST: &[u8] = b"META-INF/MANIFEST.MF";
const MAX_MANIFEST_PREFIX: u64 = 64 * 1024;
const MAX_MANIFEST_PREFIX_ENTRIES: usize = 8;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JavaRelease {
    pub version: String,
    pub vendor: Option<String>,
    pub architecture: Option<String>,
    order: VersionOrder,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct VersionOrder {
    numbers: [u32; 4],
    stable: bool,
    build: u32,
}

impl VersionOrder {
    fn parse(value: &str) -> Option<Self> {
        if value.is_empty()
            || value.len() > 80
            || !value.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'+' | b'-')
            })
        {
            return None;
        }
        let base_end = value.find(['-', '+']).unwrap_or(value.len());
        let base = &value[..base_end];
        let tail = &value[base_end..];
        let legacy = base.strip_prefix("1.");
        let mut numbers = [0; 4];
        let mut components = legacy.unwrap_or(base).split(['.', '_']);
        for number in &mut numbers {
            let Some(part) = components.next() else {
                break;
            };
            *number = part.parse().ok()?;
        }
        if numbers[0] == 0 || components.next().is_some() {
            return None;
        }
        // Java 8: 1.8.0_502 and 1.8.0_502-b08. Early access precedes
        // the corresponding GA even if the build number is higher.
        let (pre, modern_build) = tail
            .split_once('+')
            .map_or((tail, None), |(pre, build)| (pre, Some(build)));
        if pre == "-" {
            return None;
        }
        let legacy_build = legacy.is_some()
            && pre.strip_prefix("-b").is_some_and(|build| {
                !build.is_empty() && build.bytes().all(|byte| byte.is_ascii_digit())
            });
        let build = if let Some(build) = modern_build {
            let digits = build.split('-').next()?;
            digits.parse().ok()?
        } else if legacy_build {
            pre[2..].parse().ok()?
        } else {
            0
        };
        Some(Self {
            numbers,
            stable: legacy_build || !tail.starts_with('-'),
            build,
        })
    }
}

impl JavaRelease {
    pub(super) fn order(&self) -> VersionOrder {
        self.order
    }

    fn from_fields(
        version: &str,
        vendor: Option<String>,
        architecture: Option<String>,
    ) -> Option<Self> {
        Some(Self {
            order: VersionOrder::parse(version)?,
            version: version.to_owned(),
            vendor,
            architecture,
        })
    }
}

pub(super) fn printable(value: &str) -> String {
    value
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                )
        })
        .take(80)
        .collect()
}

fn label_field(value: Option<&str>) -> Option<String> {
    value.map(printable).filter(|text| !text.trim().is_empty())
}

fn property<'a>(content: &'a str, key: &str) -> Option<&'a str> {
    let mut matching = content.lines().filter_map(|line| {
        let (name, value) = line.split_once('=')?;
        if name.trim() != key {
            return None;
        }
        let value = value.trim();
        Some(
            value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .unwrap_or(value),
        )
    });
    let value = matching.next()?;
    matching.next().is_none().then_some(value)
}

fn parse_release(content: &str) -> Option<JavaRelease> {
    ["JAVA_FULL_VERSION", "JAVA_VERSION"]
        .into_iter()
        .filter_map(|key| property(content, key))
        .find_map(|version| {
            JavaRelease::from_fields(
                version,
                label_field(property(content, "IMPLEMENTOR")),
                label_field(property(content, "OS_ARCH")),
            )
        })
}

fn parse_manifest(content: &str) -> Option<JavaRelease> {
    // Только главная секция. Продолжения строк манифеста учитываются,
    // поля отдельных .class-элементов не могут подменить версию JRE.
    let mut fields = [None, None];
    let mut previous: Option<usize> = None;
    for line in content.lines().take_while(|line| !line.is_empty()) {
        if let Some(tail) = line.strip_prefix(' ') {
            if let Some(value) = previous.and_then(|index| fields[index].as_mut()) {
                String::push_str(value, tail);
            }
            continue;
        }
        previous = None;
        let Some((key, value)) = line.split_once(": ") else {
            continue;
        };
        let index = if key.eq_ignore_ascii_case("Implementation-Version") {
            0
        } else if key.eq_ignore_ascii_case("Implementation-Vendor") {
            1
        } else {
            continue;
        };
        if fields[index].is_some() {
            return None;
        }
        fields[index] = Some(value.to_owned());
        previous = Some(index);
    }
    let [version, vendor] = fields;
    JavaRelease::from_fields(version.as_deref()?, label_field(vendor.as_deref()), None)
}

fn early_manifest(reader: &mut impl Read) -> Option<JavaRelease> {
    for _ in 0..MAX_MANIFEST_PREFIX_ENTRIES {
        let mut entry = zip::read::read_zipfile_from_stream(reader).ok()??;
        if entry.name_raw() != MANIFEST {
            // ZipFile drops by consuming only the compressed bytes;
            // the enclosing reader also limits the total archive prefix.
            continue;
        }
        if !entry.is_file()
            || entry.size() > MAX_METADATA as u64
            || entry.compressed_size() > MAX_METADATA as u64
        {
            return None;
        }
        let mut data = Vec::new();
        (&mut entry)
            .take(MAX_METADATA as u64 + 1)
            .read_to_end(&mut data)
            .ok()?;
        if data.len() > MAX_METADATA {
            return None;
        }
        return parse_manifest(std::str::from_utf8(&data).ok()?);
    }
    None
}

fn read_legacy_archive(mut file: &File, budget: &mut u64) -> Option<JavaRelease> {
    let before = FileStamp::for_file(file).ok()?;
    if before.len() > artifact_zip::MAX_JAR_SIZE {
        return None;
    }
    let limit = MAX_MANIFEST_PREFIX.min(*budget);
    let mut prefix = BufReader::new((&mut file).take(limit));
    let manifest = early_manifest(&mut prefix);
    *budget -= limit - prefix.get_ref().limit();
    if before != FileStamp::for_file(file).ok()? {
        return None;
    }
    if manifest.is_some() {
        return manifest;
    }

    // Необычное положение манифеста: ограниченный общий ZIP reader,
    // без выделения таблицы всех записей и без распаковки архива.
    file.seek(SeekFrom::Start(0)).ok()?;
    let entries = artifact_zip::read_selected(file, budget, |name| {
        (name == MANIFEST).then_some((MANIFEST, MAX_METADATA as u64))
    })
    .ok()?;
    parse_manifest(std::str::from_utf8(entries.get(MANIFEST)?).ok()?)
}

fn legacy_release(home: &Path, budget: &mut u64) -> Option<JavaRelease> {
    for relative in ["jre/lib/rt.jar", "lib/rt.jar"] {
        if *budget == 0 {
            break;
        }
        if let Ok(file) = open_regular_file(home, Path::new(relative))
            && let Some(release) = read_legacy_archive(&file, budget)
        {
            return Some(release);
        }
    }
    None
}

pub(super) fn read(home: &Path, legacy_budget: &mut u64) -> Option<JavaRelease> {
    let mut release = (|| {
        let file = open_regular_file(home, Path::new("release")).ok()?;
        if file.metadata().ok()?.len() > MAX_METADATA as u64 {
            return None;
        }
        let mut data = Vec::new();
        file.take(MAX_METADATA as u64 + 1)
            .read_to_end(&mut data)
            .ok()?;
        if data.len() > MAX_METADATA {
            return None;
        }
        parse_release(std::str::from_utf8(&data).ok()?)
    })();
    if let Some(release) = &mut release {
        if release.order.numbers[0] < 9
            && release.vendor.is_none()
            && let Some(legacy) = legacy_release(home, legacy_budget)
        {
            release.vendor = legacy.vendor;
        }
    } else {
        release = legacy_release(home, legacy_budget);
    }
    release
}
