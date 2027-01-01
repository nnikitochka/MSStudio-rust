use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use crate::domain::{
    editor_engine::DocumentSnapshot,
    projects::{ProjectFileId, ProjectId, ServerRootId},
};

mod analysis;
mod cache;
pub mod color_preview_value;
#[cfg(any(test, feature = "test-support"))]
mod demo;
mod edit;
pub mod editor_commands;
pub use edit::buffer::{
    BufferView, EditorBatch, EditorFeedback, EditorInput, EditorMove, FoldView,
};
pub mod guides;
mod hocon_graph;
mod hocon_inventory;
pub(crate) mod language_inventory;
pub(crate) use hocon_graph::{HoconDocumentPin, HoconOverlays, HoconVersions};
pub use hocon_graph::{HoconUsageDeclaration, HoconUsageLabel, HoconUsageLenses, HoconUsageSite};
pub(crate) use hocon_inventory::IndexRequest;
mod image;
mod large_text;
mod nbt;
pub(crate) use large_text::LargeTab;
pub(crate) use nbt::{NbtJob, NbtJobId, NbtOutcome, NbtState, nbt_snbt_notice};
pub mod navigation;
pub mod numeric_preview_value;
mod project;
mod publication;
mod selection;
pub use selection::word_char;
mod session;
mod todos;
pub use todos::TodoHighlight;
mod tree_selection;
pub use analysis::{
    SyntaxAnalysis, SyntaxDiagnostic, SyntaxDiagnosticKind, SyntaxErrorPosition, SyntaxFormat,
};
pub(crate) use cache::{DeferredError, DeferredState};
pub use edit::{
    EditStatus, LoadedDocument, MAX_EDIT_BYTES, SaveJob, SavePhase, SaveResult, TextEncoding,
    recovery_full_limit,
};
pub use image::{ImageState, LoadedFile, RestoredFile};
pub use session::{
    ROOT_SCROLL_METADATA_COST, TreePanel, TreeScrollRestore, session_path_cost, tree_group_cost,
    tree_selection_cost,
};
use tree_selection::SelectionSet;
pub use tree_selection::TreeSelectionMode;

/// Какая версия включённого документа участвовала в разрешении ссылки.
/// Для открытого буфера достаточно дешёвого токена; диск сверяет IO-worker.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum HoconDependencyVersion {
    Disk([u8; 32]),
    Open {
        id: FileId,
        generation: u64,
        revision: crate::domain::editor_engine::Revision,
    },
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum FolderId {
    Live(u32),
    #[cfg(any(test, feature = "test-support"))]
    Project,
    #[cfg(any(test, feature = "test-support"))]
    Source,
    #[cfg(any(test, feature = "test-support"))]
    Main,
    #[cfg(any(test, feature = "test-support"))]
    Kotlin,
    #[cfg(any(test, feature = "test-support"))]
    Package,
    #[cfg(any(test, feature = "test-support"))]
    Resources,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum FileId {
    Live(u32),
    #[cfg(any(test, feature = "test-support"))]
    Plugin,
    #[cfg(any(test, feature = "test-support"))]
    Commands,
    #[cfg(any(test, feature = "test-support"))]
    PluginDescriptor,
    #[cfg(any(test, feature = "test-support"))]
    ServerProperties,
    #[cfg(any(test, feature = "test-support"))]
    BuildScript,
    #[cfg(any(test, feature = "test-support"))]
    Readme,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FolderKind {
    #[cfg(any(test, feature = "test-support"))]
    Module,
    Directory,
    #[cfg(any(test, feature = "test-support"))]
    SourceSet,
    #[cfg(any(test, feature = "test-support"))]
    SourceRoot,
    #[cfg(any(test, feature = "test-support"))]
    Package,
    #[cfg(any(test, feature = "test-support"))]
    ResourcesRoot,
}

impl FolderKind {
    pub fn emphasized(self) -> bool {
        match self {
            #[cfg(any(test, feature = "test-support"))]
            Self::Module => true,
            #[cfg(any(test, feature = "test-support"))]
            Self::SourceSet => true,
            _ => false,
        }
    }

    pub fn is_source_root(self) -> bool {
        match self {
            #[cfg(any(test, feature = "test-support"))]
            Self::SourceRoot => true,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum FileKind {
    #[cfg(any(test, feature = "test-support"))]
    KotlinClass,
    Yaml,
    Properties,
    #[cfg(any(test, feature = "test-support"))]
    BuildScript,
    Markdown,
    Configuration,
    Text,
    Image,
    Nbt,
    Other,
}

pub enum Node {
    Folder {
        id: FolderId,
        name: Arc<str>,
        kind: FolderKind,
        children: Vec<Node>,
    },
    File(FileId),
}

#[derive(Clone)]
pub struct FileMetadata {
    pub name: Arc<str>,
    pub directory: Arc<[Arc<str>]>,
    pub kind: FileKind,
    pub language: &'static str,
    pub source: Option<ProjectFileId>,
}

pub(crate) struct LanguageLink {
    pub source: std::ops::Range<usize>,
    pub path: Arc<std::path::Path>,
    pub target: std::ops::Range<usize>,
    pub version: HoconDependencyVersion,
}

struct SyntaxSnapshot {
    analysis: SyntaxAnalysis,
    links: Box<[std::ops::Range<usize>]>,
    todos: Box<[TodoHighlight]>,
    interactive_links: Option<Box<[std::ops::Range<usize>]>>,
    hocon_graph: Option<Box<hocon_graph::Projection>>,
    language_links: Option<Box<[LanguageLink]>>,
}

impl SyntaxSnapshot {
    fn bytes(&self) -> usize {
        self.language_links.as_deref().map_or(0, |links| {
            std::mem::size_of_val(links)
                + links
                    .iter()
                    .map(|link| link.path.as_os_str().len())
                    .sum::<usize>()
        }) + self.analysis.bytes()
            + self
                .hocon_graph
                .as_deref()
                .map_or(0, hocon_graph::Projection::bytes)
            + std::mem::size_of_val(self.links.as_ref())
            + std::mem::size_of_val(self.todos.as_ref())
            + self
                .interactive_links
                .as_deref()
                .map_or(0, std::mem::size_of_val)
    }

    fn new(analysis: SyntaxAnalysis, text: &str) -> Arc<Self> {
        let analysis::CommentDecorations { links, todos } = analysis.comment_decorations(text);
        let interactive_links = match &analysis {
            SyntaxAnalysis::Hocon(hocon)
                if !hocon.reference_targets().is_empty() || !hocon.include_targets().is_empty() =>
            {
                let mut ranges: Vec<_> = links
                    .iter()
                    .cloned()
                    .chain(
                        hocon
                            .reference_targets()
                            .iter()
                            .map(|target| target.source()),
                    )
                    .chain(hocon.include_targets().iter().map(|target| target.source()))
                    .collect();
                ranges.sort_unstable_by_key(|range| range.start);
                Some(ranges.into_boxed_slice())
            }
            _ => None,
        };
        Arc::new(Self {
            analysis,
            links,
            todos,
            interactive_links,
            hocon_graph: None,
            language_links: None,
        })
    }
}

#[derive(Clone)]
enum AnalysisSnapshot {
    Authoritative(Arc<SyntaxSnapshot>),
    Projected(Arc<SyntaxSnapshot>),
}

/// В обычном режиме источник остаётся прежней общей строкой.
#[derive(Clone)]
pub enum TextSource {
    Static(Arc<str>),
    Buffer(DocumentSnapshot),
}

impl std::ops::Deref for TextSource {
    type Target = str;

    fn deref(&self) -> &str {
        match self {
            Self::Static(text) => text,
            Self::Buffer(snapshot) => snapshot.text(),
        }
    }
}

impl AsRef<str> for TextSource {
    fn as_ref(&self) -> &str {
        self
    }
}

impl std::fmt::Debug for TextSource {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("TextSource")
            .field("bytes", &self.len())
            .finish()
    }
}

impl std::fmt::Display for TextSource {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&**self, out)
    }
}

impl TextSource {
    pub fn same_identity(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Static(a), Self::Static(b)) => Arc::ptr_eq(a, b),
            (Self::Buffer(a), Self::Buffer(b)) => a.revision() == b.revision(),
            _ => false,
        }
    }

    fn shares_str(&self, bytes: &Arc<str>) -> bool {
        matches!(self, Self::Static(text) if Arc::ptr_eq(text, bytes))
    }
}

/// Синтаксические метаданные не владеют снимком текста.
#[derive(Clone, Default)]
struct PreviewMetadata {
    full_edit_limit: Option<usize>,
    max_line_columns: usize,
    analysis: Option<AnalysisSnapshot>,
    // Только между локальной проверкой HOCON и готовым межфайловым результатом.
    // Это прежние визуальные диапазоны в координатах текущего текста, не дерево.
    paint_override: Option<Arc<SyntaxSnapshot>>,
    awaiting_graph: bool,
    published_counts: Option<analysis::DiagnosticCounts>,
    hocon_usage_lenses: Option<Arc<HoconUsageLenses>>,
    pending_hocon_usage_labels: Option<Arc<Vec<HoconUsageLabel>>>,
    // Геометрия проецируется на текущую ревизию отдельно от семантики.
    indent_guides: Option<Arc<guides::IndentGuides>>,
    first_error: Option<SyntaxErrorPosition>,
    syntax_format: Option<SyntaxFormat>,
    markdown_file: bool,
    markdown: Option<Arc<crate::domain::markdown::Document>>,
    configuration: Option<crate::configuration::ConfigurationSnapshot>,
}

impl PreviewMetadata {
    fn fold_index(&self) -> Option<&crate::domain::folding::FoldIndex> {
        if self.markdown_file {
            return self.markdown.as_ref()?.folds();
        }
        match &self.analysis {
            Some(AnalysisSnapshot::Authoritative(snapshot)) => Some(snapshot.analysis.folds()),
            _ => None,
        }
    }

    fn bytes(&self) -> usize {
        let syntax = self
            .paint_override
            .as_ref()
            .map_or(0, |snapshot| snapshot.bytes())
            + match &self.analysis {
                Some(
                    AnalysisSnapshot::Authoritative(snapshot)
                    | AnalysisSnapshot::Projected(snapshot),
                ) => snapshot.bytes(),
                None => 0,
            };
        syntax
            + self
                .hocon_usage_lenses
                .as_deref()
                .map_or(0, HoconUsageLenses::bytes)
            + self
                .pending_hocon_usage_labels
                .as_ref()
                .map_or(0, |labels| {
                    size_of::<Vec<HoconUsageLabel>>()
                        + labels.capacity() * size_of::<HoconUsageLabel>()
                })
            + self
                .indent_guides
                .as_ref()
                .map_or(0, |guides| guides.bytes())
            + self.markdown.as_ref().map_or(0, |doc| doc.bytes())
            + self
                .configuration
                .as_ref()
                .map_or(0, crate::configuration::ConfigurationSnapshot::bytes)
    }
}

/// Границы строк считаются один раз, а не при каждой отрисовке длинного файла.
#[derive(Clone)]
pub struct PreviewText {
    pub text: TextSource,
    starts: Option<Arc<[u32]>>,
    metadata: PreviewMetadata,
}

pub use msstudio_editor::text_policy::{MAX_EDITOR_LINE_COLUMNS, MAX_EDITOR_LINES};

impl PreviewText {
    #[cfg(any(test, feature = "test-support"))]
    pub fn new(text: String) -> Self {
        Self::new_arc(text.into())
    }

    fn new_arc(text: Arc<str>) -> Self {
        let mut starts = vec![0];
        starts.extend(
            text.bytes()
                .enumerate()
                .filter_map(|(i, b)| (b == b'\n').then_some((i + 1) as u32)),
        );
        let max_line_columns = text
            .lines()
            .map(|line| line.chars().count())
            .max()
            .unwrap_or(0);
        Self {
            text: TextSource::Static(text),
            starts: Some(starts.into()),
            metadata: PreviewMetadata {
                max_line_columns,
                ..PreviewMetadata::default()
            },
        }
    }

    /// Чтение и анализ принадлежат одному снимку. Вызывается рабочим потоком,
    /// в том числе при обновлении файла из поиска и восстановлении сеанса.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_path(text: String, path: &std::path::Path) -> Self {
        Self::for_path_arc(text.into(), path)
    }

    pub(crate) fn for_path_arc(text: Arc<str>, path: &std::path::Path) -> Self {
        Self::new_arc(text).analyze(path)
    }

    fn from_buffer(snapshot: DocumentSnapshot, metadata: PreviewMetadata) -> Self {
        Self {
            text: TextSource::Buffer(snapshot),
            starts: None,
            metadata,
        }
    }

    pub fn for_engine_snapshot(snapshot: DocumentSnapshot, path: &std::path::Path) -> Self {
        let max_line_columns = snapshot
            .text()
            .lines()
            .map(|line| line.chars().count())
            .max()
            .unwrap_or(0);
        Self::from_buffer(
            snapshot,
            PreviewMetadata {
                max_line_columns,
                ..PreviewMetadata::default()
            },
        )
        .analyze(path)
    }

    fn analyze(self, path: &std::path::Path) -> Self {
        self.analyze_with_registry(path, crate::extensions::installed())
    }

    #[cfg(test)]
    pub(crate) fn for_path_with_registry(
        text: String,
        path: &std::path::Path,
        registry: &msstudio_extensions::Registry,
    ) -> Self {
        Self::new_arc(text.into()).analyze_with_registry(path, Some(registry))
    }

    fn analyze_with_registry(
        mut self,
        path: &std::path::Path,
        registry: Option<&msstudio_extensions::Registry>,
    ) -> Self {
        self.metadata.markdown_file = crate::domain::markdown::is_markdown(path);
        if self.metadata.markdown_file {
            self.metadata.markdown =
                crate::domain::markdown::Document::parse(&self.text).map(Arc::new);
        }
        if let Some(analysis) = SyntaxAnalysis::for_path_with_registry(&self.text, path, registry) {
            // Никакого разбора при показе формы: точные диапазоны
            // вычисляются в том же worker анализа подтверждённого текста.
            if !analysis.diagnostics().any(|d| {
                d.kind.is_error()
                    || matches!(
                        d.kind,
                        SyntaxDiagnosticKind::ResourceLimit
                            | SyntaxDiagnosticKind::Unavailable
                            | SyntaxDiagnosticKind::Uncertain
                    )
            }) {
                self.metadata.configuration =
                    crate::configuration::ConfigurationSnapshot::analyze(path, &self.text);
            }
            self.set_syntax_analysis(analysis);
        } else if let Some(provider) = crate::extensions::languages::matching(path) {
            self.metadata.syntax_format = Some(SyntaxFormat::Provider(provider.name()));
        }
        self
    }

    pub(crate) fn set_syntax_analysis(&mut self, analysis: SyntaxAnalysis) {
        self.metadata.hocon_usage_lenses = None;
        self.metadata.paint_override = None;
        self.metadata.awaiting_graph = false;
        self.metadata.published_counts = Some(analysis::DiagnosticCounts::from_analysis(&analysis));
        // Координаты вычисляются на worker, а не при рисовании редактора.
        self.metadata.first_error = analysis
            .diagnostics()
            .find(|diagnostic| diagnostic.kind.is_error())
            .map(|diagnostic| {
                let (line, column) = self.line_column(diagnostic.range.start);
                SyntaxErrorPosition {
                    kind: diagnostic.kind,
                    reason: diagnostic.reason.cloned(),
                    line,
                    column,
                }
            });
        self.metadata.syntax_format = Some(analysis.format());
        self.metadata.indent_guides =
            guides::IndentGuides::build(&analysis, &self.text).map(Arc::new);
        self.metadata.analysis = Some(AnalysisSnapshot::Authoritative(SyntaxSnapshot::new(
            analysis, &self.text,
        )));
    }

    pub(crate) fn for_snbt_snapshot(
        snapshot: DocumentSnapshot,
        preparation_error: Option<crate::domain::nbt::NbtSnbtError>,
    ) -> (Self, Result<usize, crate::domain::nbt::NbtSnbtError>) {
        let max_line_columns = snapshot
            .text()
            .lines()
            .map(|line| line.chars().count())
            .max()
            .unwrap_or(0);
        let mut view = Self::from_buffer(
            snapshot,
            PreviewMetadata {
                max_line_columns,
                ..PreviewMetadata::default()
            },
        );
        let mut analysis = crate::domain::nbt::analyze_snbt(&view.text);
        analysis.error = analysis.error.or(preparation_error);
        let validation = analysis.error.map_or(Ok(analysis.node_count), Err);
        view.set_syntax_analysis(SyntaxAnalysis::Snbt(crate::domain::snbt::editor_analysis(
            &view.text, analysis,
        )));
        (view, validation)
    }

    pub(crate) fn configuration(&self) -> Option<&crate::configuration::ConfigurationSnapshot> {
        self.metadata.configuration.as_ref()
    }

    fn projected_configuration(
        &self,
        text: &str,
    ) -> Option<crate::configuration::ConfigurationSnapshot> {
        self.metadata
            .configuration
            .as_ref()
            .map(|snapshot| snapshot.project(&self.text, text))
    }

    pub fn is_markdown(&self) -> bool {
        self.metadata.markdown_file
    }

    pub fn markdown(&self) -> Option<&crate::domain::markdown::Document> {
        self.metadata.markdown.as_deref()
    }

    pub fn markdown_key(&self) -> Option<std::sync::Weak<crate::domain::markdown::Document>> {
        self.metadata.markdown.as_ref().map(Arc::downgrade)
    }

    /// Диагностика доступна только от анализатора именно этого текста.
    pub fn analysis(&self) -> Option<&SyntaxAnalysis> {
        match &self.metadata.analysis {
            Some(AnalysisSnapshot::Authoritative(snapshot)) => Some(&snapshot.analysis),
            _ => None,
        }
    }

    /// Соседняя скобка из текущего анализа или строго доказанной
    /// визуальной проекции: семантические действия это не используют.
    pub fn adjacent_brace(&self, line: usize, column: usize) -> Option<(usize, Option<usize>)> {
        let analysis = self.highlight_analysis()?;
        let line = line.checked_sub(1)?;
        let column = column.checked_sub(1)?;
        if line >= self.line_count() || column > MAX_EDITOR_LINE_COLUMNS {
            return None;
        }
        let range = self.line_range(line);
        let source = &self.text[range.clone()];
        let byte = range.start
            + source
                .char_indices()
                .nth(column)
                .map_or(source.len(), |(offset, _)| offset);
        analysis.adjacent_brace(byte)
    }

    /// Визуальный индекс только текущего текста, включая безопасный перенос
    /// прежних уровней. Семантические действия не используют эту проекцию.
    pub fn indent_guides(&self) -> Option<&guides::IndentGuides> {
        self.metadata
            .indent_guides
            .as_deref()
            .filter(|guides| !guides.is_empty())
    }

    /// Подсветка остаётся при вводе, даже пока проверяется новая версия.
    pub fn highlight_analysis(&self) -> Option<&SyntaxAnalysis> {
        if let Some(published) = &self.metadata.paint_override {
            return Some(&published.analysis);
        }
        match &self.metadata.analysis {
            Some(
                AnalysisSnapshot::Authoritative(snapshot) | AnalysisSnapshot::Projected(snapshot),
            ) => Some(&snapshot.analysis),
            None => None,
        }
    }

    /// Формат не зависит от того, успела ли подсветка проанализировать правку.
    pub fn syntax_format(&self) -> Option<SyntaxFormat> {
        self.metadata.syntax_format
    }

    /// Переносим только визуальные диапазоны, не выполняя парсер.
    fn projected_analysis(&self, text: &str) -> Option<AnalysisSnapshot> {
        self.highlight_analysis()
            .and_then(|analysis| analysis.project_highlights(&self.text, text))
            .map(|analysis| AnalysisSnapshot::Projected(SyntaxSnapshot::new(analysis, text)))
    }

    fn projected_guides(&self, document: &Self) -> Option<Arc<guides::IndentGuides>> {
        self.metadata
            .indent_guides
            .as_ref()
            .map(|guides| guides.project(self, document))
    }

    /// Фикстура ожидающего анализа использует тот же перенос, что и буфер.
    #[cfg(any(test, feature = "test-support"))]
    pub fn projected_for_test(&self, text: Arc<str>) -> Self {
        let mut document = Self::new_arc(text);
        document.metadata.syntax_format = self.metadata.syntax_format;
        document.project_edit_visuals_from(self, None);
        document
    }

    pub fn links(&self) -> &[std::ops::Range<usize>] {
        match &self.metadata.analysis {
            Some(
                AnalysisSnapshot::Authoritative(snapshot) | AnalysisSnapshot::Projected(snapshot),
            ) => &snapshot.links,
            None => &[],
        }
    }

    pub fn todo_highlights(&self) -> &[TodoHighlight] {
        match &self.metadata.analysis {
            Some(
                AnalysisSnapshot::Authoritative(snapshot) | AnalysisSnapshot::Projected(snapshot),
            ) => &snapshot.todos,
            None => &[],
        }
    }

    pub fn todo_lines(&self, task: usize) -> impl DoubleEndedIterator<Item = &str> + Clone {
        let spans = self.todo_highlights();
        let first = spans.partition_point(|span| span.range().start < task);
        let last = spans
            .get(first)
            .filter(|span| span.starts_task() && span.belongs_to(task))
            .map_or(first, |marker| {
                let end = marker.range().end;
                spans[first..]
                    .iter()
                    .position(|span| span.starts_task() && span.range().start >= end)
                    .map_or(spans.len(), |offset| first + offset)
            });
        spans[first..last]
            .iter()
            .filter(move |span| span.belongs_to(task))
            .filter_map(|span| self.text.get(span.range()))
    }

    /// Общая геометрия жеста для URL комментария и локального объявления.
    /// При проекции прежнего анализа доступна только визуальная подсветка URL.
    pub fn interactive_links(&self) -> &[std::ops::Range<usize>] {
        match &self.metadata.analysis {
            Some(AnalysisSnapshot::Authoritative(snapshot)) if self.diagnostics_current() => {
                snapshot
                    .interactive_links
                    .as_deref()
                    .unwrap_or(&snapshot.links)
            }
            _ => self.links(),
        }
    }

    pub(crate) fn set_language_navigation(
        &mut self,
        links: Vec<LanguageLink>,
        usages: HoconUsageLenses,
    ) {
        let Some(AnalysisSnapshot::Authoritative(snapshot)) = &mut self.metadata.analysis else {
            return;
        };
        let Some(snapshot) = Arc::get_mut(snapshot) else {
            return;
        };
        if !matches!(snapshot.analysis, SyntaxAnalysis::Provider(..)) {
            return;
        }
        if !links.is_empty() {
            let mut interactive: Vec<_> = snapshot
                .links
                .iter()
                .cloned()
                .chain(links.iter().map(|link| link.source.clone()))
                .collect();
            interactive.sort_unstable_by_key(|range| range.start);
            snapshot.interactive_links = Some(interactive.into_boxed_slice());
            snapshot.language_links = Some(links.into_boxed_slice());
        }
        // Геометрия прошлого ввода могла временно остаться видимой, но ни
        // одна прежняя подпись не переживает точную публикацию провайдера.
        self.metadata.pending_hocon_usage_labels = None;
        if !usages.declarations.is_empty() {
            self.metadata.hocon_usage_lenses = Some(Arc::new(usages));
        }
    }

    pub(crate) fn language_link(&self, range: &std::ops::Range<usize>) -> Option<&LanguageLink> {
        let AnalysisSnapshot::Authoritative(snapshot) = self.metadata.analysis.as_ref()? else {
            return None;
        };
        let links = snapshot.language_links.as_deref()?;
        let i = links
            .binary_search_by_key(&range.start, |link| link.source.start)
            .ok()?;
        links.get(i).filter(|link| &link.source == range)
    }

    pub fn has_reference_link(&self, source: &std::ops::Range<usize>) -> bool {
        self.diagnostics_current()
            && self.analysis().is_some_and(|analysis| {
                self.language_link(source).is_some()
                    || analysis.reference_declaration(source).is_some()
                    || analysis.include_reference(source).is_some()
            })
    }

    /// Если при зажатой кнопке переопределился include, старый жест отменяется.
    pub fn include_link_stamp(&self, source: &std::ops::Range<usize>) -> Option<u64> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        if !self.diagnostics_current() {
            return None;
        }
        if let Some(link) = self.language_link(source) {
            let mut stamp = DefaultHasher::new();
            (&link.path, &link.target, link.version).hash(&mut stamp);
            return Some(stamp.finish());
        }
        let path = self.analysis()?.include_reference(source)?;
        let mut stamp = DefaultHasher::new();
        (path, self.hocon_dependency_version(path)?).hash(&mut stamp);
        Some(stamp.finish())
    }

    pub fn first_error(&self) -> Option<SyntaxErrorPosition> {
        self.diagnostics_current()
            .then(|| self.metadata.first_error.clone())
            .flatten()
    }

    pub fn line_count(&self) -> usize {
        match &self.text {
            TextSource::Static(_) => self
                .starts
                .as_ref()
                .expect("индекс обычного предпросмотра")
                .len(),
            TextSource::Buffer(snapshot) => snapshot.line_count(),
        }
    }

    pub fn line_range(&self, index: usize) -> std::ops::Range<usize> {
        if let TextSource::Buffer(snapshot) = &self.text {
            return snapshot.line_range(index).expect("индекс строки документа");
        }
        let starts = self.starts.as_ref().expect("индекс обычного предпросмотра");
        let start = starts[index] as usize;
        let end = starts
            .get(index + 1)
            .map_or(self.text.len(), |&i| i as usize);
        let raw = &self.text[start..end];
        let line = raw
            .strip_suffix('\n')
            .map_or(raw, |line| line.strip_suffix('\r').unwrap_or(line));
        start..start + line.len()
    }

    pub fn line(&self, index: usize) -> &str {
        &self.text[self.line_range(index)]
    }

    pub fn line_index(&self, byte: usize) -> usize {
        if let TextSource::Buffer(snapshot) = &self.text {
            return snapshot
                .line_at(byte.min(self.text.len()))
                .expect("смещение в документе");
        }
        self.starts
            .as_ref()
            .expect("индекс обычного предпросмотра")
            .partition_point(|&start| start as usize <= byte.min(self.text.len()))
            .saturating_sub(1)
    }

    pub fn line_column(&self, byte: usize) -> (usize, usize) {
        let index = self.line_index(byte);
        let range = self.line_range(index);
        // В том числе EOF после перевода строки — конец последней видимой строки.
        let byte = self.text.floor_char_boundary(byte.min(range.end));
        (index + 1, self.text[range.start..byte].chars().count() + 1)
    }

    pub fn pathological_editor_size(&self) -> bool {
        self.line_count() > MAX_EDITOR_LINES
            || self.metadata.max_line_columns > MAX_EDITOR_LINE_COLUMNS
    }

    pub fn editor_limit(&self) -> usize {
        self.metadata.full_edit_limit.unwrap_or(MAX_EDIT_BYTES)
    }

    pub fn max_line_columns(&self) -> usize {
        self.metadata.max_line_columns
    }

    pub fn bytes(&self) -> usize {
        self.text.len()
            + self
                .starts
                .as_ref()
                .map_or(0, |starts| std::mem::size_of_val(starts.as_ref()))
            + self.metadata.bytes()
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum TreeId {
    Folder(FolderId),
    File(FileId),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TreeMovement {
    Previous,
    Next,
    First,
    Last,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TabGroup {
    Others,
    Left,
    Right,
    All,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RootHealth {
    /// Привязка доступна, полное дерево ещё не запрошено.
    Pending,
    Ready,
    Partial,
    Missing,
    Inaccessible,
}

impl RootHealth {
    pub(crate) fn indexed(self) -> bool {
        matches!(self, Self::Ready | Self::Partial)
    }

    pub fn incomplete(self) -> bool {
        matches!(self, Self::Partial | Self::Missing | Self::Inaccessible)
    }

    pub fn unavailable(self) -> bool {
        matches!(self, Self::Missing | Self::Inaccessible)
    }
}

struct ServerTree {
    id: ServerRootId,
    name: Arc<str>,
    nodes: Vec<Node>,
    hocon: hocon_inventory::Inventory,
    scripts: Option<Box<hocon_inventory::Inventory>>,
    configuration_files: [Option<FileId>; crate::configuration::ConfigurationFile::ALL.len()],
    health: RootHealth,
    binding: crate::domain::projects::RootBinding,
}

#[derive(Default)]
pub struct Workspace {
    project: Option<ProjectId>,
    project_name: Option<Arc<str>>,
    epoch: u64,
    folders: HashMap<FolderId, ProjectFileId>,
    server_trees: Vec<ServerTree>,
    hocon_index_pending: bool,
    active_root: Option<ServerRootId>,
    partial_roots: usize,
    indexed_nodes: usize,
    #[cfg(any(test, feature = "test-support"))]
    roots: Vec<Node>,
    files: HashMap<FileId, FileMetadata>,
    file_order: Vec<FileId>,
    // Вкладки, отсутствующие в актуальном снимке (включая восстановление).
    retained_files: HashSet<FileId>,
    next_id: u32,
    previews: HashMap<FileId, PreviewText>,
    images: HashMap<FileId, image::ImageState>,
    nbts: HashMap<FileId, nbt::NbtState>,
    large_texts: HashMap<FileId, LargeTab>,
    large_generation: u64,
    edits: edit::Documents,
    cache: cache::DocumentCache,
    open_files: Vec<FileId>,
    // Канонические вкладки, созданные формой без явного открытия
    // содержимого. Автоматический выбор не раскрывает их текст.
    background_files: HashSet<FileId>,
    active_file: Option<FileId>,
    // Порядок обращения к файлам, а не физический порядок вкладок.
    recent_files: Vec<FileId>,
    expanded: BTreeSet<FolderId>,
    pending_expanded: BTreeSet<ProjectFileId>,
    tree_selection: SelectionSet<TreeId>,
    plugin_selection: SelectionSet<TreeId>,
    inactive_files_selection: BTreeMap<ServerRootId, SelectionSet<TreeId>>,
    inactive_plugins_selection: BTreeMap<ServerRootId, SelectionSet<TreeId>>,
    carets: HashMap<FileId, (usize, usize)>,
    tree_scroll_by_root: BTreeMap<ServerRootId, [u32; 2]>,
    restore_tree_scroll: Option<TreeScrollRestore>,
    tree_selection_by_root: BTreeMap<ServerRootId, crate::domain::session::TreeSelection>,
    tree_groups_by_root: BTreeMap<ServerRootId, crate::domain::session::TreeSelectionGroup>,
    plugin_tree_by_root: BTreeMap<ServerRootId, session::PluginTreeState>,
    restore_plugin_scroll: bool,
    editor_scroll: HashMap<FileId, [u32; 2]>,
    restore_editor_scroll: HashSet<FileId>,
    pub(crate) restore_incomplete: bool,
    pub(crate) recovery_incomplete: bool,
}

pub(crate) const MAX_OPEN_FILES: usize = crate::domain::session::MAX_TABS;
const MAX_INDEXED_NODES: usize = 60_000;
const MAX_PREVIEW_BYTES: usize = 64 * 1024 * 1024;
const MAX_RECENT_FILES: usize = 64;

impl Workspace {
    pub(crate) fn can_index_root(&self) -> bool {
        self.indexed_nodes < MAX_INDEXED_NODES
    }

    pub(crate) fn partial_roots(&self) -> usize {
        self.partial_roots
    }

    pub(crate) fn has_pending_roots(&self) -> bool {
        self.server_trees
            .iter()
            .any(|tree| tree.health == RootHealth::Pending)
    }

    /// После файловой мутации обновляем только уже существующие деревья.
    /// Правила проверки физических алиасов от наличия снимка не зависят.
    pub(crate) fn loaded_root_ids(&self) -> Vec<ServerRootId> {
        self.server_trees
            .iter()
            .filter(|tree| tree.health != RootHealth::Pending)
            .map(|tree| tree.id)
            .collect()
    }

    pub fn project_id(&self) -> Option<ProjectId> {
        self.project
    }
    pub fn project_name(&self) -> Option<&Arc<str>> {
        self.project_name.as_ref()
    }
    pub fn nodes(&self) -> &[Node] {
        if let Some(root) = self.active_root {
            return self
                .server_trees
                .iter()
                .find(|tree| tree.id == root)
                .map_or(&[], |tree| tree.nodes.as_slice());
        }
        #[cfg(any(test, feature = "test-support"))]
        if self.project.is_none() {
            return &self.roots;
        }
        &[]
    }

    pub(crate) fn server_roots(&self) -> impl Iterator<Item = (ServerRootId, &Arc<str>)> {
        self.server_trees.iter().map(|tree| (tree.id, &tree.name))
    }

    pub(crate) fn active_root(&self) -> Option<ServerRootId> {
        self.active_root
    }

    pub(crate) fn folder_path(
        &self,
        root: ServerRootId,
        folder: FolderId,
    ) -> Option<std::path::PathBuf> {
        self.folders
            .get(&folder)
            .filter(|source| source.root_id() == root)
            .map(|source| source.relative_path().to_owned())
    }

    pub(crate) fn select_root(&mut self, root: ServerRootId) -> bool {
        if self.active_root == Some(root) || !self.server_trees.iter().any(|tree| tree.id == root) {
            return false;
        }
        if let Some(previous) = self.active_root {
            self.save_tree_selections(previous);
        }
        self.active_root = Some(root);
        self.tree_selection.clear();
        self.plugin_selection.clear();
        self.restore_files_selection(root);
        self.restore_tree_scroll = Some(TreeScrollRestore::Session);
        self.restore_plugin_scroll = true;
        true
    }
    pub fn file_ids(&self) -> &[FileId] {
        &self.file_order
    }
    pub fn file(&self, id: FileId) -> Option<&FileMetadata> {
        self.files.get(&id)
    }
    pub fn document(&self, id: FileId) -> Option<PreviewText> {
        self.previews
            .get(&id)
            .cloned()
            .or_else(|| self.edits.buffer_preview(id))
            .or_else(|| self.nbt_edit(id).map(|edit| edit.editor.preview()))
    }
    pub(crate) fn has_preview(&self, id: FileId) -> bool {
        self.previews.contains_key(&id)
            || self.edits.has_editor_buffer(id)
            || self.nbt_edit(id).is_some()
    }

    pub(super) fn preview_storage_bytes(&self, id: FileId) -> Option<usize> {
        if let Some(preview) = self.previews.get(&id) {
            Some(preview.bytes() + self.document_extra_bytes(id, preview))
        } else if let Some(edit) = self.nbt_edit(id) {
            Some(edit.editor.retained_bytes() + edit.extra_bytes())
        } else {
            self.edits.buffer_bytes(id)
        }
    }

    fn preview_bytes_except(&self, id: FileId) -> usize {
        self.previews
            .keys()
            .copied()
            .chain(self.edits.buffer_files())
            .chain(self.nbts.keys().copied())
            .filter(|&file| file != id)
            .filter_map(|file| self.preview_storage_bytes(file))
            .sum()
    }

    fn release_closed_previews(&mut self) {
        self.background_files
            .retain(|file| self.open_files.contains(file));
        self.retained_files.retain(|file| {
            if self.open_files.contains(file) {
                true
            } else {
                self.files.remove(file);
                false
            }
        });
        self.retain_open_edits();
        self.images.retain(|file, _| self.open_files.contains(file));
        self.nbts.retain(|file, _| self.open_files.contains(file));
        self.large_texts
            .retain(|file, _| self.open_files.contains(file));
        // Тестовые встроенные документы не читаются с диска; реальные закрытые
        // документы освобождаются и прочитаются заново при следующем открытии.
        self.previews.retain(|file, _| {
            self.open_files.contains(file)
                || self
                    .files
                    .get(file)
                    .is_some_and(|meta| meta.source.is_none())
        });
        self.retain_open_cache();
        self.carets.retain(|file, _| {
            self.open_files.contains(file)
                || self
                    .files
                    .get(file)
                    .is_some_and(|meta| meta.source.is_none())
        });
        self.editor_scroll
            .retain(|file, _| self.open_files.contains(file));
        self.restore_editor_scroll
            .retain(|file| self.open_files.contains(file));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn demo() -> Self {
        demo::workspace()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn editor_fixture() -> Self {
        let mut workspace = Self::demo();
        workspace.epoch = 1;
        workspace
    }

    pub(crate) fn active_file(&self) -> Option<FileId> {
        self.active_file
    }

    pub(crate) fn open_files(&self) -> &[FileId] {
        &self.open_files
    }

    pub(crate) fn recent_files(&self) -> &[FileId] {
        &self.recent_files
    }

    fn set_active(&mut self, file: Option<FileId>) {
        let file = file.filter(|id| !self.background_files.contains(id));
        if self.active_file != file {
            if let Some(previous) = self.active_file {
                self.release_pending_hocon_usage_labels(previous);
            }
            self.end_editor_typing();
            self.release_active_image();
            self.release_active_nbt();
            self.release_active_large_text();
        }
        self.active_file = file;
        if let Some(file) = file {
            self.touch_resident(file);
            if !self.retained_files.contains(&file) {
                self.recent_files.retain(|&id| id != file);
                self.recent_files.insert(0, file);
                self.recent_files.truncate(MAX_RECENT_FILES);
            }
            if let Some(position) = self.edits.buffer_caret(file) {
                let (line, column) = self.caret(file);
                // В резидентном редакторе уже есть диапазон и внутренняя
                // каретка. Синхронизация нужна лишь при восстановлении
                // сохранённой позиции в новой модели, а не при смене вкладки.
                if position != (line, column) {
                    self.set_caret(file, line, column);
                }
            }
        }
    }

    pub fn open(&mut self, file: FileId) -> bool {
        if !self.open_files.contains(&file) {
            if !self.can_open_tab(file)
                || (!self.has_preview(file)
                    && !self.images.contains_key(&file)
                    && !self.nbts.contains_key(&file)
                    && !self.large_texts.contains_key(&file))
            {
                return false;
            }
            self.open_files.push(file);
        }
        let changed = self.active_file != Some(file);
        self.background_files.remove(&file);
        self.set_active(Some(file));
        self.retry_deferred(file) || changed
    }

    pub fn close(&mut self, file: FileId) -> bool {
        if self.nbt_pending(file) {
            return false;
        }
        let Some(index) = self.open_files.iter().position(|&id| id == file) else {
            return false;
        };
        self.open_files.remove(index);
        self.background_files.remove(&file);
        if self.active_file == Some(file) {
            // EditorWindow: по умолчанию сосед слева, иначе первая оставшаяся.
            let neighbor = self.open_files[..index.min(self.open_files.len())]
                .iter()
                .rev()
                .chain(self.open_files[index.min(self.open_files.len())..].iter())
                .copied()
                .find(|id| !self.background_files.contains(id));
            self.set_active(neighbor);
        }
        self.release_closed_previews();
        true
    }

    pub(crate) fn close_group(&mut self, file: FileId, group: TabGroup) -> bool {
        let Some(index) = self.open_files.iter().position(|&id| id == file) else {
            return false;
        };
        let affected = match group {
            TabGroup::Others => self
                .open_files
                .iter()
                .any(|&id| id != file && self.nbt_pending(id)),
            TabGroup::Left => self.open_files[..index]
                .iter()
                .any(|&id| self.nbt_pending(id)),
            TabGroup::Right => self.open_files[index + 1..]
                .iter()
                .any(|&id| self.nbt_pending(id)),
            TabGroup::All => self.open_files.iter().any(|&id| self.nbt_pending(id)),
        };
        if affected {
            return false;
        }
        let original_len = self.open_files.len();
        match group {
            TabGroup::Others => self.open_files.retain(|&id| id == file),
            TabGroup::Left => {
                self.open_files.drain(..index);
            }
            TabGroup::Right => self.open_files.truncate(index + 1),
            TabGroup::All => self.open_files.clear(),
        }
        if self
            .active_file
            .is_some_and(|id| !self.open_files.contains(&id))
        {
            self.set_active(self.open_files.contains(&file).then_some(file));
        }
        self.release_closed_previews();
        original_len != self.open_files.len()
    }

    pub(crate) fn navigation_files(&self) -> impl Iterator<Item = FileId> + '_ {
        self.open_files
            .iter()
            .copied()
            .filter(|id| !self.background_files.contains(id))
    }

    pub(crate) fn adjacent_file(&mut self, forward: bool) -> bool {
        let Some(index) = self
            .open_files
            .iter()
            .position(|&id| Some(id) == self.active_file)
        else {
            return false;
        };
        let count = self.open_files.len();
        let next = (1..count).find_map(|step| {
            let at = if forward {
                (index + step) % count
            } else {
                (index + count - step) % count
            };
            let file = self.open_files[at];
            (!self.background_files.contains(&file)).then_some(file)
        });
        next.is_some_and(|file| self.open(file))
    }

    pub fn caret(&self, file: FileId) -> (usize, usize) {
        self.carets.get(&file).copied().unwrap_or((1, 1))
    }

    pub(crate) fn set_caret(&mut self, file: FileId, line: usize, column: usize) -> bool {
        if self.active_file != Some(file) {
            return false;
        }
        let Some(preview) = self.document(file) else {
            return false;
        };
        let line = line.clamp(1, preview.line_count());
        let range = preview.line_range(line - 1);
        let source = &preview.text[range.clone()];
        let width = source.chars().count();
        let target = (line, column.clamp(1, width + 1));
        let mut folding_changed = false;
        if self.edits.has_editor_buffer(file) || self.nbt_edit(file).is_some() {
            let at = source
                .char_indices()
                .nth(target.1 - 1)
                .map_or(range.end, |(pos, _)| range.start + pos);
            folding_changed =
                self.edits.sync_buffer_caret(file, at) || self.sync_nbt_buffer_caret(file, at);
        }
        if target == self.caret(file) {
            return folding_changed;
        }
        self.carets.insert(file, target);
        true
    }

    pub(crate) fn clear_tree_selection(&mut self) -> bool {
        self.tree_selection.clear()
    }

    pub(crate) fn selected_node(&self) -> Option<TreeId> {
        self.tree_selection.lead()
    }

    pub(crate) fn tree_selected(&self, panel: TreePanel, node: TreeId) -> bool {
        self.selection(panel).contains(node)
    }

    pub(crate) fn tree_selection_lead(&self, panel: TreePanel) -> Option<TreeId> {
        self.selection(panel).lead()
    }

    pub(crate) fn tree_selection_revision(&self, panel: TreePanel) -> u32 {
        self.selection(panel).revision()
    }

    pub(crate) fn tree_selection_count(&self, panel: TreePanel) -> usize {
        self.selection(panel).len()
    }

    fn selection(&self, panel: TreePanel) -> &SelectionSet<TreeId> {
        match panel {
            TreePanel::Files => &self.tree_selection,
            TreePanel::Plugins => &self.plugin_selection,
        }
    }

    pub(crate) fn choose_tree_selection(
        &mut self,
        panel: TreePanel,
        node: TreeId,
        mode: TreeSelectionMode,
        visible: &[TreeId],
    ) -> bool {
        match panel {
            TreePanel::Files => self.tree_selection.choose(node, mode, visible),
            TreePanel::Plugins => self.plugin_selection.choose(node, mode, visible),
        }
    }

    pub(crate) fn select_node(&mut self, node: TreeId) -> bool {
        if self.visible_nodes().iter().any(|&(id, _)| id == node) {
            self.tree_selection.single(node)
        } else {
            false
        }
    }

    pub(crate) fn is_expanded(&self, folder: FolderId) -> bool {
        self.expanded.contains(&folder)
    }

    pub(crate) fn expand_folder(&mut self, folder: FolderId) -> bool {
        self.expanded.insert(folder)
    }

    pub(crate) fn toggle_folder(&mut self, folder: FolderId) {
        if self.expanded.remove(&folder) {
            // Не оставлять скрытые поддеревья в группе файловой операции.
            let visible: HashSet<_> = self.visible_nodes().into_iter().map(|(id, _)| id).collect();
            let previous = self.tree_selection.lead();
            self.tree_selection.retain(|id| visible.contains(&id));
            if previous.is_some() && self.tree_selection.lead().is_none() {
                self.tree_selection.single(TreeId::Folder(folder));
            }
            if let Some(prefix) = self.folders.get(&folder)
                && prefix.relative_path() != std::path::Path::new("plugins")
            {
                let folders = &self.folders;
                let files = &self.files;
                self.plugin_selection.retain(|id| {
                    let source = match id {
                        TreeId::Folder(id) => folders.get(&id),
                        TreeId::File(id) => files.get(&id).and_then(|meta| meta.source.as_ref()),
                    };
                    source.is_some_and(|path| {
                        path == prefix
                            || path.root_id() != prefix.root_id()
                            || !path.relative_path().starts_with(prefix.relative_path())
                    })
                });
            }
        } else {
            self.expanded.insert(folder);
        }
    }

    pub(crate) fn move_tree_selection(&mut self, movement: TreeMovement) -> bool {
        self.move_tree_selection_mode(movement, TreeSelectionMode::Replace)
    }

    pub(crate) fn move_tree_selection_mode(
        &mut self,
        movement: TreeMovement,
        mode: TreeSelectionMode,
    ) -> bool {
        let visible = self.visible_nodes();
        let index = visible
            .iter()
            .position(|&(id, _)| Some(id) == self.selected_node());
        let target = match (movement, index) {
            (TreeMovement::First, _) | (_, None) => visible.first().map(|&(id, _)| id),
            (TreeMovement::Last, _) => visible.last().map(|&(id, _)| id),
            (TreeMovement::Previous, Some(index)) => index.checked_sub(1).map(|i| visible[i].0),
            (TreeMovement::Next, Some(index)) => visible.get(index + 1).map(|&(id, _)| id),
            (TreeMovement::Left, Some(index)) => {
                if let TreeId::Folder(folder) = visible[index].0
                    && self.is_expanded(folder)
                {
                    self.toggle_folder(folder);
                    return true;
                }
                visible[index].1.map(TreeId::Folder)
            }
            (TreeMovement::Right, Some(index)) => {
                if let TreeId::Folder(folder) = visible[index].0
                    && !self.is_expanded(folder)
                {
                    self.toggle_folder(folder);
                    return true;
                }
                visible.get(index + 1).map(|&(id, _)| id)
            }
        };
        let visible: Vec<_> = visible.into_iter().map(|(id, _)| id).collect();
        match target {
            Some(node) => self.choose_tree_selection(TreePanel::Files, node, mode, &visible),
            None => false,
        }
    }

    pub fn reveal_file(&mut self, file: FileId) -> bool {
        let mut path = Vec::new();
        let root = self
            .files
            .get(&file)
            .and_then(|meta| meta.source.as_ref())
            .map(ProjectFileId::root_id);
        let switched = root.is_some_and(|root| self.select_root(root));
        let mut changed = switched;
        if !find_file_path(self.nodes(), file, &mut path) {
            return false;
        }
        for folder in path {
            changed |= self.expanded.insert(folder);
        }
        if switched {
            self.restore_tree_scroll = Some(TreeScrollRestore::RootSwitch);
        }
        self.select_node(TreeId::File(file)) || changed
    }

    pub(crate) fn visible_nodes(&self) -> Vec<(TreeId, Option<FolderId>)> {
        fn collect(
            workspace: &Workspace,
            nodes: &[Node],
            parent: Option<FolderId>,
            result: &mut Vec<(TreeId, Option<FolderId>)>,
        ) {
            for node in nodes {
                match node {
                    Node::Folder { id, children, .. } => {
                        result.push((TreeId::Folder(*id), parent));
                        if workspace.is_expanded(*id) {
                            collect(workspace, children, Some(*id), result);
                        }
                    }
                    Node::File(id) => result.push((TreeId::File(*id), parent)),
                }
            }
        }
        let mut result = Vec::new();
        collect(self, self.nodes(), None, &mut result);
        result
    }
}

fn find_file_path(nodes: &[Node], file: FileId, path: &mut Vec<FolderId>) -> bool {
    for node in nodes {
        match node {
            Node::File(id) if *id == file => return true,
            Node::Folder { id, children, .. } => {
                path.push(*id);
                if find_file_path(children, file, path) {
                    return true;
                }
                path.pop();
            }
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_the_same_document_does_not_duplicate_tabs() {
        let mut workspace = Workspace::demo();
        workspace.open(FileId::Commands);
        workspace.open(FileId::Commands);
        assert_eq!(workspace.active_file(), Some(FileId::Commands));
        assert_eq!(workspace.open_files().len(), 4);
        assert_eq!(workspace.recent_files()[0], FileId::Commands);
    }

    #[test]
    fn closing_active_document_prefers_left_and_inactive_keeps_active() {
        let mut workspace = Workspace::demo();
        workspace.open(FileId::PluginDescriptor);
        workspace.close(FileId::PluginDescriptor);
        assert_eq!(workspace.active_file(), Some(FileId::Plugin));
        assert_eq!(
            workspace.open_files(),
            &[FileId::Plugin, FileId::BuildScript]
        );
        workspace.close(FileId::BuildScript);
        assert_eq!(workspace.active_file(), Some(FileId::Plugin));
        workspace.close(FileId::Plugin);
        assert_eq!(workspace.active_file(), None);
    }

    #[test]
    fn selection_is_independent_of_active_editor_and_follows_visible_tree() {
        let mut workspace = Workspace::demo();
        workspace.select_node(TreeId::File(FileId::Commands));
        assert_eq!(workspace.active_file(), Some(FileId::Plugin));
        workspace.move_tree_selection(TreeMovement::Left);
        assert_eq!(
            workspace.selected_node(),
            Some(TreeId::Folder(FolderId::Package))
        );
        workspace.move_tree_selection(TreeMovement::Left);
        assert!(!workspace.is_expanded(FolderId::Package));
        workspace.move_tree_selection(TreeMovement::Right);
        assert!(workspace.is_expanded(FolderId::Package));
        workspace.move_tree_selection(TreeMovement::Right);
        assert_eq!(
            workspace.selected_node(),
            Some(TreeId::File(FileId::Plugin))
        );
        workspace.move_tree_selection(TreeMovement::Next);
        assert_eq!(
            workspace.selected_node(),
            Some(TreeId::File(FileId::Commands))
        );
        workspace.toggle_folder(FolderId::Source);
        assert_eq!(
            workspace.selected_node(),
            Some(TreeId::Folder(FolderId::Source))
        );
        assert_eq!(workspace.open_files().len(), 3);
        workspace.reveal_file(FileId::Commands);
        assert_eq!(
            workspace.selected_node(),
            Some(TreeId::File(FileId::Commands))
        );
        assert!(workspace.is_expanded(FolderId::Source));
    }

    #[test]
    fn read_only_caret_is_per_file_and_clamped_to_document() {
        let mut workspace = Workspace::demo();
        assert_eq!(workspace.caret(FileId::Plugin), (1, 1));
        assert!(workspace.set_caret(FileId::Plugin, 2, 20));
        assert_eq!(workspace.caret(FileId::Plugin), (2, 1));
        workspace.open(FileId::Commands);
        assert!(workspace.set_caret(FileId::Commands, 3, 5));
        assert_eq!(workspace.caret(FileId::Commands), (3, 5));
        workspace.open(FileId::Plugin);
        assert_eq!(workspace.caret(FileId::Plugin), (2, 1));
    }

    #[test]
    fn context_close_groups_keep_an_existing_active_file() {
        let mut workspace = Workspace::demo();
        workspace.close_group(FileId::PluginDescriptor, TabGroup::Others);
        assert_eq!(workspace.open_files(), &[FileId::PluginDescriptor]);
        assert_eq!(workspace.active_file(), Some(FileId::PluginDescriptor));
        workspace.close_group(FileId::PluginDescriptor, TabGroup::All);
        assert_eq!(workspace.active_file(), None);
    }

    #[test]
    fn only_real_comment_tokens_produce_links_in_each_config_format() {
        let cases = [
            (
                "config.yml",
                "url: https://example.test/value\nquoted: '# https://example.test/quoted'\nblock: |\n  # https://example.test/block\n#https://example.test/comment\n",
            ),
            (
                "config.toml",
                "url = \"https://example.test/value\"\nquoted = '# https://example.test/quoted'\n#https://example.test/comment\n",
            ),
            (
                "server.properties",
                "url=https://example.test/value\ncontinued=first\\\n  # https://example.test/continued\n!https://example.test/comment\n",
            ),
            (
                "config.json",
                "{\"url\": \"https://example.test/value\", \"quoted\": \"//https://example.test/quoted\" //https://example.test/comment\n}",
            ),
            (
                "server.conf",
                "url = \"https://example.test/value\"\nquoted = \"# https://example.test/quoted\"\n//https://example.test/comment\n",
            ),
        ];
        for (path, source) in cases {
            let document = PreviewText::for_path(source.into(), std::path::Path::new(path));
            let links: Vec<_> = document
                .links()
                .iter()
                .map(|range| &source[range.clone()])
                .collect();
            assert_eq!(links, ["https://example.test/comment"], "{path}");
            assert!(document.analysis().is_some(), "{path}");
        }
        for path in ["unknown.txt", "config.json5"] {
            let document = PreviewText::for_path(
                "# https://example.test/plain".into(),
                std::path::Path::new(path),
            );
            assert!(document.links().is_empty(), "{path}");
        }
    }

    #[test]
    fn projected_links_are_visual_only_until_exact_comment_analysis_arrives() {
        let source = "# https://пример.рф/путь\nurl: \"https://example.test/value\"\n";
        let document = PreviewText::for_path(source.into(), std::path::Path::new("config.yml"));
        let changed = "x https://пример.рф/путь\nurl: \"https://example.test/value\"\n";
        let mut pending = document.projected_for_test(changed.into());
        assert!(pending.analysis().is_none());
        assert_eq!(pending.links().len(), 1);
        assert!(pending.bytes() > PreviewText::new(changed.into()).bytes());
        // Имитируем отказ бюджета в сохранении временных диапазонов.
        pending.metadata.analysis = None;
        pending.metadata.hocon_usage_lenses = None;
        assert!(pending.links().is_empty());
        let exact = PreviewText::for_path(changed.into(), std::path::Path::new("config.yml"));
        assert!(exact.links().is_empty());
    }
}
