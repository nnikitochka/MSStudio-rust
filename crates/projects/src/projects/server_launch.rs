//! Точная цель запуска, полученная из снимка сборки. Обнаружение ядра
//! само по себе никогда не запускает ни Java, ни скрипты.
use std::path::Path;
use std::sync::Arc;

use super::{ProjectId, RootBinding, ServerCore, ServerCoreKind, ServerRunSettings};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServerLaunch {
    project: ProjectId,
    binding: RootBinding,
    core: ServerCore,
    name: Arc<str>,
    settings: Option<Arc<ServerRunSettings>>,
}

impl ServerLaunch {
    pub fn new(
        project: ProjectId,
        binding: RootBinding,
        core: &ServerCore,
        name: Arc<str>,
        settings: Option<ServerRunSettings>,
    ) -> Option<Self> {
        (core.valid()
            && settings
                .as_ref()
                .is_none_or(|value| value.validate().is_ok()))
        .then(|| Self {
            project,
            binding,
            core: core.clone(),
            name,
            settings: settings.map(Arc::new),
        })
    }

    pub fn project(&self) -> ProjectId {
        self.project
    }

    pub fn binding(&self) -> &RootBinding {
        &self.binding
    }

    pub fn name(&self) -> &Arc<str> {
        &self.name
    }

    pub fn settings(&self) -> Option<&ServerRunSettings> {
        self.settings.as_deref()
    }

    pub fn jar(&self) -> &Path {
        &self.core.jar
    }

    /// Тип подтверждённого ядра для интерпретации записей запуска.
    pub fn core_kind(&self) -> ServerCoreKind {
        self.core.kind
    }

    pub(super) fn minecraft_version(&self) -> Option<&str> {
        self.core.minecraft_version.as_deref()
    }

    pub(super) fn matches_core(&self, detected: &super::CoreDetection) -> bool {
        matches!(detected, super::CoreDetection::Detected { core } if core == &self.core)
    }

    pub fn no_gui(&self) -> bool {
        !matches!(
            self.core.kind,
            ServerCoreKind::Velocity | ServerCoreKind::BungeeCord | ServerCoreKind::Waterfall
        )
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    pub fn matches_jar(&self, file: &std::fs::File) -> bool {
        // Проверяем именно переданный открытый обычный файл, не доверяем
        // тому, что старый кэш ещё описывает содержимое пути.
        let mut budget = super::server_core::MAX_ROOT_READ;
        super::server_core::jar::inspect(file, &mut budget, self.core.jar.clone())
            .is_ok_and(|found| found.as_ref() == Some(&self.core))
    }
}
