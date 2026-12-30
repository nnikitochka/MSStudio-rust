//! Снимок для текущей сборки. Не открывает файлы, не проверяет диск и не
//! создаёт сетевых задач при запросе модели. Решения принадлежат имеющимся
//! владельцам каталога, хранилища эффектов и шрифта.
use super::{Effect, Presentation, ResourceAction, ResourcePreloadPhase};
use crate::presentation::ColorPreviewResourceStatus as Font;
use msstudio_projects::cache_storage::CacheKind;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ResourcePart {
    Font,
    Catalog,
    Sounds,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceReadiness {
    Unknown,
    Checking,
    Missing,
    Partial,
    Cached,
    NeedsUpgrade,
    Downloading,
    WaitingForPlayback,
    Paused,
    Ready,
    Failed,
    Unavailable,
}

#[derive(Clone, Copy)]
pub struct ResourceReadinessModel<'a> {
    pub revision: u64,
    pub version: Option<&'a str>,
    pub rows: [(ResourcePart, ResourceReadiness, bool); 3],
}

impl Presentation {
    pub fn resource_readiness_available(&self) -> bool {
        self.projects.active_project().is_some() && self.workspace.active_root().is_some()
    }

    pub fn resource_readiness_open(&self) -> bool {
        self.resources.readiness_visible && self.resource_readiness_available()
    }

    pub fn resource_readiness_version(&self) -> Option<&str> {
        self.resources.scope.as_ref().map(|s| s.version.as_ref())
    }

    pub fn resource_readiness_model(&self) -> ResourceReadinessModel<'_> {
        use ResourceReadiness as R;
        let s = &self.resources;
        let version = self.resource_readiness_version();
        let font = match version {
            None => R::Unavailable,
            Some(v) => match self.font_resource_status(v) {
                None => R::Unknown,
                Some(Font::Missing) => R::Missing,
                Some(Font::Loading) => R::Checking,
                Some(Font::Cached) => R::Cached,
                Some(Font::NeedsUpgrade) => R::NeedsUpgrade,
                Some(Font::Ready) => R::Ready,
                Some(Font::Partial) => R::Partial,
                Some(Font::Failed) => R::Failed,
            },
        };
        let catalog = if version.is_none() {
            R::Unavailable
        } else if s.current_catalog().is_some() {
            R::Ready
        } else if s.loading {
            R::Checking
        } else if s.catalog_error.is_some() {
            R::Failed
        } else {
            R::Missing
        };
        let sounds = if version.is_none() {
            R::Unavailable
        } else if catalog != R::Ready {
            R::Unknown
        } else if let Some(model) = s.preload.model() {
            match model.phase {
                ResourcePreloadPhase::Preparing | ResourcePreloadPhase::Downloading => {
                    R::Downloading
                }
                ResourcePreloadPhase::PausedForPlayback => R::WaitingForPlayback,
                ResourcePreloadPhase::Paused => R::Paused,
                ResourcePreloadPhase::Failed => R::Failed,
                _ if s.cache_status.checking() => R::Checking,
                _ if s.cache_status.failed() => R::Failed,
                _ if let Some(snap) = s.cache_status.snapshot() => {
                    let p = snap.progress();
                    if p.total == 0 {
                        R::Unavailable
                    } else if p.completed == p.total && p.ready_bytes == p.total_bytes {
                        R::Ready
                    } else if p.completed == 0 {
                        R::Missing
                    } else {
                        R::Partial
                    }
                }
                ResourcePreloadPhase::Ready if model.progress.total > 0 => R::Ready,
                _ => R::Unknown,
            }
        } else {
            R::Unknown
        };
        let rows = [
            (
                ResourcePart::Font,
                font,
                matches!(font, R::Missing | R::Cached | R::NeedsUpgrade | R::Failed)
                    && !self.storage_clearing(CacheKind::MinecraftFonts),
            ),
            (
                ResourcePart::Catalog,
                catalog,
                matches!(catalog, R::Missing | R::Failed)
                    && !self.storage_clearing(CacheKind::MinecraftMetadata),
            ),
            (
                ResourcePart::Sounds,
                sounds,
                matches!(
                    sounds,
                    R::Missing
                        | R::Partial
                        | R::Failed
                        | R::Paused
                        | R::Downloading
                        | R::WaitingForPlayback
                ) && !self.storage_clearing(CacheKind::MinecraftSounds)
                    && !self.storage_clearing(CacheKind::MinecraftMetadata),
            ),
        ];
        ResourceReadinessModel {
            revision: s.scope_revision,
            version,
            rows,
        }
    }

    pub(super) fn dispatch_readiness(&mut self, action: ResourceAction) -> Option<Effect> {
        Some(match action {
            ResourceAction::OpenReadiness if self.resource_readiness_available() => {
                self.resources.readiness_visible = true;
                Effect::Changed
            }
            ResourceAction::CloseReadiness => {
                self.resources.readiness_visible = false;
                Effect::Changed
            }
            ResourceAction::ManageReadiness(revision, part) if self.resource_readiness_open() => {
                let snapshot = self.resource_readiness_model();
                if revision != snapshot.revision
                    || !snapshot
                        .rows
                        .iter()
                        .any(|(p, _, enabled)| *p == part && *enabled)
                {
                    return Some(Effect::None);
                }
                match part {
                    ResourcePart::Font => {
                        let version = snapshot.version?.to_owned();
                        self.set_color_preview_resource(Some(&version), Font::Loading);
                        Effect::DownloadMinecraftFonts(version)
                    }
                    ResourcePart::Catalog => {
                        self.resources.request_catalog(true);
                        Effect::Changed
                    }
                    ResourcePart::Sounds if self.resources.cancel_preload_by_user() => {
                        Effect::Changed
                    }
                    ResourcePart::Sounds if self.resources.cache_status.failed() => {
                        self.resources.cache_status.invalidate();
                        Effect::Changed
                    }
                    ResourcePart::Sounds if self.resources.begin_preload() => Effect::Changed,
                    ResourcePart::Sounds => Effect::None,
                }
            }
            ResourceAction::ManageReadiness(..) | ResourceAction::OpenReadiness => Effect::None,
            _ => return None,
        })
    }
}
