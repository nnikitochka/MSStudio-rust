//! Справочники точных имён Bukkit из выбранной сборки/API.
use std::path::{Path, PathBuf};

use super::{
    CoreDetection, ProjectError, ProjectId, ProjectRepository, RootBinding, ServerCore,
    ServerCoreKind, server_core,
};

mod class;
mod sources;
#[cfg(test)]
mod tests;

/// Независимые пространства имён публичного Bukkit API, а не идентификаторы
/// vanilla-ресурсов Minecraft. Источник определяется выбранной сборкой.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CatalogKind {
    Materials,
    Particles,
    PotionEffects,
    BukkitSounds,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaterialSourceKind {
    Core,
    BuildLibrary,
    Maven,
    Gradle,
}

#[derive(Debug, Eq, PartialEq)]
pub struct MaterialSource {
    pub kind: MaterialSourceKind,
    pub jar: PathBuf,
    pub api_version: Option<String>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct MaterialCatalog {
    pub minecraft_version: Option<String>,
    pub core: ServerCoreKind,
    pub source: MaterialSource,
    pub names: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaterialError {
    Project(ProjectError),
    UnrecognizedCore,
    UnsupportedCore,
    NoSource,
    InvalidSource,
    Ambiguous,
}

impl MaterialCatalog {
    pub fn load(
        repository: &ProjectRepository,
        project: ProjectId,
        binding: &RootBinding,
    ) -> Result<Self, MaterialError> {
        repository
            .with_project(&project, |current| {
                current.check_binding(binding)?;
                current
                    .check_root(&binding.id())
                    .map_err(|error| match error {
                        ProjectError::Io(kind) => ProjectError::RootUnavailable(kind),
                        other => other,
                    })?;
                let root = current.root(&binding.id())?;
                Ok(resolve(
                    root.path(),
                    crate::user_paths::absolute_env_path("HOME").as_deref(),
                ))
            })
            .map_err(MaterialError::Project)?
    }
    /// Только байты самого ядра или явно объявленного им API с проверенным SHA-256.
    pub fn load_from_core(
        repository: &ProjectRepository,
        project: ProjectId,
        binding: &RootBinding,
    ) -> Result<Self, MaterialError> {
        Self::load_catalog_from_core(repository, project, binding, CatalogKind::Materials)
    }

    /// Контекстное дополнение доверяет только классу самого ядра или явно
    /// объявленной локальной библиотеке API с совпадающим SHA-256. Глобальные
    /// Maven/Gradle-кэши не являются источником для дополнения.
    pub fn load_catalog_from_core(
        repository: &ProjectRepository,
        project: ProjectId,
        binding: &RootBinding,
        kind: CatalogKind,
    ) -> Result<Self, MaterialError> {
        repository
            .with_project(&project, |current| {
                current.check_binding(binding)?;
                current.check_root(&binding.id())?;
                let root = current.root(&binding.id())?;
                Ok(resolve_with_policy(root.path(), None, true, kind))
            })
            .map_err(MaterialError::Project)?
    }
}

fn resolve(root: &Path, home: Option<&Path>) -> Result<MaterialCatalog, MaterialError> {
    resolve_with_policy(root, home, false, CatalogKind::Materials)
}

fn resolve_with_policy(
    root: &Path,
    home: Option<&Path>,
    require_declared: bool,
    kind: CatalogKind,
) -> Result<MaterialCatalog, MaterialError> {
    // Только явный запрос. Старый снимок артефактов не подтверждает текущий JAR.
    let core = match server_core::detect(root) {
        CoreDetection::Detected { core } => core,
        CoreDetection::Ambiguous => return Err(MaterialError::Ambiguous),
        _ => return Err(MaterialError::UnrecognizedCore),
    };
    let family = sources::Family::for_core(core.kind).ok_or(MaterialError::UnsupportedCore)?;
    let (source, names) = sources::read(root, home, &core, family, require_declared, kind)?;
    Ok(MaterialCatalog {
        minecraft_version: core.minecraft_version,
        core: core.kind,
        source,
        names,
    })
}
