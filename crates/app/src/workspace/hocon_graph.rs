//! Проекция межфайловых ссылок принадлежит конкретному точному снимку редактора.
//! Исходная геометрия, текст, undo и выделение при смене зависимостей не меняются.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

use super::*;

pub(crate) type HoconVersions = BTreeMap<PathBuf, HoconDependencyVersion>;

#[derive(Clone)]
pub(crate) struct HoconDocumentPin(Weak<SyntaxSnapshot>);

impl PartialEq for HoconDocumentPin {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

pub(super) struct Projection {
    previous: PreviewMetadata,
    versions: HoconVersions,
}

impl Projection {
    pub(super) fn bytes(&self) -> usize {
        self.previous.bytes()
            + self
                .versions
                .iter()
                .map(|(path, _)| {
                    path.as_os_str().len()
                        + std::mem::size_of::<(PathBuf, HoconDependencyVersion)>()
                        + 32
                })
                .sum::<usize>()
    }
}

impl PreviewMetadata {
    fn exact_hocon(&self) -> Option<&Arc<SyntaxSnapshot>> {
        let AnalysisSnapshot::Authoritative(snapshot) = self.analysis.as_ref()? else {
            return None;
        };
        matches!(snapshot.analysis, SyntaxAnalysis::Hocon(_)).then_some(snapshot)
    }
}

impl PreviewText {
    pub(crate) fn hocon_dependency_version(&self, path: &Path) -> Option<HoconDependencyVersion> {
        self.metadata
            .exact_hocon()?
            .hocon_graph
            .as_ref()?
            .versions
            .get(path)
            .copied()
    }

    pub(crate) fn with_hocon_graph(
        mut self,
        analysis: crate::domain::hocon::HoconAnalysis,
        versions: HoconVersions,
    ) -> Self {
        let previous = self.metadata.clone();
        self.set_syntax_analysis(SyntaxAnalysis::Hocon(analysis));
        if let Some(AnalysisSnapshot::Authoritative(snapshot)) = &mut self.metadata.analysis {
            Arc::get_mut(snapshot)
                .expect("new syntax snapshot")
                .hocon_graph = Some(Box::new(Projection { previous, versions }));
        }
        self
    }
}

impl Workspace {
    pub(crate) fn hocon_pin(&self, id: FileId) -> Option<HoconDocumentPin> {
        let metadata = self.editor_metadata(id)?;
        let snapshot = metadata.exact_hocon()?;
        let root = match &snapshot.hocon_graph {
            Some(projection) => projection.previous.exact_hocon()?,
            None => snapshot,
        };
        let SyntaxAnalysis::Hocon(analysis) = &root.analysis else {
            return None;
        };
        analysis
            .needs_graph()
            .then(|| HoconDocumentPin(Arc::downgrade(root)))
    }

    pub(crate) fn hocon_depends_on(&self, id: FileId, path: &Path) -> bool {
        let Some(snapshot) = self
            .editor_metadata(id)
            .and_then(PreviewMetadata::exact_hocon)
        else {
            return false;
        };
        // Неизвестный состав графа: во время первичного чтения не пропустить изменение.
        if snapshot.hocon_graph.is_none() {
            return true;
        }
        let SyntaxAnalysis::Hocon(analysis) = &snapshot.analysis else {
            return false;
        };
        analysis
            .dependencies()
            .iter()
            .any(|entry| entry == path || entry.starts_with(path))
    }

    pub(crate) fn remove_hocon_graph(&mut self, id: FileId) {
        let previous = self
            .editor_metadata(id)
            .and_then(PreviewMetadata::exact_hocon)
            .and_then(|snapshot| snapshot.hocon_graph.as_ref())
            .map(|graph| graph.previous.clone());
        if let Some(previous) = previous {
            self.replace_hocon_metadata(id, previous);
        }
    }

    pub(crate) fn publish_hocon_graph(
        &mut self,
        id: FileId,
        expected: &HoconDocumentPin,
        preview: PreviewText,
    ) -> bool {
        if self.hocon_pin(id).as_ref() != Some(expected) {
            return false;
        }
        let Some(old) = self.editor_metadata(id) else {
            return false;
        };
        let bytes = self
            .preview_storage_bytes(id)
            .unwrap_or_default()
            .saturating_sub(old.bytes())
            .saturating_add(preview.metadata.bytes());
        if !self.reserve_preview(id, bytes) {
            return false;
        }
        self.replace_hocon_metadata(id, preview.metadata);
        true
    }
}
