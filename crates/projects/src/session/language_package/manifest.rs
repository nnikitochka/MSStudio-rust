use std::{
    collections::{HashMap, HashSet},
    fmt, io,
};

use ed25519_dalek::{Signature, VerifyingKey};
use msstudio_extensions::language::{API_VERSION, ProviderDescriptor};
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub(super) const MAX_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;
pub(super) const MAX_UNPACKED_BYTES: u64 = 256 * 1024 * 1024;
pub(super) const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
pub(super) const MAX_FILES: usize = 2048;
pub(super) const MAX_MANIFEST_BYTES: u64 = 512 * 1024;
pub(super) const MANIFEST: &str = "provider.json";
pub(super) const SIGNATURE: &str = "provider.sig";
const DOMAIN: &[u8] = b"MSStudio language extension v1\0";

/// Публичный ключ авторизованного издателя. Секрет отсутствует в приложении.
const PUBLISHER_KEY_HEX: &str = "f9233f21a52529c5d7aecf9e4a40028e4989e5f9629206be0aa8c2ffb7fcee7c";
const PUBLISHER_KEY_ID: &str = "2ef0669c44ee43d2a6988185aec084b674046da8c397ba235275af047ae13aa4";

#[derive(Debug)]
pub enum LanguagePackageError {
    DeclarativePackage,
    InvalidArchive,
    InvalidManifest,
    UntrustedPublisher,
    InvalidSignature,
    Incompatible,
    ResourceLimit,
    Tampered,
    Conflict,
    Io(io::Error),
}

impl fmt::Display for LanguagePackageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DeclarativePackage => "Декларативный пакет MS Studio прежней схемы",
            Self::InvalidArchive => "Некорректный архив языкового расширения",
            Self::InvalidManifest => "Некорректное описание языкового расширения",
            Self::UntrustedPublisher => "Издатель расширения не входит в доверенный список",
            Self::InvalidSignature => "Подпись языкового расширения не подтверждена",
            Self::Incompatible => "Расширение несовместимо с текущей платформой или протоколом",
            Self::ResourceLimit => "Превышен допустимый размер языкового расширения",
            Self::Tampered => "Содержимое подписанного расширения изменилось",
            Self::Conflict => {
                "Состояние установленных расширений изменилось или версия недопустима"
            }
            Self::Io(_) => "Ошибка чтения или записи языкового расширения",
        })
    }
}

impl std::error::Error for LanguagePackageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        if let Self::Io(error) = self {
            Some(error)
        } else {
            None
        }
    }
}

impl From<io::Error> for LanguagePackageError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LanguagePackageInfo {
    pub descriptor: ProviderDescriptor,
    pub version: String,
    pub publisher_key_id: String,
    /// Отпечаток точного подписанного манифеста, а не физического ZIP.
    pub generation: String,
}

/// Результат только чтения. Не содержит распакованных файлов или ключей.
/// При установке выбранный архив сверяется с его точным отпечатком заново.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LanguagePackagePreview {
    pub info: LanguagePackageInfo,
    pub package_sha256: String,
    pub archive_bytes: u64,
    pub unpacked_bytes: u64,
    pub payload_files: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    schema: u32,
    pub version: String,
    api_version: u16,
    target: Target,
    pub publisher_key_id: String,
    pub descriptor: ProviderDescriptor,
    pub files: Vec<PayloadFile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    os: String,
    arch: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PayloadFile {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

pub(super) struct SignedManifest {
    pub manifest: Manifest,
    pub bytes: Vec<u8>,
    pub signature: [u8; 64],
    pub info: LanguagePackageInfo,
}

impl Manifest {
    fn parse(bytes: &[u8]) -> Result<Self, LanguagePackageError> {
        use LanguagePackageError as E;
        if bytes.is_empty() || bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(E::ResourceLimit);
        }
        let manifest: Self = serde_json::from_slice(bytes).map_err(|_| E::InvalidManifest)?;
        if manifest.schema != 1
            || manifest.api_version != API_VERSION
            || manifest.target.os != std::env::consts::OS
            || manifest.target.arch != std::env::consts::ARCH
        {
            return Err(E::Incompatible);
        }
        if manifest.version.len() > 128
            || semver::Version::parse(&manifest.version).is_err()
            || !digest_text(&manifest.publisher_key_id)
            || !manifest.descriptor.valid()
            || !identifier_component(&manifest.descriptor.id)
        {
            return Err(E::InvalidManifest);
        }
        let mut extensions = HashSet::new();
        if !manifest
            .descriptor
            .extensions
            .iter()
            .all(|ext| extensions.insert(ext))
        {
            return Err(E::InvalidManifest);
        }
        if manifest.files.is_empty() || manifest.files.len() > MAX_FILES {
            return Err(E::ResourceLimit);
        }
        let mut names = HashSet::new();
        let mut directories = HashMap::<String, &str>::new();
        let executable = manifest.descriptor.executable_name();
        let mut executable_found = false;
        let mut size = 0u64;
        for file in &manifest.files {
            if !portable_path(&file.path)
                || matches!(
                    file.path.to_ascii_lowercase().as_str(),
                    MANIFEST | SIGNATURE
                )
                || !names.insert(file.path.to_ascii_lowercase())
                || !digest_text(&file.sha256)
            {
                return Err(E::InvalidManifest);
            }
            let mut prefix = file.path.as_str();
            while let Some((parent, _)) = prefix.rsplit_once('/') {
                if directories
                    .insert(parent.to_ascii_lowercase(), parent)
                    .is_some_and(|existing| existing != parent)
                {
                    return Err(E::InvalidManifest);
                }
                prefix = parent;
            }
            if file.size > MAX_FILE_BYTES {
                return Err(E::ResourceLimit);
            }
            size = size.checked_add(file.size).ok_or(E::ResourceLimit)?;
            if size > MAX_UNPACKED_BYTES {
                return Err(E::ResourceLimit);
            }
            if file.path == executable {
                if file.size == 0 || file.sha256 != manifest.descriptor.sha256 {
                    return Err(E::InvalidManifest);
                }
                executable_found = true;
            } else if !file.path.contains('/') || native_payload(&file.path) {
                // На первом этапе поставщик — один нативный исполняемый
                // файл и данные, без дополнительных загрузчиков и библиотек.
                return Err(E::InvalidManifest);
            }
        }
        if !executable_found {
            return Err(E::InvalidManifest);
        }
        // Файл не может одновременно быть родительским каталогом другой записи.
        for name in &names {
            let mut prefix = name.as_str();
            while let Some((parent, _)) = prefix.rsplit_once('/') {
                if names.contains(parent) {
                    return Err(E::InvalidManifest);
                }
                prefix = parent;
            }
        }
        Ok(manifest)
    }

    pub(super) fn unpacked_bytes(&self) -> u64 {
        // Сумма уже прошла проверку пределов.
        self.files.iter().map(|file| file.size).sum()
    }
}

pub(super) fn identifier_component(text: &str) -> bool {
    text.len() <= 64
        && text.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'.')
        })
        && component(text)
}

pub(super) fn portable_path(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 512
        && text.split('/').count() <= 8
        && text.split('/').all(component)
}

fn component(text: &str) -> bool {
    if text.is_empty()
        || text.len() > 192
        || matches!(text, "." | "..")
        || text.starts_with(['.', ' '])
        || text.ends_with(['.', ' '])
        || !text.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+' | b'@' | b' ')
        })
    {
        return false;
    }
    let base = text.split('.').next().unwrap_or("").to_ascii_uppercase();
    !(matches!(base.as_str(), "CON" | "NUL" | "PRN" | "AUX")
        || base
            .strip_prefix("COM")
            .or_else(|| base.strip_prefix("LPT"))
            .is_some_and(|number| number.len() == 1 && matches!(number.as_bytes()[0], b'1'..=b'9')))
}

fn native_payload(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    [
        ".exe", ".dll", ".so", ".dylib", ".com", ".scr", ".bat", ".cmd", ".ps1", ".sh", ".jar",
    ]
    .iter()
    .any(|suffix| name.ends_with(suffix))
        || name.contains(".so.")
}

pub(super) fn digest_text(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

pub(super) fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|byte| [HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 15)]])
        .map(char::from)
        .collect()
}

fn key_bytes() -> [u8; 32] {
    let mut key = [0; 32];
    for (index, chunk) in PUBLISHER_KEY_HEX
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .enumerate()
    {
        let digit = |byte: u8| {
            if byte.is_ascii_digit() {
                byte - b'0'
            } else {
                byte - b'a' + 10
            }
        };
        key[index] = digit(chunk[0]) << 4 | digit(chunk[1]);
    }
    key
}

pub(super) fn production_key(key_id: &str) -> Option<[u8; 32]> {
    (key_id == PUBLISHER_KEY_ID).then(key_bytes)
}

pub(super) fn signed_manifest(
    bytes: Vec<u8>,
    signature: [u8; 64],
    trusted: impl Fn(&str) -> Option<[u8; 32]>,
) -> Result<SignedManifest, LanguagePackageError> {
    use LanguagePackageError as E;
    let manifest = Manifest::parse(&bytes)?;
    let raw = trusted(&manifest.publisher_key_id).ok_or(E::UntrustedPublisher)?;
    if hex(&Sha256::digest(raw)) != manifest.publisher_key_id {
        return Err(E::UntrustedPublisher);
    }
    let key = VerifyingKey::from_bytes(&raw).map_err(|_| E::InvalidSignature)?;
    let mut message = Vec::with_capacity(DOMAIN.len() + bytes.len());
    message.extend_from_slice(DOMAIN);
    message.extend_from_slice(&bytes);
    key.verify_strict(&message, &Signature::from_bytes(&signature))
        .map_err(|_| E::InvalidSignature)?;
    let info = LanguagePackageInfo {
        descriptor: manifest.descriptor.clone(),
        version: manifest.version.clone(),
        publisher_key_id: manifest.publisher_key_id.clone(),
        generation: hex(&Sha256::digest(&bytes)),
    };
    Ok(SignedManifest {
        manifest,
        bytes,
        signature,
        info,
    })
}

#[cfg(test)]
pub(super) const TEST_DOMAIN: &[u8] = DOMAIN;
