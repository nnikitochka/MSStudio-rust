//! Все ключи и данные ниже синтетические и существуют только в тестах.
use std::{
    fs,
    io::{Cursor, Write},
    path::Path,
};

use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::{
    LanguagePackageError as E,
    manifest::{TEST_DOMAIN, hex, production_key},
    repository::{install, installed, preview, remove},
};
use crate::session::SessionRepository;

const EXAMPLE: &[u8] = include_bytes!("../../../../../extensions/example/extension.json");

fn key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}
fn sha(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}
fn key_id() -> String {
    sha(key().verifying_key().as_bytes())
}
fn trusted(id: &str) -> Option<[u8; 32]> {
    (id == key_id()).then(|| key().verifying_key().to_bytes())
}

fn zip(entries: &[(String, Vec<u8>)], compression: CompressionMethod) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in entries {
        writer
            .start_file(
                name,
                SimpleFileOptions::default()
                    .compression_method(compression)
                    .unix_permissions(0o600),
            )
            .unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

struct Fixture {
    manifest: Value,
    payload: Vec<(String, Vec<u8>)>,
}

impl Fixture {
    fn new(id: &str, version: &str, extension: &str) -> Self {
        let executable = format!("msstudio-language-{id}{}", std::env::consts::EXE_SUFFIX);
        let payload = vec![
            (
                executable,
                format!("Синтетический неисполняемый файл {version}").into_bytes(),
            ),
            ("data/item.json".to_owned(), b"{\"x\":1}".to_vec()),
        ];
        let manifest = json!({
            "schema": 1,
            "version": version,
            "api_version": msstudio_extensions::language::API_VERSION,
            "target": {"os":std::env::consts::OS,"arch":std::env::consts::ARCH},
            "publisher_key_id":key_id(),
            "descriptor":{"id":id,"name":"Тест","sha256":sha(&payload[0].1),"extensions":[extension]},
            "files": []
        });
        let mut fixture = Self { manifest, payload };
        fixture.declare_payloads();
        fixture
    }
    fn declare_payloads(&mut self) {
        self.manifest["files"] = json!(
            self.payload
                .iter()
                .map(|(name, data)| json!({"path":name,"size":data.len(),"sha256":sha(data)}))
                .collect::<Vec<_>>()
        );
    }
    fn entries(&self) -> Vec<(String, Vec<u8>)> {
        let data = serde_json::to_vec(&self.manifest).unwrap();
        let mut signed = TEST_DOMAIN.to_vec();
        signed.extend_from_slice(&data);
        let sig = key().sign(&signed).to_bytes();
        let mut entries = vec![
            ("provider.json".to_owned(), data),
            ("provider.sig".to_owned(), sig.to_vec()),
        ];
        entries.extend(self.payload.clone());
        entries
    }
    fn write(&self, path: &Path) {
        fs::write(path, zip(&self.entries(), CompressionMethod::Deflated)).unwrap();
    }
}

#[test]
fn signed_preview_install_update_remove_and_lease() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let repository = SessionRepository::new(profile.clone());
    let path = tmp.path().join("provider.msse");
    Fixture::new("sample", "1.0.0", "xsk").write(&path);
    let first = preview(&path, trusted).unwrap();
    assert!(!profile.exists());
    assert_eq!(first.payload_files, 2);
    assert_eq!(first.info.version, "1.0.0");
    assert!(matches!(
        repository.preview_language_package(&path),
        Err(E::UntrustedPublisher)
    ));
    let installed_first = install(&repository, &path, &first, None, trusted).unwrap();
    assert_eq!(installed_first, first.info);
    let (old, failed) = installed(&repository, trusted).unwrap();
    assert!(!failed);
    assert_eq!(old.len(), 1);
    old[0].verify_with(trusted).unwrap();
    let old_path = old[0].executable.clone();
    assert_eq!(
        fs::read(&old_path).unwrap(),
        Fixture::new("sample", "1.0.0", "xsk").payload[0].1
    );
    assert_eq!(
        install(
            &repository,
            &path,
            &first,
            Some(&first.info.generation),
            trusted
        )
        .unwrap(),
        first.info
    );

    Fixture::new("sample", "2.0.0", "xsk").write(&path);
    let second = preview(&path, trusted).unwrap();
    assert!(matches!(
        install(&repository, &path, &second, None, trusted),
        Err(E::Conflict)
    ));
    install(
        &repository,
        &path,
        &second,
        Some(&first.info.generation),
        trusted,
    )
    .unwrap();
    let (new, failed) = installed(&repository, trusted).unwrap();
    assert!(!failed);
    assert_eq!(new[0].info, second.info);
    let new_path = new[0].executable.clone();
    assert_ne!(old_path, new_path);
    assert!(old_path.exists());
    old[0].verify_with(trusted).unwrap();
    new[0].verify_with(trusted).unwrap();
    assert!(matches!(
        remove(&repository, "sample", &first.info.generation),
        Err(E::Conflict)
    ));
    remove(&repository, "sample", &second.info.generation).unwrap();
    assert!(installed(&repository, trusted).unwrap().0.is_empty());
    assert!(new_path.exists());
    assert!(old_path.exists());
    drop(new);
    drop(old);
    assert!(installed(&repository, trusted).unwrap().0.is_empty());
    assert!(!old_path.exists());
    assert!(!new_path.exists());
}

#[test]
fn rejects_signed_tampering_and_unsafe_envelopes() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("provider.msse");
    let fixture = Fixture::new("sample", "1.0.0", "xsk");
    let mut entries = fixture.entries();
    entries[1].1[0] ^= 0x80;
    fs::write(&path, zip(&entries, CompressionMethod::Stored)).unwrap();
    assert!(matches!(preview(&path, trusted), Err(E::InvalidSignature)));
    let mut entries = fixture.entries();
    entries[3].1[0] ^= 1;
    fs::write(&path, zip(&entries, CompressionMethod::Stored)).unwrap();
    assert!(matches!(preview(&path, trusted), Err(E::Tampered)));
    let bytes = zip(&fixture.entries(), CompressionMethod::Stored);
    let mut trailing = bytes.clone();
    trailing.push(0);
    fs::write(&path, trailing).unwrap();
    assert!(matches!(preview(&path, trusted), Err(E::InvalidArchive)));
    let mut prefix = "скрытый".as_bytes().to_vec();
    prefix.extend(bytes);
    fs::write(&path, prefix).unwrap();
    assert!(matches!(preview(&path, trusted), Err(E::InvalidArchive)));
    for unsafe_path in [
        "../escape.txt",
        "/absolute",
        "A/../escape",
        "data/CON.txt",
        "data/payload.dll",
        "outside.json",
    ] {
        let mut bad = Fixture::new("sample", "1.0.0", "xsk");
        bad.payload.push((unsafe_path.to_owned(), b"data".to_vec()));
        bad.declare_payloads();
        bad.write(&path);
        assert!(preview(&path, trusted).is_err(), "{unsafe_path}");
    }
    let mut bad = Fixture::new("sample", "1.0.0", "xsk");
    bad.payload
        .push(("Data/second.json".to_owned(), b"data".to_vec()));
    bad.declare_payloads();
    bad.write(&path);
    assert!(matches!(preview(&path, trusted), Err(E::InvalidManifest)));
    let mut bad = Fixture::new("sample", "1.0.0", "xsk");
    bad.manifest["target"]["os"] = json!("other");
    bad.write(&path);
    assert!(matches!(preview(&path, trusted), Err(E::Incompatible)));
    let mut bad = Fixture::new("sample", "1.0.0", "xsk");
    bad.manifest["publisher_key_id"] = json!("0".repeat(64));
    bad.write(&path);
    assert!(matches!(
        preview(&path, trusted),
        Err(E::UntrustedPublisher)
    ));
}

#[test]
fn old_msse_is_dispatched_only_when_exactly_recognized() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("provider.msse");
    let legacy = ("extension.json".to_owned(), EXAMPLE.to_vec());
    fs::write(&path, zip(&[legacy.clone()], CompressionMethod::Stored)).unwrap();
    assert!(matches!(
        preview(&path, trusted),
        Err(E::DeclarativePackage)
    ));
    let mut mixed = Fixture::new("sample", "1.0.0", "xsk").entries();
    mixed.push(legacy);
    fs::write(&path, zip(&mixed, CompressionMethod::Stored)).unwrap();
    assert!(matches!(preview(&path, trusted), Err(E::InvalidArchive)));
}

#[test]
fn transactional_revalidation_and_conflicts_preserve_active_generation() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let repo = SessionRepository::new(profile.clone());
    let path = tmp.path().join("provider.msse");
    Fixture::new("sample", "2.0.0", "xsk").write(&path);
    let first = preview(&path, trusted).unwrap();
    install(&repo, &path, &first, None, trusted).unwrap();
    let prev = Some(first.info.generation.as_str());
    Fixture::new("sample", "2.1.0", "xsk").write(&path);
    let new = preview(&path, trusted).unwrap();
    Fixture::new("sample", "2.2.0", "xsk").write(&path);
    assert!(matches!(
        install(&repo, &path, &new, prev, trusted),
        Err(E::Tampered)
    ));
    Fixture::new("sample", "1.0.0", "xsk").write(&path);
    let old = preview(&path, trusted).unwrap();
    assert!(matches!(
        install(&repo, &path, &old, prev, trusted),
        Err(E::Conflict)
    ));
    let mut same = Fixture::new("sample", "2.0.0", "xsk");
    same.manifest["descriptor"]["name"] = json!("Переподписанная версия");
    same.write(&path);
    let same = preview(&path, trusted).unwrap();
    assert!(matches!(
        install(&repo, &path, &same, prev, trusted),
        Err(E::Conflict)
    ));
    for (id, ext) in [("other", "xsk"), ("builtin", "yml")] {
        Fixture::new(id, "1.0.0", ext).write(&path);
        let conflict = preview(&path, trusted).unwrap();
        assert!(matches!(
            install(&repo, &path, &conflict, None, trusted),
            Err(E::Conflict)
        ));
    }
    let legacy = profile.join("extensions");
    fs::create_dir(&legacy).unwrap();
    fs::write(
        legacy.join("example.msse"),
        zip(
            &[("extension.json".to_owned(), EXAMPLE.to_vec())],
            CompressionMethod::Stored,
        ),
    )
    .unwrap();
    Fixture::new("org.example.demo", "1.0.0", "other").write(&path);
    let conflict = preview(&path, trusted).unwrap();
    assert!(matches!(
        install(&repo, &path, &conflict, None, trusted),
        Err(E::Conflict)
    ));
    let (active, failed) = installed(&repo, trusted).unwrap();
    assert!(!failed);
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].info, first.info);
    active[0].verify_with(trusted).unwrap();
}

#[test]
fn lazy_activation_verifies_executable_and_root_structure() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = SessionRepository::new(tmp.path().join("profile"));
    let path = tmp.path().join("provider.msse");
    Fixture::new("sample", "1.0.0", "xsk").write(&path);
    let first = preview(&path, trusted).unwrap();
    install(&repo, &path, &first, None, trusted).unwrap();
    let (providers, failed) = installed(&repo, trusted).unwrap();
    assert!(!failed);
    let provider = &providers[0];
    provider.verify_with(trusted).unwrap();
    let parent = provider.executable.parent().unwrap();
    fs::write(parent.join("data/item.json"), b"broken").unwrap();
    // Данные проверяются самим подписанным поставщиком при чтении, а
    // явная повторная установка всё равно не подтверждает испорченный набор.
    provider.verify_with(trusted).unwrap();
    assert!(matches!(
        install(&repo, &path, &first, Some(&first.info.generation), trusted),
        Err(E::Tampered)
    ));
    fs::write(parent.join("foreign.dll"), b"data").unwrap();
    assert!(matches!(provider.verify_with(trusted), Err(E::Tampered)));
    fs::remove_file(parent.join("foreign.dll")).unwrap();
    fs::write(&provider.executable, b"modified").unwrap();
    assert!(matches!(provider.verify_with(trusted), Err(E::Tampered)));
}

#[test]
fn production_anchor_is_bound_to_its_fingerprint() {
    let id = "2ef0669c44ee43d2a6988185aec084b674046da8c397ba235275af047ae13aa4";
    assert_eq!(sha(&production_key(id).unwrap()), id);
    assert!(production_key(&key_id()).is_none());
}

#[test]
fn exact_orphan_is_adopted_but_unlisted_content_is_preserved() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let repo = SessionRepository::new(profile.clone());
    let package = tmp.path().join("orphan.msse");
    Fixture::new("sample", "1.0.0", "xsk").write(&package);
    let approved = preview(&package, trusted).unwrap();
    install(&repo, &package, &approved, None, trusted).unwrap();
    let (active, _) = installed(&repo, trusted).unwrap();
    let generation = active[0].executable.parent().unwrap().to_path_buf();
    drop(active);
    let registry = profile.join("language-providers/registry.json");
    // Моделируем потерю публикации указателя, а не произвольное удаление.
    fs::remove_file(&registry).unwrap();
    let extra = generation.join("data/unlisted.json");
    fs::write(&extra, b"unlisted").unwrap();
    assert!(matches!(
        install(&repo, &package, &approved, None, trusted),
        Err(E::Tampered)
    ));
    assert_eq!(fs::read(&extra).unwrap(), b"unlisted");
    fs::remove_file(&extra).unwrap();
    assert_eq!(
        install(&repo, &package, &approved, None, trusted).unwrap(),
        approved.info
    );
    let (active, failed) = installed(&repo, trusted).unwrap();
    assert!(!failed);
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].executable.parent().unwrap(), generation);
    active[0].verify_with(trusted).unwrap();
}

#[test]
fn corrupt_registry_cannot_use_an_id_alias_for_retirement() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let repo = SessionRepository::new(profile.clone());
    let package = tmp.path().join("sample.msse");
    Fixture::new("sample", "1.0.0", "xsk").write(&package);
    let approved = preview(&package, trusted).unwrap();
    install(&repo, &package, &approved, None, trusted).unwrap();
    let registry = profile.join("language-providers/registry.json");
    let mut index: Value = serde_json::from_slice(&fs::read(&registry).unwrap()).unwrap();
    index["retired"] = json!([{"id":"Sample", "generation": approved.info.generation}]);
    fs::write(&registry, serde_json::to_vec(&index).unwrap()).unwrap();
    assert!(matches!(installed(&repo, trusted), Err(E::InvalidManifest)));
    assert!(
        profile
            .join("language-providers/sample")
            .join(&approved.info.generation)
            .exists()
    );
}
