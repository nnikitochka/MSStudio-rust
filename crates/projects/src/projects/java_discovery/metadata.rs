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
    variant: Option<&'static str>,
    graal_version: Option<String>,
    order: VersionOrder,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct VersionOrder {
    numbers: [u32; 3],
    build: u32,
    stable: bool,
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
        // IDEA принимает короткую старую запись "8u402" как Java 1.8,
        // исходный update при этом оставляем в JavaRelease.version.
        if let Some((feature, update)) = value.split_once('u')
            && let Ok(feature) = feature.parse::<u32>()
            && (5..=8).contains(&feature)
            && !update.is_empty()
            && update.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Some(Self {
                numbers: [feature, 0, 0],
                build: 0,
                stable: true,
            });
        }
        let base_end = value.find(['-', '+']).unwrap_or(value.len());
        let base = &value[..base_end];
        let tail = &value[base_end..];
        let legacy = base.strip_prefix("1.");
        let mut numbers = [0; 3];
        let mut components = legacy.unwrap_or(base).split(['.', '_']);
        for number in &mut numbers {
            let Some(part) = components.next() else {
                break;
            };
            *number = part.parse().ok()?;
        }
        // IDEA JavaVersion игнорирует четвертый downstream-компонент в
        // представлении и сравнении; полное исходное значение хранится отдельно.
        if numbers[0] == 0
            || components
                .next()
                .is_some_and(|part| part.parse::<u32>().is_err())
            || components.next().is_some()
        {
            return None;
        }
        // JavaVersion учитывает номер сборки перед признаком EA;
        // обычные суффиксы поставщика (например LTS) не являются EA.
        let (pre, modern_build) = tail
            .split_once('+')
            .map_or((tail, None), |(pre, build)| (pre, Some(build)));
        if pre == "-" {
            return None;
        }
        let early_access = ["-ea", "-internal"].into_iter().any(|prefix| {
            pre.strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
        });
        let legacy_build = legacy
            .and_then(|_| pre.rsplit_once("-b"))
            .map(|(_, digits)| digits)
            .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
        let build = if let Some(build) = modern_build {
            let digits = build.split('-').next()?;
            digits.parse().ok()?
        } else if let Some(digits) = legacy_build {
            digits.parse().ok()?
        } else {
            0
        };
        Some(Self {
            numbers,
            stable: !early_access,
            build,
        })
    }

    fn display(self) -> String {
        let [feature, minor, update] = self.numbers;
        let mut result = if feature <= 8 {
            format!("1.{feature}")
        } else {
            feature.to_string()
        };
        if feature <= 8 {
            if minor > 0 || update > 0 || !self.stable || self.build > 0 {
                result.push_str(&format!(".{minor}"));
            }
            if update > 0 {
                result.push_str(&format!("_{update}"));
            }
        } else {
            if minor > 0 || update > 0 {
                result.push_str(&format!(".{minor}"));
            }
            if update > 0 {
                result.push_str(&format!(".{update}"));
            }
        }
        if !self.stable {
            result.push_str("-ea");
        }
        if self.build > 0 {
            result.push_str(&format!(
                "{}{build}",
                if feature <= 8 { "-b" } else { "+" },
                build = self.build
            ));
        }
        result
    }
}

impl JavaRelease {
    pub(super) fn order(&self) -> VersionOrder {
        self.order
    }

    pub(super) fn display_label(&self) -> String {
        let mut label = format!(
            "{} {}",
            self.variant.unwrap_or("Java"),
            self.order.display()
        );
        if let Some(graal) = &self.graal_version {
            label.push_str(" - VM ");
            label.push_str(graal);
        }
        if matches!(self.architecture.as_deref(), Some("arm64" | "aarch64")) {
            label.push_str(" - aarch64");
        }
        label
    }

    fn from_fields(
        version: &str,
        vendor: Option<String>,
        architecture: Option<String>,
    ) -> Option<Self> {
        let variant = vendor.as_deref().and_then(vendor_variant);
        Some(Self {
            order: VersionOrder::parse(version)?,
            version: version.to_owned(),
            vendor,
            architecture,
            variant,
            graal_version: None,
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

// Классификация дистрибутива по метаданным: семантика IDEA
// JdkVersionDetectorImpl, отдельная от необработанного имени поставщика.
fn vendor_variant(vendor: &str) -> Option<&'static str> {
    [
        ("Alibaba", "Alibaba Dragonwell"),
        ("Amazon", "Amazon Corretto"),
        ("Azul", "Azul Zulu"),
        ("BellSoft", "BellSoft Liberica"),
        ("BiSheng", "BiSheng JDK"),
        ("Eclipse", "Eclipse Temurin"),
        ("IBM", "IBM JDK"),
        ("International Business", "IBM Semeru"),
        ("JetBrains", "JetBrains Runtime"),
        ("Microsoft", "Microsoft OpenJDK"),
        ("ojdkbuild", "ojdkbuild"),
        ("Oracle", "Oracle OpenJDK"),
        ("Red Hat", "Red Hat OpenJDK"),
        ("SAP", "SAP SapMachine"),
        ("Tencent", "Tencent Kona"),
    ]
    .into_iter()
    .find_map(|(prefix, name)| vendor.starts_with(prefix).then_some(name))
}

fn distribution(content: &str, vendor: Option<&str>, graal: bool) -> Option<&'static str> {
    let adopt = || {
        if property(content, "JVM_VARIANT")
            .is_some_and(|value| value.eq_ignore_ascii_case("OpenJ9"))
        {
            "AdoptOpenJDK (OpenJ9)"
        } else {
            "AdoptOpenJDK (HotSpot)"
        }
    };
    if let Some(implementation) = property(content, "IMPLEMENTOR_VERSION") {
        if implementation.starts_with("AdoptOpenJDK") {
            return Some(adopt());
        }
        if implementation.starts_with("Corretto") {
            return Some("Amazon Corretto");
        }
        if implementation.ends_with("-IBM") {
            return Some("IBM JDK");
        }
        if let Some(variant) = [
            ("JBR-", "JetBrains Runtime"),
            ("SapMachine", "SAP SapMachine"),
            ("Zulu", "Azul Zulu"),
            ("Homebrew", "Homebrew OpenJDK"),
        ]
        .into_iter()
        .find_map(|(prefix, name)| implementation.starts_with(prefix).then_some(name))
        {
            return Some(variant);
        }
    }
    if vendor.is_some_and(|name| name.starts_with("AdoptOpenJDK")) {
        return Some(adopt());
    }
    if graal {
        return Some(if vendor.is_some_and(|name| name.starts_with("GraalVM")) {
            "GraalVM CE"
        } else {
            "GraalVM"
        });
    }
    vendor.and_then(vendor_variant)
}

fn parse_release(content: &str) -> Option<JavaRelease> {
    let version =
        property(content, "JAVA_FULL_VERSION").or_else(|| property(content, "JAVA_VERSION"))?;
    let vendor = property(content, "IMPLEMENTOR");
    let mut release = JavaRelease::from_fields(
        version,
        label_field(vendor),
        label_field(property(content, "OS_ARCH")),
    )?;
    let graal = property(content, "GRAALVM_VERSION");
    release.variant = distribution(content, vendor, graal.is_some());
    release.graal_version = label_field(graal);
    Some(release)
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

fn legacy_release(home: &Path, root: &Path, budget: &mut u64) -> Option<JavaRelease> {
    for relative in ["jre/lib/rt.jar", "lib/rt.jar"] {
        if *budget == 0 {
            break;
        }
        if let Ok(file) = open_regular_file(home, Path::new(relative))
            && let Some(mut release) = read_legacy_archive(&file, budget)
        {
            let arch_dir = Path::new(relative).parent()?.join("amd64");
            if super::checked_directory(&home.join(arch_dir), root)
                .is_some_and(|path| path.starts_with(home))
            {
                release.architecture = Some("x86_64".to_owned());
            }
            return Some(release);
        }
    }
    None
}

pub(super) fn read(home: &Path, root: &Path, legacy_budget: &mut u64) -> Option<JavaRelease> {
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
            && release.variant.is_none()
            && let Some(legacy) = legacy_release(home, root, legacy_budget)
        {
            release.variant = legacy.variant;
            if release.vendor.is_none() {
                release.vendor = legacy.vendor;
            }
        }
    } else {
        release = legacy_release(home, root, legacy_budget);
    }
    release
}
