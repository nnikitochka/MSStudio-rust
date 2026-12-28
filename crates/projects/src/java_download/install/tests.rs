use std::{
    cell::RefCell,
    io::{Cursor, Write},
    sync::atomic::Ordering,
};

use super::*;
use crate::java_download::ArchiveFormat;

const RELEASE: &[u8] =
    b"JAVA_VERSION=\"21.0.13.1\"\nIMPLEMENTOR=\"Fixture Java\"\nOS_ARCH=\"x86_64\"\n";
const LAUNCHER: &[u8] = b"#!/bin/sh\ntouch must-never-run\n";
const BASE: &str = "jdk-fixture";

struct Fixture {
    _temp: tempfile::TempDir,
    registry: PathBuf,
    destination: PathBuf,
    server: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let server = root.join("server");
        fs::create_dir(&server).unwrap();
        let registry = root.join("registry");
        Self {
            _temp: temp,
            destination: registry.join("java-21"),
            registry,
            server,
        }
    }

    fn assert_clean(&self, installed: bool) {
        assert_eq!(self.destination.exists(), installed);
        assert!(fs::read_dir(&self.server).unwrap().next().is_none());
        if let Ok(entries) = fs::read_dir(&self.registry) {
            assert_eq!(
                entries.count(),
                usize::from(installed),
                "temp staging leaked"
            );
        }
    }

    fn install(
        &self,
        package: &JavaPackage,
        archive: &[u8],
        cancel: &AtomicBool,
        progress: &dyn Fn(JavaProgress),
    ) -> Result<JavaCandidate, Error> {
        install(
            package,
            &self.destination,
            &self.server,
            &[],
            cancel,
            progress,
            |out| out.write_all(archive).map_err(|_| Error::Network),
        )
    }
}

fn package(slice: &[u8], format: ArchiveFormat, kind: JavaKind) -> JavaPackage {
    JavaPackage {
        kind,
        vendor: "Fixture Java".into(),
        version: "21.0.13.1".into(),
        label: "Fixture".into(),
        url: "https://example.invalid/fixture".into(),
        format,
        archive_size: slice.len() as u64,
        unpacked_size: None,
        sha256: Sha256::digest(slice).into(),
        install_folder: "java-21".into(),
        package_root_prefix: Some(format!("./{BASE}/")),
        package_to_java_home_prefix: None,
        unpack_prefix_filter: None,
        feature: 21,
        preview: false,
    }
}

fn tar_file(ar: &mut tar::Builder<Vec<u8>>, name: &str, mode: u32, contents: &[u8]) {
    let mut header = tar::Header::new_ustar();
    header.set_mode(mode);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(0);
    header.set_size(contents.len() as u64);
    header.set_path(name).unwrap();
    header.set_cksum();
    ar.append(&header, Cursor::new(contents)).unwrap();
}

fn tar_symlink(ar: &mut tar::Builder<Vec<u8>>, name: &str, target: &str, hard: bool) {
    let mut header = tar::Header::new_ustar();
    header.set_entry_type(if hard {
        tar::EntryType::Link
    } else {
        tar::EntryType::Symlink
    });
    header.set_mode(0o777);
    header.set_size(0);
    header.set_path(name).unwrap();
    header.set_link_name(target).unwrap();
    header.set_cksum();
    ar.append(&header, io::empty()).unwrap();
}

fn base_tar(kind: JavaKind) -> tar::Builder<Vec<u8>> {
    let mut ar = tar::Builder::new(Vec::new());
    tar_file(
        &mut ar,
        &format!("{BASE}/bin/{}", launcher_name()),
        0o4755,
        LAUNCHER,
    );
    tar_file(&mut ar, &format!("{BASE}/release"), 0o666, RELEASE);
    tar_file(
        &mut ar,
        &format!("{BASE}/lib/modules"),
        0o644,
        b"fixture-runtime",
    );
    if kind == JavaKind::Jdk {
        let compiler = if cfg!(windows) { "javac.exe" } else { "javac" };
        tar_file(
            &mut ar,
            &format!("{BASE}/bin/{compiler}"),
            0o755,
            b"fixture-compiler",
        );
    }
    ar
}

fn gzip(ar: tar::Builder<Vec<u8>>, trailer: &[u8]) -> Vec<u8> {
    let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    out.write_all(&ar.into_inner().unwrap()).unwrap();
    out.write_all(trailer).unwrap();
    out.finish().unwrap()
}

fn base_zip() -> zip::ZipWriter<Cursor<Vec<u8>>> {
    use zip::write::SimpleFileOptions;
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name, bytes: &[u8]| {
        zip.start_file(name, SimpleFileOptions::default().unix_permissions(0o755))
            .unwrap();
        zip.write_all(bytes).unwrap();
    };
    add(format!("{BASE}/bin/{}", launcher_name()), LAUNCHER);
    add(format!("{BASE}/release"), RELEASE);
    add(format!("{BASE}/lib/modules"), b"fixture-runtime");
    zip
}

#[test]
fn verified_tar_jdk_uses_only_passive_version_and_never_grants_special_modes() {
    let fixture = Fixture::new();
    let archive = gzip(base_tar(JavaKind::Jdk), &[]);
    let package = package(&archive, ArchiveFormat::TarGz, JavaKind::Jdk);
    let events = RefCell::new(Vec::new());
    let row = fixture
        .install(&package, &archive, &AtomicBool::new(false), &|event| {
            events.borrow_mut().push(event);
        })
        .unwrap();
    assert_eq!(
        row.path,
        fixture.destination.join("bin").join(launcher_name())
    );
    assert_eq!(row.release.unwrap().version, "21.0.13.1");
    assert_eq!(fs::read(row.path).unwrap(), LAUNCHER);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(fixture.destination.join("bin").join(launcher_name()))
                .unwrap()
                .permissions()
                .mode()
                & 0o7022,
            0
        );
        assert_eq!(
            fs::metadata(&fixture.destination)
                .unwrap()
                .permissions()
                .mode()
                & 0o022,
            0
        );
    }
    assert_eq!(
        events.borrow().last().unwrap().stage,
        JavaProgressStage::Publish
    );
    fixture.assert_clean(true);
}

#[test]
fn wrapped_zip_jre_has_no_compiler_and_is_discovered_without_root_metadata() {
    let fixture = Fixture::new();
    let archive = base_zip().finish().unwrap().into_inner();
    let mut package = package(&archive, ArchiveFormat::Zip, JavaKind::Jre);
    package.package_root_prefix = None;
    let row = fixture
        .install(&package, &archive, &AtomicBool::new(false), &|_| {})
        .unwrap();
    assert_eq!(
        row.path,
        fixture.destination.join("bin").join(launcher_name())
    );
    assert!(!fixture.destination.join("bin/javac").exists());
    fixture.assert_clean(true);
}

#[test]
fn malformed_hash_wrong_size_and_cancel_remain_unpublished() {
    let fixture = Fixture::new();
    let archive = gzip(base_tar(JavaKind::Jre), &[]);
    let mut package = package(&archive, ArchiveFormat::TarGz, JavaKind::Jre);
    let cancel = AtomicBool::new(false);
    package.sha256[0] ^= 1;
    let events = RefCell::new(Vec::new());
    assert_eq!(
        fixture.install(&package, &archive, &cancel, &|event| events
            .borrow_mut()
            .push(event.stage)),
        Err(Error::Integrity)
    );
    assert!(!events.borrow().contains(&JavaProgressStage::Extract));
    package.sha256[0] ^= 1;
    package.archive_size -= 1;
    assert_eq!(
        fixture.install(&package, &archive, &cancel, &|_| {}),
        Err(Error::Integrity)
    );
    package.archive_size += 2;
    assert_eq!(
        fixture.install(&package, &archive, &cancel, &|_| {}),
        Err(Error::Integrity)
    );
    package.archive_size -= 1;
    assert_eq!(
        fixture.install(&package, &archive, &cancel, &|event| {
            if event.stage == JavaProgressStage::Publish {
                cancel.store(true, Ordering::Relaxed);
            }
        }),
        Err(Error::Cancelled)
    );
    fixture.assert_clean(false);
}

#[test]
fn destination_concurrently_created_is_never_replaced() {
    let fixture = Fixture::new();
    let archive = gzip(base_tar(JavaKind::Jre), &[]);
    let package = package(&archive, ArchiveFormat::TarGz, JavaKind::Jre);
    assert_eq!(
        fixture.install(&package, &archive, &AtomicBool::new(false), &|event| {
            if event.stage == JavaProgressStage::Publish {
                fs::create_dir(&fixture.destination).unwrap();
            }
        }),
        Err(Error::Destination)
    );
    assert!(fs::read_dir(&fixture.destination).unwrap().next().is_none());
    fixture.assert_clean(true);
}

#[test]
fn existing_folder_and_server_descendants_are_rejected_before_fetch() {
    let fixture = Fixture::new();
    let archive = gzip(base_tar(JavaKind::Jre), &[]);
    let package = package(&archive, ArchiveFormat::TarGz, JavaKind::Jre);
    fs::create_dir_all(&fixture.destination).unwrap();
    fs::write(fixture.destination.join("untouched"), b"foreign").unwrap();
    let run = |destination: &Path| {
        install(
            &package,
            destination,
            &fixture.server,
            &[],
            &AtomicBool::new(false),
            &|_| {},
            |_| panic!("unexpected fetch"),
        )
    };
    assert_eq!(run(&fixture.destination), Err(Error::Destination));
    assert_eq!(
        fs::read(fixture.destination.join("untouched")).unwrap(),
        b"foreign"
    );
    assert_eq!(
        run(&fixture.server.join("nested/jdk")),
        Err(Error::Destination)
    );
    fixture.assert_clean(true);
}

#[test]
fn rejects_tar_file_under_link_and_cross_wrapper_symbolic_or_hard_reference() {
    for case in 0..4 {
        let fixture = Fixture::new();
        let mut ar = base_tar(JavaKind::Jre);
        match case {
            0 => {
                tar_symlink(&mut ar, &format!("{BASE}/docs"), "lib", false);
                tar_file(&mut ar, &format!("{BASE}/docs/file"), 0o644, b"x");
            }
            1 => tar_symlink(&mut ar, &format!("{BASE}/l"), "../../escape", false),
            2 => {
                tar_file(&mut ar, "outside/home", 0o644, b"x");
                tar_symlink(&mut ar, &format!("{BASE}/l"), "../outside/home", false);
            }
            _ => {
                tar_file(&mut ar, "outside/home", 0o644, b"x");
                tar_symlink(&mut ar, &format!("{BASE}/l"), "outside/home", true);
            }
        }
        let archive = gzip(ar, &[]);
        let package = package(&archive, ArchiveFormat::TarGz, JavaKind::Jre);
        assert_eq!(
            fixture.install(&package, &archive, &AtomicBool::new(false), &|_| {}),
            Err(Error::Archive)
        );
        fixture.assert_clean(false);
    }
}

#[cfg(unix)]
#[test]
fn preserves_valid_deferred_internal_symlink_and_hardlink() {
    let fixture = Fixture::new();
    let mut ar = base_tar(JavaKind::Jre);
    tar_symlink(
        &mut ar,
        &format!("{BASE}/docs/module-ref"),
        "../lib/modules",
        false,
    );
    tar_symlink(
        &mut ar,
        &format!("{BASE}/docs/hard-module-ref"),
        &format!("{BASE}/lib/modules"),
        true,
    );
    let archive = gzip(ar, &[]);
    let package = package(&archive, ArchiveFormat::TarGz, JavaKind::Jre);
    fixture
        .install(&package, &archive, &AtomicBool::new(false), &|_| {})
        .unwrap();
    assert_eq!(
        fs::read_link(fixture.destination.join("docs/module-ref")).unwrap(),
        Path::new("../lib/modules")
    );
    assert_eq!(
        fs::read(fixture.destination.join("docs/hard-module-ref")).unwrap(),
        b"fixture-runtime"
    );
    fixture.assert_clean(true);
}

#[test]
fn rejects_malformed_archive_paths_case_collisions_and_polyglot_tail() {
    use zip::write::SimpleFileOptions;
    for name in [
        "../escape",
        "/absolute",
        "C:/file",
        r"jdk-fixture\archive",
        "jdk-fixture/NUL.txt",
        "jdk-fixture/lib/modules:stream",
        "jdk-fixture/lib/MODULES",
        "jdk-fixture/lib./alias",
    ] {
        let fixture = Fixture::new();
        let mut zip = base_zip();
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(b"bad").unwrap();
        let archive = zip.finish().unwrap().into_inner();
        let package = package(&archive, ArchiveFormat::Zip, JavaKind::Jre);
        assert_eq!(
            fixture.install(&package, &archive, &AtomicBool::new(false), &|_| {}),
            Err(Error::Archive),
            "{name}"
        );
        fixture.assert_clean(false);
    }
    let fixture = Fixture::new();
    let archive = gzip(base_tar(JavaKind::Jre), b"hidden nonzero data");
    let package = package(&archive, ArchiveFormat::TarGz, JavaKind::Jre);
    assert_eq!(
        fixture.install(&package, &archive, &AtomicBool::new(false), &|_| {}),
        Err(Error::Archive)
    );
    fixture.assert_clean(false);
}

#[test]
fn rejects_runtime_without_required_compiler_or_matching_major() {
    let fixture = Fixture::new();
    let archive = gzip(base_tar(JavaKind::Jre), &[]);
    let mut package = package(&archive, ArchiveFormat::TarGz, JavaKind::Jdk);
    assert_eq!(
        fixture.install(&package, &archive, &AtomicBool::new(false), &|_| {}),
        Err(Error::Java)
    );
    package.kind = JavaKind::Jre;
    package.feature = 17;
    assert_eq!(
        fixture.install(&package, &archive, &AtomicBool::new(false), &|_| {}),
        Err(Error::Java)
    );
    fixture.assert_clean(false);
}

#[cfg(unix)]
#[test]
fn renamed_parent_cannot_redirect_unpack_or_cleanup_into_server() {
    let fixture = Fixture::new();
    let archive = gzip(base_tar(JavaKind::Jre), &[]);
    let package = package(&archive, ArchiveFormat::TarGz, JavaKind::Jre);
    let moved = fixture.registry.with_file_name("relocated-registry");
    assert_eq!(
        fixture.install(&package, &archive, &AtomicBool::new(false), &|event| {
            if event.stage == JavaProgressStage::Verify {
                fs::rename(&fixture.registry, &moved).unwrap();
                std::os::unix::fs::symlink(&fixture.server, &fixture.registry).unwrap();
                let name = fs::read_dir(&moved)
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .file_name();
                fs::create_dir(fixture.server.join(name)).unwrap();
            }
        }),
        Err(Error::Destination)
    );
    let entries: Vec<_> = fs::read_dir(&fixture.server).unwrap().collect();
    assert_eq!(entries.len(), 1);
    let foreign = entries.into_iter().next().unwrap().unwrap().path();
    assert!(fs::read_dir(foreign).unwrap().next().is_none());
    assert!(!fixture.destination.exists());
}

#[cfg(unix)]
#[test]
fn replacing_validated_source_cannot_publish_new_directory_at_the_same_name() {
    let fixture = Fixture::new();
    let archive = gzip(base_tar(JavaKind::Jre), &[]);
    let package = package(&archive, ArchiveFormat::TarGz, JavaKind::Jre);
    let cancel = AtomicBool::new(false);
    assert_eq!(
        fixture.install(&package, &archive, &cancel, &|event| {
            if event.stage != JavaProgressStage::Publish {
                return;
            }
            let stage = fs::read_dir(&fixture.registry)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            let unpack = stage.join("unpack");
            let old = unpack.join(BASE);
            fs::rename(&old, unpack.join("displaced")).unwrap();
            fs::create_dir(&old).unwrap();
            fs::write(old.join("foreign"), b"must not be published").unwrap();
        }),
        Err(Error::Destination)
    );
    fixture.assert_clean(false);
}

#[test]
fn rejects_another_registered_server_before_creating_ancestors_or_fetching() {
    let fixture = Fixture::new();
    let foreign = fixture.server.with_file_name("Another-Server");
    fs::create_dir(&foreign).unwrap();
    let archive = gzip(base_tar(JavaKind::Jre), &[]);
    let package = package(&archive, ArchiveFormat::TarGz, JavaKind::Jre);
    let cancel = AtomicBool::new(false);
    let run = |destination: &Path| {
        install(
            &package,
            destination,
            &fixture.server,
            std::slice::from_ref(&foreign),
            &cancel,
            &|_| {},
            |_| panic!("unexpected fetch"),
        )
    };
    assert_eq!(run(&foreign.join("nested/jdk")), Err(Error::Destination));
    #[cfg(windows)]
    {
        let alias = foreign.with_file_name("another-server");
        assert_eq!(run(&alias.join("nested/jdk")), Err(Error::Destination));
    }
    assert!(fs::read_dir(&foreign).unwrap().next().is_none());
    fixture.assert_clean(false);
}

#[test]
fn absent_protected_root_does_not_block_install_in_disjoint_directory() {
    let fixture = Fixture::new();
    let volume = fixture.server.with_file_name("another-volume");
    fs::create_dir(&volume).unwrap();
    let absent = volume.join("absent-server");
    let archive = gzip(base_tar(JavaKind::Jre), &[]);
    let package = package(&archive, ArchiveFormat::TarGz, JavaKind::Jre);
    let cancel = AtomicBool::new(false);

    let run = |destination: &Path| {
        install(
            &package,
            destination,
            &fixture.server,
            std::slice::from_ref(&absent),
            &cancel,
            &|_| {},
            |out| out.write_all(&archive).map_err(|_| Error::Network),
        )
    };
    assert_eq!(run(&absent.join("nested/jdk")), Err(Error::Destination));
    // Не угадываем коллизию отсутствующего имени через иной регистр тома.
    assert_eq!(run(&volume.join("ABSENT-SERVER")), Err(Error::Destination));
    run(&fixture.destination).unwrap();
    assert!(fs::read_dir(&volume).unwrap().next().is_none());
    fixture.assert_clean(true);
}

#[cfg(unix)]
#[test]
fn redirected_protected_root_is_not_treated_as_missing() {
    let fixture = Fixture::new();
    let foreign = fixture.server.with_file_name("Another-Server");
    std::os::unix::fs::symlink("not-present", &foreign).unwrap();
    let archive = gzip(base_tar(JavaKind::Jre), &[]);
    let package = package(&archive, ArchiveFormat::TarGz, JavaKind::Jre);
    assert_eq!(
        install(
            &package,
            &fixture.destination,
            &fixture.server,
            std::slice::from_ref(&foreign),
            &AtomicBool::new(false),
            &|_| {},
            |_| panic!("unexpected fetch")
        ),
        Err(Error::Destination)
    );
    fixture.assert_clean(false);
}
