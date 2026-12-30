//! Установка подписанных нативных языковых пакетов в личное хранилище.
//! Не смешивается с декларативными .msse и не запускает код при чтении.

mod archive;
mod manifest;
mod repository;

pub use manifest::{LanguagePackageError, LanguagePackageInfo, LanguagePackagePreview};
pub use repository::InstalledLanguageProvider;

#[cfg(test)]
mod tests;
