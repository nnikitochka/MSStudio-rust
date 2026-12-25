//! Платформенный адаптер действий IntelliJ «Открыть в».

use std::{io, path::Path, process::Command};

use crate::presentation::ExternalOpenTarget;

#[allow(clippy::needless_return)]
pub(crate) fn open(path: &Path, target: ExternalOpenTarget) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let path = match target {
            ExternalOpenTarget::FileManager => path.parent().unwrap_or(path),
            ExternalOpenTarget::AssociatedApplication => path,
        };
        return Command::new("xdg-open").arg(path).spawn().map(|_| ());
    }

    #[cfg(target_os = "macos")]
    {
        let mut command = Command::new("open");
        if target == ExternalOpenTarget::FileManager {
            command.arg("-R");
        }
        return command.arg(path).spawn().map(|_| ());
    }

    #[cfg(target_os = "windows")]
    {
        let mut command = Command::new("explorer.exe");
        if target == ExternalOpenTarget::FileManager {
            command.arg("/select,");
        }
        return command.arg(path).spawn().map(|_| ());
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = (path, target);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "external file opening is unsupported on this platform",
        ))
    }
}
