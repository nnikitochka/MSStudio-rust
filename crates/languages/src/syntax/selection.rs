//! Компактные диапазоны исходного текста. Используем уже построенное
//! дерево, не держим Tree-sitter в памяти открытого документа.

use std::{cmp::Reverse, ops::Range, time::Instant};

use tree_sitter::Node;

use super::folds::{Collector, FoldLanguage};
use crate::folding::FoldIndex;

const MAX_NODES: usize = 16_384;
const NO_PARENT: u32 = u32::MAX;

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
    quoted: bool,
    yaml_literal: bool,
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
    ) -> Self {
        let complete = !root.has_error();
        let yaml = matches!(language, FoldLanguage::Yaml);
        let mut folds = (complete || yaml).then(|| Collector::new(language, root));
        let mut ranges = Vec::new();
        let mut escapes = Vec::new();
        let mut multiline_plain = Vec::new();
        let mut yaml_literals = Vec::new();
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
            if !complete && yaml {
                let depth = walk.depth();
                if recovery_depth.is_some_and(|ancestor| depth <= ancestor) {
                    recovery_depth = None;
                }
                if recovery_depth.is_none() && (node.is_error() || node.is_missing()) {
                    recovery_depth = Some(depth);
                    if let Some(folds) = &mut folds {
                        folds.interrupt();
                    }
                }
            }
            let reliable = valid && recovery_depth.is_none();
            if reliable {
                if let Some(folds) = &mut folds {
                    folds.visit(source, node);
                }
                if yaml && let Some(range) = crate::yaml::literal_value::range(node, source) {
                    yaml_literals.push(range);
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
                    structure.mark_yaml_literals(yaml_literals);
                    if Instant::now() >= deadline {
                        return Self::default();
                    }
                    if let Some(folds) = folds {
                        structure.folds = folds.finish(source);
                    }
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
                yaml_literal: false,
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

    // Один бит в уже существующем Span: дополнительный индекс значений
    // не удерживается между анализами и не увеличивает размер узла.
    fn mark_yaml_literals(&mut self, ranges: Vec<Range<usize>>) {
        for range in ranges {
            let key = (range.start as u32, Reverse(range.end as u32));
            if let Ok(index) = self
                .nodes
                .binary_search_by_key(&key, |node| (node.start, Reverse(node.end)))
            {
                self.nodes[index].yaml_literal = true;
            }
        }
    }

    pub(super) fn yaml_literal_at(&self, offset: usize) -> Option<Range<usize>> {
        let mut index = self
            .nodes
            .partition_point(|node| node.start as usize <= offset)
            .checked_sub(1);
        for _ in 0..=crate::yaml::literal_value::MAX_ANCESTORS {
            let node = self.nodes.get(index?)?;
            let range = node.start as usize..node.end as usize;
            if node.yaml_literal && range.contains(&offset) {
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

    /// Только локальные визуальные роли YAML. Не разрешают структурные
    /// операции над соседними неопределёнными участками документа.
    pub(super) fn yaml_visual_scalar_ranges(&self) -> impl Iterator<Item = Range<usize>> {
        self.visual_scalar_ranges()
    }

    fn visual_scalar_ranges(&self) -> impl Iterator<Item = Range<usize>> {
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
