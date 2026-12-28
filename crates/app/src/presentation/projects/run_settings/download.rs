//! Черновик явной загрузки Java, отдельный от сохранённых параметров запуска.
use super::RunSettingsTask;
use crate::{
    domain::{
        java_download::{
            JavaCatalog, JavaCatalogFreshness, JavaDownloadError, JavaKind, JavaPackage,
            JavaProgress, JavaProgressStage,
        },
        projects::{JavaCandidate, MAX_RUN_ROW_BYTES},
    },
    localization::Key,
    presentation::{Effect, NotificationSource, Presentation, ProjectOperation},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub struct JavaDownloadSignal(Arc<Signal>);
#[derive(Debug)]
struct Signal {
    cancel: Arc<AtomicBool>,
    progress: Mutex<(JavaProgress, Instant)>,
}
impl PartialEq for JavaDownloadSignal {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for JavaDownloadSignal {}
impl JavaDownloadSignal {
    fn new(stage: JavaProgressStage) -> Self {
        Self(Arc::new(Signal {
            cancel: Arc::new(AtomicBool::new(false)),
            progress: Mutex::new((JavaProgress::stage(stage), Instant::now())),
        }))
    }
    pub(crate) fn cancel_token(&self) -> &Arc<AtomicBool> {
        &self.0.cancel
    }
    fn cancel(&self) {
        self.0.cancel.store(true, Ordering::Relaxed);
    }
    pub fn cancelled(&self) -> bool {
        self.0.cancel.load(Ordering::Relaxed)
    }
    pub fn progress(&self) -> JavaProgress {
        self.0.progress.lock().unwrap_or_else(|e| e.into_inner()).0
    }
    pub(crate) fn record(&self, progress: JavaProgress) -> bool {
        let mut current = self.0.progress.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let wake = current.0.stage != progress.stage
            || now.saturating_duration_since(current.1) >= Duration::from_millis(100)
            || progress.total == Some(progress.bytes);
        current.0 = progress;
        if wake {
            current.1 = now;
        }
        wake
    }
}

pub enum JavaDownloadAction {
    Open,
    Kind(JavaKind),
    Feature(u32),
    Package(usize),
    Location(String),
    Browse(&'static str),
    Start,
    Retry,
    Cancel,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Job {
    Catalog,
    Install,
    Browse,
}

pub(super) struct JavaDownloadDialog {
    kind: JavaKind,
    feature: Option<u32>,
    selected: Option<usize>,
    jdk: Option<Box<JavaCatalog>>,
    jre: Option<Box<JavaCatalog>>,
    remembered: BTreeMap<u32, PackageIdentity>,
    catalog_ready: bool,
    location: String,
    original: Option<(String, PathBuf)>,
    custom: bool,
    notice: Option<Key>,
    job: Option<Job>,
    signal: Option<JavaDownloadSignal>,
}

// Индексы каталога не являются идентичностью продукта при явном
// обновлении: новый feed может изменить порядок или содержимое строки.
struct PackageIdentity {
    url: String,
    sha256: [u8; 32],
}
impl PackageIdentity {
    fn of(package: &JavaPackage) -> Self {
        Self {
            url: package.url.clone(),
            sha256: package.sha256,
        }
    }
    fn matches(&self, package: &JavaPackage) -> bool {
        self.url == package.url && self.sha256 == package.sha256
    }
}

impl Drop for JavaDownloadDialog {
    fn drop(&mut self) {
        if let Some(signal) = &self.signal {
            signal.cancel();
        }
    }
}

pub struct JavaDownloadModel<'a> {
    pub kind: JavaKind,
    pub feature: Option<u32>,
    pub selected: Option<usize>,
    pub catalog: Option<&'a JavaCatalog>,
    pub catalog_ready: bool,
    pub catalog_stale: bool,
    pub location: &'a str,
    pub notice: Option<Key>,
    pub loading: bool,
    pub installing: bool,
    pub browsing: bool,
    pub cancelled: bool,
    pub progress: Option<JavaProgress>,
    pub can_start: bool,
}

fn error_key(error: JavaDownloadError) -> Key {
    match error {
        JavaDownloadError::Cancelled => Key::JavaDownloadCancelled,
        JavaDownloadError::Network => Key::JavaDownloadNetwork,
        JavaDownloadError::Dns => Key::JavaDownloadDns,
        JavaDownloadError::Timeout => Key::JavaDownloadTimeout,
        JavaDownloadError::Connection => Key::JavaDownloadConnection,
        JavaDownloadError::Tls => Key::JavaDownloadTls,
        JavaDownloadError::Http => Key::JavaDownloadHttp,
        JavaDownloadError::Server => Key::JavaDownloadServer,
        JavaDownloadError::RateLimited => Key::JavaDownloadRateLimited,
        JavaDownloadError::UnsafeResponse => Key::JavaDownloadUnsafeResponse,
        JavaDownloadError::Catalog => Key::JavaDownloadCatalogError,
        JavaDownloadError::Integrity => Key::JavaDownloadIntegrity,
        JavaDownloadError::Unsupported => Key::JavaDownloadUnavailable,
        JavaDownloadError::Limit => Key::JavaDownloadLimit,
        JavaDownloadError::Storage => Key::JavaDownloadStorage,
        JavaDownloadError::Destination => Key::JavaDownloadDestinationError,
        JavaDownloadError::Archive => Key::JavaDownloadArchiveError,
        JavaDownloadError::Java => Key::JavaDownloadInvalidJava,
    }
}

impl JavaDownloadDialog {
    fn new() -> Self {
        Self {
            kind: JavaKind::Jdk,
            feature: None,
            selected: None,
            jdk: None,
            jre: None,
            remembered: BTreeMap::new(),
            catalog_ready: false,
            location: String::new(),
            original: None,
            custom: false,
            notice: None,
            job: None,
            signal: None,
        }
    }
    fn catalog(&self) -> Option<&JavaCatalog> {
        match self.kind {
            JavaKind::Jdk => self.jdk.as_deref(),
            JavaKind::Jre => self.jre.as_deref(),
        }
    }
    fn package(&self) -> Option<&JavaPackage> {
        if !self.catalog_ready {
            return None;
        }
        self.catalog()?.packages.get(self.selected?)
    }
    fn home(&self) -> Option<&Path> {
        let base = self.catalog()?.install_base.as_deref()?;
        if cfg!(target_os = "macos") {
            base.ancestors().nth(3)
        } else {
            base.parent()
        }
    }
    fn path(&self) -> Option<PathBuf> {
        if let Some((display, path)) = &self.original
            && display == &self.location
        {
            return Some(path.clone());
        }
        let value = self.location.trim();
        let path = if let Some(relative) = value
            .strip_prefix("~/")
            .or_else(|| value.strip_prefix("~\\"))
        {
            self.home()?.join(relative)
        } else {
            PathBuf::from(value)
        };
        (path.is_absolute()
            && !path
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
            && path.as_os_str().len() <= MAX_RUN_ROW_BYTES)
            .then_some(path)
    }
    fn set_path(&mut self, path: PathBuf) {
        let display = self
            .home()
            .and_then(|home| path.strip_prefix(home).ok())
            .map(|relative| format!("~/{}", relative.to_string_lossy()))
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        self.location.clone_from(&display);
        self.original = Some((display, path));
    }
    fn suggest(&mut self) {
        if self.custom {
            return;
        }
        if let Some(path) = self.catalog().and_then(|catalog| {
            self.package()
                .and_then(|package| catalog.suggested_path(package))
        }) {
            self.set_path(path);
        }
    }
    fn select_default(&mut self, feature: u32) {
        let chosen = self.catalog().and_then(|catalog| {
            let group = catalog.group(feature)?;
            self.remembered
                .get(&feature)
                .and_then(|identity| {
                    group
                        .current
                        .iter()
                        .copied()
                        .find(|&index| identity.matches(&catalog.packages[index]))
                })
                .or_else(|| {
                    (catalog.default_feature == Some(feature))
                        .then_some(catalog.default_package)
                        .flatten()
                        .or(group.default)
                })
        });
        self.feature = Some(feature);
        self.selected = chosen;
        self.suggest();
    }
    fn begin_catalog(
        &mut self,
        task: RunSettingsTask,
        feature: Option<u32>,
        force: bool,
    ) -> ProjectOperation {
        self.job = Some(Job::Catalog);
        self.catalog_ready = false;
        self.notice = None;
        self.selected = None;
        self.feature = feature;
        let signal = JavaDownloadSignal::new(JavaProgressStage::Catalog);
        self.signal = Some(signal.clone());
        ProjectOperation::LoadJavaCatalog {
            task,
            kind: self.kind,
            feature,
            force,
            signal,
        }
    }
    fn load(&mut self, catalog: Box<JavaCatalog>) {
        let feature = if catalog.kind == JavaKind::Jdk {
            self.feature
                .filter(|feature| catalog.features.contains(feature))
                .or(catalog.default_feature)
        } else {
            catalog.default_feature
        };
        self.catalog_ready = true;
        match catalog.kind {
            JavaKind::Jdk => self.jdk = Some(catalog),
            JavaKind::Jre => self.jre = Some(catalog),
        }
        self.feature = feature;
        self.selected = None;
        if let Some(feature) = feature {
            self.select_default(feature);
        }
        if self.selected.is_none() {
            self.notice = Some(Key::JavaDownloadUnavailable);
        }
    }
    fn stale(&self) -> bool {
        self.catalog_ready
            && self
                .catalog()
                .is_some_and(|catalog| matches!(catalog.freshness, JavaCatalogFreshness::Stale(_)))
    }
    pub(super) fn model(&self) -> JavaDownloadModel<'_> {
        JavaDownloadModel {
            kind: self.kind,
            feature: self.feature,
            selected: self.selected,
            catalog: self.catalog(),
            catalog_ready: self.catalog_ready,
            catalog_stale: self.stale(),
            location: &self.location,
            notice: self
                .notice
                .or(self.stale().then_some(Key::JavaDownloadCachedStale)),
            loading: self.job == Some(Job::Catalog),
            installing: self.job == Some(Job::Install),
            browsing: self.job == Some(Job::Browse),
            cancelled: self
                .signal
                .as_ref()
                .is_some_and(JavaDownloadSignal::cancelled),
            progress: self.signal.as_ref().map(JavaDownloadSignal::progress),
            can_start: self.job.is_none() && self.package().is_some() && self.path().is_some(),
        }
    }
}

impl Presentation {
    pub(super) fn dispatch_java_download(&mut self, action: JavaDownloadAction) -> Effect {
        let Some(settings) = self.projects.run_settings.as_mut() else {
            return Effect::None;
        };
        if matches!(action, JavaDownloadAction::Open) {
            if self.projects.busy.is_some()
                || !settings.loaded
                || settings.tab != super::RunSettingsTab::Java
                || settings.download.is_some()
            {
                return Effect::None;
            }
            let mut dialog = JavaDownloadDialog::new();
            let request = dialog.begin_catalog(settings.task.clone(), None, false);
            settings.download = Some(dialog);
            return self.projects.request(request);
        }
        let Some(dialog) = settings.download.as_mut() else {
            return Effect::None;
        };
        if matches!(action, JavaDownloadAction::Cancel) {
            if let Some(signal) = &dialog.signal {
                signal.cancel();
            } else if dialog.job.is_none() {
                settings.download = None;
            }
            return Effect::Changed;
        }
        if self.projects.busy.is_some() || dialog.job.is_some() {
            return Effect::None;
        }
        dialog.notice = None;
        let task = settings.task.clone();
        match action {
            JavaDownloadAction::Kind(kind) if kind != dialog.kind => {
                dialog.kind = kind;
                dialog.catalog_ready = false;
                dialog.selected = None;
                dialog.remembered.clear();
                let requested = dialog.feature;
                if let Some(catalog) = dialog.catalog()
                    && (kind == JavaKind::Jdk || catalog.default_feature == requested)
                {
                    let feature = requested
                        .filter(|feature| catalog.group(*feature).is_some())
                        .or(catalog.default_feature);
                    dialog.catalog_ready = true;
                    if let Some(feature) = feature {
                        dialog.select_default(feature);
                    } else {
                        dialog.feature = None;
                        dialog.selected = None;
                    }
                } else {
                    let operation = dialog.begin_catalog(task, requested, false);
                    return self.projects.request(operation);
                }
            }
            JavaDownloadAction::Feature(feature)
                if dialog.feature != Some(feature)
                    && dialog
                        .catalog()
                        .is_some_and(|catalog| catalog.features.contains(&feature)) =>
            {
                if dialog.kind == JavaKind::Jre
                    && dialog
                        .catalog()
                        .is_some_and(|catalog| catalog.default_feature != Some(feature))
                {
                    let operation = dialog.begin_catalog(task, Some(feature), false);
                    return self.projects.request(operation);
                }
                dialog.catalog_ready = true;
                dialog.select_default(feature);
            }
            JavaDownloadAction::Package(index) if dialog.catalog_ready => {
                if let Some((feature, identity)) = dialog
                    .catalog()
                    .and_then(|catalog| catalog.packages.get(index))
                    .map(|package| (package.feature, PackageIdentity::of(package)))
                {
                    dialog.feature = Some(feature);
                    dialog.selected = Some(index);
                    dialog.remembered.insert(feature, identity);
                    dialog.suggest();
                }
            }
            JavaDownloadAction::Location(value) => {
                if value.len() <= MAX_RUN_ROW_BYTES && !value.contains('\0') {
                    dialog.location = value;
                    dialog.custom = true;
                }
            }
            JavaDownloadAction::Browse(title) if dialog.package().is_some() => {
                dialog.job = Some(Job::Browse);
                return self
                    .projects
                    .request(ProjectOperation::ChooseJavaInstallLocation { task, title });
            }
            JavaDownloadAction::Start => {
                let (Some(package), Some(destination)) = (dialog.package().cloned(), dialog.path())
                else {
                    dialog.notice = Some(Key::JavaDownloadDestinationError);
                    return Effect::Changed;
                };
                let signal = JavaDownloadSignal::new(JavaProgressStage::Download);
                dialog.job = Some(Job::Install);
                dialog.signal = Some(signal.clone());
                return self
                    .projects
                    .request(ProjectOperation::InstallDownloadedJava {
                        task,
                        package: Box::new(package),
                        destination,
                        signal,
                    });
            }
            JavaDownloadAction::Retry => {
                let feature = dialog.feature;
                let previous = dialog
                    .package()
                    .map(|package| (package.feature, PackageIdentity::of(package)));
                if let Some((feature, identity)) = previous {
                    dialog.remembered.insert(feature, identity);
                }
                let operation = dialog.begin_catalog(task, feature, true);
                return self.projects.request(operation);
            }
            _ => {}
        }
        Effect::Changed
    }

    pub(in super::super) fn complete_java_catalog(
        &mut self,
        task: RunSettingsTask,
        result: Result<Box<JavaCatalog>, JavaDownloadError>,
    ) -> Effect {
        if !self.accepts_run_settings(&task) {
            return Effect::Changed;
        }
        let Some(settings) = &mut self.projects.run_settings else {
            return Effect::Changed;
        };
        let Some(dialog) = settings.download.as_mut() else {
            return Effect::Changed;
        };
        if dialog.job != Some(Job::Catalog) {
            return Effect::Changed;
        }
        let cancelled = dialog
            .signal
            .take()
            .is_some_and(|signal| signal.cancelled());
        dialog.job = None;
        if cancelled || result.as_ref().err() == Some(&JavaDownloadError::Cancelled) {
            settings.download = None;
            return Effect::Changed;
        }
        match result {
            Ok(catalog) if catalog.kind == dialog.kind => {
                let freshness = catalog.freshness;
                dialog.load(catalog);
                if let JavaCatalogFreshness::Stale(error) = freshness {
                    self.notify_warning(NotificationSource::Projects, error_key(error));
                }
            }
            Ok(_) => {
                dialog.notice = Some(Key::JavaDownloadCatalogError);
                self.notify_error(NotificationSource::Projects, Key::JavaDownloadCatalogError);
            }
            Err(error) => {
                // Не показываем прежние пакеты этого же неуспешного каталога
                // как проверенный свежий результат после ошибки TLS/формата.
                // При смене версии JRE сохраняем список известных версий, но
                // до успешного ответа другого запроса не активируем поставщика.
                match dialog.kind {
                    JavaKind::Jdk => dialog.jdk = None,
                    JavaKind::Jre
                        if dialog
                            .jre
                            .as_ref()
                            .is_some_and(|catalog| catalog.default_feature == dialog.feature) =>
                    {
                        dialog.jre = None
                    }
                    JavaKind::Jre => {}
                }
                let key = error_key(error);
                dialog.notice = Some(key);
                self.notify_error(NotificationSource::Projects, key);
            }
        }
        Effect::Changed
    }

    pub(in super::super) fn complete_java_location(
        &mut self,
        task: RunSettingsTask,
        result: Result<Option<PathBuf>, ()>,
    ) -> Effect {
        if !self.accepts_run_settings(&task) {
            return Effect::Changed;
        }
        let Some(dialog) = self
            .projects
            .run_settings
            .as_mut()
            .and_then(|settings| settings.download.as_mut())
        else {
            return Effect::Changed;
        };
        if dialog.job != Some(Job::Browse) {
            return Effect::Changed;
        }
        dialog.job = None;
        match result {
            Ok(Some(parent)) if parent.is_absolute() => {
                if let Some(package) = dialog.package() {
                    let path = parent.join(&package.install_folder);
                    dialog.set_path(path);
                    dialog.custom = true;
                }
            }
            Ok(None) => {}
            _ => {
                dialog.notice = Some(Key::JavaDownloadDestinationError);
                self.notify_error(
                    NotificationSource::Projects,
                    Key::JavaDownloadDestinationError,
                );
            }
        }
        Effect::Changed
    }

    pub(in super::super) fn complete_java_install(
        &mut self,
        task: RunSettingsTask,
        result: Result<JavaCandidate, JavaDownloadError>,
    ) -> Effect {
        let accepted = self.accepts_run_settings(&task);
        if let Ok(candidate) = result {
            self.projects.invalidate_java_discovery();
            // Установка выполнена по явной команде; её результат виден даже
            // если исходный черновик уже закрыт, но не меняет чужую сборку.
            self.notify_info(NotificationSource::Projects, Key::JavaDownloadInstalled);
            if accepted {
                let Some(settings) = &mut self.projects.run_settings else {
                    return Effect::Changed;
                };
                if let Some(dialog) = &settings.download
                    && dialog.job == Some(Job::Install)
                {
                    let cancelled = dialog
                        .signal
                        .as_ref()
                        .is_some_and(JavaDownloadSignal::cancelled);
                    settings.download = None;
                    // Отмена после атомарной публикации не удаляет готовую Java,
                    // но и не подменяет ранее выбранную среду в черновике.
                    if !cancelled {
                        self.complete_run_java_pick(task.clone(), Ok(Some(candidate)));
                        return self
                            .projects
                            .request(ProjectOperation::DiscoverRunJava(task));
                    }
                }
            }
            return Effect::Changed;
        }
        let error = result.unwrap_err();
        if error != JavaDownloadError::Cancelled {
            self.notify_error(NotificationSource::Projects, error_key(error));
        }
        if !accepted {
            return Effect::Changed;
        }
        let Some(settings) = &mut self.projects.run_settings else {
            return Effect::Changed;
        };
        let Some(dialog) = settings.download.as_mut() else {
            return Effect::Changed;
        };
        if dialog.job != Some(Job::Install) {
            return Effect::Changed;
        }
        dialog.signal = None;
        dialog.job = None;
        if error == JavaDownloadError::Cancelled {
            settings.download = None;
        } else {
            dialog.notice = Some(error_key(error));
        }
        Effect::Changed
    }

    pub(in super::super) fn java_download_worker_failed(&mut self) -> Effect {
        if let Some(dialog) = self
            .projects
            .run_settings
            .as_mut()
            .and_then(|settings| settings.download.as_mut())
        {
            dialog.signal = None;
            dialog.job = None;
            dialog.notice = Some(Key::ProjectIoError);
        }
        Effect::Changed
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        RunSettingsTab,
        tests::java::{TestArea, found, open, setup},
    };
    use super::*;
    use crate::{domain::projects::JavaRuntime, presentation::ProjectCompletion};

    #[test]
    fn java_install_success_selects_only_draft_unless_cancel_raced_publication() {
        for cancelled in [false, true] {
            let area = TestArea::new();
            let (mut state, root) = setup(area.path());
            let task = open(&mut state, root);
            let settings = state.projects.run_settings.as_mut().unwrap();
            settings.tab = RunSettingsTab::Java;
            let signal = JavaDownloadSignal::new(JavaProgressStage::Publish);
            let mut download = JavaDownloadDialog::new();
            download.job = Some(Job::Install);
            download.signal = Some(signal.clone());
            settings.download = Some(download);
            state.projects.busy = Some(Key::JavaDownloadInstalling);
            if cancelled {
                signal.cancel();
            }
            let candidate = found(area.path().join("installed/bin/java"), "Java 21");
            let effect = state.complete_project(ProjectCompletion::JavaInstalled {
                task: task.clone(),
                result: Ok(candidate.clone()),
            });
            let model = state.run_settings_model().unwrap();
            assert!(model.download.is_none());
            if cancelled {
                assert!(matches!(effect, Effect::Changed));
                assert_eq!(model.draft.java, JavaRuntime::Path);
                assert!(model.manually_added.is_empty());
            } else {
                assert!(
                    matches!(effect, Effect::Project(ProjectOperation::DiscoverRunJava(current)) if current == task)
                );
                assert_eq!(model.draft.java, JavaRuntime::Local(candidate.path.clone()));
                assert_eq!(model.manually_added, std::slice::from_ref(&candidate));
            }
            assert!(
                state.projects.active.as_ref().unwrap().roots()[0]
                    .run_settings()
                    .is_none()
            );
            assert!(
                state
                    .notifications
                    .model(false)
                    .entries()
                    .any(|entry| entry.detail == Key::JavaDownloadInstalled)
            );
        }
    }
}
