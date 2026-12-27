//! Одноразовая диагностика перед запуском. Наблюдение не резервирует порт
//! и не меняет файлы мира; право запуска проверяется отдельно.
use std::{net::IpAddr, path::PathBuf};

use crate::project_files::file_identity::FileIdentity;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::project_files::safe_open;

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
    /// Действительный слушатель есть, но семейство будущего bind неизвестно.
    Possible(T),
    Conflict(T),
}

impl<T> Check<T> {
    fn map<U>(self, f: impl FnOnce(T) -> U) -> Check<U> {
        match self {
            Self::Unknown => Check::Unknown,
            Self::NotObserved => Check::NotObserved,
            Self::Possible(value) => Check::Possible(f(value)),
            Self::Conflict(value) => Check::Conflict(f(value)),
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
    pub config: Option<PathBuf>,
    pub world_config: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LaunchWarning {
    pub tcp: Option<TcpConflict>,
    pub world: Option<WorldConflict>,
}

impl ServerPreflight {
    pub fn blocked(&self) -> bool {
        matches!(self.tcp, Check::Conflict(_)) || matches!(self.world, Check::Conflict(_))
    }

    pub fn warning(&self) -> Option<LaunchWarning> {
        let tcp = match &self.tcp {
            Check::Possible(tcp) => Some(tcp.clone()),
            _ => None,
        };
        let world = match &self.world {
            Check::Possible(world) => Some(world.clone()),
            _ => None,
        };
        (tcp.is_some() || world.is_some()).then_some(LaunchWarning { tcp, world })
    }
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
    ) -> Result<ServerPreflight, ProjectError> {
        self.with_project(&launch.project(), |project| {
            project.check_run_settings(launch.binding(), launch.settings())
        })?;
        // Дорогие чтения и обход procfs не держат блокировку каталога.
        if !cfg!(any(target_os = "linux", target_os = "macos")) {
            return Ok(ServerPreflight::default());
        }
        let Some(contract) = LaunchContract::for_launch(launch) else {
            return Ok(ServerPreflight::default());
        };
        let root = launch.binding().path();
        let args = launch
            .settings()
            .map_or(&[][..], |settings| &settings.program);
        let Some(settings) = settings::Settings::read(root, args, contract) else {
            return Ok(ServerPreflight::default());
        };
        let tcp = settings.address.map_or(Check::Unknown, |target| {
            contract.result(tcp::check(target)).map(|tcp| TcpConflict {
                port: target.1,
                address: tcp.address,
                owner: tcp.owner,
                evidence_inode: tcp.inode,
            })
        });
        let world = settings.world.as_ref().map_or(Check::Unknown, |path| {
            contract
                .result(world::check(root, path))
                .map(|observation| WorldConflict {
                    path: path.clone(),
                    owner: observation.owner,
                    evidence_file: observation.file,
                })
        });
        let result = ServerPreflight {
            tcp,
            world,
            config: settings.config.clone(),
            world_config: settings.world_config.clone(),
        };
        // Не принимаем ответ, если параметры изменились за время системной
        // проверки (в том числе из стороннего редактора).
        if settings::Settings::read(root, args, contract).as_ref() != Some(&settings) {
            return Err(ProjectError::RunSettingsChanged);
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if (result.blocked() || result.warning().is_some())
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
