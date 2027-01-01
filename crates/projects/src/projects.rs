//! Проект хранит ссылки на серверные директории, а не их копии.

use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::project_files::{ProjectTree, safe_open};

pub(crate) mod artifact_stamp;
mod artifact_zip;
mod deletion;
mod directory_watch;
mod edit;
#[cfg(all(test, target_os = "linux"))]
mod edit_tests;
mod file_copy;
mod file_entry;
pub mod hocon_index;
pub mod document_index;
mod images;
mod import;
mod java_discovery;
mod large_text;
mod logger_profile;
mod logs;
pub(crate) use logs::{DURATION_CACHE_FILE, DURATION_CACHE_LIMIT, DURATION_CACHE_LOCK};
mod materials;
mod movement;
mod naming;
mod nbt;
mod paperclip;
mod recovery;
mod repository;
mod root_management;
mod run_settings;
mod server_artifacts;
mod server_core;
mod server_launch;
mod server_plugins;
mod server_preflight;
pub(crate) mod stored_path;
#[cfg(test)]
mod tests;
mod trash;
mod tree_batch;
mod undo;

pub use deletion::{
    DeleteFailure, DeleteRequest, FileDeletion, MAX_DELETE_ALIAS_CANDIDATES, PreparedDelete,
};
pub use directory_watch::{DirectoryWatcher, HoconChanges, WatchDirectory, WatchEvent, WatchScope};
pub use file_copy::{CopiedFile, CopyRequest, FileCopy, PasteRequest, PreparedCopy};
pub use file_entry::same_name as same_entry_name;
pub use import::{ImportConflicts, ImportMode};
pub use java_discovery::{
    JavaCandidate, JavaRelease, discover_java, resolve_alias_java, sort_java_candidates,
    validate_alias_java, validate_local_java,
};
pub use logger_profile::{
    LoggerColor, LoggerProfile, LoggerProfileSource, Severity, SeverityStyle, SeverityTarget,
};
pub use logs::{
    DURATION_BATCH, LOG_PAGE_BYTES, LogAnalysis, LogAnalysisResult, LogEntry, LogError, LogHit,
    LogIdentity, LogListing, LogPage, LogScope, LogSearchResult, LogSeverityCounts, LogWindow,
    LogsRepository, MAX_QUERY_CHARS, OpenLog,
};
pub use materials::{
    CatalogKind, MaterialCatalog, MaterialError, MaterialSource, MaterialSourceKind,
};
pub use movement::{FileMovement, MoveFailure, MoveRequest, MovedFile, PreparedMove};
pub use naming::{
    EntryKind, NameChange, NameEditing, NameFailure, NameInput, NameIntent, NameRequest,
    NamedEntry, PrefixChange, PreparedName, valid_entry_name,
};
pub use nbt::NbtSnapshot;
pub use recovery::{FULL_EDIT_SUPPORTED, RecoveryDraft, RecoveryRepository};
pub use repository::ProjectRepository;
pub use root_management::RootMaintenance;
pub use run_settings::{
    HeapSize, JavaRuntime, MAX_MEMORY_MB, MAX_RUN_ROW_BYTES, MAX_RUN_ROWS, MEMORY_STEP_MB,
    MIN_MEMORY_MB, MemoryUnit, RunSettingsError, ServerRunSettings,
};
pub use server_artifacts::{BuildArtifacts, PluginJar};
pub(crate) use server_artifacts::{CACHE_DIR as BUILD_CACHE_DIR, is_build_cache_name};
pub use server_core::{CoreDetection, CoreEvidence, ServerCore, ServerCoreKind};
pub use server_launch::ServerLaunch;
pub use server_plugins::{
    PluginDependency, PluginFileState, PluginLoadOrder, PluginLoadPhase, PluginManifest,
    PluginPlatform,
};
pub use server_preflight::{
    Check, LaunchWarning, ProcessIdentity, ProcessOwner, ServerPreflight, TcpConflict,
    WorldConflict,
};
pub use trash::TrashRepository;
pub use tree_batch::{
    BatchEntryOutcome, BatchError, BatchFailure, BatchItem, BatchOutcome, BatchTarget,
    BatchUndoEntry, BatchUndoFailure, BatchUndoOutcome, EntryOperand, MAX_BATCH_ENTRIES,
    PreparedEntries, PreparedTreeBatch, SelectionRequest, TreeBatch, TreeChange, TreeOperation,
};
pub use undo::{
    FileUndo, UndoChange, UndoFailure, UndoKind, UndoOutcome, UndoRebase, UndoReceipt, UndoRequest,
};

pub use large_text::{
    LARGE_TEXT_CONFIRM_BYTES, LARGE_WINDOW_BYTES, LARGE_WINDOW_KEEP_BYTES, LARGE_WINDOW_KEEP_LINES,
    LARGE_WINDOW_LINES, LargePagePosition, LargeText, LargeTextPage, LargeWindowPosition,
    validate_large_editor_shape,
};

pub use msstudio_editor::text_policy::{MAX_FILE_BYTES, MAX_FULL_EDIT_BYTES};
pub(crate) const MAX_ROOTS: usize = 16;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct ProjectId(u64);

impl ProjectId {
    pub(crate) fn valid(self) -> bool {
        self.0 != 0
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct ServerRootId(u64);

impl ServerRootId {
    pub(crate) fn valid(self) -> bool {
        self.0 != 0
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectFileId {
    root_id: ServerRootId,
    #[serde(with = "stored_path")]
    relative_path: PathBuf,
}

impl ProjectFileId {
    pub fn new(root_id: ServerRootId, relative_path: PathBuf) -> Self {
        Self {
            root_id,
            relative_path,
        }
    }

    pub fn root_id(&self) -> ServerRootId {
        self.root_id
    }

    pub fn relative_path(&self) -> &Path {
        &self.relative_path
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerRoot {
    id: ServerRootId,
    name: String,
    #[serde(with = "stored_path")]
    path: PathBuf,
    #[serde(default, skip_serializing_if = "is_zero")]
    revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run_settings: Option<ServerRunSettings>,
    // Читается для совместимости со старым каталогом; данные инспекции
    // теперь сохраняются вместе, внутри самой переносимой сборки.
    #[serde(default, rename = "core", skip_serializing)]
    legacy_core: Option<CoreDetection>,
    #[serde(skip)]
    artifacts: Option<Arc<BuildArtifacts>>,
    // Последний снимок можно показать, но после события JAR он ещё не
    // является доказательством для нового семантического запроса.
    #[serde(skip)]
    artifacts_stale: bool,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// Версия конкретной привязки, не идентификатор содержимого каталога.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RootBinding {
    id: ServerRootId,
    path: PathBuf,
    revision: u64,
}

impl RootBinding {
    pub fn id(&self) -> ServerRootId {
        self.id
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl ServerRoot {
    pub fn binding(&self) -> RootBinding {
        RootBinding {
            id: self.id,
            path: self.path.clone(),
            revision: self.revision,
        }
    }
    pub fn matches_binding(&self, binding: &RootBinding) -> bool {
        self.id == binding.id && self.revision == binding.revision && self.path == binding.path
    }

    pub fn id(&self) -> ServerRootId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn run_settings(&self) -> Option<&ServerRunSettings> {
        self.run_settings.as_ref()
    }

    pub fn core(&self) -> Option<&CoreDetection> {
        self.artifacts().map(BuildArtifacts::core)
    }

    /// Снимок последней проверки; простой список проектов не запускает её.
    pub fn artifacts(&self) -> Option<&BuildArtifacts> {
        self.artifacts.as_deref()
    }

    pub fn confirmed_artifacts_arc(&self) -> Option<Arc<BuildArtifacts>> {
        (!self.artifacts_stale)
            .then(|| self.artifacts.clone())
            .flatten()
    }

    pub fn confirmed_artifacts(&self) -> Option<&BuildArtifacts> {
        (!self.artifacts_stale).then(|| self.artifacts()).flatten()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuildTreeInspection {
    Skip,
    Scan,
    /// Общий бюджет узлов исчерпан: проверяем доступность, не строим дерево.
    Probe,
}

pub struct BuildSnapshot {
    pub tree: Option<Result<Option<ProjectTree>, ProjectError>>,
    pub artifacts: Option<BuildArtifacts>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    id: ProjectId,
    name: String,
    roots: Vec<ServerRoot>,
}

impl Project {
    pub fn id(&self) -> ProjectId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn roots(&self) -> &[ServerRoot] {
        &self.roots
    }

    /// Начальное открытие не выдаёт старые данные каталога за проверку JAR.
    pub fn clear_legacy_core(&mut self) {
        for root in &mut self.roots {
            root.legacy_core = None;
        }
    }

    /// Сохраняет уже проверенные снимки неизменившихся привязок.
    /// При точечном сканировании не подставляет кэш непроверенных JAR.
    pub fn retain_artifact_snapshots(&mut self, previous: &Self) {
        if self.id != previous.id {
            return;
        }
        for root in &mut self.roots {
            if root.artifacts.is_none()
                && let Some(old) = previous
                    .roots
                    .iter()
                    .find(|old| old.binding() == root.binding() && old.artifacts.is_some())
            {
                root.artifacts.clone_from(&old.artifacts);
                root.artifacts_stale = old.artifacts_stale;
            }
        }
    }

    pub fn invalidate_artifacts(&mut self, binding: &RootBinding) -> bool {
        let Some(root) = self.roots.iter_mut().find(|r| r.binding() == *binding) else {
            return false;
        };
        !std::mem::replace(&mut root.artifacts_stale, true)
    }

    /// Публикует только метаданные проверенной сборки, не настройки
    /// и не снимки соседних корней.
    pub fn update_artifacts(&mut self, binding: &RootBinding, artifacts: BuildArtifacts) -> bool {
        let Some(root) = self.roots.iter_mut().find(|r| r.binding() == *binding) else {
            return false;
        };
        let was_stale = std::mem::replace(&mut root.artifacts_stale, false);
        if root.artifacts.as_deref() == Some(&artifacts) {
            return was_stale;
        }
        root.artifacts = Some(Arc::new(artifacts));
        true
    }

    /// Сравниваем только фактически сохранённую структуру проекта, не кэш JAR.
    pub fn check_catalog_snapshot(&self, expected: &Self) -> Result<(), ProjectError> {
        if self.id != expected.id
            || self.name != expected.name
            || self.roots.len() != expected.roots.len()
            || !self
                .roots
                .iter()
                .zip(&expected.roots)
                .all(|(a, b)| a.name == b.name && a.binding() == b.binding())
        {
            return Err(ProjectError::RootBindingChanged);
        }
        Ok(())
    }

    pub fn apply_run_settings_snapshot(
        &mut self,
        binding: &RootBinding,
        settings: Option<ServerRunSettings>,
    ) -> Result<(), ProjectError> {
        self.check_binding(binding)?;
        if let Some(settings) = &settings {
            settings
                .validate()
                .map_err(|_| ProjectError::InvalidRunSettings)?;
        }
        self.roots
            .iter_mut()
            .find(|r| r.id == binding.id)
            .ok_or(ProjectError::RootBindingChanged)?
            .run_settings = settings;
        Ok(())
    }

    pub fn check_run_settings(
        &self,
        binding: &RootBinding,
        expected: Option<&ServerRunSettings>,
    ) -> Result<(), ProjectError> {
        self.check_binding(binding)?;
        if self.root(&binding.id)?.run_settings.as_ref() != expected {
            return Err(ProjectError::RunSettingsChanged);
        }
        Ok(())
    }

    pub fn check_binding(&self, binding: &RootBinding) -> Result<(), ProjectError> {
        let root = self
            .root(&binding.id)
            .map_err(|_| ProjectError::RootBindingChanged)?;
        if root.binding() != *binding {
            return Err(ProjectError::RootBindingChanged);
        }
        Ok(())
    }

    /// Точные логические ссылки на один и тот же абсолютный путь в
    /// пересекающихся корнях проекта (имена ОС не преобразуются в UTF-8).
    pub fn file_aliases(&self, source: &ProjectFileId) -> Result<Vec<ProjectFileId>, ProjectError> {
        let absolute = self.edit_root(source)?.join(source.relative_path());
        Ok(self
            .roots
            .iter()
            .filter_map(|root| {
                let relative = absolute.strip_prefix(root.path()).ok()?;
                safe_open::valid_relative_path(relative)
                    .then(|| ProjectFileId::new(root.id(), relative.into()))
            })
            .collect())
    }

    pub fn check_root(&self, id: &ServerRootId) -> Result<(), ProjectError> {
        let root = self.root(id)?;
        crate::project_files::check_registered_root(root.path())?;
        Ok(())
    }

    pub fn scan_root(&self, id: &ServerRootId) -> Result<ProjectTree, ProjectError> {
        self.scan_root_cancellable(id, &|| false)
    }

    fn scan_root_cancellable(
        &self,
        id: &ServerRootId,
        cancelled: &impl Fn() -> bool,
    ) -> Result<ProjectTree, ProjectError> {
        let root = self.root(id)?;
        Ok(ProjectTree::scan_registered_root(root.path(), cancelled)?)
    }

    /// Открывает текст UTF-8 в зарегистрированной серверной папке.
    /// Расширение не влияет на доступ, а прочитанные байты не меняются.
    pub fn read_text(&self, id: &ProjectFileId) -> Result<String, ProjectError> {
        self.read_text_metered(id).0
    }

    /// Возвращает также фактически прочитанные байты, даже при ошибке текста:
    /// вызывающий сможет ограничить весь объём чтения без обхода reader.
    pub fn read_text_metered(&self, id: &ProjectFileId) -> (Result<String, ProjectError>, usize) {
        self.read_text_with_budget(id, MAX_FILE_BYTES)
    }

    /// Ограничивает фактическое чтение остатком бюджета вызывающего. Как и обычный
    /// документ, возвращает исходный UTF-8 без преобразования BOM и переводов строк.
    pub fn read_text_limited(
        &self,
        id: &ProjectFileId,
        limit: usize,
    ) -> Result<String, ProjectError> {
        self.read_text_limited_metered(id, limit).0
    }

    /// Для общего бюджета нескольких зависимостей учитывает и отвергнутые
    /// не-UTF-8/двоичные данные, уже прочитанные до проверки формата.
    pub fn read_text_limited_metered(
        &self,
        id: &ProjectFileId,
        limit: usize,
    ) -> (Result<String, ProjectError>, usize) {
        self.read_text_with_budget(id, MAX_FILE_BYTES.min(limit as u64))
    }

    fn read_text_with_budget(
        &self,
        id: &ProjectFileId,
        limit: u64,
    ) -> (Result<String, ProjectError>, usize) {
        let mut bytes = Vec::new();
        let read = (|| {
            let root = self.root(&id.root_id)?;
            let relative = id.relative_path();
            if !safe_open::valid_relative_path(relative) {
                return Err(ProjectError::InvalidFilePath);
            }
            let file = safe_open::open_regular_file(root.path(), relative)?;
            if file.metadata()?.len() > limit {
                return Err(ProjectError::FileTooLarge);
            }
            // Размер мог измениться между проверкой и чтением.
            file.take(limit + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > limit {
                return Err(ProjectError::FileTooLarge);
            }
            Ok(())
        })();
        let consumed = bytes.len();
        (
            read.and_then(|()| {
                let text = String::from_utf8(bytes).map_err(|_| ProjectError::InvalidText)?;
                validate_text(&text)?;
                Ok(text)
            }),
            consumed,
        )
    }

    /// Перед передачей имени системному обработчику проверяем заново весь
    /// путь от зарегистрированного корня, не читая содержимое файла.
    ///
    /// Проверка и последующее открытие пути другим процессом не атомарны.
    pub fn external_file_path(&self, id: &ProjectFileId) -> Result<PathBuf, ProjectError> {
        let root = self.root(&id.root_id)?;
        let relative = id.relative_path();
        if !safe_open::valid_relative_path(relative) {
            return Err(ProjectError::InvalidFilePath);
        }
        safe_open::open_regular_file(root.path(), relative)?;
        Ok(root.path().join(relative))
    }

    fn root(&self, id: &ServerRootId) -> Result<&ServerRoot, ProjectError> {
        self.roots
            .iter()
            .find(|root| root.id == *id)
            .ok_or(ProjectError::RootNotFound)
    }
}

/// Проверяет допустимый объём и отсутствие управляющих символов двоичных
/// данных. Пробелы, табуляция, текстовые разделители строк и страниц остаются
/// без изменений; BOM — допустимый символ Unicode.
pub fn validate_text(text: &str) -> Result<(), ProjectError> {
    if text.len() as u64 > MAX_FILE_BYTES {
        return Err(ProjectError::FileTooLarge);
    }
    validate_edit_text(text)
}

impl From<msstudio_editor::text_policy::TextError> for ProjectError {
    fn from(error: msstudio_editor::text_policy::TextError) -> Self {
        use msstudio_editor::text_policy::TextError;
        match error {
            TextError::FileTooLarge => Self::FileTooLarge,
            TextError::InvalidText => Self::InvalidText,
        }
    }
}

pub fn validate_edit_text(text: &str) -> Result<(), ProjectError> {
    msstudio_editor::text_policy::validate_edit_text(text).map_err(Into::into)
}

/// Коды ошибок для локализации в слое интерфейса. Здесь нет содержимого
/// конфигов, имён каталогов или сообщений ОС с приватными путями.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectError {
    Io(io::ErrorKind),
    StorageUnavailable,
    InvalidMetadata,
    MetadataTooLarge,
    InvalidName,
    DuplicateProjectName,
    DuplicateRootName,
    DuplicateRootPath,
    ProjectNotFound,
    RootNotFound,
    RootBindingChanged,
    RunSettingsChanged,
    InvalidRunSettings,
    RootUnavailable(io::ErrorKind),
    RootHasDrafts,
    RootLimit,
    RootOverlapsStorage,
    InvalidRoot,
    InvalidFilePath,
    FileTooLarge,
    InvalidText,
    IdExhausted,
    SaveConflict,
    SaveUnsupported,
    RecoveryConflict,
    RecoveryLimit,
    ImportSourceInvalid,
    ImportTargetInvalid,
    ImportDestinationInvalid,
    ImportDestinationChanged,
    ImportRollbackFailed,
    ImportUnsupported,
    DeleteInvalidFile,
    DeleteChanged,
    DeleteHasDraft,
    DeleteDraftUnverifiable,
    DeleteAliasLimit,
    BatchLimit,
    DeleteTrashUnavailable,
    DeleteUnsupported,
    MoveInvalid,
    MoveChanged,
    MoveDestinationExists,
    MoveCrossMount,
    MoveHasDraft,
    MoveDraftUnverifiable,
    MoveUnavailable,
    CopyInvalid,
    CopySourceUnsupported,
    CopyChanged,
    CopyExists,
    CopyHasDraft,
    CopyDraftUnverifiable,
    CopyUnavailable,
    UndoChanged,
    UndoDestinationExists,
    UndoUnavailable,
    UndoHasDraft,
    UndoDraftUnverifiable,
    NameInvalid,
    NameChanged,
    NameExists,
    NameRegisteredRoot,
    NamePrivateStorage,
    NameHasDraft,
    NameUnverifiable,
    NameUnavailable,
}

impl From<io::Error> for ProjectError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

impl fmt::Display for ProjectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for ProjectError {}
