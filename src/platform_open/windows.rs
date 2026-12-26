//! Адаптация контракта Windows Shell перед вызовом opener, не его реализация.
use std::{
    os::windows::ffi::OsStrExt,
    path::{Component, Path, PathBuf, Prefix},
    ptr,
};

use windows_sys::Win32::{
    Foundation::MAX_PATH,
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
};

use crate::presentation::{ExternalOpenError, ExternalOpenTarget};

pub(super) fn prepare_path(
    path: &Path,
    target: ExternalOpenTarget,
) -> Result<PathBuf, ExternalOpenError> {
    // Зарегистрированные корни Windows — канонические локальные тома.
    // UNC, device paths и не-абсолютные имена здесь не поддерживаются.
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(ExternalOpenError::PathUnsupported);
    };
    let Prefix::VerbatimDisk(drive) = prefix.kind() else {
        return Err(ExternalOpenError::PathUnsupported);
    };
    if parts.next() != Some(Component::RootDir) {
        return Err(ExternalOpenError::PathUnsupported);
    }
    if target == ExternalOpenTarget::AssociatedApplication {
        // ShellExecuteW получает проверенный verbatim path, normpath
        // оставляет этот префикс неизменным при повторной попытке.
        return Ok(path.to_path_buf());
    }

    // opener передаёт normalize(path) в ILCreateFromPathW и не снимает
    // verbatim prefix самостоятельно. Преобразуем только к точному DOS
    // имени локального файла; не используем lossy Unicode conversion.
    let mut shell_path = PathBuf::from(format!("{}:\\", char::from(drive)));
    for component in parts {
        let Component::Normal(name) = component else {
            return Err(ExternalOpenError::PathUnsupported);
        };
        shell_path.push(name);
    }

    // Документированный предел ILCreateFromPathW, включая NUL.
    if shell_path.as_os_str().encode_wide().count() >= MAX_PATH as usize
        || shell_path.canonicalize().ok().as_deref() != Some(path)
    {
        return Err(ExternalOpenError::PathUnsupported);
    }
    Ok(shell_path)
}

/// ShellExecuteW допускает расширения оболочки, которым нужен COM STA.
/// Этот объект живёт только в уже существующем рабочем потоке одного запроса.
pub(super) struct ShellApartment;

impl ShellApartment {
    pub(super) fn enter() -> Result<Self, ExternalOpenError> {
        // SAFETY: нулевой reserved pointer; рабочий поток выделен для запроса.
        let result = unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        if result < 0 {
            Err(ExternalOpenError::HandlerFailed)
        } else {
            Ok(Self)
        }
    }
}

impl Drop for ShellApartment {
    fn drop(&mut self) {
        // SAFETY: парный вызов после успешной инициализации в этом потоке.
        unsafe { CoUninitialize() };
    }
}
