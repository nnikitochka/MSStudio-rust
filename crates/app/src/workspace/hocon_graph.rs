//! Проекция межфайловых ссылок принадлежит конкретному точному снимку редактора.
//! Исходная геометрия, текст, undo и выделение при смене зависимостей не меняются.
use std::{
    collections::BTreeMap,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

use super::*;
use crate::domain::editor_engine::{EditorBuffer, Revision};

pub(crate) type HoconVersions = BTreeMap<PathBuf, HoconDependencyVersion>;
pub(crate) type HoconOverlays = BTreeMap<PathBuf, (HoconDependencyVersion, TextSource)>;

/// Подтверждённые в одном фоновом проходе обратные ссылки. Диапазоны
/// задаются в координатах нормализованных снимков документов.
#[derive(Debug)]
pub struct HoconUsageLenses {
    pub stamp: u64,
    pub path: Arc<Path>,
    pub declarations: Vec<HoconUsageDeclaration>,
    pub complete: bool,
    pub declarations_complete: bool,
}

#[derive(Debug)]
pub struct HoconUsageDeclaration {
    pub complete: bool,
    pub range: std::ops::Range<usize>,
    pub line: usize,
    pub usages: Vec<HoconUsageSite>,
}

/// Временная подпись владеет только диапазоном ключа и числом.
#[derive(Clone, Debug)]
pub struct HoconUsageLabel {
    pub range: Range<usize>,
    pub line: usize,
    pub count: usize,
    pub complete: bool,
}

impl HoconUsageLabel {
    pub fn from_declaration(declaration: &HoconUsageDeclaration, complete: bool) -> Option<Self> {
        (!declaration.usages.is_empty()).then(|| Self {
            range: declaration.range.clone(),
            line: declaration.line,
            count: declaration.usages.len(),
            complete: complete && declaration.complete,
        })
    }

    fn rebase(&mut self, buffer: &EditorBuffer, from: Revision) -> bool {
        let Some(mapped) = buffer.rebase_unchanged_range(from, self.range.clone()) else {
            return false;
        };
        let snapshot = buffer.view();
        let start = mapped.range.start;
        let end = mapped.range.end;
        // Прилегающая вставка не должна продлить имя ключа. Диапазон
        // неизменённых байтов сам по себе не доказывает эту границу.
        if mapped.touches_left
            && start > 0
            && !matches!(
                snapshot.text().as_bytes()[start - 1],
                b' ' | b'\t' | b'\n' | b'{' | b','
            )
        {
            return false;
        }
        if mapped.touches_right
            && !matches!(
                snapshot.text()[end..]
                    .trim_start_matches([' ', '\t'])
                    .as_bytes()
                    .first(),
                None | Some(b'=' | b':' | b'{' | b'\n')
            )
        {
            return false;
        }
        self.range = mapped.range;
        self.line = snapshot.line_at(start).expect("сохранённый ключ в буфере");
        true
    }
}

#[derive(Debug)]
pub struct HoconUsageSite {
    pub path: Arc<Path>,
    pub range: std::ops::Range<usize>,
    pub line: usize,
    pub column: usize,
    pub preview: Arc<str>,
    pub preview_match: std::ops::Range<usize>,
    pub(crate) version: HoconDependencyVersion,
}

#[cfg(any(test, feature = "test-support"))]
impl HoconUsageSite {
    /// Изолированная строка для теста отрисовки, без ссылки на реальный файл.
    pub fn fixture(
        path: &Path,
        line: usize,
        column: usize,
        preview: &str,
        preview_match: std::ops::Range<usize>,
    ) -> Self {
        Self {
            path: Arc::from(path),
            range: preview_match.clone(),
            line,
            column,
            preview: Arc::from(preview),
            preview_match,
            version: HoconDependencyVersion::Disk([0; 32]),
        }
    }
}

impl HoconUsageLenses {
    pub(super) fn bytes(&self) -> usize {
        size_of::<Self>()
            + self.path.as_os_str().len()
            + self.declarations.capacity() * size_of::<HoconUsageDeclaration>()
            + self
                .declarations
                .iter()
                .map(|declaration| {
                    declaration.usages.capacity() * size_of::<HoconUsageSite>()
                        + declaration
                            .usages
                            .iter()
                            .map(|site| site.path.as_os_str().len() + site.preview.len() + 32)
                            .sum::<usize>()
                })
                .sum::<usize>()
    }

    pub(crate) fn site(&self, declaration: usize, usage: usize) -> Option<&HoconUsageSite> {
        self.declarations.get(declaration)?.usages.get(usage)
    }
}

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
    complete: bool,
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

fn range_order(range: &Range<usize>) -> (usize, usize) {
    (range.start, range.end)
}

impl PreviewMetadata {
    fn take_visual_usage_labels(&mut self) -> Option<Arc<Vec<HoconUsageLabel>>> {
        let pending = self.pending_hocon_usage_labels.take();
        let Some(snapshot) = self.hocon_usage_lenses.take() else {
            return pending;
        };
        let mut labels: Vec<_> = snapshot
            .declarations
            .iter()
            .filter(|declaration| {
                pending.as_ref().is_none_or(|pending| {
                    pending
                        .binary_search_by_key(&range_order(&declaration.range), |label| {
                            range_order(&label.range)
                        })
                        .is_err()
                })
            })
            .filter_map(|declaration| {
                HoconUsageLabel::from_declaration(declaration, snapshot.complete)
            })
            .collect();
        if labels.is_empty() {
            return pending;
        }
        if let Some(pending) = pending {
            labels.extend(pending.iter().cloned());
            labels.sort_unstable_by_key(|label| range_order(&label.range));
        }
        Some(Arc::new(labels))
    }

    fn keep_unconfirmed_usage_labels(&mut self, snapshot: &HoconUsageLenses) {
        let Some(labels) = &mut self.pending_hocon_usage_labels else {
            return;
        };
        let keep = |label: &HoconUsageLabel| {
            let ordinal = snapshot
                .declarations
                .binary_search_by_key(&range_order(&label.range), |d| range_order(&d.range));
            match ordinal {
                Ok(i) => {
                    let current = &snapshot.declarations[i];
                    // Неполный поиск с меньшим числом ничего не доказывает.
                    // Новый нижний предел выше старого числа уже доказан.
                    !(snapshot.complete && current.complete) && current.usages.len() <= label.count
                }
                Err(_) => !snapshot.declarations_complete,
            }
        };
        if labels.iter().any(|label| !keep(label)) {
            Arc::make_mut(labels).retain(keep);
            if labels.is_empty() {
                self.pending_hocon_usage_labels = None;
            }
        }
    }

    pub(super) fn project_hocon_usage_labels(&mut self, buffer: &EditorBuffer, from: Revision) {
        let (Some(mut labels), Some(change)) =
            (self.take_visual_usage_labels(), buffer.change_from(from))
        else {
            self.pending_hocon_usage_labels = None;
            return;
        };
        // Правка ниже последней подписи не пересобирает ни массив, ни
        // вертикальную проекцию, если число строк не изменилось.
        if labels
            .last()
            .is_some_and(|label| label.range.end >= change.old.start)
        {
            Arc::make_mut(&mut labels).retain_mut(|label| label.rebase(buffer, from));
        }
        self.pending_hocon_usage_labels = (!labels.is_empty()).then_some(labels);
    }

    fn exact_hocon(&self) -> Option<&Arc<SyntaxSnapshot>> {
        let AnalysisSnapshot::Authoritative(snapshot) = self.analysis.as_ref()? else {
            return None;
        };
        matches!(snapshot.analysis, SyntaxAnalysis::Hocon(_)).then_some(snapshot)
    }
}

impl PreviewText {
    pub fn hocon_usage_lenses(&self) -> Option<&Arc<HoconUsageLenses>> {
        self.metadata.exact_hocon()?;
        self.metadata.hocon_usage_lenses.as_ref()
    }

    pub fn pending_hocon_usage_labels(&self) -> Option<&Arc<Vec<HoconUsageLabel>>> {
        self.metadata.pending_hocon_usage_labels.as_ref()
    }

    pub(super) fn may_preserve_hocon_usage_labels(&self) -> bool {
        self.syntax_format() == Some(SyntaxFormat::Hocon)
            && (self.has_hocon_declarations()
                || self.analysis().is_none_or(|analysis| {
                    analysis.diagnostics().any(|d| {
                        matches!(
                            d.kind,
                            SyntaxDiagnosticKind::Syntax
                                | SyntaxDiagnosticKind::InvalidEscape
                                | SyntaxDiagnosticKind::InvalidUnicodeEscape
                                | SyntaxDiagnosticKind::ResourceLimit
                                | SyntaxDiagnosticKind::Unavailable
                                | SyntaxDiagnosticKind::Uncertain
                        )
                    })
                }))
    }

    pub(crate) fn has_hocon_declarations(&self) -> bool {
        matches!(self.analysis(), Some(SyntaxAnalysis::Hocon(hocon)) if hocon.has_declarations())
    }

    pub(crate) fn needs_hocon_forward_graph(&self) -> bool {
        self.metadata.exact_hocon().is_some_and(|snapshot| {
            snapshot.hocon_graph.is_none()
                && matches!(&snapshot.analysis, SyntaxAnalysis::Hocon(hocon) if hocon.needs_graph())
        })
    }

    pub(crate) fn hocon_forward_incomplete(&self) -> bool {
        self.metadata
            .exact_hocon()
            .and_then(|snapshot| snapshot.hocon_graph.as_ref())
            .is_some_and(|graph| !graph.complete)
    }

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
        analysis: Option<crate::domain::hocon::HoconAnalysis>,
        versions: HoconVersions,
    ) -> Self {
        if let Some(analysis) = analysis {
            use crate::domain::hocon::HoconDiagnosticKind;
            let complete = !analysis.diagnostics.iter().any(|d| {
                matches!(
                    d.kind,
                    HoconDiagnosticKind::ResourceLimit | HoconDiagnosticKind::Unavailable
                )
            });
            let mut previous = self.metadata.clone();
            // При откате графа возвращаются синтаксические метаданные.
            // Подписи храним в одном месте, а не в основании проекции.
            previous.hocon_usage_lenses = None;
            previous.pending_hocon_usage_labels = None;
            self.set_syntax_analysis(SyntaxAnalysis::Hocon(analysis));
            if let Some(AnalysisSnapshot::Authoritative(snapshot)) = &mut self.metadata.analysis {
                Arc::get_mut(snapshot)
                    .expect("new syntax snapshot")
                    .hocon_graph = Some(Box::new(Projection {
                    previous,
                    versions,
                    complete,
                }));
            }
        }
        self
    }

    pub(crate) fn with_hocon_usages(mut self, usages: Option<HoconUsageLenses>) -> Self {
        // Файл без импортов сохраняет уже построенный штатный синтаксический
        // снимок; не копируем AST только ради счётчиков использований.
        if let Some(usages) = usages {
            self.metadata.keep_unconfirmed_usage_labels(&usages);
            self.metadata.hocon_usage_lenses = Some(Arc::new(usages));
        }
        self
    }
}

impl Workspace {
    /// None означает ожидающий анализ HOCON: существующую подписку не снимаем
    /// на каждый символ, но новую до подтверждения локальных зависимостей не заводим.
    pub(crate) fn hocon_include_watch(&self, id: FileId) -> Option<bool> {
        let Some(metadata) = self.editor_metadata(id) else {
            return Some(false);
        };
        if metadata.syntax_format != Some(SyntaxFormat::Hocon) {
            return Some(false);
        }
        let snapshot = metadata.exact_hocon()?;
        let SyntaxAnalysis::Hocon(analysis) = &snapshot.analysis else {
            return Some(false);
        };
        Some(analysis.needs_graph())
    }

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
        (analysis.needs_graph() || analysis.has_declarations())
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
        if snapshot
            .hocon_graph
            .as_ref()
            .is_none_or(|graph| !graph.complete)
        {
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

    pub(super) fn release_pending_hocon_usage_labels(&mut self, id: FileId) {
        if let Some(metadata) = self.editor_metadata(id)
            && metadata.pending_hocon_usage_labels.is_some()
        {
            let mut metadata = metadata.clone();
            metadata.pending_hocon_usage_labels = None;
            self.replace_hocon_metadata(id, metadata);
        }
    }

    pub(crate) fn remove_hocon_graph(&mut self, id: FileId, keep_labels: bool) {
        let previous = self
            .editor_metadata(id)
            .and_then(PreviewMetadata::exact_hocon)
            .and_then(|snapshot| snapshot.hocon_graph.as_ref())
            .map(|graph| graph.previous.clone());
        self.invalidate_hocon_usages(id, previous, keep_labels);
    }

    pub(crate) fn remove_hocon_usages(&mut self, id: FileId) {
        self.invalidate_hocon_usages(id, None, true);
    }

    fn invalidate_hocon_usages(
        &mut self,
        id: FileId,
        previous: Option<PreviewMetadata>,
        keep_labels: bool,
    ) {
        let Some(metadata) = self.editor_metadata(id) else {
            return;
        };
        if previous.is_some()
            || metadata.hocon_usage_lenses.is_some()
            || (!keep_labels && metadata.pending_hocon_usage_labels.is_some())
        {
            let mut current = metadata.clone();
            let labels = keep_labels
                .then(|| current.take_visual_usage_labels())
                .flatten();
            let mut metadata = previous.unwrap_or(current);
            metadata.hocon_usage_lenses = None;
            metadata.pending_hocon_usage_labels = labels;
            self.replace_hocon_metadata(id, metadata);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::editor_engine::{Command, Replacement, Selection, TextLimit};

    #[test]
    fn hocon_usage_projection_preserves_a_key_between_exact_delta_ranges() {
        let source = "# a\nlabel = 1\nref = ${label}\n# b\n";
        let start = source.find("label").unwrap();
        let other = source.rfind('b').unwrap();
        let path = Path::new("source.conf");
        let mut metadata = PreviewMetadata {
            hocon_usage_lenses: Some(Arc::new(HoconUsageLenses {
                stamp: 1,
                path: Arc::from(path),
                complete: true,
                declarations_complete: true,
                declarations: vec![HoconUsageDeclaration {
                    complete: true,
                    range: start..start + 5,
                    line: 1,
                    usages: vec![HoconUsageSite::fixture(path, 2, 0, "ref = ${label}", 8..13)],
                }],
            })),
            ..Default::default()
        };
        let mut buffer = EditorBuffer::new(source.into(), TextLimit::default()).unwrap();
        let old = buffer.revision();
        buffer
            .apply(
                old,
                &[
                    Replacement {
                        range: 2..3,
                        text: "long",
                    },
                    Replacement {
                        range: other..other + 1,
                        text: "x",
                    },
                ],
                &[Selection::caret(0)],
                0,
            )
            .unwrap();

        let check = |metadata: &PreviewMetadata, start| {
            assert!(metadata.hocon_usage_lenses.is_none());
            let items = metadata.pending_hocon_usage_labels.as_ref().unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].range, start..start + 5);
            assert_eq!((items[0].line, items[0].count), (1, 1));
        };
        metadata.project_hocon_usage_labels(&buffer, old);
        check(&metadata, start + 3);

        let edited = buffer.revision();
        buffer.dispatch(edited, Command::Undo).unwrap();
        metadata.project_hocon_usage_labels(&buffer, edited);
        check(&metadata, start);

        let undone = buffer.revision();
        buffer.dispatch(undone, Command::Redo).unwrap();
        metadata.project_hocon_usage_labels(&buffer, undone);
        check(&metadata, start + 3);
    }
}
