//! Нативный выбор каталога на рабочем потоке проекта.
use std::path::PathBuf;

/// rfd в macOS сам передаёт показ AppKit на главный поток. Главный UI
/// продолжает обрабатывать события и не ждёт завершения worker синхронно.
pub(super) fn choose_directory(title: &str) -> Result<Option<PathBuf>, ()> {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    {
        validate_selection(rfd::FileDialog::new().set_title(title).pick_folder())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = title;
        Err(())
    }
}

/// Выбор пакета сам по себе ничего не устанавливает. Проверка содержимого
/// и выдача допуска выполняются отдельной операцией репозитория.
pub(super) fn choose_language_package(title: &str, filter: &str) -> Result<Option<PathBuf>, ()> {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    {
        match rfd::FileDialog::new()
            .set_title(title)
            .add_filter(filter, &["msse"])
            .pick_file()
        {
            Some(path) if path.is_absolute() => Ok(Some(path)),
            Some(_) => Err(()),
            None => Ok(None),
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = (title, filter);
        Err(())
    }
}

/// None означает отсутствие результата (отмена либо ошибка backend).
/// Принимаем исходный PathBuf, без преобразования в строку.
fn validate_selection(selected: Option<PathBuf>) -> Result<Option<PathBuf>, ()> {
    match selected {
        Some(path) if path.is_absolute() && path.is_dir() => Ok(Some(path)),
        Some(_) => Err(()),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    struct Area(PathBuf);
    impl Area {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "msstudio-directory-picker-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Area {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_existing_absolute_directory_is_selected() {
        let area = Area::new();
        let file = area.0.join("file");
        fs::write(&file, b"example").unwrap();
        let dir = area.0.join("folder ");
        fs::create_dir(&dir).unwrap();
        assert_eq!(validate_selection(Some(dir.clone())), Ok(Some(dir)));
        assert_eq!(validate_selection(None), Ok(None));
        assert_eq!(validate_selection(Some(PathBuf::from("relative"))), Err(()));
        assert_eq!(validate_selection(Some(file)), Err(()));
        assert_eq!(validate_selection(Some(area.0.join("missing"))), Err(()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn native_non_utf8_path_is_preserved_if_backend_supplied_it() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};
        let area = Area::new();
        let dir = area.0.join(OsString::from_vec(b"folder-\xff".to_vec()));
        fs::create_dir(&dir).unwrap();
        assert_eq!(validate_selection(Some(dir.clone())), Ok(Some(dir)));
    }
}
