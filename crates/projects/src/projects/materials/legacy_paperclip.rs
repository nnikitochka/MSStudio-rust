//! У старого Paperclip каталог находится в результате патча, а не в загрузчике.
//! Принимаем только локальный результат, побайтно объявленный самим загрузчиком.
use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};

use super::{CatalogKind, MaterialError, MaterialSource, MaterialSourceKind, ServerCore, sources};
use crate::{
    project_files::safe_open,
    projects::{artifact_stamp::FileStamp, artifact_zip},
};

use crate::projects::paperclip::{MAX_PATCH_METADATA, PATCH, declaration, has_default_settings};

#[derive(Eq, PartialEq)]
struct Runtime {
    path: PathBuf,
    stamp: FileStamp,
    digest: [u8; 32],
}

// Только один подтверждённый runtime процесса и до четырёх небольших списков.
// На повторное Ctrl+Space не читаем десятки мегабайт; блокировка не удерживается во время I/O.
type Names = Vec<(CatalogKind, Vec<String>)>;
static VERIFIED: Mutex<Option<(Runtime, Names)>> = Mutex::new(None);

pub(super) fn read(
    root: &Path,
    core: &ServerCore,
    launcher: &File,
    remaining: &mut u64,
    kind: CatalogKind,
) -> Result<(MaterialSource, Vec<String>), MaterialError> {
    if !has_default_settings(root).map_err(|_| MaterialError::InvalidSource)? {
        return Err(MaterialError::NoSource);
    }
    let entries = artifact_zip::read_selected(launcher, remaining, |name| {
        (name == PATCH).then_some((PATCH, MAX_PATCH_METADATA))
    })
    .map_err(|_| MaterialError::InvalidSource)?;
    let patch = declaration(entries.get(PATCH).ok_or(MaterialError::NoSource)?)
        .ok_or(MaterialError::InvalidSource)?;
    if core
        .minecraft_version
        .as_deref()
        .is_some_and(|version| version != patch.version)
    {
        return Err(MaterialError::InvalidSource);
    }
    let relative = Path::new("cache").join(format!("patched_{}.jar", patch.version));
    let open = || {
        safe_open::open_regular_file(root, &relative).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                MaterialError::NoSource
            } else {
                MaterialError::InvalidSource
            }
        })
    };
    let stamp = |file: &File| FileStamp::for_file(file).map_err(|_| MaterialError::InvalidSource);
    let file = open()?;
    let runtime = Runtime {
        path: root.join(&relative),
        stamp: stamp(&file)?,
        digest: patch.digest,
    };
    let (matched, cached) = VERIFIED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .filter(|(key, _)| key == &runtime)
        .map_or((false, None), |(_, entries)| {
            (
                true,
                entries
                    .iter()
                    .find(|(k, _)| *k == kind)
                    .map(|(_, names)| names.clone()),
            )
        });
    let names = match cached {
        Some(names) => names,
        None => {
            // Отдельный бюджет для единственного последовательного прохода
            // по JAR. ZIP и распаковка класса сохраняют собственные ограничения.
            let mut hash_budget = artifact_zip::MAX_JAR_SIZE;
            if !matched
                && !sources::checksum_matches(
                    &file,
                    &runtime.stamp,
                    &mut hash_budget,
                    &runtime.digest,
                )?
            {
                return Err(MaterialError::InvalidSource);
            }
            sources::pinned_names(&file, remaining, kind)?
        }
    };
    if stamp(&file)? != runtime.stamp || stamp(&open()?)? != runtime.stamp {
        return Err(MaterialError::InvalidSource);
    }
    if !has_default_settings(root).map_err(|_| MaterialError::InvalidSource)? {
        return Err(MaterialError::NoSource);
    }
    let source = MaterialSource {
        kind: MaterialSourceKind::Core,
        jar: runtime.path.clone(),
        api_version: None,
    };
    let mut verified = VERIFIED.lock().unwrap_or_else(|p| p.into_inner());
    match verified.as_mut() {
        Some((key, entries)) if key == &runtime => {
            if !entries.iter().any(|(k, _)| *k == kind) {
                entries.push((kind, names.clone()));
            }
        }
        _ => *verified = Some((runtime, vec![(kind, names.clone())])),
    }
    Ok((source, names))
}
