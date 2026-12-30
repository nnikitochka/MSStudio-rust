//! Единый ограниченный загрузчик локальных зависимостей графа HOCON.
use std::{io::ErrorKind, path::Path, sync::Arc};

use crate::{
    domain::{
        hocon::resolver::Load,
        projects::{Project, ProjectError, ProjectFileId, RootBinding},
    },
    workspace::{HoconDependencyVersion, HoconOverlays, HoconVersions, TextEncoding},
};
use sha2::{Digest, Sha256};

pub(crate) struct HoconLoader<'a> {
    binding: &'a RootBinding,
    overlays: &'a HoconOverlays,
    disk_left: usize,
    pub(crate) versions: HoconVersions,
}

impl<'a> HoconLoader<'a> {
    pub(crate) fn new(binding: &'a RootBinding, overlays: &'a HoconOverlays) -> Self {
        Self {
            binding,
            overlays,
            disk_left: 4 * 1024 * 1024,
            versions: HoconVersions::new(),
        }
    }

    pub(crate) fn load(&mut self, project: &Project, path: &Path, remaining: usize) -> Load {
        if let Some((version, text)) = self.overlays.get(path) {
            if text.len() > remaining {
                return Load::Unknown;
            }
            self.versions.insert(path.to_owned(), *version);
            return Load::Text(Arc::from(text.as_ref()));
        }
        if let Some((hash, facts)) = super::hocon_index::load(self.binding.path(), path) {
            if facts.source_bytes() > remaining {
                return Load::Unknown;
            }
            self.versions
                .insert(path.to_owned(), HoconDependencyVersion::Disk(hash));
            return Load::Facts(Arc::new(facts));
        }
        if self.disk_left == 0 {
            return Load::Unknown;
        }
        let dep = ProjectFileId::new(self.binding.id(), path.to_owned());
        let (result, consumed) =
            project.read_text_limited_metered(&dep, remaining.min(self.disk_left));
        self.disk_left = self.disk_left.saturating_sub(consumed);
        match result {
            Ok(raw) => {
                let text = TextEncoding::detect(&raw).decode(raw.into());
                let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
                self.versions
                    .insert(path.to_owned(), HoconDependencyVersion::Disk(digest));
                Load::Text(text)
            }
            Err(ProjectError::Io(ErrorKind::NotFound)) => Load::Missing,
            Err(_) => Load::Unknown,
        }
    }
}
