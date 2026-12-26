//! Передача проверенного пути системному обработчику через opener.
//! Ok означает только отсутствие ошибки в ходе запроса, не результат GUI.

use std::path::PathBuf;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use std::{fs, io, path::Path};

use crate::presentation::{ExternalOpenError, ExternalOpenOutcome, ExternalOpenTarget};

pub(crate) type CheckedPath<'a> = dyn Fn() -> Result<PathBuf, ExternalOpenError> + 'a;

#[cfg(windows)]
mod windows;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn open(
    resolve: &CheckedPath<'_>,
    target: ExternalOpenTarget,
) -> Result<ExternalOpenOutcome, ExternalOpenError> {
    dispatch(resolve, target, request)
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn dispatch(
    resolve: &CheckedPath<'_>,
    target: ExternalOpenTarget,
    launch: impl FnOnce(&Path, ExternalOpenTarget) -> Result<(), ExternalOpenError>,
) -> Result<ExternalOpenOutcome, ExternalOpenError> {
    // CheckedPath заново проверяет зарегистрированный корень, привязку
    // и обычный файл. Не разрешаем другую цель через canonicalize.
    let path = resolve()?;
    if !path.is_absolute()
        || path.file_name().is_none()
        || path.as_os_str().as_encoded_bytes().contains(&0)
    {
        return Err(ExternalOpenError::PathUnsupported);
    }
    if fs::canonicalize(&path).ok().as_ref() != Some(&path)
        || !fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file())
    {
        return Err(ExternalOpenError::FileUnavailable);
    }

    launch(&path, target)?;
    Ok(match target {
        ExternalOpenTarget::FileManager => ExternalOpenOutcome::RevealRequested,
        ExternalOpenTarget::AssociatedApplication => ExternalOpenOutcome::RequestDispatched,
    })
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn request(path: &Path, target: ExternalOpenTarget) -> Result<(), ExternalOpenError> {
    #[cfg(target_os = "linux")]
    check_linux_handoff(path, target)?;

    #[cfg(windows)]
    let path = windows::prepare_path(path, target)?;
    #[cfg(windows)]
    let _com = match target {
        ExternalOpenTarget::AssociatedApplication => Some(windows::ShellApartment::enter()?),
        // opener::reveal создаёт собственный COM worker.
        ExternalOpenTarget::FileManager => None,
    };

    match target {
        ExternalOpenTarget::FileManager => opener::reveal(path),
        ExternalOpenTarget::AssociatedApplication => opener::open(path),
    }
    .map_err(map_error)
}

#[cfg(target_os = "linux")]
fn check_linux_handoff(path: &Path, target: ExternalOpenTarget) -> Result<(), ExternalOpenError> {
    // В WSL opener сам переключается на Windows-обработчик с преобразованием
    // имени. MS Studio не обещает безопасную передачу в другую ОС.
    if ["/proc/sys/kernel/osrelease", "/proc/version"]
        .iter()
        .any(|file| {
            fs::read_to_string(file)
                .is_ok_and(|text| text.to_ascii_lowercase().contains("microsoft"))
        })
    {
        return Err(ExternalOpenError::HandlerUnavailable);
    }

    check_xdg_path(path, target, std::env::var_os("BROWSER").as_deref())
}

#[cfg(target_os = "linux")]
fn check_xdg_path(
    path: &Path,
    target: ExternalOpenTarget,
    browser: Option<&std::ffi::OsStr>,
) -> Result<(), ExternalOpenError> {
    let xdg_path = match target {
        ExternalOpenTarget::AssociatedApplication => path,
        // После отказа D-Bus opener может открыть содержащий каталог.
        ExternalOpenTarget::FileManager => {
            path.parent().ok_or(ExternalOpenError::FileUnavailable)?
        }
    };
    // Встроенный fallback xdg-open обрабатывает пути через echo и shell
    // command substitution: LF может исчезнуть, backslash — исказиться.
    let bytes = xdg_path.as_os_str().as_encoded_bytes();
    if bytes.iter().any(|byte| matches!(byte, b'\n' | b'\\')) {
        return Err(ExternalOpenError::PathUnsupported);
    }
    // В шаблоне BROWSER с %s внутренний скрипт запускает результат
    // подстановки без кавычек, поэтому glob может открыть соседний файл.
    if browser.is_some_and(|browser| {
        browser
            .as_encoded_bytes()
            .windows(2)
            .any(|part| part == b"%s")
    }) && bytes.iter().any(|byte| matches!(byte, b'*' | b'?' | b'['))
    {
        return Err(ExternalOpenError::PathUnsupported);
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn map_error(error: opener::OpenError) -> ExternalOpenError {
    match error {
        opener::OpenError::Spawn { source: error, .. }
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::Unsupported
            ) =>
        {
            ExternalOpenError::HandlerUnavailable
        }
        opener::OpenError::Io(error) if error.kind() == io::ErrorKind::Unsupported => {
            ExternalOpenError::HandlerUnavailable
        }
        // Io(NotFound) может означать как исчезнувший файл, так и отсутствие
        // обработчика. Не угадываем причину и не показываем сырой stderr.
        _ => ExternalOpenError::HandlerFailed,
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn open(
    _: &CheckedPath<'_>,
    _: ExternalOpenTarget,
) -> Result<ExternalOpenOutcome, ExternalOpenError> {
    Err(ExternalOpenError::HandlerUnavailable)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests;
