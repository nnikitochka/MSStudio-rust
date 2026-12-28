//! Одноразовая диагностика перед запуском. Наблюдение не резервирует порт
//! и не меняет файлы мира; право запуска проверяется отдельно.
use std::{
    net::IpAddr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use crate::project_files::safe_open;
use crate::{
    plugin_graph::{GraphIssueKind, PluginIssueReport, plugin_launch_issues},
    project_files::file_identity::FileIdentity,
};

use super::{ProjectError, ProjectRepository, ServerCoreKind, ServerLaunch};

mod properties;
mod settings;
mod tcp;
mod world;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum Check<T> {
    /// Контракт или наблюдение недостаточны для вывода.
    #[default]
    Unknown,
    /// В момент проверки препятствие не наблюдалось; это не гарантия запуска.
    NotObserved,
    /// До этого этапа не дошли: предыдущий требует решения.
    Skipped,
    /// Препятствие наблюдается, но его применимость к запуску не доказана.
    Possible(T),
    /// Пользователь согласился с тем же наблюдением, подтверждённым заново.
    Accepted(T),
    Conflict(T),
}

impl<T> Check<T> {
    fn map<U>(self, f: impl FnOnce(T) -> U) -> Check<U> {
        match self {
            Self::Unknown => Check::Unknown,
            Self::NotObserved => Check::NotObserved,
            Self::Skipped => Check::Skipped,
            Self::Possible(value) => Check::Possible(f(value)),
            Self::Accepted(value) => Check::Accepted(f(value)),
            Self::Conflict(value) => Check::Conflict(f(value)),
        }
    }
    fn needs_input(&self) -> bool {
        matches!(self, Self::Conflict(_) | Self::Possible(_))
    }

    fn accept(self, approval: Option<&T>) -> Self
    where
        T: PartialEq,
    {
        match self {
            Self::Possible(evidence) if approval == Some(&evidence) => Self::Accepted(evidence),
            other => other,
        }
    }

    fn accepted(&self) -> Option<&T> {
        match self {
            Self::Accepted(evidence) => Some(evidence),
            _ => None,
        }
    }

    fn possible(&self) -> Option<&T> {
        match self {
            Self::Possible(evidence) => Some(evidence),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcessOwner {
    pub pid: u32,
    pub name: Option<String>,
    identity: Option<ProcessIdentity>,
}

impl ProcessOwner {
    pub fn identity(&self) -> Option<ProcessIdentity> {
        self.identity
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessIdentity {
    pid: u32,
    start_ticks: u64,
    proc_inode: u64,
}

impl ProcessIdentity {
    // Только probe worker и worker уже запущенной JVM; не вызывать в UI.
    pub fn capture(pid: u32) -> Option<Self> {
        #[cfg(target_os = "linux")]
        {
            use std::{fs::File, io::Read, os::unix::fs::MetadataExt};
            let file = File::open(format!("/proc/{pid}/stat")).ok()?;
            let inode = file.metadata().ok()?.ino();
            let mut stat = Vec::new();
            file.take(4096).read_to_end(&mut stat).ok()?;
            let comm_end = stat.iter().rposition(|&byte| byte == b')')?;
            let fields = std::str::from_utf8(&stat[comm_end + 1..]).ok()?;
            // После comm остаются поля 3..; поле 22 — момент запуска.
            let start_ticks = fields.split_ascii_whitespace().nth(19)?.parse().ok()?;
            Some(Self {
                pid,
                start_ticks,
                proc_inode: inode,
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = pid;
            None
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TcpConflict {
    pub port: u16,
    pub address: Option<IpAddr>,
    pub owner: Option<ProcessOwner>,
    evidence_inode: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorldConflict {
    pub path: PathBuf,
    pub owner: Option<ProcessOwner>,
    evidence_file: FileIdentity,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ServerPreflight {
    pub tcp: Check<TcpConflict>,
    pub world: Check<WorldConflict>,
    pub plugins: Check<Arc<PluginIssueReport>>,
    pub config: Option<PathBuf>,
    pub world_config: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LaunchWarning {
    pub tcp: Option<TcpConflict>,
    pub world: Option<WorldConflict>,
    pub plugins: Option<Arc<PluginIssueReport>>,
}

impl ServerPreflight {
    pub fn blocked(&self) -> bool {
        matches!(self.tcp, Check::Conflict(_)) || matches!(self.world, Check::Conflict(_))
    }

    pub fn needs_input(&self) -> bool {
        self.tcp.needs_input() || self.world.needs_input() || self.plugins.needs_input()
    }

    /// Повтор сохраняет только согласованные наблюдения, подтвердившиеся
    /// именно в этой проверке. Исчезнувшие и недоступные сбрасываются.
    pub fn acknowledged(&self) -> LaunchWarning {
        LaunchWarning {
            tcp: self.tcp.accepted().cloned(),
            world: self.world.accepted().cloned(),
            plugins: self.plugins.accepted().cloned(),
        }
    }

    /// Продолжение может принять текущее возможное препятствие, но не
    /// подтверждённый конфликт и не этап, до которого ещё не дошли.
    pub fn accept_current_warning(&self) -> Option<LaunchWarning> {
        if self.blocked() || !self.needs_input() {
            return None;
        }
        let mut approval = self.acknowledged();
        if let Some(tcp) = self.tcp.possible() {
            approval.tcp = Some(tcp.clone());
        }
        if let Some(world) = self.world.possible() {
            approval.world = Some(world.clone());
        }
        if let Some(plugins) = self.plugins.possible() {
            approval.plugins = Some(Arc::clone(plugins));
        }
        Some(approval)
    }
}

/// Проверка мира вызывается лениво, только если порт не требует решения.
/// Никакого захвата лока мира в ветке диагностики занятого порта.
fn ordered_checks<T: PartialEq, W: PartialEq>(
    tcp: Check<T>,
    approved_tcp: Option<&T>,
    probe_world: impl FnOnce() -> Check<W>,
    approved_world: Option<&W>,
) -> (Check<T>, Check<W>) {
    let tcp = tcp.accept(approved_tcp);
    let world = if tcp.needs_input() {
        Check::Skipped
    } else {
        probe_world().accept(approved_world)
    };
    (tcp, world)
}

/// Плагинам не нужен доступ к JAR, пока есть нерешённый конфликт порта или мира.
fn ordered_plugin_check<T, W, P: PartialEq>(
    tcp: &Check<T>,
    world: &Check<W>,
    approval: Option<&P>,
    probe: impl FnOnce() -> Check<P>,
) -> Check<P> {
    if tcp.needs_input() || world.needs_input() {
        Check::Skipped
    } else {
        probe().accept(approval)
    }
}

fn refresh_system_after_plugins<T, W, P>(
    scanned: bool,
    system: (Check<T>, Check<W>),
    mut plugins: Check<P>,
    probe: impl FnOnce() -> (Check<T>, Check<W>),
) -> (Check<T>, Check<W>, Check<P>) {
    let (tcp, world) = if scanned && !plugins.needs_input() {
        probe()
    } else {
        system
    };
    if tcp.needs_input() || world.needs_input() {
        plugins = Check::Skipped;
    }
    (tcp, world, plugins)
}

fn classify_plugins(mut report: PluginIssueReport) -> Check<Arc<PluginIssueReport>> {
    if !report.runtime_known {
        return Check::Unknown;
    }
    // Неизвестный поставщик при неполном снимке не доказательство отсутствия.
    // Сохраняем наблюдаемые циклы/неоднозначность, явным образом отмечая неполноту.
    let mut unknown = !report.complete;
    report.issues.retain(|issue| {
        let missing_without_proof = !report.complete
            && matches!(
                issue.kind,
                GraphIssueKind::MissingRequired
                    | GraphIssueKind::DisabledRequired
                    | GraphIssueKind::MissingBootstrapProvider
            );
        let known = !missing_without_proof && issue.kind != GraphIssueKind::UnknownRequired;
        unknown |= !known;
        known
    });
    if report.issues.is_empty() {
        if unknown {
            Check::Unknown
        } else {
            Check::NotObserved
        }
    } else {
        report.complete &= !unknown;
        Check::Possible(Arc::new(report))
    }
}

fn legacy_paper(launch: &ServerLaunch) -> bool {
    launch.settings().is_some_and(|settings| {
        settings
            .jvm
            .iter()
            .filter_map(|arg| {
                let property = arg.strip_prefix("-D")?;
                let (name, value) = property.split_once('=').unwrap_or((property, ""));
                (name == "paper.useLegacyPluginLoading").then(|| value.eq_ignore_ascii_case("true"))
            })
            .next_back()
            .unwrap_or(false)
    })
}

fn probe_plugins(launch: &ServerLaunch, cancel: &AtomicBool) -> Check<Arc<PluginIssueReport>> {
    // Та же ограниченная инспекция метаданных, что у панели плагинов.
    // Уже проверенная привязка будет сопоставлена заново после инспекции.
    // Не держим блокировку каталога на всё чтение JAR и не открываем кэш доски.
    let Some(artifacts) =
        super::server_artifacts::refresh_cancellable(launch.binding().path(), cancel)
    else {
        return Check::Unknown;
    };
    if !launch.matches_core(artifacts.core()) {
        return Check::Unknown;
    }
    plugin_launch_issues(&artifacts, legacy_paper(launch), || {
        cancel.load(Ordering::Relaxed)
    })
    .map_or(Check::Unknown, classify_plugins)
}

/// Фактический порт/record lock — наблюдения ОС; жёсткая остановка
/// допустима только при подтверждённом контракте исполняемого ядра.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LaunchContract {
    VerifiedPaper,
    ConventionalBukkit,
    ConventionalVanilla,
}

impl LaunchContract {
    fn for_launch(launch: &ServerLaunch) -> Option<Self> {
        let contract = match launch.core_kind() {
            ServerCoreKind::Paper
                if matches!(launch.minecraft_version(), Some("1.21.11" | "26.2")) =>
            {
                Self::VerifiedPaper
            }
            ServerCoreKind::Paper
            | ServerCoreKind::Paperclip
            | ServerCoreKind::Purpur
            | ServerCoreKind::Leaf
            | ServerCoreKind::Folia
            | ServerCoreKind::Spigot
            | ServerCoreKind::CraftBukkit => Self::ConventionalBukkit,
            ServerCoreKind::Vanilla => Self::ConventionalVanilla,
            _ => return None,
        };
        known_jvm(launch).then_some(contract)
    }

    fn result<T>(self, check: Check<T>) -> Check<T> {
        match check {
            Check::Conflict(value) if self != Self::VerifiedPaper => Check::Possible(value),
            other => other,
        }
    }
}

impl ProjectRepository {
    pub fn probe_server_launch(
        &self,
        launch: &ServerLaunch,
        approval: &LaunchWarning,
        check_plugins: bool,
        cancel: &AtomicBool,
    ) -> Result<ServerPreflight, ProjectError> {
        self.with_project(&launch.project(), |project| {
            project.check_run_settings(launch.binding(), launch.settings())
        })?;
        // Дорогие чтения и обход procfs не держат блокировку каталога.
        let cancelled = || cancel.load(Ordering::Relaxed);
        if cancelled() {
            return Err(ProjectError::Io(std::io::ErrorKind::Interrupted));
        }
        let inspect_os = cfg!(any(target_os = "linux", target_os = "macos"));
        if !inspect_os && !check_plugins {
            return Ok(ServerPreflight::default());
        }
        let Some(contract) = LaunchContract::for_launch(launch) else {
            return Ok(ServerPreflight::default());
        };
        let root = launch.binding().path();
        let args = launch
            .settings()
            .map_or(&[][..], |settings| &settings.program);
        let settings = inspect_os
            .then(|| settings::Settings::read(root, args, contract))
            .flatten();
        if settings.is_none() && !check_plugins {
            return Ok(ServerPreflight::default());
        }
        let probe_system = || {
            let tcp = settings
                .as_ref()
                .and_then(|settings| settings.address)
                .map_or(Check::Unknown, |target| {
                    contract.result(tcp::check(target)).map(|tcp| TcpConflict {
                        port: target.1,
                        address: tcp.address,
                        owner: tcp.owner,
                        evidence_inode: tcp.inode,
                    })
                });
            ordered_checks(
                tcp,
                approval.tcp.as_ref(),
                || {
                    settings
                        .as_ref()
                        .and_then(|settings| settings.world.as_ref())
                        .map_or(Check::Unknown, |path| {
                            contract
                                .result(world::check(root, path))
                                .map(|observation| WorldConflict {
                                    path: path.clone(),
                                    owner: observation.owner,
                                    evidence_file: observation.file,
                                })
                        })
                },
                approval.world.as_ref(),
            )
        };
        let (tcp, world) = probe_system();
        let mut scanned_plugins = false;
        let plugins = ordered_plugin_check(&tcp, &world, approval.plugins.as_ref(), || {
            if check_plugins
                && !cancelled()
                && launch.core_kind() != ServerCoreKind::Paperclip
                && settings::standard_plugin_directory(args, contract)
            {
                scanned_plugins = true;
                probe_plugins(launch, cancel)
            } else {
                Check::Unknown
            }
        });
        if cancelled() {
            return Err(ProjectError::Io(std::io::ErrorKind::Interrupted));
        }
        // Чтение JAR может идти заметно дольше системной проверки. Когда
        // ещё требуется ответ — запуска нет. Иначе перед передачей управления
        // повторяем порт и мир (без вторичного чтения JAR), чтобы не использовать
        // давнее наблюдение. Новое препятствие возвращает поток на ранний этап.
        let (tcp, world, plugins) =
            refresh_system_after_plugins(scanned_plugins, (tcp, world), plugins, probe_system);
        if cancelled() {
            return Err(ProjectError::Io(std::io::ErrorKind::Interrupted));
        }
        let world_config = (!matches!(world, Check::Skipped))
            .then(|| {
                settings
                    .as_ref()
                    .and_then(|settings| settings.world_config.clone())
            })
            .flatten();
        let result = ServerPreflight {
            tcp,
            world,
            plugins,
            config: settings
                .as_ref()
                .and_then(|settings| settings.config.clone()),
            world_config,
        };
        // Не принимаем ответ, если параметры изменились за время системной
        // проверки (в том числе из стороннего редактора).
        if inspect_os && settings::Settings::read(root, args, contract) != settings {
            return Err(ProjectError::RunSettingsChanged);
        }
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        if result.needs_input()
            && !safe_open::open_regular_file(root, launch.jar())
                .is_ok_and(|jar| launch.matches_jar(&jar))
        {
            return Err(ProjectError::RunSettingsChanged);
        }
        self.with_project(&launch.project(), |project| {
            project.check_run_settings(launch.binding(), launch.settings())
        })?;
        Ok(result)
    }
}

fn known_jvm(launch: &ServerLaunch) -> bool {
    // Переменные окружения могут подмешать флаги, которых нет в настройках
    // IDE. Не читать их содержание и не выдавать догадку за результат.
    ["JAVA_TOOL_OPTIONS", "JDK_JAVA_OPTIONS", "_JAVA_OPTIONS"]
        .into_iter()
        .all(|name| std::env::var_os(name).is_none_or(|value| value.is_empty()))
        && launch.settings().is_none_or(|settings| {
            !settings.jvm.iter().any(|arg| {
                [
                    "-Duser.dir",
                    "-Dpaperclip.",
                    "-Djava.system.class.loader",
                    "-javaagent:",
                    "-agentlib:",
                    "-agentpath:",
                    "-Xbootclasspath",
                    "-XX:Flags=",
                    "-XX:VMOptionsFile=",
                    "-XX:SuppressErrorAt",
                    "-XXaltjvm",
                ]
                .into_iter()
                .any(|prefix| arg.starts_with(prefix))
            })
        })
}

#[cfg(test)]
mod tests;
