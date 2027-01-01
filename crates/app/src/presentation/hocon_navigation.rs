//! Переход к объявлению или include HOCON: координаты относятся к двум конкретным
//! снимкам текста. Несохранённая вкладка не перечитывается с диска.
use std::{ops::Range, path::PathBuf, sync::Arc, time::Instant};

use sha2::{Digest, Sha256};

use super::{EditorBatch, EditorFeedback, Effect, FocusTarget, Presentation, ProjectOperation};
use crate::{
    domain::{
        editor_engine::Revision,
        projects::{ProjectFileId, RootBinding},
    },
    workspace::{FileId, HoconDependencyVersion, HoconUsageLenses, Workspace},
};

#[derive(Debug, PartialEq)]
enum OriginReference {
    Declaration(Range<usize>),
    Language(Range<usize>),
    Include(Range<usize>),
    Usage {
        stamp: u64,
        declaration: usize,
        usage: usize,
    },
}

#[derive(Debug, PartialEq)]
pub struct ReferenceRead {
    origin: FileId,
    epoch: u64,
    generation: u64,
    revision: Revision,
    binding: RootBinding,
    source: OriginReference,
    path: PathBuf,
    target: Range<usize>,
    version: HoconDependencyVersion,
    verified: bool,
    hint_count: Option<usize>,
}

impl ReferenceRead {
    fn capture(workspace: &Workspace, origin: FileId, source: Range<usize>) -> Option<Self> {
        if workspace.active_file() != Some(origin) {
            return None;
        }
        let document = workspace.document(origin)?;
        if !document.diagnostics_current() {
            return None;
        }
        if let Some(link) = document.language_link(&source) {
            return Self::target(
                workspace,
                origin,
                OriginReference::Language(source),
                link.path.to_path_buf(),
                link.target.clone(),
                link.version,
                None,
            );
        }
        let analysis = document.analysis()?;
        let (source, path, target) = if let Some(path) = analysis.include_reference(&source) {
            (OriginReference::Include(source), path, 0..0)
        } else {
            let (path, target) = analysis.reference_declaration(&source)?;
            (OriginReference::Declaration(source), path?, target)
        };
        let version = document.hocon_dependency_version(path)?;
        Self::target(
            workspace,
            origin,
            source,
            path.to_owned(),
            target,
            version,
            None,
        )
    }

    fn usage(
        workspace: &Workspace,
        origin: FileId,
        snapshot: &Arc<HoconUsageLenses>,
        declaration: usize,
        usage: usize,
    ) -> Option<Self> {
        if workspace.active_file() != Some(origin) {
            return None;
        }
        let doc = workspace.document(origin)?;
        let current = doc.hocon_usage_lenses()?;
        if !Arc::ptr_eq(current, snapshot) {
            return None;
        }
        let site = current.site(declaration, usage)?;
        let entry = current.declarations.get(declaration)?;
        let sites = &entry.usages;
        let hint_count = (current.complete
            && entry.complete
            && sites
                .iter()
                .all(|other| other.path == site.path && other.line == site.line))
        .then_some(sites.len());
        Self::target(
            workspace,
            origin,
            OriginReference::Usage {
                stamp: current.stamp,
                declaration,
                usage,
            },
            site.path.to_path_buf(),
            site.range.clone(),
            site.version,
            hint_count,
        )
    }

    fn target(
        workspace: &Workspace,
        origin: FileId,
        source: OriginReference,
        path: PathBuf,
        target: Range<usize>,
        version: HoconDependencyVersion,
        hint_count: Option<usize>,
    ) -> Option<Self> {
        let root = workspace.file(origin)?.source.as_ref()?.root_id();
        Some(Self {
            origin,
            epoch: workspace.epoch(),
            generation: workspace.edit_generation(origin),
            revision: workspace.editor_buffer_view(origin)?.revision,
            binding: workspace.root_binding(root)?.clone(),
            source,
            path,
            target,
            version,
            verified: false,
            hint_count,
        })
    }

    fn destination(&self) -> ProjectFileId {
        ProjectFileId::new(self.binding.id(), self.path.clone())
    }

    /// Вызывается исключительно на worker обычного открытия файла.
    pub(crate) fn verify_loaded(&mut self, normalized_text: &str) {
        self.verified = matches!(self.version, HoconDependencyVersion::Disk(expected)
            if <[u8; 32]>::from(Sha256::digest(normalized_text.as_bytes())) == expected)
            && normalized_text.get(self.target.clone()).is_some();
    }

    pub(super) fn verified(&self) -> bool {
        self.verified
    }

    pub(super) fn origin(&self) -> FileId {
        self.origin
    }

    pub(super) fn declaration(&self) -> Range<usize> {
        self.target.clone()
    }
}

impl Presentation {
    /// Та же проверка владельца жеста и ревизии для локального и внешнего
    /// объявления. Только результат для другого файла требует операции IO.
    pub fn apply_editor_batch_with_navigation(
        &mut self,
        input: EditorBatch,
        now: Instant,
    ) -> (EditorFeedback, Effect) {
        let origin = input.id;
        let mut feedback = self.apply_editor_batch(input, now);
        let navigation = feedback
            .external_reference
            .take()
            .map_or(Effect::None, |source| {
                self.open_hocon_reference(origin, source)
            });
        (feedback, navigation)
    }

    fn open_hocon_reference(&mut self, origin: FileId, source: Range<usize>) -> Effect {
        let Some(pin) = ReferenceRead::capture(&self.workspace, origin, source) else {
            return Effect::None;
        };
        self.open_reference_target(pin)
    }

    pub fn open_hocon_usage(
        &mut self,
        origin: FileId,
        snapshot: &Arc<HoconUsageLenses>,
        declaration: usize,
        usage: usize,
    ) -> Effect {
        self.hocon_usage_hint = None;
        if self.project_busy()
            || self.project_is_modal()
            || self.show_menu
            || self.search.is_some()
            || self.switcher.is_some()
            || self.virtual_editor_active()
        {
            return Effect::None;
        }
        self.sync_hocon_graph();
        let Some(pin) = ReferenceRead::usage(&self.workspace, origin, snapshot, declaration, usage)
        else {
            return Effect::None;
        };
        self.open_reference_target(pin)
    }

    pub(super) fn open_hocon_usage_by_stamp(
        &mut self,
        origin: FileId,
        stamp: u64,
        declaration: usize,
        usage: usize,
    ) -> Effect {
        let Some(snapshot) = self
            .workspace
            .document(origin)
            .and_then(|doc| doc.hocon_usage_lenses().cloned())
            .filter(|snapshot| snapshot.stamp == stamp)
        else {
            return Effect::None;
        };
        self.open_hocon_usage(origin, &snapshot, declaration, usage)
    }

    pub fn take_successful_hocon_usage_hint(&mut self) -> Option<(FileId, usize, usize)> {
        self.hocon_usage_hint.take()
    }

    fn open_reference_target(&mut self, pin: ReferenceRead) -> Effect {
        let origin = pin.origin;
        let destination = pin.destination();
        if matches!(pin.source, OriginReference::Include(_))
            && let Some(id) = self.workspace.open_files().iter().copied().find(|&id| {
                self.workspace.has_preview(id)
                    && self
                        .workspace
                        .file(id)
                        .and_then(|meta| meta.source.as_ref())
                        == Some(&destination)
            })
        {
            // У include нет координаты назначения. Обычная активация той же
            // открытой вкладки сохраняет её буфер и историю даже после автосохранения.
            let effect = self.open_file(id);
            if matches!(effect, Effect::Changed) {
                self.session_changed();
            }
            return effect;
        }
        match pin.version {
            HoconDependencyVersion::Open {
                id,
                generation,
                revision,
            } => {
                if !self.workspace.open_files().contains(&id)
                    || self
                        .workspace
                        .file(id)
                        .and_then(|meta| meta.source.as_ref())
                        != Some(&destination)
                    || self.workspace.edit_generation(id) != generation
                    || self
                        .workspace
                        .editor_buffer_view(id)
                        .is_none_or(|view| view.revision != revision)
                    || self
                        .workspace
                        .document(id)
                        .is_none_or(|doc| doc.text.get(pin.target.clone()).is_none())
                {
                    self.invalidate_hocon_reference(origin);
                    return Effect::None;
                }
                self.open_file(id);
                self.jump_to_verified_reference(id, &pin);
                self.session_changed();
                Effect::Changed
            }
            HoconDependencyVersion::Disk(_) => {
                let Some(id) = self.workspace.project_file_for_open(&destination) else {
                    return Effect::None;
                };
                if !self.workspace.can_refresh_from_disk(id)
                    || self.workspace.tab_has_pending_data(id)
                {
                    self.invalidate_hocon_reference(origin);
                    return Effect::None;
                }
                let mut effect = self.request_file(id);
                if let Effect::Project(ProjectOperation::ReadFile { reference, .. }) = &mut effect {
                    *reference = Some(Box::new(pin));
                }
                effect
            }
        }
    }

    pub(super) fn reference_read_is_current(&self, id: FileId, pin: &ReferenceRead) -> bool {
        let workspace = &self.workspace;
        // Не принимаем чужой путь даже при повторном открытии той же сборки.
        if self.virtual_editor_active()
            || workspace.epoch() != pin.epoch
            || workspace.active_file() != Some(pin.origin)
            || workspace.root_binding(pin.binding.id()) != Some(&pin.binding)
            || workspace.edit_generation(pin.origin) != pin.generation
            || workspace
                .editor_buffer_view(pin.origin)
                .is_none_or(|view| view.revision != pin.revision)
            || workspace.file(id).and_then(|meta| meta.source.as_ref()) != Some(&pin.destination())
            || !workspace.can_refresh_from_disk(id)
            || workspace.tab_has_pending_data(id)
        {
            return false;
        }
        let Some(document) = workspace.document(pin.origin) else {
            return false;
        };
        if !document.diagnostics_current() {
            return false;
        }
        match &pin.source {
            OriginReference::Language(source) => {
                document.language_link(source).is_some_and(|link| {
                    link.path.as_ref() == pin.path
                        && link.target == pin.target
                        && link.version == pin.version
                })
            }
            OriginReference::Declaration(source) => {
                document
                    .analysis()
                    .and_then(|a| a.reference_declaration(source))
                    .is_some_and(|(path, target)| {
                        path == Some(pin.path.as_path()) && target == pin.target
                    })
                    && document.hocon_dependency_version(&pin.path) == Some(pin.version)
            }
            OriginReference::Include(source) => {
                document
                    .analysis()
                    .and_then(|a| a.include_reference(source))
                    == Some(pin.path.as_path())
                    && document.hocon_dependency_version(&pin.path) == Some(pin.version)
            }
            OriginReference::Usage {
                stamp,
                declaration,
                usage,
            } => document
                .hocon_usage_lenses()
                .filter(|snapshot| snapshot.stamp == *stamp)
                .and_then(|snapshot| snapshot.site(*declaration, *usage))
                .is_some_and(|site| {
                    site.path.as_ref() == pin.path
                        && site.range == pin.target
                        && site.version == pin.version
                }),
        }
    }

    pub(super) fn jump_to_verified_reference(&mut self, id: FileId, pin: &ReferenceRead) {
        // В include цель — вкладка, не координата: сохранённую каретку не двигаем.
        if matches!(pin.source, OriginReference::Include(_)) {
            return;
        }
        let target = pin.declaration();
        if self.jump_to_reference(id, target.clone())
            && let Some(count) = pin.hint_count
        {
            self.hocon_usage_hint = Some((id, target.start, count));
        }
    }

    fn jump_to_reference(&mut self, id: FileId, target: Range<usize>) -> bool {
        if self.workspace.active_file() == Some(id)
            && let Some(document) = self.workspace.document(id)
            && document.text.get(target.clone()).is_some()
        {
            let (line, column) = document.line_column(target.start);
            self.set_focus(FocusTarget::Editor);
            // Штатный переход снимает выделение, раскрывает fold и показывает каретку.
            self.jump_to_caret(id, line, column);
            return true;
        }
        false
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;
    use crate::{project_io::fixtures::EditingFixture, workspace::LoadedDocument};

    #[test]
    fn provider_ctrl_click_rechecks_unopened_file_and_keeps_unsaved_destination() {
        use crate::presentation::{Action, EditorInput};
        use crate::project_io::fixtures::{action, complete};
        use crate::workspace::{HoconUsageLenses, LanguageLink, SyntaxAnalysis};
        use msstudio_extensions::language as wire;
        let mut f = EditingFixture::for_file("invoke.sk", "on load:\n  BuildOne()\n");
        let target_path = "definitions.sk";
        let target = "function BuildOne():\n  stop\n";
        std::fs::write(f.root.join(target_path), target).unwrap();
        let range = |source: &str| {
            let at = source.find("BuildOne").unwrap();
            at..at + 8
        };
        let publish = |f: &mut EditingFixture, version, destination| {
            let mut view = f.state.workspace.document(f.file).unwrap();
            let source = range(&view.text);
            let validated = wire::Analysis {
                coverage: wire::Coverage::Complete,
                highlights: vec![],
                diagnostics: vec![],
                folds: vec![],
                hovers: vec![],
            };
            let analysis = crate::domain::provider::Analysis::from_response(&view.text, validated);
            view.set_syntax_analysis(SyntaxAnalysis::Provider("Synthetic", analysis));
            view.set_language_navigation(
                vec![LanguageLink {
                    source,
                    path: Arc::from(std::path::Path::new(target_path)),
                    target: destination,
                    version,
                }],
                HoconUsageLenses {
                    stamp: 1,
                    path: Arc::from(std::path::Path::new("invoke.sk")),
                    declarations: vec![],
                    complete: true,
                    declarations_complete: true,
                },
            );
            assert!(f.state.workspace.publish_language_preview(f.file, view));
        };
        let click = |f: &mut EditingFixture| {
            let mut input = f.state.editor_input_target().unwrap().0;
            let source = f.state.workspace.document(f.file).unwrap();
            assert!(source.has_reference_link(&range(&source.text)));
            input.commands = vec![EditorInput::NavigateReference {
                range: range(&source.text),
            }];
            f.state
                .apply_editor_batch_with_navigation(input, Instant::now())
                .1
        };
        let disk = HoconDependencyVersion::Disk(Sha256::digest(target).into());
        publish(&mut f, disk, range(target));
        let effect = click(&mut f);
        assert!(matches!(effect, Effect::Project(_)));
        std::fs::write(f.root.join(target_path), "# replaced\n").unwrap();
        complete(&mut f.state, &f.repo, effect);
        assert_eq!(f.state.workspace.active_file(), Some(f.file));
        assert!(
            f.state
                .workspace
                .document(f.file)
                .unwrap()
                .interactive_links()
                .is_empty()
        );

        std::fs::write(f.root.join(target_path), target).unwrap();
        publish(&mut f, disk, range(target));
        let effect = click(&mut f);
        complete(&mut f.state, &f.repo, effect);
        let id = f.state.workspace.active_file().unwrap();
        assert_ne!(id, f.file);
        assert_eq!(
            f.state
                .workspace
                .editor_buffer_view(id)
                .unwrap()
                .primary
                .head,
            range(target).start
        );

        let dirty = format!("# unsaved\n{target}");
        assert!(f.state.update_text(id, dirty.clone(), Instant::now()));
        let version = HoconDependencyVersion::Open {
            id,
            generation: f.state.workspace.edit_generation(id),
            revision: f.state.workspace.editor_buffer_view(id).unwrap().revision,
        };
        let origin = f.file;
        action(&mut f.state, &f.repo, Action::OpenFile(origin));
        publish(&mut f, version, range(&dirty));
        let effect = click(&mut f);
        assert!(matches!(effect, Effect::Changed));
        assert_eq!(f.state.workspace.active_file(), Some(id));
        assert_eq!(
            f.state
                .workspace
                .editor_buffer_view(id)
                .unwrap()
                .primary
                .head,
            range(&dirty).start
        );
        assert_eq!(
            std::fs::read_to_string(f.root.join(target_path)).unwrap(),
            target
        );
    }

    #[test]
    fn disk_verification_uses_the_displayed_snapshot_not_just_line_or_key() {
        let f = EditingFixture::for_file("source.conf", "local = 1\n");
        let workspace = &f.state.workspace;
        let root = workspace.active_root().unwrap();
        let displayed = "# π\nanswer = 42\n";
        let target = displayed.find("answer").unwrap();
        let mut read = ReferenceRead {
            origin: f.file,
            epoch: workspace.epoch(),
            generation: workspace.edit_generation(f.file),
            revision: workspace.editor_buffer_view(f.file).unwrap().revision,
            binding: workspace.root_binding(root).unwrap().clone(),
            source: OriginReference::Declaration(0..5),
            path: "other.conf".into(),
            target: target..target + 6,
            version: HoconDependencyVersion::Disk(Sha256::digest(displayed).into()),
            verified: false,
            hint_count: None,
        };
        let raw = "\u{feff}# π\r\nanswer = 42\r\n";
        let loaded = LoadedDocument::new(raw.into(), Ok(None), &read.path);
        read.verify_loaded(&loaded.preview.text);
        assert!(read.verified());
        read.verify_loaded("# π\nanswer = 43\n");
        assert!(
            !read.verified(),
            "same key and offsets are not a version check"
        );
        read.target = 3..4; // Середина многобайтного символа.
        read.verify_loaded(&loaded.preview.text);
        assert!(!read.verified());
    }
}
