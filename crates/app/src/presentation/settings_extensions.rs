//! Действия над пакетами самостоятельны: подтверждение пакета не применяет
//! несвязанный черновик настроек и не меняет провайдеры текущего запуска.

use std::path::PathBuf;

use msstudio_projects::session::LanguagePackagePreview;

use super::{Effect, NotificationSource, Presentation, SettingsAction};
use crate::{
    extension_io::{ExtensionOutcome, ExtensionRequest},
    extensions::{InstalledExtension, PackageChange},
    localization::Key,
};

#[derive(Default)]
pub(super) struct PackageState {
    queued: Option<ExtensionRequest>,
    busy: bool,
    review: Option<Review>,
    remove: Option<String>,
    notice: Option<Key>,
}

struct Review {
    source: PathBuf,
    preview: LanguagePackagePreview,
    expected_previous: Option<String>,
    previous_version: Option<String>,
}

pub struct PackageReviewModel<'a> {
    pub name: &'a str,
    pub id: &'a str,
    pub version: &'a str,
    pub publisher: &'a str,
    pub previous_version: Option<&'a str>,
    pub unpacked_bytes: u64,
    pub already_installed: bool,
}

#[derive(Default)]
pub struct PackageSettingsModel<'a> {
    pub busy: bool,
    pub review: Option<PackageReviewModel<'a>>,
    pub remove: Option<&'a InstalledExtension>,
    pub notice: Option<Key>,
}

impl PackageState {
    pub(super) fn model<'a>(
        &'a self,
        entries: &'a [InstalledExtension],
    ) -> PackageSettingsModel<'a> {
        PackageSettingsModel {
            busy: self.busy,
            review: self.review.as_ref().map(|review| {
                let info = &review.preview.info;
                PackageReviewModel {
                    name: &info.descriptor.name,
                    id: &info.descriptor.id,
                    version: &info.version,
                    publisher: &info.publisher_key_id,
                    previous_version: review.previous_version.as_deref(),
                    unpacked_bytes: review.preview.unpacked_bytes,
                    already_installed: review.expected_previous.as_deref()
                        == Some(info.generation.as_str()),
                }
            }),
            remove: self.remove.as_ref().and_then(|id| {
                entries
                    .iter()
                    .find(|row| row.id == *id && row.managed.is_some())
            }),
            notice: self.notice,
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.busy
    }

    pub(super) fn clear_review(&mut self) {
        self.review = None;
        self.remove = None;
        self.notice = None;
    }

    fn enqueue(&mut self, work: ExtensionRequest) -> Effect {
        self.clear_review();
        self.busy = true;
        self.queued = Some(work);
        Effect::Changed
    }
}

impl Presentation {
    pub fn take_extension_package_request(&mut self) -> Option<ExtensionRequest> {
        self.settings.packages.queued.take()
    }

    pub fn complete_extension_package(&mut self, outcome: ExtensionOutcome) {
        let packages = &mut self.settings.packages;
        if !packages.busy {
            return;
        }
        packages.busy = false;
        packages.queued = None;
        match outcome {
            ExtensionOutcome::Preview(Some((source, preview))) => {
                let descriptor = &preview.info.descriptor;
                let id = &descriptor.id;
                use crate::domain::project_files::FileKind;
                let builtin = descriptor.extensions.iter().any(|extension| {
                    FileKind::from_path(std::path::Path::new(&format!("file.{extension}")))
                        != FileKind::Other
                });
                let conflict = self
                    .settings
                    .extensions
                    .iter()
                    .any(|row| match &row.managed {
                        None => row.id == *id,
                        Some(managed) => {
                            row.id != *id
                                && managed.pending != Some(PackageChange::Removed)
                                && managed.extensions.iter().any(|previous| {
                                    descriptor
                                        .extensions
                                        .iter()
                                        .any(|next| previous.eq_ignore_ascii_case(next))
                                })
                        }
                    });
                if builtin || conflict {
                    packages.notice = Some(Key::SettingsExtensionsPackageConflict);
                    self.notify_error(
                        NotificationSource::Extensions,
                        Key::SettingsExtensionsPackageConflict,
                    );
                    return;
                }
                let existing = self.settings.extensions.iter().find_map(|row| {
                    (row.id == *id)
                        .then_some(row.managed.as_ref())
                        .flatten()
                        .filter(|managed| managed.pending != Some(PackageChange::Removed))
                });
                packages.review = Some(Review {
                    source,
                    preview,
                    expected_previous: existing.map(|entry| entry.generation.clone()),
                    previous_version: existing.map(|entry| entry.version.clone()),
                });
            }
            ExtensionOutcome::Preview(None) => {}
            ExtensionOutcome::Installed(mut row) => {
                let existing = self
                    .settings
                    .extensions
                    .iter_mut()
                    .find(|entry| entry.id == row.id && entry.managed.is_some());
                if let Some(existing) = existing {
                    row.active = existing.active;
                    if let Some(managed) = &mut row.managed {
                        if let Some(former) = &existing.managed {
                            managed.active_version.clone_from(&former.active_version);
                            managed.pending = if former.generation == managed.generation
                                && former.pending != Some(PackageChange::Removed)
                            {
                                former.pending
                            } else if former.pending == Some(PackageChange::Installed) {
                                Some(PackageChange::Installed)
                            } else {
                                Some(PackageChange::Updated)
                            };
                        }
                    }
                    *existing = row;
                } else {
                    self.settings.extensions.push(row);
                    self.settings
                        .extensions
                        .sort_unstable_by(|a, b| a.id.cmp(&b.id));
                }
                packages.notice = Some(Key::SettingsExtensionsPackageSaved);
            }
            ExtensionOutcome::Removed(id) => {
                if let Some(managed) = self
                    .settings
                    .extensions
                    .iter_mut()
                    .filter(|row| row.id == id)
                    .find_map(|row| row.managed.as_mut())
                {
                    managed.pending = Some(PackageChange::Removed);
                }
                packages.notice = Some(Key::SettingsExtensionsPackageRemoved);
            }
            ExtensionOutcome::Failed(key) => {
                packages.notice = Some(key);
                self.notify_error(NotificationSource::Extensions, key);
            }
        }
    }

    pub(super) fn dispatch_packages(&mut self, action: &SettingsAction) -> Option<Effect> {
        let packages = &mut self.settings.packages;
        let effect = match action {
            SettingsAction::ChooseExtensionPackage => {
                if packages.busy {
                    Effect::None
                } else {
                    packages.enqueue(ExtensionRequest::Choose)
                }
            }
            SettingsAction::ConfirmExtensionPackage => {
                if packages.busy {
                    Effect::None
                } else if let Some(review) = packages.review.take() {
                    if review.expected_previous.as_deref()
                        == Some(review.preview.info.generation.as_str())
                    {
                        packages.review = Some(review);
                        return Some(Effect::None);
                    }
                    packages.enqueue(ExtensionRequest::Install {
                        source: review.source,
                        preview: Box::new(review.preview),
                        expected_previous: review.expected_previous,
                    })
                } else {
                    Effect::None
                }
            }
            SettingsAction::RemoveExtensionPackage(id) => {
                if packages.busy
                    || !self.settings.extensions.iter().any(|entry| {
                        entry.id == *id
                            && entry
                                .managed
                                .as_ref()
                                .is_some_and(|item| item.pending != Some(PackageChange::Removed))
                    })
                {
                    Effect::None
                } else {
                    packages.clear_review();
                    packages.remove = Some(id.clone());
                    Effect::Changed
                }
            }
            SettingsAction::ConfirmRemoveExtensionPackage => {
                if packages.busy {
                    Effect::None
                } else if let Some(id) = packages.remove.take() {
                    let generation = self
                        .settings
                        .extensions
                        .iter()
                        .filter(|entry| entry.id == id)
                        .find_map(|entry| entry.managed.as_ref())
                        .filter(|managed| managed.pending != Some(PackageChange::Removed))
                        .map(|managed| managed.generation.clone());
                    if let Some(expected_generation) = generation {
                        packages.enqueue(ExtensionRequest::Remove {
                            id,
                            expected_generation,
                        })
                    } else {
                        Effect::None
                    }
                } else {
                    Effect::None
                }
            }
            SettingsAction::CancelExtensionPackage => {
                if packages.busy {
                    Effect::None
                } else {
                    packages.clear_review();
                    Effect::Changed
                }
            }
            _ => return None,
        };
        Some(effect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{extensions::managed_row, presentation::Action};
    use msstudio_extensions::language::ProviderDescriptor;
    use msstudio_projects::session::LanguagePackageInfo;

    fn info(version: &str, generation: &str) -> LanguagePackageInfo {
        LanguagePackageInfo {
            descriptor: ProviderDescriptor {
                workspace_symbols: false,
                id: "sample".into(),
                name: "Sample".into(),
                sha256: "1".repeat(64),
                artifact_owner: None,
                extensions: vec!["sample".into()],
                exclusions: Vec::new(),
            },
            version: version.into(),
            publisher_key_id: "2".repeat(64),
            generation: generation.repeat(64),
        }
    }

    fn preview(info: LanguagePackageInfo) -> ExtensionOutcome {
        ExtensionOutcome::Preview(Some((
            PathBuf::from("selected.msse"),
            LanguagePackagePreview {
                info,
                package_sha256: "3".repeat(64),
                archive_bytes: 10,
                unpacked_bytes: 11,
                payload_files: 1,
            },
        )))
    }

    fn choose(state: &mut Presentation) {
        assert_eq!(
            state.dispatch_settings(SettingsAction::ChooseExtensionPackage),
            Effect::Changed
        );
        assert!(matches!(
            state.take_extension_package_request(),
            Some(ExtensionRequest::Choose)
        ));
        assert!(state.settings_model().unwrap().extension_packages.busy);
    }

    #[test]
    fn install_update_removal_require_explicit_confirmation_and_preserve_running_version() {
        let mut state = Presentation::default();
        state.settings.extensions = vec![managed_row(&info("1.0.0", "a"), true, None)];
        state.dispatch(Action::OpenSettings);
        choose(&mut state);
        assert_eq!(
            state.dispatch_settings(SettingsAction::Cancel),
            Effect::None
        );
        state.complete_extension_package(preview(info("1.0.1", "b")));
        assert_eq!(
            state
                .settings_model()
                .unwrap()
                .extension_packages
                .review
                .unwrap()
                .previous_version,
            Some("1.0.0")
        );
        assert!(state.take_extension_package_request().is_none());
        state.dispatch_settings(SettingsAction::ConfirmExtensionPackage);
        let Some(ExtensionRequest::Install {
            expected_previous,
            preview,
            ..
        }) = state.take_extension_package_request()
        else {
            panic!("expected update")
        };
        assert_eq!(expected_previous, Some("a".repeat(64)));
        assert_eq!(preview.info.version, "1.0.1");
        state.complete_extension_package(ExtensionOutcome::Installed(managed_row(
            &info("1.0.1", "b"),
            false,
            Some(PackageChange::Installed),
        )));
        let model = state.settings_model().unwrap();
        let entry = &model.extensions[0];
        let managed = entry.managed.as_ref().unwrap();
        assert!(entry.active);
        assert_eq!(managed.active_version.as_deref(), Some("1.0.0"));
        assert_eq!(managed.version, "1.0.1");
        assert_eq!(managed.pending, Some(PackageChange::Updated));
        assert!(model.extensions_restart_required);
        assert!(!model.dirty);
        state.dispatch_settings(SettingsAction::RemoveExtensionPackage("sample".into()));
        assert!(state.take_extension_package_request().is_none());
        state.dispatch_settings(SettingsAction::CancelExtensionPackage);
        assert!(state.take_extension_package_request().is_none());
        state.dispatch_settings(SettingsAction::RemoveExtensionPackage("sample".into()));
        state.dispatch_settings(SettingsAction::ConfirmRemoveExtensionPackage);
        assert!(
            matches!(state.take_extension_package_request(), Some(ExtensionRequest::Remove { id, expected_generation }) if id == "sample" && expected_generation == "b".repeat(64))
        );
        state.complete_extension_package(ExtensionOutcome::Removed("sample".into()));
        let model = state.settings_model().unwrap();
        assert!(model.extensions[0].active);
        assert_eq!(
            model.extensions[0].managed.as_ref().unwrap().pending,
            Some(PackageChange::Removed)
        );
        assert_eq!(
            state.dispatch_settings(SettingsAction::ExtensionEnabled {
                id: "sample".into(),
                enabled: false
            }),
            Effect::None
        );
        assert!(state.settings.disabled_extensions.is_enabled("sample"));
    }

    #[test]
    fn cancelled_preview_same_generation_and_declarative_collision_never_install() {
        let mut state = Presentation::default();
        state.settings.extensions = vec![managed_row(&info("1.0.0", "a"), true, None)];
        state.dispatch(Action::OpenSettings);
        choose(&mut state);
        state.complete_extension_package(preview(info("1.0.0", "a")));
        assert!(
            state
                .settings_model()
                .unwrap()
                .extension_packages
                .review
                .unwrap()
                .already_installed
        );
        assert_eq!(
            state.dispatch_settings(SettingsAction::ConfirmExtensionPackage),
            Effect::None
        );
        assert!(state.take_extension_package_request().is_none());
        state.dispatch_settings(SettingsAction::CancelExtensionPackage);
        choose(&mut state);
        state.complete_extension_package(preview(info("1.0.1", "b")));
        state.dispatch_settings(SettingsAction::CancelExtensionPackage);
        assert_eq!(
            state.dispatch_settings(SettingsAction::ConfirmExtensionPackage),
            Effect::None
        );
        assert!(state.take_extension_package_request().is_none());
        state.settings.extensions[0].managed = None;
        choose(&mut state);
        state.complete_extension_package(preview(info("1.0.1", "b")));
        assert!(
            state.settings_model().unwrap().extension_packages.notice
                == Some(Key::SettingsExtensionsPackageConflict)
        );
        assert!(
            state
                .settings_model()
                .unwrap()
                .extension_packages
                .review
                .is_none()
        );
        assert!(state.take_extension_package_request().is_none());
    }

    #[test]
    fn built_in_and_other_installed_language_selectors_are_rejected_before_review() {
        let mut state = Presentation::default();
        let mut other = info("1.0.0", "a");
        other.descriptor.id = "another".into();
        state.settings.extensions = vec![managed_row(&other, false, None)];
        state.dispatch(Action::OpenSettings);
        choose(&mut state);
        state.complete_extension_package(preview(info("1.0.0", "b")));
        assert!(
            state.settings_model().unwrap().extension_packages.notice
                == Some(Key::SettingsExtensionsPackageConflict)
        );
        assert!(
            state
                .settings_model()
                .unwrap()
                .extension_packages
                .review
                .is_none()
        );
        choose(&mut state);
        let mut builtin = info("1.0.0", "c");
        builtin.descriptor.extensions = vec!["yml".into()];
        state.complete_extension_package(preview(builtin));
        assert!(
            state.settings_model().unwrap().extension_packages.notice
                == Some(Key::SettingsExtensionsPackageConflict)
        );
        assert!(
            state
                .settings_model()
                .unwrap()
                .extension_packages
                .review
                .is_none()
        );
        assert!(state.take_extension_package_request().is_none());
    }
}
