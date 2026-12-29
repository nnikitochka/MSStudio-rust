//! Компактные диапазоны исходного текста. Используем уже построенное
//! дерево, не держим Tree-sitter в памяти открытого документа.

use std::{cmp::Reverse, ops::Range, time::Instant};

use tree_sitter::Node;

use super::{
    ListMember,
    folds::{Collector, FoldLanguage},
};
use crate::folding::FoldIndex;

const MAX_NODES: usize = 16_384;
const NO_PARENT: u32 = u32::MAX;
const MAX_LITERAL_ANCESTORS: usize = 32;
const NO_LIST: u16 = u16::MAX;
const LIST_CONTAINER: u16 = u16::MAX - 1;
const LIST_TRIVIA: u16 = u16::MAX - 2;
const _: () = assert!(MAX_NODES < LIST_TRIVIA as usize);
const _: () = assert!(size_of::<Span>() == 16);

#[derive(Debug, Default)]
pub(crate) struct Structure {
    nodes: Vec<Span>,
    // Соответствие всего снимка грамматике не следует из наличия отдельных
    // достоверных поддеревьев. Частичные визуальные данные не открывают
    // семантические операции над документом целиком.
    complete: bool,
    escapes: Vec<Range<u32>>,
    multiline_plain: Vec<Range<u32>>,
    folds: FoldIndex,
}

#[derive(Debug)]
struct Span {
    start: u32,
    end: u32,
    parent: u32,
    list: u16,
    quoted: bool,
    literal: bool,
}

pub(crate) struct LiteralEvidence {
    range: Range<usize>,
    list_start: u32,
}

impl LiteralEvidence {
    pub(crate) fn new(range: Range<usize>, list_start: Option<usize>) -> Self {
        Self {
            range,
            list_start: list_start.map_or(NO_PARENT, |start| start as u32),
        }
    }
}

impl From<Range<usize>> for LiteralEvidence {
    fn from(range: Range<usize>) -> Self {
        Self::new(range, None)
    }
}

impl Structure {
    pub(crate) fn record(
        ranges: &mut Vec<(Range<usize>, bool)>,
        range: Range<usize>,
        quoted: bool,
    ) {
        if ranges.len() <= MAX_NODES && !range.is_empty() {
            ranges.push((range, quoted));
        }
    }

    pub(crate) fn from_tree(
        root: Node<'_>,
        source: &str,
        deadline: Instant,
        language: FoldLanguage,
        invalid_literals: &[Range<usize>],
    ) -> Self {
        let complete = !root.has_error();
        let mut folds = Collector::new(language, root);
        let mut ranges = Vec::new();
        let mut escapes = Vec::new();
        let mut multiline_plain = Vec::new();
        let mut literals = Vec::new();
        let mut lists = Vec::new();
        let mut comments = Vec::new();
        let mut recovery_depth = None;
        let mut walk = root.walk();
        loop {
            let node = walk.node();
            if Instant::now() >= deadline || ranges.len() + escapes.len() >= MAX_NODES {
                return Self::default();
            }
            let valid = !node.has_error() && !node.is_missing();
            // Даже корректный дочерний узел внутри ERROR — результат
            // восстановления синтаксиса, а не доказанная граница группы.
            if !complete {
                let depth = walk.depth();
                if recovery_depth.is_some_and(|ancestor| depth <= ancestor) {
                    recovery_depth = None;
                }
                if recovery_depth.is_none() && (node.is_error() || node.is_missing()) {
                    recovery_depth = Some(depth);
                    folds.interrupt();
                }
            }
            let reliable = valid && recovery_depth.is_none();
            if reliable {
                if node.is_extra() && node.kind() == "comment" {
                    comments.push(node.byte_range());
                }
                folds.visit(source, node);
                if let Some(range) = super::literal::range(language, node, source, invalid_literals)
                {
                    let list = match language {
                        FoldLanguage::Yaml => crate::yaml::literal_value::list_start(node),
                        FoldLanguage::Json | FoldLanguage::Toml => node
                            .parent()
                            .filter(|parent| parent.kind() == "array")
                            .map(|parent| parent.start_byte()),
                    };
                    literals.push(LiteralEvidence::new(range, list));
                }
                let list = match language {
                    FoldLanguage::Yaml => matches!(node.kind(), "block_sequence" | "flow_sequence"),
                    FoldLanguage::Json | FoldLanguage::Toml => node.kind() == "array",
                };
                if list {
                    lists.push(node.byte_range());
                }
            }
            if reliable
                && matches!(node.kind(), "plain_scalar" | "block_scalar")
                && node.start_position().row < node.end_position().row
            {
                let range = node.byte_range();
                multiline_plain.push(range.start as u32..range.end as u32);
            }
            if reliable && node.kind() == "escape_sequence" {
                escapes.push(node.byte_range());
            } else if reliable && node.is_named() && node.kind() != "string_content" {
                let quoted = matches!(
                    node.kind(),
                    "string" | "quoted_key" | "single_quote_scalar" | "double_quote_scalar"
                );
                ranges.push((node.byte_range(), quoted));
            }
            if walk.goto_first_child() {
                continue;
            }
            while !walk.goto_next_sibling() {
                if !walk.goto_parent() {
                    let mut structure = Self::from_ranges(ranges);
                    structure.complete = complete;
                    structure.set_escapes(escapes);
                    structure.multiline_plain = multiline_plain;
                    structure.mark_lists(lists);
                    for comment in comments {
                        if let Some(index) = structure.range_index(&comment) {
                            structure.nodes[index].list = LIST_TRIVIA;
                        }
                    }
                    structure.mark_literals(literals);
                    if Instant::now() >= deadline {
                        return Self::default();
                    }
                    structure.folds = folds.finish(source);
                    return structure;
                }
            }
        }
    }

    pub(crate) fn from_ranges(ranges: Vec<(Range<usize>, bool)>) -> Self {
        Self::from_inspected_ranges(ranges, true)
    }

    pub(crate) fn from_inspected_ranges(
        mut ranges: Vec<(Range<usize>, bool)>,
        complete: bool,
    ) -> Self {
        if ranges.len() > MAX_NODES {
            return Self::default();
        }
        ranges.retain(|(range, _)| !range.is_empty() && range.end <= u32::MAX as usize);
        ranges.sort_unstable_by_key(|(range, quoted)| (range.start, Reverse(range.end), !quoted));
        ranges.dedup_by(|a, b| a.0 == b.0);
        let mut nodes: Vec<Span> = Vec::with_capacity(ranges.len());
        let mut parent = NO_PARENT;
        for (range, quoted) in ranges {
            let start = range.start as u32;
            let end = range.end as u32;
            while let Some(previous) = nodes.get(parent as usize) {
                if previous.end >= end {
                    break;
                }
                if previous.end > start {
                    // Синтаксические диапазоны образуют дерево. Частичный
                    // перехлёст не является границей родительского узла.
                    return Self::default();
                }
                parent = previous.parent;
            }
            let index = nodes.len() as u32;
            nodes.push(Span {
                start,
                end,
                parent,
                quoted,
                literal: false,
                list: NO_LIST,
            });
            parent = index;
        }
        Self {
            nodes,
            complete,
            escapes: Vec::new(),
            multiline_plain: Vec::new(),
            folds: FoldIndex::default(),
        }
    }

    fn range_index(&self, range: &Range<usize>) -> Option<usize> {
        let key = (range.start as u32, Reverse(range.end as u32));
        self.nodes
            .binary_search_by_key(&key, |node| (node.start, Reverse(node.end)))
            .ok()
    }

    // Роли используют свободное место в уже существующем Span;
    // отдельного индекса списков между разборами не остаётся.
    pub(crate) fn mark_literals(
        &mut self,
        ranges: impl IntoIterator<Item = impl Into<LiteralEvidence>>,
    ) {
        for evidence in ranges {
            let evidence = evidence.into();
            if let Some(index) = self.range_index(&evidence.range) {
                let owner = self
                    .list_owner(self.nodes[index].parent, evidence.list_start)
                    .unwrap_or(NO_LIST);
                let node = &mut self.nodes[index];
                node.literal = true;
                node.list = owner;
            }
        }
    }

    fn list_owner(&self, mut index: u32, start: u32) -> Option<u16> {
        if start == NO_PARENT {
            return None;
        }
        // Точный контейнер дал парсер; нельзя подставить внешний список,
        // если границы внутреннего не подтвердились после восстановления.
        for _ in 0..MAX_LITERAL_ANCESTORS {
            let node = self.nodes.get(index as usize)?;
            if node.start < start {
                return None;
            }
            if node.start == start && node.list == LIST_CONTAINER {
                return Some(index as u16);
            }
            index = node.parent;
        }
        None
    }

    pub(crate) fn mark_lists(&mut self, ranges: impl IntoIterator<Item = Range<usize>>) {
        for range in ranges {
            if let Some(index) = self.range_index(&range) {
                self.nodes[index].list = LIST_CONTAINER;
            }
        }
    }

    pub(super) fn literal_list_at(&self, byte: usize) -> Option<Range<usize>> {
        let mut index = self
            .nodes
            .partition_point(|node| node.start as usize <= byte)
            .checked_sub(1)? as u32;
        for _ in 0..MAX_LITERAL_ANCESTORS {
            let node = self.nodes.get(index as usize)?;
            if node.list == LIST_CONTAINER && byte < node.end as usize {
                return Some(node.start as usize..node.end as usize);
            }
            index = node.parent;
        }
        None
    }

    pub(super) fn literal_list_member(&self, range: &Range<usize>) -> Option<ListMember> {
        let literal = &self.nodes[self.range_index(range)?];
        let list = u32::from(literal.list);
        let container = self.nodes.get(list as usize)?;
        let mut item = literal;
        for _ in 0..MAX_LITERAL_ANCESTORS {
            if item.parent == list {
                // Уходим за всё поддерево, в том числе за составную
                // обёртку YAML. Если сосед не был разобран как литерал,
                // его позиция всё равно не даст перескочить через него.
                let mut next = self.nodes.partition_point(|node| node.start < item.end);
                while let Some(node) = self.nodes.get(next)
                    && node.parent == list
                    && node.list == LIST_TRIVIA
                {
                    next += 1;
                }
                let first = self.nodes[list as usize + 1..]
                    .iter()
                    .take_while(|node| node.start < container.end)
                    .find(|node| node.parent == list && node.list != LIST_TRIVIA)?;
                return Some(ListMember {
                    list_start: container.start,
                    list_end: container.end,
                    first_item_start: first.start,
                    item_start: item.start,
                    next_item_start: self
                        .nodes
                        .get(next)
                        .filter(|node| node.parent == list)
                        .map(|node| node.start),
                });
            }
            item = self.nodes.get(item.parent as usize)?;
        }
        None
    }

    pub(super) fn literal_at(&self, offset: usize) -> Option<Range<usize>> {
        let mut index = self
            .nodes
            .partition_point(|node| node.start as usize <= offset)
            .checked_sub(1);
        for _ in 0..=MAX_LITERAL_ANCESTORS {
            let node = self.nodes.get(index?)?;
            let range = node.start as usize..node.end as usize;
            if node.literal && range.contains(&offset) {
                return Some(range);
            }
            index = (node.parent != NO_PARENT).then_some(node.parent as usize);
        }
        None
    }

    pub(crate) fn set_escapes(&mut self, escapes: impl IntoIterator<Item = Range<usize>>) {
        // Лексический слой уже ограничивает число диапазонов, здесь
        // оставляем собственный предел независимо от источника.
        self.escapes = escapes
            .into_iter()
            .filter(|range| !range.is_empty() && range.end <= u32::MAX as usize)
            .take(MAX_NODES)
            .map(|range| range.start as u32..range.end as u32)
            .collect();
        self.escapes
            .sort_unstable_by_key(|range| (range.start, range.end));
        self.escapes.dedup();
    }

    pub(crate) fn shift(&mut self, offset: usize) {
        self.folds.shift(offset);
        let offset = offset as u32;
        for node in &mut self.nodes {
            node.start += offset;
            node.end += offset;
        }
        for range in self.escapes.iter_mut().chain(&mut self.multiline_plain) {
            range.start += offset;
            range.end += offset;
        }
    }

    pub(super) fn at(&self, offset: usize) -> impl Iterator<Item = (Range<usize>, bool)> {
        let mut index = self
            .nodes
            .partition_point(|node| node.start as usize <= offset)
            .checked_sub(1);
        std::iter::from_fn(move || {
            let node = &self.nodes[index?];
            index = (node.parent != NO_PARENT).then_some(node.parent as usize);
            Some((node.start as usize..node.end as usize, node.quoted))
        })
        .filter(move |(range, _)| range.contains(&offset))
    }

    pub(super) fn adjacent_escapes(&self, offset: usize) -> [Option<Range<usize>>; 2] {
        let index = self
            .escapes
            .partition_point(|range| range.end as usize <= offset);
        [
            index.checked_sub(1).and_then(|i| self.escapes.get(i)),
            self.escapes.get(index),
        ]
        .map(|range| range.map(|range| range.start as usize..range.end as usize))
    }

    pub(super) fn has_nodes(&self) -> bool {
        self.complete && !self.nodes.is_empty()
    }

    pub(super) fn protected_scalar_ranges(&self) -> impl Iterator<Item = Range<usize>> {
        self.visual_scalar_ranges().filter(|_| self.complete)
    }

    /// Только локальные визуальные роли доказанных скаляров. Не разрешают
    /// структурные операции над соседними неопределёнными участками.
    pub(super) fn visual_scalar_ranges(&self) -> impl Iterator<Item = Range<usize>> {
        self.nodes
            .iter()
            .filter(|node| node.quoted)
            .map(|node| node.start as usize..node.end as usize)
            .chain(
                self.multiline_plain
                    .iter()
                    .map(|range| range.start as usize..range.end as usize),
            )
    }

    pub(crate) fn set_folds(&mut self, folds: FoldIndex) {
        self.folds = folds;
    }

    pub(super) fn folds(&self) -> &FoldIndex {
        &self.folds
    }

    pub(super) fn bytes(&self) -> usize {
        self.nodes.capacity() * size_of::<Span>()
            + (self.escapes.capacity() + self.multiline_plain.capacity()) * size_of::<Range<u32>>()
            + self.folds.bytes()
    }
}
