//! Доступ к JAR через проверенную сборку; ничего не извлекаем на диск.
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use sha2::{Digest, Sha256};

use crate::{
    project_files::{registered_root_files, safe_open},
    projects::{
        CoreDetection, CoreEvidence, ServerCore, ServerCoreKind, artifact_stamp::FileStamp,
        artifact_zip, server_core,
    },
};

use super::{LogScope, LoggerProfile, LoggerProfileSource, Palette, check_cancel, config};

const MAX_XML: u64 = 128 * 1024;
const MAX_VERSION_LIST: u64 = 16 * 1024;
const MAX_BUNDLED_VERIFY: u64 = 128 * 1024 * 1024;
const MAX_SELECTED_READ: u64 = 24 * 1024 * 1024;

const VERSIONS: &[u8] = b"META-INF/versions.list";
const LOG4J_XML: &[u8] = b"log4j2.xml";
const LOG4J_PROPERTIES: &[u8] = b"log4j2.properties";
const LOGBACK_XML: &[u8] = b"logback.xml";
const JUL_PROPERTIES: &[u8] = b"logging.properties";

const CONFIGS: &[&[u8]] = &[LOG4J_XML, LOG4J_PROPERTIES, LOGBACK_XML, JUL_PROPERTIES];
// Не выбираем другой файл по догадке, если найден потенциальный конфиг
// другого формата или конфиг, имеющий приоритет на Java classpath.
const UNSUPPORTED: &[&[u8]] = &[
    b"log4j2-test.xml",
    b"log4j2-test.properties",
    b"log4j2-test.yaml",
    b"log4j2-test.yml",
    b"log4j2-test.json",
    b"log4j2-test.jsn",
    b"log4j2.json",
    b"log4j2.jsn",
    b"log4j2.yaml",
    b"log4j2.yml",
    b"logback-test.xml",
    b"logback.groovy",
    b"logback-test.groovy",
    b"logback-spring.xml",
    b"log4j.xml",
    b"log4j.properties",
];

#[derive(Clone, Debug)]
pub(super) struct Evidence {
    scope: LogScope,
    candidates: Vec<Jar>,
    runtime: Option<RuntimeProbe>,
    // Только конфиг, который действительно удалось интерпретировать.
    source_jar: Option<PathBuf>,
}

impl Evidence {
    pub(super) fn source_jar(&self) -> Option<&Path> {
        self.source_jar.as_deref()
    }

    pub(super) fn is_current(&self, scope: &LogScope) -> bool {
        self.scope == *scope
            && candidates(scope.binding.path()).as_ref() == Some(&self.candidates)
            && self
                .runtime
                .as_ref()
                .is_none_or(|runtime| runtime.is_current(scope.binding.path()))
    }
}

#[derive(Clone, Debug)]
struct RuntimeProbe {
    relative: PathBuf,
    stamp: Option<FileStamp>,
}

impl RuntimeProbe {
    fn is_current(&self, root: &Path) -> bool {
        // Отсутствие доступного обычного runtime тоже проверяем: если он
        // появится после запуска сервера, отрицательный результат устареет.
        Jar::open(root, self.relative.clone()).map(|(jar, _)| jar.stamp) == self.stamp
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Jar {
    relative: PathBuf,
    stamp: FileStamp,
}

impl Jar {
    fn open(root: &Path, relative: PathBuf) -> Option<(Self, File)> {
        let file = safe_open::open_regular_file(root, &relative).ok()?;
        let stamp = FileStamp::for_file(&file).ok()?;
        Some((Self { relative, stamp }, file))
    }
}

fn candidates(root: &Path) -> Option<Vec<Jar>> {
    let mut paths = registered_root_files(
        root,
        server_core::MAX_ROOT_ENTRIES,
        server_core::MAX_JARS,
        server_core::is_jar,
    )
    .ok()?;
    paths.sort_unstable();
    paths
        .into_iter()
        .map(|path| Jar::open(root, path).map(|(jar, _)| jar))
        .collect()
}

type Entries = HashMap<&'static [u8], Vec<u8>>;

fn read(file: &File, budget: &mut u64, scan_versions: bool) -> Option<Entries> {
    artifact_zip::read_selected(file, budget, |name| {
        if scan_versions && name == VERSIONS {
            Some((VERSIONS, MAX_VERSION_LIST))
        } else if let Some(&known) = CONFIGS.iter().find(|&&known| known == name) {
            Some((known, MAX_XML))
        } else {
            // 0 = считаем, но не декодируем неподдерживаемые записи.
            UNSUPPORTED
                .iter()
                .find(|&&key| key == name)
                .map(|&key| (key, 0))
        }
    })
    .ok()
}

fn extract(entries: &Entries) -> Option<Palette> {
    if UNSUPPORTED.iter().any(|key| entries.contains_key(key)) {
        return None;
    }
    let mut candidates = CONFIGS
        .iter()
        .filter_map(|&key| entries.get(key).map(|bytes| (key, bytes)));
    let (key, data) = candidates.next()?;
    if candidates.next().is_some() {
        return None;
    }
    let text = std::str::from_utf8(data).ok()?;
    match key {
        LOG4J_XML => config::log4j_xml(text),
        LOG4J_PROPERTIES => config::log4j_properties(text),
        LOGBACK_XML => config::logback_xml(text),
        JUL_PROPERTIES if config::jul_properties(text) => {
            Some(Palette::fallback(LoggerProfileSource::JulFallback))
        }
        _ => None,
    }
}

struct DeclaredVersion {
    path: PathBuf,
    digest: [u8; 32],
}

fn declared_version(metadata: &[u8], core: &ServerCore) -> Option<DeclaredVersion> {
    let mut lines = std::str::from_utf8(metadata).ok()?.lines();
    let mut record = lines.next()?.split('\t');
    let checksum = record.next()?;
    let id = record.next()?;
    let archive_name = record.next()?;
    if record.next().is_some()
        || lines.any(|line| !line.trim().is_empty())
        || checksum.len() != 64
        || !checksum.bytes().all(|c| c.is_ascii_hexdigit())
        || id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_' | b'+'))
        || matches!(id, "." | "..")
    {
        return None;
    }
    let server = match core.kind {
        ServerCoreKind::Vanilla => "server",
        ServerCoreKind::Paper => "paper",
        ServerCoreKind::Purpur => "purpur",
        ServerCoreKind::Folia => "folia",
        ServerCoreKind::Leaf => "leaf",
        _ => return None,
    };
    if archive_name != format!("{id}/{server}-{id}.jar") {
        return None;
    }
    let relative = Path::new(archive_name);
    if !safe_open::valid_relative_path(relative) || relative.components().count() != 2 {
        return None;
    }
    let mut digest = [0; 32];
    for (i, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&checksum[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(DeclaredVersion {
        path: Path::new("versions").join(relative),
        digest,
    })
}

fn digest_matches(
    mut file: &File,
    stamp: &FileStamp,
    expected: &[u8; 32],
    cancel: &AtomicBool,
) -> Option<()> {
    let mut left = stamp.len();
    if left == 0 || left > MAX_BUNDLED_VERIFY {
        return None;
    }
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = [0; 32 * 1024];
    while left != 0 {
        check_cancel(cancel).ok()?;
        let size = left.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..size]).ok()?;
        hasher.update(&buffer[..size]);
        left -= size as u64;
    }
    let digest: [u8; 32] = hasher.finalize().into();
    (digest == *expected && FileStamp::for_file(file).ok().as_ref() == Some(stamp)).then_some(())
}

pub(super) fn resolve(scope: &LogScope, cancel: &AtomicBool) -> Option<LoggerProfile> {
    let root = scope.binding.path();
    // Отрицательный ответ кешируется так же, как найденная палитра:
    // состав/штампы кандидатов и наблюдаемая привязка всё равно точные.
    let mut evidence = Evidence {
        scope: scope.clone(),
        candidates: candidates(root)?,
        runtime: None,
        source_jar: None,
    };
    let palette = match server_core::detect(root) {
        CoreDetection::Detected { core } => resolve_core(scope, core, &mut evidence, cancel),
        _ => None,
    };
    check_cancel(cancel).ok()?;
    evidence.is_current(scope).then_some(LoggerProfile {
        palette: palette.unwrap_or_else(|| Palette::fallback(LoggerProfileSource::AppFallback)),
        evidence: Some(evidence),
    })
}

fn resolve_core(
    scope: &LogScope,
    core: ServerCore,
    evidence: &mut Evidence,
    cancel: &AtomicBool,
) -> Option<Palette> {
    let root = scope.binding.path();
    check_cancel(cancel).ok()?;
    let (launcher, file) = Jar::open(root, core.jar.clone())?;
    if !evidence.candidates.contains(&launcher) {
        return None;
    }
    let mut budget = MAX_SELECTED_READ;
    let checked = server_core::jar::inspect(&file, &mut budget, core.jar.clone()).ok()?;
    if checked.as_ref() != Some(&core) {
        return None;
    }
    check_cancel(cancel).ok()?;
    let bundled = core.evidence == CoreEvidence::BundledDistribution;
    let entries = read(&file, &mut budget, bundled)?;
    let (entries, source_jar) = if bundled {
        // Нельзя считать внутренний конфиг приоритетным, если bootstrap JAR
        // тоже содержит возможный конфиг логгера: classpath не исследуем.
        if CONFIGS
            .iter()
            .chain(UNSUPPORTED)
            .any(|key| entries.contains_key(key))
        {
            return None;
        }
        let declaration = declared_version(entries.get(VERSIONS)?, &core)?;
        // Paperclip/Leaper может хранить только патч. Берём уже существующий
        // локальный результат, только если байты подтверждены SHA-256 launcher.
        // Не запускаем patcher и не создаём многомегабайтный временный JAR.
        let opened = Jar::open(root, declaration.path.clone());
        evidence.runtime = Some(RuntimeProbe {
            relative: declaration.path,
            stamp: opened.as_ref().map(|(version, _)| version.stamp.clone()),
        });
        let (version, file) = opened?;
        digest_matches(&file, &version.stamp, &declaration.digest, cancel)?;
        let configs = read(&file, &mut budget, false)?;
        if FileStamp::for_file(&file).ok()? != version.stamp {
            return None;
        }
        (configs, version.relative)
    } else {
        // Legacy Paperclip launcher без доказанного runtime JAR — не ядро.
        if core.kind == ServerCoreKind::Paperclip {
            return None;
        }
        (entries, launcher.relative.clone())
    };
    let palette = extract(&entries)?;
    if FileStamp::for_file(&file).ok()? != launcher.stamp {
        return None;
    }
    evidence.source_jar = Some(source_jar);
    Some(palette)
}
