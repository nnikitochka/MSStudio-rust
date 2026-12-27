use std::path::Path;

use crate::project_files::file_identity::FileIdentity;

use super::{Check, ProcessOwner};

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Observation {
    pub(super) file: FileIdentity,
    pub(super) owner: Option<ProcessOwner>,
}

pub(super) fn check(root: &Path, world: &Path) -> Check<Observation> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::io::ErrorKind;

        use rustix::process::{Flock, FlockType, fcntl_getlk};

        use crate::project_files::safe_open;

        use super::ProcessIdentity;

        let lock = Flock::from(FlockType::WriteLock);
        let relative = world.join("session.lock");
        let file = match safe_open::open_regular_file(root, &relative) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Check::NotObserved,
            Err(_) => return Check::Unknown,
        };
        match fcntl_getlk(&file, &lock) {
            Ok(Some(blocker)) => {
                let owner = blocker.pid.and_then(|pid| {
                    let pid = u32::try_from(pid.as_raw_pid()).ok()?;
                    Some(ProcessOwner {
                        pid,
                        name: None,
                        identity: ProcessIdentity::capture(pid),
                    })
                });
                let Ok(identity) = FileIdentity::from_file(&file) else {
                    return Check::Unknown;
                };
                if !safe_open::open_regular_file(root, &relative)
                    .and_then(|current| FileIdentity::from_file(&current))
                    .is_ok_and(|current| current == identity)
                    || fcntl_getlk(&file, &lock) != Ok(Some(blocker))
                {
                    return Check::Unknown;
                }
                Check::Conflict(Observation {
                    owner,
                    file: identity,
                })
            }
            Ok(None) => Check::NotObserved,
            Err(_) => Check::Unknown,
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (root, world);
        Check::Unknown
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use std::{
        fs::{self, OpenOptions},
        io::{self, BufRead, BufReader, Read, Write},
        os::unix::fs::symlink,
        process::{Command, Stdio},
    };

    use rustix::fs::{FlockOperation, fcntl_lock};

    use super::*;

    const TEST_MODE: &str = "MSSTUDIO_SYNTHETIC_LOCK_FIXTURE";

    #[test]
    #[ignore = "вспомогательный дочерний процесс теста блокировки"]
    fn synthetic_lock_holder() {
        let Some(path) = std::env::var_os(TEST_MODE) else {
            return;
        };
        let file = OpenOptions::new().write(true).open(path).unwrap();
        fcntl_lock(&file, FlockOperation::NonBlockingLockExclusive).unwrap();
        println!("\nREADY");
        io::stdout().flush().unwrap();
        let mut stop = String::new();
        io::stdin().read_line(&mut stop).unwrap();
    }

    #[test]
    fn reports_only_live_record_lock_without_touching_world_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let world = Path::new("world");
        let lock = root.join(world).join("session.lock");
        assert_eq!(check(&root, world), Check::NotObserved);
        fs::create_dir(root.join(world)).unwrap();
        fs::write(&lock, b"unchanged").unwrap();
        let original = fs::metadata(&lock).unwrap().modified().unwrap();
        assert_eq!(check(&root, world), Check::NotObserved);
        // libtest именует сценарии без первого сегмента имени crate.
        let (_, module) = module_path!().split_once("::").unwrap();
        let fixture = format!("{module}::synthetic_lock_holder");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &fixture, "--ignored", "--nocapture"])
            .env(TEST_MODE, &lock)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = child.stdout.take().unwrap();
        let mut output = BufReader::new(output);
        let ready = output.by_ref().lines().any(|line| line.unwrap() == "READY");
        let observed = check(&root, world);
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        assert!(ready);
        assert!(
            matches!(observed, Check::Conflict(Observation { owner: Some(owner), .. }) if owner.pid == child.id())
        );
        assert_eq!(check(&root, world), Check::NotObserved);
        assert_eq!(fs::read(&lock).unwrap(), b"unchanged");
        assert_eq!(fs::metadata(&lock).unwrap().modified().unwrap(), original);
    }

    #[test]
    fn symlink_lock_is_unknown_and_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let world = Path::new("world");
        fs::create_dir(root.join(world)).unwrap();
        fs::write(root.join("elsewhere"), b"keep").unwrap();
        symlink(
            root.join("elsewhere"),
            root.join(world).join("session.lock"),
        )
        .unwrap();
        assert_eq!(check(&root, world), Check::Unknown);
    }
}
