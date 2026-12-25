//! Resolve and pin launch targets outside the render thread; never run a script.
use super::{
    super::*,
    pty::{self, Console, Process},
};
use crate::{
    project_files::safe_open::windows::{FileOptions, PinnedDir, file_identity, valid_name},
    projects::JavaRuntime,
};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf, Prefix},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Storage::FileSystem::FILE_SHARE_READ,
    System::{Com::CoTaskMemFree, SystemInformation::GetSystemDirectoryW},
    UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath},
};

struct Executable {
    path: PathBuf,
    parent: PinnedDir,
    _file: File,
}
fn pin_executable(path: &Path) -> Option<Executable> {
    let path = fs::canonicalize(path).ok()?;
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return None;
    }
    let parent = PinnedDir::open_for_spawn(path.parent()?).ok()?;
    let file = parent
        .open_file(
            path.file_name()?,
            FileOptions::new().read(true).share_mode(FILE_SHARE_READ),
        )
        .ok()?;
    Some(Executable {
        path,
        parent,
        _file: file,
    })
}
fn inside(path: &Path, root: &Path) -> bool {
    let mut parts = path.components();
    root.components().all(|part| {
        parts
            .next()
            .is_some_and(|p| pty::same_name(p.as_os_str(), part.as_os_str()))
    })
}
fn java_path(root: &PinnedDir, configured: Option<&JavaRuntime>) -> Result<Executable, Failure> {
    let root_identity = file_identity(root.handle()).map_err(|_| Failure::Directory)?;
    let resolve = |path: &Path| {
        if !path.is_absolute()
            || inside(path, root.path())
            || !path
                .file_name()
                .is_some_and(|name| pty::same_name(name, OsStr::new("java.exe")))
        {
            return None;
        }
        let parent = fs::canonicalize(path.parent()?).ok()?;
        if inside(&parent, root.path()) {
            return None;
        }
        pin_executable(path).filter(|exe| {
            !inside(&exe.path, root.path())
                && exe
                    .parent
                    .contains_identity(&root_identity)
                    .is_ok_and(|inside| !inside)
        })
    };
    match configured {
        Some(JavaRuntime::Local(path)) => resolve(path)
            .filter(|exe| inside(&exe.path, path) && inside(path, &exe.path))
            .ok_or(Failure::Java),
        _ => env::var_os("PATH")
            .into_iter()
            .flat_map(|paths| env::split_paths(&paths).take(128).collect::<Vec<_>>())
            .filter(|directory| directory.is_absolute())
            .find_map(|dir| resolve(&dir.join("java.exe")))
            .ok_or(Failure::Java),
    }
}
/// Convert a verified local executable to an equivalent conventional DOS name.
/// Legacy Windows PowerShell cannot initialize .NET when its image name/argv[0]
/// carries a verbatim prefix; recent pwsh treats its Modules path as a UNC share.
/// All ancestors remain pinned, and only unambiguous ordinary components pass.
fn dos_application_path(path: &Path) -> Option<PathBuf> {
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return None;
    };
    let drive = match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => letter,
        _ => return None,
    };
    if parts.next() != Some(Component::RootDir) {
        return None;
    }
    let mut result = PathBuf::from(format!("{}:\\", char::from(drive)));
    for component in parts {
        let Component::Normal(name) = component else {
            return None;
        };
        if !valid_name(name) {
            return None;
        }
        result.push(name);
    }
    (result.as_os_str().encode_wide().count() < 260).then_some(result)
}
impl Executable {
    fn application_path(&self) -> PathBuf {
        dos_application_path(&self.path).unwrap_or_else(|| self.path.clone())
    }
}
fn modern_powershell() -> Option<Executable> {
    // Ask Windows for the actual Program Files location, not the environment
    // PATH (which may contain private toolchain pwsh.exe or a project binary).
    let mut buffer = null_mut();
    let hr = unsafe {
        SHGetKnownFolderPath(
            &FOLDERID_ProgramFiles,
            KF_FLAG_DONT_VERIFY as u32,
            null_mut(),
            &mut buffer,
        )
    };
    if buffer.is_null() {
        return None;
    }
    // SAFETY: success returns a task-allocator-owned NUL-terminated UTF-16
    // string. Copy at most the maximum Windows path and always free the buffer.
    let path = if hr >= 0 {
        (0..32768)
            .find(|&n| unsafe { *buffer.add(n) == 0 })
            .map(|n| {
                PathBuf::from(OsString::from_wide(unsafe {
                    std::slice::from_raw_parts(buffer, n)
                }))
            })
    } else {
        None
    };
    unsafe { CoTaskMemFree(buffer.cast()) };
    pin_executable(&path?.join(r"PowerShell\7\pwsh.exe"))
}
fn powershell_args() -> Vec<OsString> {
    // Production is an ordinary interactive PowerShell, including the user's
    // profiles. Synthetic tests must never run actual user profile commands.
    let mut args = vec!["-NoLogo".into()];
    if cfg!(test) {
        args.push("-NoProfile".into());
    }
    args
}
fn shell() -> Result<(Executable, Vec<OsString>), Failure> {
    // Stable installed PowerShell 7 first; native system PowerShell on older
    // installations, cmd.exe only if neither PowerShell is available.
    if let Some(exe) = modern_powershell() {
        return Ok((exe, powershell_args()));
    }
    let mut buffer = vec![0u16; 32768];
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if length == 0 || length >= buffer.len() {
        return Err(Failure::Shell);
    }
    let system = PathBuf::from(OsString::from_wide(&buffer[..length]));
    pin_executable(&system.join(r"WindowsPowerShell\v1.0\powershell.exe"))
        .filter(|exe| dos_application_path(&exe.path).is_some())
        .map(|exe| (exe, powershell_args()))
        .or_else(|| pin_executable(&system.join("cmd.exe")).map(|exe| (exe, vec!["/d".into()])))
        .ok_or(Failure::Shell)
}
fn directory(
    dir: Directory,
    repository: Result<ProjectRepository, ProjectError>,
) -> Result<PinnedDir, Failure> {
    match dir {
        Directory::Unavailable => Err(Failure::Directory),
        Directory::Home => {
            let home = env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .ok_or(Failure::Directory)?;
            let home = fs::canonicalize(home).map_err(|_| Failure::Directory)?;
            PinnedDir::open_for_spawn(&home).map_err(|_| Failure::Directory)
        }
        Directory::Assembly { project, binding } => repository
            .map_err(|_| Failure::Directory)?
            .with_project(&project, |project| {
                project.check_binding(&binding)?;
                Ok(PinnedDir::open_for_spawn(binding.path()))
            })
            .map_err(|_| Failure::Directory)?
            .map_err(|_| Failure::Directory),
    }
}
struct Server {
    target: ServerLaunch,
    repository: ProjectRepository,
    // Deny modification/replacement of the inspected file through actual
    // CreateProcessW. Ancestors are also pinned by Prepared.cwd.
    _jar: File,
}
pub(super) struct Prepared {
    cwd: PinnedDir,
    executable: Executable,
    args: Vec<OsString>,
    server: Option<Server>,
}
impl Prepared {
    pub(super) fn new(
        program: Program,
        repository: Result<ProjectRepository, ProjectError>,
    ) -> Result<Self, Failure> {
        match program {
            Program::Shell(dir) => {
                let cwd = directory(dir, repository)?;
                let (executable, args) = shell()?;
                Ok(Self {
                    cwd,
                    executable,
                    args,
                    server: None,
                })
            }
            Program::Server(target) => {
                let repository = repository.map_err(|_| Failure::Directory)?;
                let cwd = directory(
                    Directory::Assembly {
                        project: target.project(),
                        binding: target.binding().clone(),
                    },
                    Ok(repository.clone()),
                )?;
                let executable = java_path(&cwd, target.settings().map(|settings| &settings.java))?;
                let jar_name = target.jar().file_name().ok_or(Failure::ServerJar)?;
                if target.jar().components().count() != 1 {
                    return Err(Failure::ServerJar);
                }
                let jar = cwd
                    .open_file(
                        jar_name,
                        FileOptions::new().read(true).share_mode(FILE_SHARE_READ),
                    )
                    .map_err(|_| Failure::ServerJar)?;
                if !target.matches_jar(&jar) {
                    return Err(Failure::ServerJar);
                }
                let mut args = Vec::new();
                if let Some(settings) = target.settings() {
                    settings.validate().map_err(|_| Failure::ServerSettings)?;
                    args.extend(settings.jvm_arguments().into_iter().map(OsString::from));
                }
                args.push("-jar".into());
                args.push(Path::new(".").join(jar_name).into_os_string());
                if let Some(settings) = target
                    .settings()
                    .filter(|settings| !settings.program.is_empty())
                {
                    args.extend(settings.program.iter().map(OsString::from));
                } else if target.no_gui() {
                    args.push("nogui".into());
                }
                Ok(Self {
                    cwd,
                    executable,
                    args,
                    server: Some(Server {
                        target,
                        repository,
                        _jar: jar,
                    }),
                })
            }
        }
    }
    pub(super) fn is_server(&self) -> bool {
        self.server.is_some()
    }
    pub(super) fn label(&self) -> Arc<str> {
        self.executable
            .application_path()
            .to_string_lossy()
            .into_owned()
            .into()
    }
    pub(super) fn path(&self) -> Arc<PathBuf> {
        Arc::new(self.cwd.path().to_owned())
    }
    pub(super) fn spawn(self, console: &Console) -> Result<Process, Failure> {
        let spawn = || {
            console
                .spawn(
                    &self.executable.application_path(),
                    &self.args,
                    self.cwd.path(),
                )
                .map_err(|_| Failure::Pty)
        };
        if let Some(server) = &self.server {
            server
                .repository
                .with_project(&server.target.project(), |project| {
                    project.check_binding(server.target.binding())?;
                    if project
                        .check_run_settings(server.target.binding(), server.target.settings())
                        .is_err()
                    {
                        return Ok(Err(Failure::ServerSettings));
                    }
                    // Root, Java executable and JAR handles remain pinned; only
                    // this short final revalidation and spawn hold the catalogue lock.
                    Ok(spawn())
                })
                .map_err(|_| Failure::Directory)?
        } else {
            spawn()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn forbidden_java_inside_root_is_case_insensitive_and_component_based() {
        let root = Path::new(r"\\?\C:\Minecraft\Root");
        assert!(inside(
            Path::new(r"\\?\c:\minecraft\ROOT\bin\java.exe"),
            root
        ));
        assert!(!inside(Path::new(r"\\?\C:\Minecraft\Root2\java.exe"), root));
    }
    #[test]
    fn conventional_image_path_preserves_only_unambiguous_local_names() {
        assert_eq!(
            dos_application_path(Path::new(r"\\?\C:\Program Files\PowerShell\7\pwsh.exe")),
            Some(PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe"))
        );
        for invalid in [
            r"\\?\UNC\server\share\pwsh.exe",
            r"\\.\C:\a.exe",
            r"\\?\C:\bad.\pwsh.exe",
            r"\\?\C:\bad \pwsh.exe",
            r"\\?\C:\CON\pwsh.exe",
            r"\\?\C:\foo.exe:stream",
            r"\\?\C:\..\pwsh.exe",
        ] {
            assert!(
                dos_application_path(Path::new(invalid)).is_none(),
                "{invalid}"
            );
        }
        let long = format!(r"\\?\C:\{}\pwsh.exe", "a".repeat(251));
        assert!(dos_application_path(Path::new(&long)).is_none());
    }
}
