//! Конечный набор стандартных источников; используем обычные абсолютные пути.
use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
};

use super::{admissible, checked_directory, java_name};

const MAX_PATH_ENTRIES: usize = 128;

#[derive(Default)]
pub(super) struct Locations {
    pub exact: Vec<PathBuf>,
    pub installations: Vec<PathBuf>,
    #[cfg(target_os = "macos")]
    pub brew: Vec<PathBuf>,
}

fn absolute(value: Option<OsString>) -> Option<PathBuf> {
    value.map(PathBuf::from).filter(|path| admissible(path))
}

fn push_unique(list: &mut Vec<PathBuf>, path: PathBuf) {
    if admissible(&path) && !list.contains(&path) {
        list.push(path);
    }
}

pub(super) fn current(root: &Path) -> Locations {
    let locations = from_env(
        crate::user_paths::absolute_home_override(),
        |key| env::var_os(key),
        |path| checked_directory(path, root).is_some(),
    );
    #[cfg(windows)]
    {
        let mut locations = locations;
        for path in super::registry::java_homes() {
            let parent = path
                .parent()
                .and_then(|parent| checked_directory(parent, root));
            push_unique(&mut locations.exact, path);
            if let Some(parent) = parent {
                push_unique(&mut locations.installations, parent);
            }
        }
        locations
    }
    #[cfg(not(windows))]
    locations
}

pub(super) fn from_env(
    home: Option<PathBuf>,
    var: impl Fn(&str) -> Option<OsString>,
    available: impl Fn(&Path) -> bool,
) -> Locations {
    let home = home.as_deref().filter(|home| admissible(home));
    let explicit = |key| absolute(var(key));
    let mut result = Locations::default();

    if let Some(home) = explicit("JAVA_HOME") {
        push_unique(&mut result.exact, home);
    }
    if let Some(path) = var("PATH") {
        for entry in env::split_paths(&path).take(MAX_PATH_ENTRIES) {
            if admissible(&entry) {
                push_unique(&mut result.exact, entry.join(java_name()));
            }
        }
    }

    let mut add = |path| push_unique(&mut result.installations, path);
    #[cfg(target_os = "linux")]
    for path in ["/usr/java", "/opt/java", "/usr/lib/jvm"] {
        add(PathBuf::from(path));
    }
    #[cfg(target_os = "macos")]
    {
        for path in [
            "/Library/Java/JavaVirtualMachines",
            "/System/Library/Java/JavaVirtualMachines",
        ] {
            add(PathBuf::from(path));
        }
        if let Some(home) = home {
            add(home.join("Library/Java/JavaVirtualMachines"));
        }
        for path in ["/opt/homebrew/opt", "/usr/local/opt", "/usr/homebrew/opt"] {
            push_unique(&mut result.brew, PathBuf::from(path));
        }
    }
    #[cfg(windows)]
    {
        const VENDORS: &[&str] = &[
            "Java",
            "Microsoft",
            "Eclipse Adoptium",
            "Eclipse Foundation",
            "AdoptOpenJDK",
            "Azul Systems",
            "Zulu",
            "BellSoft",
            "Amazon Corretto",
            "Semeru",
            "SapMachine",
            "RedHat",
        ];
        let drives = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
        for index in 0..26 {
            if drives & (1 << index) == 0 {
                continue;
            }
            let root = PathBuf::from(format!("{}:\\", char::from(b'A' + index)));
            if !admissible(&root) {
                continue;
            }
            add(root.join("Java"));
            for name in ["Program Files", "Program Files (x86)"] {
                for vendor in VENDORS {
                    add(root.join(name).join(vendor));
                }
            }
        }
        for name in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
            if let Some(base) = explicit(name) {
                for vendor in VENDORS {
                    add(base.join(vendor));
                }
            }
        }
        if let Some(drive) = var("SystemDrive")
            && let Some(drive) = drive.to_str()
            && drive.len() == 2
            && drive.as_bytes()[0].is_ascii_alphabetic()
            && drive.as_bytes()[1] == b':'
        {
            add(PathBuf::from(format!(r"{drive}\Java")));
        }
    }
    if let Some(home) = home {
        add(home.join(".jdks"));
    }
    let home_dir = |suffix| home.map(|home| home.join(suffix));
    let sdkman = explicit("SDKMAN_CANDIDATES_DIR")
        .filter(|path| available(path))
        .or_else(|| {
            explicit("SDKMAN_DIR")
                .map(|dir| dir.join("candidates"))
                .filter(|path| available(path))
        })
        .or_else(|| home_dir(".sdkman/candidates"));
    if let Some(base) = sdkman {
        add(base.join("java"));
    }
    for (variable, fallback, suffix) in [
        ("ASDF_DATA_DIR", ".asdf", "installs"),
        ("GRADLE_USER_HOME", ".gradle", "jdks"),
        ("JABBA_HOME", ".jabba", "jdk"),
    ] {
        let mut path = explicit(variable)
            .map(|base| base.join(suffix))
            .filter(|path| available(path))
            .or_else(|| home_dir(fallback).map(|base| base.join(suffix)));
        if variable == "ASDF_DATA_DIR" {
            path = path.map(|base| base.join("java"));
        }
        if let Some(path) = path {
            add(path);
        }
    }
    let mise = explicit("MISE_DATA_DIR")
        .map(|dir| dir.join("installs"))
        .filter(|path| available(path))
        .or_else(|| {
            explicit("XDG_DATA_HOME")
                .map(|path| path.join("mise/installs"))
                .filter(|path| available(path))
        })
        .or_else(|| {
            if cfg!(windows) {
                explicit("LOCALAPPDATA")
                    .map(|path| path.join("mise/installs"))
                    .filter(|path| available(path))
                    .or_else(|| home_dir("AppData/Local/mise/installs"))
            } else {
                home_dir(".local/share/mise/installs")
            }
        });
    if let Some(base) = mise {
        add(base.join("java"));
    }

    // Не опрашиваем внешний PATH launcher на macOS. /usr/bin/java —
    // системный shim, реальная установка перечисляется по своему bundle.
    #[cfg(target_os = "macos")]
    result
        .exact
        .retain(|path| path.as_os_str() != std::ffi::OsStr::new("/usr/bin/java"));
    result
}
