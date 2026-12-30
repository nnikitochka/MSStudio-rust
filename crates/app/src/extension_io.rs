//! Одна операция по явному действию в настройках. У менеджера пакетов
//! в простое нет потока, сканирования или автоматического запуска кода.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
};

use msstudio_projects::session::{LanguagePackageError, LanguagePackagePreview, SessionRepository};

use crate::{
    extensions::{InstalledExtension, PackageChange, managed_row},
    localization::Key,
};

pub enum ExtensionRequest {
    Choose,
    Install {
        source: PathBuf,
        preview: Box<LanguagePackagePreview>,
        expected_previous: Option<String>,
    },
    Remove {
        id: String,
        expected_generation: String,
    },
}

pub enum ExtensionOutcome {
    Preview(Option<(PathBuf, LanguagePackagePreview)>),
    Installed(InstalledExtension),
    Removed(String),
    Failed(Key),
}

#[derive(Default)]
pub struct ExtensionIo {
    pending: Option<Receiver<ExtensionOutcome>>,
}

impl ExtensionIo {
    pub fn submit(
        &mut self,
        repository: SessionRepository,
        request: ExtensionRequest,
        choose: fn(&str, &str) -> Result<Option<PathBuf>, ()>,
        title: &'static str,
        filter: &'static str,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> bool {
        if self.pending.is_some() {
            return false;
        }
        let (send, receive) = mpsc::channel();
        let started = std::thread::Builder::new()
            .name("msstudio-extension-package".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    execute(&repository, request, || choose(title, filter))
                }))
                .unwrap_or(ExtensionOutcome::Failed(Key::SettingsExtensionsPackageIo));
                if send.send(result).is_ok() {
                    wake();
                }
            });
        if started.is_err() {
            return false;
        }
        self.pending = Some(receive);
        true
    }

    pub fn take(&mut self) -> Option<ExtensionOutcome> {
        let result = match self.pending.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => {
                ExtensionOutcome::Failed(Key::SettingsExtensionsPackageIo)
            }
        };
        self.pending = None;
        Some(result)
    }
}

fn execute(
    repository: &SessionRepository,
    request: ExtensionRequest,
    choose: impl FnOnce() -> Result<Option<PathBuf>, ()>,
) -> ExtensionOutcome {
    match request {
        ExtensionRequest::Choose => match choose() {
            Ok(Some(source)) => match repository.preview_language_package(&source) {
                Ok(preview) => ExtensionOutcome::Preview(Some((source, preview))),
                Err(error) => ExtensionOutcome::Failed(error_key(&error)),
            },
            Ok(None) => ExtensionOutcome::Preview(None),
            Err(()) => ExtensionOutcome::Failed(Key::SettingsExtensionsPickerUnavailable),
        },
        ExtensionRequest::Install {
            source,
            preview,
            expected_previous,
        } => {
            match repository.install_language_package(
                &source,
                &preview,
                expected_previous.as_deref(),
            ) {
                Ok(info) => ExtensionOutcome::Installed(managed_row(
                    &info,
                    false,
                    Some(PackageChange::Installed),
                )),
                Err(error) => ExtensionOutcome::Failed(error_key(&error)),
            }
        }
        ExtensionRequest::Remove {
            id,
            expected_generation,
        } => match repository.remove_language_package(&id, &expected_generation) {
            Ok(()) => ExtensionOutcome::Removed(id),
            Err(error) => ExtensionOutcome::Failed(error_key(&error)),
        },
    }
}

fn error_key(error: &LanguagePackageError) -> Key {
    match error {
        LanguagePackageError::DeclarativePackage => Key::SettingsExtensionsPackageDeclarative,
        LanguagePackageError::InvalidArchive | LanguagePackageError::InvalidManifest => {
            Key::SettingsExtensionsPackageInvalid
        }
        LanguagePackageError::UntrustedPublisher | LanguagePackageError::InvalidSignature => {
            Key::SettingsExtensionsPackageUntrusted
        }
        LanguagePackageError::Incompatible => Key::SettingsExtensionsPackageIncompatible,
        LanguagePackageError::ResourceLimit => Key::SettingsExtensionsPackageLimit,
        LanguagePackageError::Tampered => Key::SettingsExtensionsPackageTampered,
        LanguagePackageError::Conflict => Key::SettingsExtensionsPackageConflict,
        LanguagePackageError::Io(_) => Key::SettingsExtensionsPackageIo,
    }
}
