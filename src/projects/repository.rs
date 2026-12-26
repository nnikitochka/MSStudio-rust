use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::local_metadata;

use super::{
    MAX_ROOTS, Project, ProjectError, ProjectId, ServerRoot, ServerRootId, safe_open,
    server_artifacts,
};

const CATALOG_FILE: &str = "projects.json";
const LOCK_FILE: &str = "catalog.lock";
const MAX_METADATA_BYTES: u64 = 1024 * 1024;
const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug)]
pub struct ProjectRepository {
    storage: PathBuf,
}

impl ProjectRepository {
    pub fn new(storage: PathBuf) -> Self {
        Self { storage }
    }

    pub fn default_local() -> Result<Self, ProjectError> {
        let absolute_env = |key| {
            std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        #[cfg(target_os = "macos")]
        let local = absolute_env("HOME").map(|home| home.join("Library/Application Support"));
        #[cfg(windows)]
        let local = absolute_env("LOCALAPPDATA")
            .or_else(|| absolute_env("USERPROFILE").map(|home| home.join("AppData/Local")));
        #[cfg(not(any(windows, target_os = "macos")))]
        let local = absolute_env("XDG_DATA_HOME")
            .or_else(|| absolute_env("HOME").map(|home| home.join(".local/share")));
        let local = local.ok_or(ProjectError::StorageUnavailable)?;
        Ok(Self::new(local.join("msstudio").join("projects")))
    }

    pub fn storage_path(&self) -> &Path {
        &self.storage
    }

    pub fn list(&self) -> Result<Vec<Project>, ProjectError> {
        let mut projects = self.load()?.projects;
        projects.sort_by_cached_key(|project| (project.name.to_lowercase(), project.id));
        Ok(projects)
    }

    pub fn open(&self, id: &ProjectId) -> Result<Project, ProjectError> {
        self.load()?
            .projects
            .into_iter()
            .find(|project| project.id == *id)
            .ok_or(ProjectError::ProjectNotFound)
    }

    pub fn create(&self, name: &str) -> Result<Project, ProjectError> {
        let name = checked_name(name)?;
        self.update(|catalog| {
            if catalog
                .projects
                .iter()
                .any(|project| same_name(&project.name, name))
            {
                return Err(ProjectError::DuplicateProjectName);
            }
            let id = catalog
                .projects
                .iter()
                .map(|project| project.id.0)
                .max()
                .unwrap_or(0);
            let project = Project {
                id: ProjectId(next_id(id)?),
                name: name.into(),
                roots: Vec::new(),
            };
            catalog.projects.push(project.clone());
            Ok(project)
        })
    }

    pub fn add_root(
        &self,
        project_id: &ProjectId,
        name: &str,
        path: &Path,
    ) -> Result<Project, ProjectError> {
        self.add_root_transaction(project_id, None, name, path)
    }

    pub fn add_root_checked(
        &self,
        expected: &Project,
        name: &str,
        path: &Path,
    ) -> Result<Project, ProjectError> {
        self.add_root_transaction(&expected.id, Some(expected), name, path)
    }

    fn add_root_transaction(
        &self,
        project_id: &ProjectId,
        expected: Option<&Project>,
        name: &str,
        path: &Path,
    ) -> Result<Project, ProjectError> {
        let name = checked_name(name)?;
        self.update(|catalog| {
            let id = next_id(catalog.root_high_water)?;
            let project = catalog
                .projects
                .iter_mut()
                .find(|project| project.id == *project_id)
                .ok_or(ProjectError::ProjectNotFound)?;
            if let Some(expected) = expected {
                project.check_catalog_snapshot(expected)?;
            }
            let path = self.resolve_root_path(path)?;
            if project.roots.len() >= MAX_ROOTS {
                return Err(ProjectError::RootLimit);
            }
            if project.roots.iter().any(|root| same_name(&root.name, name)) {
                return Err(ProjectError::DuplicateRootName);
            }
            if project.roots.iter().any(|root| root.path == path) {
                return Err(ProjectError::DuplicateRootPath);
            }
            project.roots.push(ServerRoot {
                id: ServerRootId(id),
                name: name.into(),
                path,
                revision: 0,
                run_settings: None,
                legacy_core: None,
                artifacts: None,
            });
            catalog.root_high_water = id;
            Ok(project.clone())
        })
    }

    pub(super) fn resolve_root_path(&self, path: &Path) -> Result<PathBuf, ProjectError> {
        if !path.is_absolute() {
            return Err(ProjectError::InvalidRoot);
        }
        let path = safe_open::resolve_root(path).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound
            | io::ErrorKind::NotADirectory
            | io::ErrorKind::InvalidInput => ProjectError::InvalidRoot,
            _ => error.into(),
        })?;
        let storage = resolve_storage_path(&self.storage)?;
        if path.starts_with(&storage) || storage.starts_with(&path) {
            return Err(ProjectError::RootOverlapsStorage);
        }
        Ok(path)
    }

    /// Чтение снимка с общей блокировкой каталога на время короткой операции.
    /// Доменный use-case получает модель, а не файл или блокировку.
    pub fn with_project<T>(
        &self,
        id: &ProjectId,
        action: impl FnOnce(&Project) -> Result<T, ProjectError>,
    ) -> Result<T, ProjectError> {
        let _lock = local_metadata::read_lock(&self.storage, LOCK_FILE, CATALOG_FILE)
            .map_err(metadata_error)?
            .ok_or(ProjectError::ProjectNotFound)?;
        let catalog = self.load_locked()?;
        let project = catalog
            .projects
            .iter()
            .find(|p| p.id == *id)
            .ok_or(ProjectError::ProjectNotFound)?;
        action(project)
    }

    /// Изменение физических файлов, не каталога. Эксклюзивная блокировка
    /// сериализует с читающими транзакциями save/import и сменой привязки.
    /// Доменный сценарий получает только сохранённый снимок.
    pub(super) fn with_project_exclusive<T, E: From<ProjectError>>(
        &self,
        id: &ProjectId,
        action: impl FnOnce(&Project) -> Result<T, E>,
    ) -> Result<T, E> {
        self.with_catalog_project_exclusive(id, |project, _| action(project))
    }

    /// Согласованный снимок ссылок всех проектов для проверки вложенных
    /// корней. Контейнер данных, без правил файловых операций.
    pub(super) fn with_catalog_project_exclusive<T, E: From<ProjectError>>(
        &self,
        id: &ProjectId,
        action: impl FnOnce(&Project, &[Project]) -> Result<T, E>,
    ) -> Result<T, E> {
        let _lock = local_metadata::write_lock(&self.storage, LOCK_FILE).map_err(metadata_error)?;
        let catalog = self.load_locked()?;
        let project = catalog
            .projects
            .iter()
            .find(|p| p.id == *id)
            .ok_or(ProjectError::ProjectNotFound)?;
        action(project, &catalog.projects)
    }

    /// Оптимистическая транзакция: сравнить снимок связей под write-lock,
    /// изменить модель и записать каталог целиком, не теряя чужие изменения.
    pub(super) fn update_project(
        &self,
        expected: &Project,
        change: impl FnOnce(&mut Project) -> Result<(), ProjectError>,
    ) -> Result<Project, ProjectError> {
        self.update(|catalog| {
            let project = catalog
                .projects
                .iter_mut()
                .find(|p| p.id == expected.id)
                .ok_or(ProjectError::ProjectNotFound)?;
            project.check_catalog_snapshot(expected)?;
            change(project)?;
            Ok(project.clone())
        })
    }

    /// Чтение только параметров указанной привязки, не перескан каталога/ядра.
    pub fn load_run_settings(
        &self,
        project: ProjectId,
        binding: &super::RootBinding,
    ) -> Result<Option<super::ServerRunSettings>, ProjectError> {
        self.with_project(&project, |project| {
            project.check_binding(binding)?;
            Ok(project.root(&binding.id())?.run_settings.clone())
        })
    }

    /// CAS точной привязки и настроек; другие корни и внешний кэш не перезаписываем.
    pub fn save_run_settings(
        &self,
        project_id: ProjectId,
        binding: &super::RootBinding,
        expected: Option<&super::ServerRunSettings>,
        settings: super::ServerRunSettings,
    ) -> Result<Project, ProjectError> {
        let settings = settings
            .clean()
            .map_err(|_| ProjectError::InvalidRunSettings)?;
        if let super::JavaRuntime::Local(path) = &settings.java {
            let candidate = super::validate_local_java(path, binding.path())
                .map_err(|_| ProjectError::InvalidRunSettings)?;
            if candidate.path != *path {
                return Err(ProjectError::InvalidRunSettings);
            }
        }
        self.update(|catalog| {
            let project = catalog
                .projects
                .iter_mut()
                .find(|p| p.id == project_id)
                .ok_or(ProjectError::ProjectNotFound)?;
            project.check_run_settings(binding, expected)?;
            let root = project
                .roots
                .iter_mut()
                .find(|r| r.id == binding.id())
                .ok_or(ProjectError::RootBindingChanged)?;
            root.run_settings = Some(settings);
            Ok(project.clone())
        })
    }

    /// Явное открытие проверяет все сборки. При добавлении JAR читаются
    /// только у новой сборки; снимки остальных остаются в текущей сессии.
    /// Каталог проектов, чтение текстов и смена вкладок кэш не затрагивают.
    pub fn refresh_server_artifacts(
        &self,
        mut project: Project,
        only: Option<ServerRootId>,
    ) -> Project {
        for root in &mut project.roots {
            root.legacy_core = None;
            if only.is_none_or(|id| id == root.id) {
                root.artifacts = Some(Arc::new(server_artifacts::refresh(&root.path)));
            }
        }
        project
    }

    /// Автообновление панели работает только с проверенной привязкой
    /// и не заменяет сохранённые настройки/каталог проекта.
    pub fn inspect_build(
        &self,
        scope: &super::WatchScope,
        check_artifacts: bool,
    ) -> Result<super::BuildSnapshot, ProjectError> {
        self.inspect_build_cancellable(
            scope,
            super::BuildTreeInspection::Scan,
            check_artifacts,
            &AtomicBool::new(false),
        )
    }

    /// Одна сборка за операцию: начальная проверка JAR может идти отдельно
    /// от уже построенного дерева. Блокировку каталога освобождаем между
    /// сборками, отмена хеширования не публикует промежуточный кэш.
    pub fn inspect_build_cancellable(
        &self,
        scope: &super::WatchScope,
        tree_mode: super::BuildTreeInspection,
        check_artifacts: bool,
        cancel: &AtomicBool,
    ) -> Result<super::BuildSnapshot, ProjectError> {
        let cancelled = || ProjectError::Io(io::ErrorKind::Interrupted);
        self.with_project(&scope.project, |project| {
            project.check_binding(&scope.binding)?;
            if cancel.load(Ordering::Relaxed) {
                return Err(cancelled());
            }
            let tree = match tree_mode {
                super::BuildTreeInspection::Skip => None,
                super::BuildTreeInspection::Scan => {
                    Some(project.scan_root(&scope.binding.id()).map(Some))
                }
                super::BuildTreeInspection::Probe => {
                    Some(project.check_root(&scope.binding.id()).map(|()| None))
                }
            };
            let artifacts = if check_artifacts && tree.as_ref().is_none_or(Result::is_ok) {
                Some(
                    server_artifacts::refresh_cancellable(scope.binding.path(), cancel)
                        .ok_or_else(cancelled)?,
                )
            } else {
                None
            };
            if cancel.load(Ordering::Relaxed) {
                return Err(cancelled());
            }
            Ok(super::BuildSnapshot { tree, artifacts })
        })
    }

    fn load(&self) -> Result<Catalog, ProjectError> {
        let Some(_lock) = local_metadata::read_lock(&self.storage, LOCK_FILE, CATALOG_FILE)
            .map_err(metadata_error)?
        else {
            return Ok(Catalog::default());
        };
        self.load_locked()
    }

    fn load_locked(&self) -> Result<Catalog, ProjectError> {
        let Some(bytes) =
            local_metadata::read_bytes(&self.storage, CATALOG_FILE, MAX_METADATA_BYTES)
                .map_err(metadata_error)?
        else {
            return Ok(Catalog::default());
        };
        let mut catalog: Catalog =
            serde_json::from_slice(&bytes).map_err(|_| ProjectError::InvalidMetadata)?;
        catalog.validate()?;
        // Старые каталоги не содержат high-water; не переиспользуем уже выданные ID.
        catalog.root_high_water = catalog.root_high_water.max(
            catalog
                .projects
                .iter()
                .flat_map(|p| &p.roots)
                .map(|r| r.id.0)
                .max()
                .unwrap_or(0),
        );
        Ok(catalog)
    }

    fn update<T>(
        &self,
        change: impl FnOnce(&mut Catalog) -> Result<T, ProjectError>,
    ) -> Result<T, ProjectError> {
        let _lock = local_metadata::write_lock(&self.storage, LOCK_FILE).map_err(metadata_error)?;
        let mut catalog = self.load_locked()?;
        let result = change(&mut catalog)?;
        self.save(&catalog)?;
        Ok(result)
    }

    fn save(&self, catalog: &Catalog) -> Result<(), ProjectError> {
        catalog.validate()?;
        let bytes = local_metadata::encode_json(catalog, MAX_METADATA_BYTES as usize)
            .map_err(metadata_error)?;
        local_metadata::atomic_write(&self.storage, CATALOG_FILE, &bytes).map_err(metadata_error)
    }
}

// Хранилище может ещё не существовать. Разрешаем его существующего
// предка без создания каталогов, чтобы отклонить пересечение с сервером.
pub(super) fn resolve_storage_path(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let mut existing = path.as_path();
    let mut missing = Vec::new();
    loop {
        match fs::canonicalize(existing) {
            Ok(mut canonical) => {
                for component in missing.into_iter().rev() {
                    canonical.push(component);
                }
                return Ok(canonical);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let name = existing
                    .file_name()
                    .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
                missing.push(name);
                existing = existing
                    .parent()
                    .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
            }
            Err(error) => return Err(error),
        }
    }
}

fn metadata_error(error: io::Error) -> ProjectError {
    match error.kind() {
        io::ErrorKind::InvalidData => ProjectError::InvalidMetadata,
        io::ErrorKind::FileTooLarge => ProjectError::MetadataTooLarge,
        kind => ProjectError::Io(kind),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    version: u32,
    projects: Vec<Project>,
    #[serde(default)]
    root_high_water: u64,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            projects: Vec::new(),
            root_high_water: 0,
        }
    }
}

impl Catalog {
    fn validate(&self) -> Result<(), ProjectError> {
        if self.version != FORMAT_VERSION {
            return Err(ProjectError::InvalidMetadata);
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        let mut root_ids = HashSet::new();
        for project in &self.projects {
            if project.id.0 == 0
                || !ids.insert(project.id)
                || checked_name(&project.name) != Ok(project.name.as_str())
                || !names.insert(project.name.to_lowercase())
                || project.roots.len() > MAX_ROOTS
            {
                return Err(ProjectError::InvalidMetadata);
            }
            let mut root_names = HashSet::new();
            let mut paths = HashSet::new();
            for root in &project.roots {
                if root.id.0 == 0
                    || !root_ids.insert(root.id)
                    || checked_name(&root.name) != Ok(root.name.as_str())
                    || !root_names.insert(root.name.to_lowercase())
                    || !root.path.is_absolute()
                    || root
                        .path
                        .components()
                        .any(|part| matches!(part, Component::ParentDir))
                    || root.legacy_core.as_ref().is_some_and(|core| !core.valid())
                    || root
                        .run_settings
                        .as_ref()
                        .is_some_and(|settings| settings.validate().is_err())
                    || !paths.insert(&root.path)
                {
                    return Err(ProjectError::InvalidMetadata);
                }
            }
        }
        Ok(())
    }
}

fn checked_name(name: &str) -> Result<&str, ProjectError> {
    let name = name.trim();
    if name.is_empty() || name.len() > 240 || name.chars().any(char::is_control) {
        return Err(ProjectError::InvalidName);
    }
    Ok(name)
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn next_id(id: u64) -> Result<u64, ProjectError> {
    id.checked_add(1).ok_or(ProjectError::IdExhausted)
}
