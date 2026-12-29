//! Сборка argv на рабочем потоке: прямой запуск обычного Java JAR.
use std::{env, fs::File, os::fd::OwnedFd, path::Path, process::Command};

use rustix::fs::{self, AtFlags, Mode, OFlags, Stat};

use super::{Failure, unix::executable};
use crate::projects::{JavaRuntime, ServerLaunch, resolve_alias_java};

pub(super) fn command(
    target: &ServerLaunch,
    cwd: &OwnedFd,
    root: &Path,
) -> Result<(Command, Stat, Stat), Failure> {
    let java = match target.settings().map(|settings| &settings.java) {
        Some(JavaRuntime::Local(path)) => {
            if !path.is_absolute()
                || path.starts_with(root)
                || !executable(path)
                || path.canonicalize().ok().as_ref() != Some(path)
            {
                return Err(Failure::Java);
            }
            path.clone()
        }
        Some(JavaRuntime::Alias(path)) => {
            resolve_alias_java(path, root).map_err(|_| Failure::Java)?
        }
        None | Some(JavaRuntime::Path) => env::var_os("PATH")
            .into_iter()
            .flat_map(|path| env::split_paths(&path).collect::<Vec<_>>())
            .filter(|directory| directory.is_absolute() && !directory.starts_with(root))
            .filter_map(|directory| directory.join("java").canonicalize().ok())
            .find(|path| !path.starts_with(root) && executable(path))
            .ok_or(Failure::Java)?,
    };
    let java_version = fs::stat(&java).map_err(|_| Failure::Java)?;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let jar = fs::openat(cwd, target.jar(), flags, Mode::empty())
        .map(File::from)
        .map_err(|_| Failure::ServerJar)?;
    let version = fs::fstat(&jar).map_err(|_| Failure::ServerJar)?;
    if !jar.metadata().is_ok_and(|metadata| metadata.is_file()) || !target.matches_jar(&jar) {
        return Err(Failure::ServerJar);
    }
    let mut command = Command::new(java);
    if let Some(settings) = target.settings() {
        settings.validate().map_err(|_| Failure::ServerSettings)?;
        command.args(settings.jvm_arguments());
    }
    // Оставляем фактическое имя: Java манифест может содержать Class-Path,
    // а ядро — искать ресурсы относительно своего JAR. ./ не даёт имени
    // файла стать параметром запуска. Никакой интерпретации оболочкой.
    command.arg("-jar").arg(Path::new(".").join(target.jar()));
    if let Some(settings) = target
        .settings()
        .filter(|settings| !settings.program.is_empty())
    {
        command.args(&settings.program);
    } else if target.no_gui() {
        command.arg("nogui");
    }
    Ok((command, version, java_version))
}

pub(super) fn same_jar(cwd: &OwnedFd, target: &ServerLaunch, version: &Stat) -> bool {
    fs::statat(cwd, target.jar(), AtFlags::SYMLINK_NOFOLLOW)
        .is_ok_and(|current| same_stamp(&current, version))
}

pub(super) fn same_java(command: &Command, version: &Stat) -> bool {
    let path = Path::new(command.get_program());
    path.canonicalize().is_ok_and(|current| current == path)
        && executable(path)
        && fs::stat(path).is_ok_and(|current| same_stamp(&current, version))
}

fn same_stamp(current: &Stat, version: &Stat) -> bool {
    current.st_dev == version.st_dev
        && current.st_ino == version.st_ino
        && current.st_size == version.st_size
        && current.st_mtime == version.st_mtime
        && current.st_mtime_nsec == version.st_mtime_nsec
        && current.st_ctime == version.st_ctime
        && current.st_ctime_nsec == version.st_ctime_nsec
}
