use std::{
    fs::{self, File},
    io::{self, Seek, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use sha2::{Digest, Sha256};

use crate::projects::{JavaCandidate, validate_local_java};

use super::{JavaDownloadError as Error, JavaKind, JavaPackage, JavaProgress, JavaProgressStage};

mod archive;
mod destination;
mod stage;
#[cfg(test)]
mod tests;

pub(super) const MAX_ARCHIVE_BYTES: u64 = 768 * 1024 * 1024;
pub(super) const MAX_UNPACKED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const REPORT_INTERVAL: u64 = 1024 * 1024;

struct Job<'a> {
    cancel: &'a AtomicBool,
    report: &'a dyn Fn(JavaProgress),
}

impl Job<'_> {
    fn check(&self) -> Result<(), Error> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    fn emit(&self, stage: JavaProgressStage, bytes: u64, total: Option<u64>) {
        (self.report)(JavaProgress {
            stage,
            bytes,
            total,
        });
    }
}

/// Проверяет весь поток до первого обращения к распаковщику. Временный архив
/// и staging находятся на томе назначения и удаляются при любом отказе.
pub(super) fn install(
    package: &JavaPackage,
    destination: &Path,
    server_root: &Path,
    protected_roots: &[PathBuf],
    cancel: &AtomicBool,
    report: &dyn Fn(JavaProgress),
    fetch: impl FnOnce(&mut dyn Write) -> Result<(), Error>,
) -> Result<JavaCandidate, Error> {
    let job = Job { cancel, report };
    job.check()?;
    if package.archive_size == 0
        || package.archive_size > MAX_ARCHIVE_BYTES
        || package
            .unpacked_size
            .is_some_and(|size| size > MAX_UNPACKED_BYTES)
    {
        return Err(Error::Limit);
    }

    // Не направляем операцию в штатные пользовательские папки по ошибке
    // каталога: относительные префиксы валидируются отдельно от назначения.
    let package_root = prefix(package.package_root_prefix.as_deref())?;
    let java_home = prefix(package.package_to_java_home_prefix.as_deref())?;
    let target = destination::Target::prepare(destination, server_root, protected_roots)?;
    let server_root = target.server_root();
    let stage = stage::Stage::create(&target)?;
    let mut stream = stage.archive()?;
    verified_download(package, &job, &mut stream, fetch)?;

    let unpack = stage.unpack()?;
    job.emit(
        JavaProgressStage::Extract,
        0,
        package.unpacked_size.filter(|size| *size > 0),
    );
    let tree = archive::extract(package, &job, &unpack, stream)?;
    stage.check()?;
    unpack.check()?;
    let installed = match package_root {
        Some(prefix) => unpack.path().join(prefix),
        None => choose_install_root(unpack.path(), java_home.as_deref(), &tree)?,
    };
    archive::check_directory(&installed)?;
    tree.finish_links(&job, &unpack, &installed)?;

    let publication = stage.publication(&unpack, &installed)?;
    let mut candidate = validate_runtime(&installed, java_home.as_deref(), server_root, package)?;
    let installed_launcher = candidate
        .path
        .strip_prefix(&installed)
        .map_err(|_| Error::Java)?;
    let published_launcher = target.path().join(installed_launcher);
    job.emit(JavaProgressStage::Publish, 0, None);
    job.check()?;
    stage.check()?;
    unpack.check()?;
    // На Windows нельзя переименовать сам корень распаковки с активным
    // guard без FILE_SHARE_DELETE. Родитель staging остаётся закреплён.
    drop(unpack);
    stage.publish(publication)?;
    candidate.path = published_launcher;
    Ok(candidate)
}

fn prefix(value: Option<&str>) -> Result<Option<PathBuf>, Error> {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let path = archive::entry_path(value.as_bytes())?;
    Ok((!path.as_os_str().is_empty()).then_some(path))
}

fn launcher_name() -> &'static str {
    if cfg!(windows) { "java.exe" } else { "java" }
}

fn detect_home(root: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let directories: &[&str] = if cfg!(target_os = "macos") {
        &["", "Contents/Home", "Home"]
    } else {
        &[""]
    };
    let homes = home.map_or_else(
        || {
            directories
                .iter()
                .map(|directory| root.join(directory))
                .collect()
        },
        |home| vec![root.join(home)],
    );
    homes.into_iter().find(|home| {
        let path = home.join("bin").join(launcher_name());
        fs::symlink_metadata(path)
            .is_ok_and(|metadata| metadata.is_file() || metadata.file_type().is_symlink())
    })
}

fn choose_install_root(
    unpack: &Path,
    java_home: Option<&Path>,
    tree: &archive::Tree,
) -> Result<PathBuf, Error> {
    // Adoptium JRE не передаёт префикс. Поддерживаем плоский архив и
    // единственный каталог-обёртку; не ищем bin/java произвольно глубоко.
    let mut candidates = std::iter::once(unpack.to_path_buf())
        .chain(tree.top_directories().map(|name| unpack.join(name)))
        .filter(|root| detect_home(root, java_home).is_some());
    let first = candidates.next().ok_or(Error::Java)?;
    if candidates.next().is_some() {
        return Err(Error::Java);
    }
    Ok(first)
}

fn validate_runtime(
    installed: &Path,
    home: Option<&Path>,
    server_root: &Path,
    package: &JavaPackage,
) -> Result<JavaCandidate, Error> {
    let home = detect_home(installed, home).ok_or(Error::Java)?;
    let launcher = home.join("bin").join(launcher_name());
    let candidate = validate_local_java(&launcher, server_root).map_err(|_| Error::Java)?;
    if !candidate.path.starts_with(installed) {
        return Err(Error::Java);
    }
    let release = candidate.release.as_ref().ok_or(Error::Java)?;
    if java_feature(&release.version) != Some(package.feature) {
        return Err(Error::Java);
    }
    let runtime_file = [
        "lib/modules",
        "lib/rt.jar",
        "jre/lib/rt.jar",
        "jre/lib/vm.jar",
    ]
    .into_iter()
    .any(|path| is_internal_file(installed, &home.join(path)));
    if !runtime_file {
        return Err(Error::Java);
    }
    if matches!(package.kind, JavaKind::Jdk) {
        let compiler = if cfg!(windows) { "javac.exe" } else { "javac" };
        if !is_internal_file(installed, &home.join("bin").join(compiler)) {
            return Err(Error::Java);
        }
    }
    Ok(candidate)
}

fn is_internal_file(root: &Path, path: &Path) -> bool {
    path.canonicalize()
        .is_ok_and(|target| target.starts_with(root) && target.is_file())
}

fn java_feature(version: &str) -> Option<u32> {
    version
        .strip_prefix("1.")
        .unwrap_or(version)
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

fn verified_download(
    package: &JavaPackage,
    job: &Job<'_>,
    stream: &mut File,
    fetch: impl FnOnce(&mut dyn Write) -> Result<(), Error>,
) -> Result<(), Error> {
    job.emit(JavaProgressStage::Download, 0, Some(package.archive_size));
    job.check()?;
    let mut outcome = CheckedWriter {
        writer: stream,
        job,
        limit: package.archive_size,
        count: 0,
        reported: 0,
        hash: Sha256::new(),
        error: None,
    };
    let fetched = fetch(&mut outcome);
    job.check()?;
    if let Some(error) = outcome.error.take() {
        return Err(error);
    }
    fetched?;
    outcome.writer.flush().map_err(|_| Error::Storage)?;
    let digest: [u8; 32] = outcome.hash.finalize().into();
    job.emit(
        JavaProgressStage::Verify,
        outcome.count,
        Some(package.archive_size),
    );
    if outcome.count != package.archive_size || digest != package.sha256 {
        return Err(Error::Integrity);
    }
    stream.rewind().map_err(|_| Error::Storage)?;
    Ok(())
}

struct CheckedWriter<'a, 'job> {
    writer: &'a mut File,
    job: &'a Job<'job>,
    limit: u64,
    count: u64,
    reported: u64,
    hash: Sha256,
    error: Option<Error>,
}

impl CheckedWriter<'_, '_> {
    fn fail(&mut self, error: Error) -> io::Error {
        self.error = Some(error);
        io::Error::other("Java download rejected")
    }
}

impl Write for CheckedWriter<'_, '_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.job.check().map_err(|error| self.fail(error))?;
        if bytes.len() as u64 > self.limit - self.count {
            return Err(self.fail(Error::Integrity));
        }
        let written = self
            .writer
            .write(bytes)
            .map_err(|_| self.fail(Error::Storage))?;
        self.hash.update(&bytes[..written]);
        self.count += written as u64;
        if self.count - self.reported >= REPORT_INTERVAL || self.count == self.limit {
            self.reported = self.count;
            self.job
                .emit(JavaProgressStage::Download, self.count, Some(self.limit));
        }
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush().map_err(|_| self.fail(Error::Storage))
    }
}
