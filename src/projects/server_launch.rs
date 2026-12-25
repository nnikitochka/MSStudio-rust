//! Точная цель запуска, полученная из снимка сборки. Обнаружение ядра
//! само по себе никогда не запускает ни Java, ни скрипты.
use std::path::Path;
use std::sync::Arc;

use super::{ProjectId, RootBinding, ServerCore, ServerCoreKind};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServerLaunch {
    project: ProjectId,
    binding: RootBinding,
    core: ServerCore,
    name: Arc<str>,
}

impl ServerLaunch {
    pub fn new(
        project: ProjectId,
        binding: RootBinding,
        core: &ServerCore,
        name: Arc<str>,
    ) -> Option<Self> {
        core.valid().then(|| Self {
            project,
            binding,
            core: core.clone(),
            name,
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

    pub fn jar(&self) -> &Path {
        &self.core.jar
    }

    pub fn no_gui(&self) -> bool {
        !matches!(
            self.core.kind,
            ServerCoreKind::Velocity | ServerCoreKind::BungeeCord | ServerCoreKind::Waterfall
        )
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn matches_jar(&self, file: &std::fs::File) -> bool {
        // Проверяем именно переданный открытый обычный файл, не доверяем
        // тому, что старый кэш ещё описывает содержимое пути.
        let mut budget = super::server_core::MAX_ROOT_READ;
        super::server_core::jar::inspect(file, &mut budget, self.core.jar.clone())
            .is_ok_and(|found| found.as_ref() == Some(&self.core))
    }
}
