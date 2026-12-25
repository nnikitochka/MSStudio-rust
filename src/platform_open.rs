//! Системный запуск после повторной проверки пути. Ожидается ответ
//! короткоживущего адаптера, а не работа открытого приложения.

use std::{io, path::PathBuf};

#[cfg(target_os = "linux")]
use std::path::Path;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::{Command, Stdio};

use crate::presentation::{ExternalOpenError, ExternalOpenOutcome, ExternalOpenTarget};

pub(crate) type CheckedPath<'a> = dyn Fn() -> Result<PathBuf, ExternalOpenError> + 'a;

impl From<io::Error> for ExternalOpenError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::Unsupported => Self::HandlerUnavailable,
            _ => Self::HandlerFailed,
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn open(
    resolve: &CheckedPath<'_>,
    target: ExternalOpenTarget,
) -> Result<ExternalOpenOutcome, ExternalOpenError> {
    open_linux(resolve, target, reveal_linux, open_default_linux)
}

#[cfg(target_os = "linux")]
fn open_linux(
    resolve: &CheckedPath<'_>,
    target: ExternalOpenTarget,
    reveal: impl FnOnce(&Path) -> io::Result<()>,
    open_default: impl FnOnce(&Path) -> io::Result<()>,
) -> Result<ExternalOpenOutcome, ExternalOpenError> {
    let path = resolve()?;
    match target {
        ExternalOpenTarget::FileManager => {
            if reveal(&path).is_ok() {
                return Ok(ExternalOpenOutcome::Opened);
            }
            // Ответ D-Bus мог занять несколько секунд. Перед отдельным
            // запросом повторяем проверку от корня, а не берём старый путь.
            let path = resolve()?;
            let parent = path.parent().ok_or(ExternalOpenError::FileUnavailable)?;
            open_default(parent)?;
            Ok(ExternalOpenOutcome::OpenedParent)
        }
        ExternalOpenTarget::AssociatedApplication => {
            open_default(&path)?;
            Ok(ExternalOpenOutcome::Opened)
        }
    }
}

#[cfg(target_os = "linux")]
fn reveal_linux(path: &Path) -> io::Result<()> {
    let uri = url::Url::from_file_path(path).map_err(|()| io::ErrorKind::InvalidInput)?;
    // URI приводится к строке GVariant в двойных кавычках; апостроф в
    // имени не требует специального обращения. Массив — один аргумент.
    let items = format!("[{:?}]", uri.as_str());
    request(Command::new("gdbus").args([
        "call",
        "--session",
        "--timeout",
        "5",
        "--dest",
        "org.freedesktop.FileManager1",
        "--object-path",
        "/org/freedesktop/FileManager1",
        "--method",
        "org.freedesktop.FileManager1.ShowItems",
        &items,
        "''",
    ]))
}

#[cfg(target_os = "linux")]
fn open_default_linux(path: &Path) -> io::Result<()> {
    // gio запрашивает запуск зарегистрированного приложения и завершается.
    // xdg-open в зависимости от окружения может жить вместе с GUI-процессом.
    request(Command::new("gio").arg("open").arg(path))
}

#[cfg(target_os = "macos")]
pub(crate) fn open(
    resolve: &CheckedPath<'_>,
    target: ExternalOpenTarget,
) -> Result<ExternalOpenOutcome, ExternalOpenError> {
    let path = resolve()?;
    let mut command = Command::new("open");
    if target == ExternalOpenTarget::FileManager {
        command.arg("-R");
    }
    request(command.arg(path))?;
    Ok(ExternalOpenOutcome::Opened)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn request(command: &mut Command) -> io::Result<()> {
    // Утилиту ожидает фоновый поток. Не сохраняем пути/ошибки обработчика
    // в stderr приложения и не оставляем завершившийся процесс без reap.
    let status = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::ErrorKind::Other.into())
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn open(
    resolve: &CheckedPath<'_>,
    target: ExternalOpenTarget,
) -> Result<ExternalOpenOutcome, ExternalOpenError> {
    let path = resolve()?;
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt, ptr};

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut std::ffi::c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> *mut std::ffi::c_void;
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut std::ffi::c_void, flags: u32) -> i32;
        fn CoUninitialize();
    }

    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain([0]).collect()
    }

    // ShellExecute (включая расширения оболочки) может требовать STA.
    // SAFETY: этот рабочий поток создаётся специально для одного запуска.
    if unsafe { CoInitializeEx(ptr::null_mut(), 2) } < 0 {
        return Err(ExternalOpenError::HandlerFailed);
    }
    let verb = wide(OsStr::new("open"));
    // Не нормализуем расширенные пути и не удаляем их префикс:
    // оболочка может иначе интерпретировать конечные точки/пробелы.
    let shell_path = wide(path.as_os_str());
    let (file, arguments) = match target {
        ExternalOpenTarget::FileManager => {
            let arguments = "/select,\""
                .encode_utf16()
                .chain(shell_path[..shell_path.len() - 1].iter().copied())
                .chain([b'"' as u16, 0])
                .collect();
            (wide(OsStr::new("explorer.exe")), arguments)
        }
        ExternalOpenTarget::AssociatedApplication => (shell_path, Vec::new()),
    };
    // SAFETY: буферы UTF-16 завершаются нулём и существуют весь вызов;
    // отсутствующие HWND, параметры и рабочая директория передаются NULL.
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            if arguments.is_empty() {
                ptr::null()
            } else {
                arguments.as_ptr()
            },
            ptr::null(),
            1, // SW_SHOWNORMAL
        )
    } as isize;
    // SAFETY: парный вызов после успешной инициализации этого потока.
    unsafe { CoUninitialize() };
    if result > 32 {
        Ok(ExternalOpenOutcome::Opened)
    } else {
        Err(ExternalOpenError::HandlerFailed)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub(crate) fn open(
    _: &CheckedPath<'_>,
    _: ExternalOpenTarget,
) -> Result<ExternalOpenOutcome, ExternalOpenError> {
    Err(ExternalOpenError::HandlerUnavailable)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn failed_reveal_revalidates_before_opening_parent() {
        let checks = std::cell::Cell::new(0);
        let result = open_linux(
            &|| {
                checks.set(checks.get() + 1);
                if checks.get() == 1 {
                    Ok(PathBuf::from("/build/server/config.yml"))
                } else {
                    Err(ExternalOpenError::FileUnavailable)
                }
            },
            ExternalOpenTarget::FileManager,
            |path| {
                assert_eq!(path, Path::new("/build/server/config.yml"));
                Err(io::ErrorKind::TimedOut.into())
            },
            |_| panic!("a stale parent must not reach the launcher"),
        );
        assert_eq!(checks.get(), 2);
        assert_eq!(result, Err(ExternalOpenError::FileUnavailable));
    }

    #[test]
    fn launcher_exit_and_spawn_failure_are_not_success() {
        assert!(request(&mut Command::new("/usr/bin/true")).is_ok());
        assert_eq!(
            request(&mut Command::new("/usr/bin/false"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::Other
        );
        assert_eq!(
            request(&mut Command::new("/msstudio-absent-launcher"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }
}

#[cfg(windows)]
pub(crate) fn choose_directory(title: &str) -> Result<Option<std::path::PathBuf>, ()> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
    use windows::{
        Win32::{
            Foundation::ERROR_CANCELLED,
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize,
            },
            UI::Shell::{
                FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
                FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
            },
        },
        core::{HRESULT, PCWSTR},
    };
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: this thread successfully called CoInitializeEx once.
            unsafe { CoUninitialize() };
        }
    }
    // SAFETY: the dialog is created and used on this one STA worker; strings
    // are NUL-terminated, COM objects drop before the Apartment guard.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|_| ())?;
        let _apartment = Apartment;
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).map_err(|_| ())?;
        let options = dialog.GetOptions().map_err(|_| ())?;
        dialog
            .SetOptions(
                options
                    | FOS_PICKFOLDERS
                    | FOS_FORCEFILESYSTEM
                    | FOS_PATHMUSTEXIST
                    | FOS_NOCHANGEDIR,
            )
            .map_err(|_| ())?;
        let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
        dialog.SetTitle(PCWSTR(title.as_ptr())).map_err(|_| ())?;
        match dialog.Show(None) {
            Ok(()) => {}
            Err(error) if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => {
                return Ok(None);
            }
            Err(_) => return Err(()),
        }
        let item = dialog.GetResult().map_err(|_| ())?;
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(|_| ())?;
        if raw.is_null() {
            return Err(());
        }
        let path = PathBuf::from(OsString::from_wide(raw.as_wide()));
        CoTaskMemFree(Some(raw.0.cast()));
        path.is_absolute().then_some(Some(path)).ok_or(())
    }
}
