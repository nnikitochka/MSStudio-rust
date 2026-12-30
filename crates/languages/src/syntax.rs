//! Общие модели и ограниченный Tree-sitter query для анализаторов конфигов.

mod braces;
pub(crate) use braces::BraceIndex;
mod numeric;
pub use numeric::decimal_integer_range;
pub(crate) use numeric::is_decimal_literal;
mod projection;
pub use projection::Change as UnchangedRanges;
use projection::VisualEvidence;
mod folds;
pub(crate) use folds::FoldLanguage;
mod literal;
mod selection;
pub(crate) use selection::{LiteralEvidence, Structure};

use std::collections::BTreeSet;
use std::ops::{ControlFlow, Range};
use std::time::{Duration, Instant};

use tree_sitter::{
    Language, Node, ParseOptions, Parser, Query, QueryCursor, QueryCursorOptions, StreamingIterator,
};

pub(crate) const MAX_SOURCE_BYTES: usize = 1024 * 1024;
pub(crate) const PHASE_BUDGET: Duration = Duration::from_millis(250);
pub(crate) const MAX_HIGHLIGHTS: usize = 16_384;

/// Доказанные границы прямого элемента списка и его следующего соседа.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ListMember {
    pub list_start: u32,
    pub list_end: u32,
    pub first_item_start: u32,
    pub item_start: u32,
    pub next_item_start: Option<u32>,
}

/// Диапазоны всегда считаются в байтах UTF-8 исходного снимка.
#[derive(Debug)]
pub struct Analysis<H, D> {
    /// Отсортированные непересекающиеся диапазоны с подсветкой.
    pub highlights: Vec<Highlight<H>>,
    /// Диагностика, отсортированная по позиции в тексте.
    pub diagnostics: Vec<Diagnostic<D>>,
    pub(crate) structure: Structure,
    pub(crate) braces: BraceIndex,
    pub(crate) visual_evidence: VisualEvidence<D>,
}

impl<H, D> Default for Analysis<H, D> {
    fn default() -> Self {
        Self {
            highlights: Vec::new(),
            diagnostics: Vec::new(),
            structure: Structure::default(),
            braces: BraceIndex::default(),
            visual_evidence: VisualEvidence::default(),
        }
    }
}

impl<H, D> Analysis<H, D> {
    /// Точные диапазоны сворачивания, включая независимо подтверждённые
    /// участки неполного документа. Проекция подсветки не создаёт таких диапазонов.
    pub fn folds(&self) -> &crate::folding::FoldIndex {
        self.structure.folds()
    }

    /// Визуальные markers заголовков, включая перенос на ожидающую ревизию.
    /// В отличие от fold regions, временные markers не доказывают структуру.
    pub fn sticky_scopes(&self) -> &crate::folding::StickyIndex {
        if self.structure.folds().sticky().scopes().is_empty() {
            &self.visual_evidence.sticky
        } else {
            self.structure.folds().sticky()
        }
    }

    /// Публикация неполного анализа не должна стирать уже перенесённую
    /// геометрию заголовков. Вызывающая сторона обязана подтвердить ту же
    /// ревизию и отсутствие достоверного нового индекса; копируется только
    /// визуальный снимок, не структура, складки или диагностика.
    pub fn retain_visual_sticky(&mut self, markers: &crate::folding::StickyIndex) {
        if self.structure.folds().sticky().scopes().is_empty() {
            self.visual_evidence.sticky = markers.clone();
        }
    }

    /// Убираем области, пересекающие известную синтаксическую ошибку.
    /// Диапазоны всех лексически ошибочных токенов дополняют первую
    /// диагностику. Семантические ошибки здесь не являются препятствием.
    pub(crate) fn exclude_folds_at_ranges(
        &mut self,
        source: &str,
        ranges: impl IntoIterator<Item = Range<usize>>,
    ) {
        let mut ranges: Vec<_> = ranges.into_iter().collect();
        if ranges.is_empty() {
            return;
        }
        ranges.sort_unstable_by_key(|range| (range.start, range.end));
        let mut merged: Vec<Range<usize>> = Vec::new();
        for range in ranges {
            if let Some(last) = merged.last_mut()
                && range.start < last.end
            {
                last.end = last.end.max(range.end);
            } else {
                merged.push(range);
            }
        }
        let index = self.structure.folds().retaining(source, |range| {
            let first = merged.partition_point(|bad| {
                bad.end < range.start || (bad.end == range.start && !bad.is_empty())
            });
            !merged.get(first).is_some_and(|bad| {
                if bad.is_empty() {
                    range.start <= bad.start && bad.start <= range.end
                } else {
                    bad.start < range.end
                }
            })
        });
        self.structure.set_folds(index);
    }

    pub(crate) fn exclude_diagnosed_folds(&mut self, source: &str, syntax: impl Fn(&D) -> bool) {
        let ranges: Vec<_> = self
            .diagnostics
            .iter()
            .filter(|d| syntax(&d.kind))
            .map(|d| d.range.clone())
            .collect();
        self.exclude_folds_at_ranges(source, ranges);
    }

    /// Диапазоны узлов вокруг каретки, от внутреннего к внешнему.
    pub fn selection_ranges(&self, offset: usize) -> impl Iterator<Item = (Range<usize>, bool)> {
        self.structure.at(offset)
    }

    /// Независимое доказательство роли строкового значения. Не подтверждает
    /// корректность всего документа и не открывает структурные операции.
    pub fn literal_at(&self, offset: usize) -> Option<Range<usize>> {
        self.structure.literal_at(offset).filter(|range| {
            !self.diagnostics.iter().any(|diagnostic| {
                if diagnostic.range.is_empty() {
                    range.contains(&diagnostic.range.start)
                } else {
                    range.start < diagnostic.range.end && diagnostic.range.start < range.end
                }
            })
        })
    }

    /// Ближайший список и реальный следующий сосед непосредственного литерала.
    pub fn literal_list_member(&self, range: &Range<usize>) -> Option<ListMember> {
        self.structure.literal_list_member(range)
    }

    /// Внутренний доказанный список, содержащий исходную позицию.
    pub fn literal_list_at(&self, byte: usize) -> Option<Range<usize>> {
        self.structure.literal_list_at(byte)
    }

    /// Подтверждённые границы скаляров для визуальных направляющих,
    /// в том числе в корректной части документа с локальной ошибкой.
    pub fn visual_scalar_ranges(&self) -> impl Iterator<Item = Range<usize>> {
        self.structure.visual_scalar_ranges()
    }

    /// Полная структура доступна только для полностью разобранного снимка.
    /// Выделение может использовать корректные поддеревья неполного разбора.
    pub fn has_structure(&self) -> bool {
        self.structure.has_nodes()
    }

    /// Строки и многострочные скаляры — один токен, их внутренние
    /// переводы строк не могут образовывать новые структурные уровни.
    pub fn protected_scalar_ranges(&self) -> impl Iterator<Item = Range<usize>> {
        self.structure.protected_scalar_ranges()
    }

    pub fn selection_escapes(&self, offset: usize) -> [Option<Range<usize>>; 2] {
        self.structure.adjacent_escapes(offset)
    }

    /// Реальная скобка, соседняя с кареткой, и её противоположная позиция.
    pub fn adjacent_brace(&self, caret: usize) -> Option<(usize, Option<usize>)> {
        self.braces.adjacent(caret)
    }

    /// Точный диапазон числа, роль которого доказана существующим разбором.
    /// Проекция нейтральной правки переносит только это визуальное доказательство.
    pub fn has_numeric_value(&self, range: &Range<usize>) -> bool {
        let values = &self.visual_evidence.numbers;
        let index = values.partition_point(|value| (value.start as usize) < range.start);
        values.get(index).is_some_and(|value| {
            value.start as usize == range.start && value.end as usize == range.end
        })
    }

    pub(crate) fn set_numeric_values(&mut self, ranges: impl IntoIterator<Item = Range<usize>>) {
        self.visual_evidence.numbers = confirmed_numbers(ranges, &self.diagnostics);
    }

    /// Только визуальные ошибки; данные проекции не становятся результатом
    /// нового анализа и не должны использоваться для семантических действий.
    pub fn display_diagnostics(&self) -> &[Diagnostic<D>] {
        if self.diagnostics.is_empty() {
            &self.visual_evidence.errors
        } else {
            &self.diagnostics
        }
    }

    pub(crate) fn retain_visual_diagnostics(&mut self, keep: impl FnMut(&Diagnostic<D>) -> bool) {
        self.visual_evidence.errors.retain(keep);
    }

    /// У новой нулевой позиции из запоздавшего прохода нет собственных
    /// байтов, подтверждающих её перенос. Совпадение EOF или перевода строки
    /// не доказывает, что в новой версии всё ещё отсутствует конструкция.
    /// Удерживаем лишь ту же уже видимую точку (не давая ей права навигации).
    pub fn retain_elapsed_diagnostic_points(&mut self, previous: &[Diagnostic<D>])
    where
        D: Eq,
    {
        self.visual_evidence.errors.retain(|d| {
            if !d.range.is_empty() {
                return true;
            }
            let start = previous.partition_point(|p| p.range.start < d.range.start);
            previous[start..]
                .iter()
                .take_while(|p| p.range.start == d.range.start)
                .any(|p| p == d)
        });
    }

    /// Объём выделенной памяти результатов без исходного текста.
    pub fn bytes(&self) -> usize {
        self.highlights.capacity() * size_of::<Highlight<H>>()
            + self.diagnostics.capacity() * size_of::<Diagnostic<D>>()
            + self.structure.bytes()
            + self.braces.bytes()
            + self.visual_evidence.bytes()
    }
}

fn confirmed_numbers<D>(
    ranges: impl IntoIterator<Item = Range<usize>>,
    diagnostics: &[Diagnostic<D>],
) -> Vec<Range<u32>> {
    let mut values: Vec<_> = ranges
        .into_iter()
        .take(MAX_HIGHLIGHTS)
        .filter(|range| {
            !range.is_empty()
                && range.end <= MAX_SOURCE_BYTES
                && !diagnostics.iter().any(|d| {
                    if d.range.is_empty() {
                        range.contains(&d.range.start)
                    } else {
                        range.start < d.range.end && d.range.start < range.end
                    }
                })
        })
        .map(|range| range.start as u32..range.end as u32)
        .collect();
    values.sort_unstable_by_key(|range| (range.start, range.end));
    values.dedup();
    values
}

impl<H: Copy + Eq, D> Analysis<H, D> {
    /// Вызывать только после полной строгой проверки грамматики, если цвет
    /// Number в данном формате сам означает самостоятельное значение.
    pub(crate) fn set_numeric_highlights(&mut self, number: H) {
        let ranges = self
            .highlights
            .iter()
            .filter(|span| span.kind == number)
            .map(|span| span.range.clone());
        self.visual_evidence.numbers = confirmed_numbers(ranges, &self.diagnostics);
    }

    pub(crate) fn index_braces(&mut self, source: &str, punctuation: H) {
        self.braces = BraceIndex::build(
            self.highlights
                .iter()
                .filter(|token| token.kind == punctuation)
                .flat_map(|token| {
                    source[token.range.clone()].bytes().enumerate().filter_map(
                        move |(offset, symbol)| {
                            matches!(symbol, b'[' | b']' | b'{' | b'}')
                                .then_some((token.range.start + offset, symbol))
                        },
                    )
                }),
        );
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Highlight<K> {
    pub range: Range<usize>,
    pub kind: K,
}

/// Подтверждённая причина конкретного диагностического события. Не хранит
/// произвольные сообщения сторонних парсеров. Required-поле содержит
/// только ограниченный экранированный идентификатор конкретного пути.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DiagnosticReason {
    Extension(msstudio_extensions::Reason),
    Yaml(crate::yaml::YamlDiagnosticReason),
    Toml(crate::toml::TomlDiagnosticReason),
    Json(crate::json::JsonDiagnosticReason),
    Properties(crate::properties::PropertiesDiagnosticReason),
    Hocon(crate::hocon::HoconDiagnosticReason),
    Script(crate::script::ScriptDiagnosticReason),
    Provider(std::sync::Arc<crate::provider::ProviderDiagnostic>),
    Snbt(msstudio_codecs::nbt::NbtSnbtError),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic<K> {
    /// Точка в конце текста может иметь нулевую длину.
    pub range: Range<usize>,
    pub kind: K,
    pub reason: Option<DiagnosticReason>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HighlightError {
    ResourceLimit,
    Unavailable,
}

/// Грамматика и запрос неизменны; текст и парсер не хранятся между запусками.
pub(crate) struct Grammar {
    language: Language,
    query: Query,
    folding: Option<FoldLanguage>,
}

impl Grammar {
    pub(crate) fn new(
        language: Language,
        query: &str,
        folding: impl Into<Option<FoldLanguage>>,
    ) -> Option<Self> {
        let query = Query::new(&language, query).ok()?;
        Some(Self {
            language,
            query,
            folding: folding.into(),
        })
    }

    pub(crate) fn captures<K>(
        &self,
        source: &str,
        deadline: Instant,
        invalid_literals: &[Range<usize>],
        map: impl FnMut(&str, Node<'_>, &str) -> Option<Highlight<K>>,
    ) -> Result<(Vec<Highlight<K>>, Structure), HighlightError> {
        self.captures_with_tree(source, deadline, map, |root, _| {
            Ok(self.folding.map_or_else(Structure::default, |language| {
                Structure::from_tree(root, source, deadline, language, invalid_literals)
            }))
        })
    }

    /// Позволяет получить диагностику из того же дерева, что и подсветку,
    /// не возвращая дерево вызывающей стороне и не запуская второй разбор.
    pub(crate) fn captures_with_tree<K, T>(
        &self,
        source: &str,
        deadline: Instant,
        mut map: impl FnMut(&str, Node<'_>, &str) -> Option<Highlight<K>>,
        inspect: impl FnOnce(Node<'_>, &mut Vec<Highlight<K>>) -> Result<T, HighlightError>,
    ) -> Result<(Vec<Highlight<K>>, T), HighlightError> {
        let bytes = source.as_bytes();
        let tree = parse_tree(&self.language, source, deadline)?;

        let mut cursor = QueryCursor::new();
        cursor.set_match_limit(1024);
        let mut raw = Vec::new();
        {
            let mut progress = |_: &tree_sitter::QueryCursorState| check_deadline(deadline);
            let options = QueryCursorOptions::new().progress_callback(&mut progress);
            let mut captures =
                cursor.captures_with_options(&self.query, tree.root_node(), bytes, options);
            while let Some((matched, capture_index)) = captures.next() {
                if raw.len() == MAX_HIGHLIGHTS || Instant::now() >= deadline {
                    return Err(HighlightError::ResourceLimit);
                }
                let capture = matched.captures()[*capture_index];
                let capture_name = self.query.capture_names()[capture.index as usize];
                if let Some(span) = map(capture_name, capture.node, source)
                    && !span.range.is_empty()
                    && source.get(span.range.clone()).is_some()
                {
                    raw.push(span);
                }
            }
        }
        if cursor.did_exceed_match_limit() || Instant::now() >= deadline {
            return Err(HighlightError::ResourceLimit);
        }
        let metadata = inspect(tree.root_node(), &mut raw)?;
        Ok((raw, metadata))
    }
}

/// Ограниченный разбор общего CST, в том числе для явного Ctrl+Space.
pub(crate) fn parse_tree(
    language: &Language,
    source: &str,
    deadline: Instant,
) -> Result<tree_sitter::Tree, HighlightError> {
    let mut parser = Parser::new();
    parser
        .set_language(language)
        .map_err(|_| HighlightError::Unavailable)?;
    let mut progress = |_: &tree_sitter::ParseState| check_deadline(deadline);
    let options = ParseOptions::new().progress_callback(&mut progress);
    let bytes = source.as_bytes();
    parser
        .parse_with_options(
            &mut |offset, _| bytes.get(offset..).unwrap_or_default(),
            None,
            Some(options),
        )
        .filter(|_| Instant::now() < deadline)
        .ok_or(HighlightError::ResourceLimit)
}

fn check_deadline(deadline: Instant) -> ControlFlow<()> {
    if Instant::now() >= deadline {
        ControlFlow::Break(())
    } else {
        ControlFlow::Continue(())
    }
}

/// Запросы могут захватывать вложенные и совпадающие диапазоны. Объединяем
/// их по приоритету, чтобы UI мог искать диапазоны бинарным поиском.
pub(crate) fn disjoint_ranges<K: Copy + Eq>(
    raw: &[Highlight<K>],
    priority: impl Fn(K) -> u8,
) -> Result<Vec<Highlight<K>>, HighlightError> {
    if raw.len() > MAX_HIGHLIGHTS {
        return Err(HighlightError::ResourceLimit);
    }
    let mut endpoints = Vec::with_capacity(raw.len() * 2);
    for (index, span) in raw.iter().enumerate() {
        endpoints.push((span.range.start, true, index));
        endpoints.push((span.range.end, false, index));
    }
    endpoints.sort_unstable();

    let mut active = BTreeSet::<(u8, usize)>::new();
    let mut result: Vec<Highlight<K>> = Vec::new();
    let mut previous = 0;
    for (position, starts, index) in endpoints {
        if previous < position
            && let Some(&(_, active_index)) = active.last()
        {
            let kind = raw[active_index].kind;
            if let Some(last) = result.last_mut()
                && last.kind == kind
                && last.range.end == previous
            {
                last.range.end = position;
            } else {
                if result.len() == MAX_HIGHLIGHTS {
                    return Err(HighlightError::ResourceLimit);
                }
                result.push(Highlight {
                    range: previous..position,
                    kind,
                });
            }
        }
        let entry = (priority(raw[index].kind), index);
        if starts {
            active.insert(entry);
        } else {
            active.remove(&entry);
        }
        previous = position;
    }
    Ok(result)
}

#[cfg(test)]
mod folding_tests;

#[cfg(test)]
mod sticky_tests;
