//! Стандартные хранилища и явные пользовательские пути. Не создаёт каталоги.
use std::{env, path::PathBuf};

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name).map(PathBuf::from)
}

pub(crate) fn absolute_env_path(name: &str) -> Option<PathBuf> {
    env_path(name).filter(|path| path.is_absolute())
}

/// Только явно заданный домашний путь. Для shell и поиска установленных JDK
/// не добавляем новый обход реального домашнего каталога в изоляции.
pub(crate) fn absolute_home_override() -> Option<PathBuf> {
    #[cfg(windows)]
    let name = "USERPROFILE";
    #[cfg(not(windows))]
    let name = "HOME";
    absolute_env_path(name)
}

pub(crate) fn preference_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        windows_directory("APPDATA", "AppData/Roaming", dirs::preference_dir)
    }
    #[cfg(not(windows))]
    {
        unix_directory(Some("XDG_CONFIG_HOME"), dirs::preference_dir)
    }
}

pub(crate) fn data_local_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        windows_directory("LOCALAPPDATA", "AppData/Local", dirs::data_local_dir)
    }
    // На macOS каталог проектов исторически находится в Application Support.
    #[cfg(target_os = "macos")]
    {
        unix_directory(None, dirs::data_local_dir)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        unix_directory(Some("XDG_DATA_HOME"), dirs::data_local_dir)
    }
}

#[cfg(not(windows))]
fn unix_directory(
    override_key: Option<&str>,
    standard: fn() -> Option<PathBuf>,
) -> Option<PathBuf> {
    resolve_unix_directory(override_key.and_then(env_path), env_path("HOME"), standard)
}

#[cfg(any(not(windows), test))]
fn resolve_unix_directory(
    explicit: Option<PathBuf>,
    home: Option<PathBuf>,
    standard: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    // XDG переопределение приоритетно и на macOS для Preferences.
    if explicit.as_ref().is_some_and(|path| path.is_absolute()) {
        return explicit;
    }
    // Битое явно переданное окружение изолированного профиля не должно
    // незаметно привести к записи в passwd home. Относительный XDG override
    // игнорируем лишь если есть действительный явно заданный HOME.
    if !home.is_some_and(|path| path.is_absolute()) {
        return None;
    }
    standard().filter(|path| path.is_absolute())
}

#[cfg(windows)]
fn windows_directory(
    override_key: &str,
    profile_suffix: &str,
    standard: fn() -> Option<PathBuf>,
) -> Option<PathBuf> {
    resolve_windows_directory(
        env_path(override_key),
        env_path("USERPROFILE"),
        profile_suffix,
        standard,
    )
}

#[cfg(any(windows, test))]
fn resolve_windows_directory(
    explicit: Option<PathBuf>,
    profile: Option<PathBuf>,
    profile_suffix: &str,
    standard: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    if explicit.as_ref().is_some_and(|path| path.is_absolute()) {
        return explicit;
    }
    // Старые явно настроенные профили остаются в прежнем месте, даже если
    // Windows Known Folder настроен иначе (например, перенесён администратором).
    if let Some(profile) = profile.as_ref().filter(|path| path.is_absolute()) {
        return Some(profile.join(profile_suffix));
    }
    if explicit.is_some() || profile.is_some() {
        return None;
    }
    // Только полностью отсутствующие переменные разрешают новый системный
    // fallback Known Folder; битые override/profile не обходят изоляцию.
    standard().filter(|path| path.is_absolute())
}

#[cfg(test)]
mod tests;
