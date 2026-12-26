//! Виртуальная JSON-проекция: номера полного раскрытого представления и
//! компактные интервалы видимых строк, без сериализации всего документа.
use std::collections::{HashMap, HashSet};

use msstudio::nbt::{NbtDocument, NodeId, TagKind};

pub(super) const ARRAY_PAGE: u32 = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) enum Row {
    Tag(NodeId),
    Close(NodeId),
    Element(NodeId, u32),
    Gap(NodeId, bool), // true — следующая порция
}

impl Row {
    pub fn node(self) -> NodeId {
        match self {
            Self::Tag(id) | Self::Close(id) | Self::Element(id, _) | Self::Gap(id, _) => id,
        }
    }
    pub fn selectable(self) -> bool {
        matches!(self, Self::Tag(_) | Self::Element(..))
    }
}

#[derive(Clone, Copy)]
pub(super) struct ArrayPage {
    pub start: u32,
    pub count: u32,
    pub total: u32,
}
impl ArrayPage {
    pub fn new(total: u32, requested: u32) -> Self {
        let last = total.saturating_sub(1) / ARRAY_PAGE;
        let start = requested.min(last) * ARRAY_PAGE;
        Self {
            start,
            count: (total - start).min(ARRAY_PAGE),
            total,
        }
    }
}

pub(super) fn container(kind: TagKind) -> bool {
    matches!(kind, TagKind::Compound | TagKind::List) || kind.is_array()
}

/// Одно число на реальный тег, а не на элемент примитивного массива.
/// Порядок арены DFS: дети уже посчитаны при обратном обходе.
pub(super) fn full_spans(doc: &NbtDocument) -> Box<[u32]> {
    let mut spans = vec![1; doc.node_count()];
    for id in (0..doc.node_count()).rev() {
        let node = doc.node(id as NodeId).unwrap();
        if node.child_count == 0 {
            continue;
        }
        spans[id] = if node.kind.is_array() {
            2 + node.child_count
        } else if matches!(node.kind, TagKind::Compound | TagKind::List) {
            2 + doc
                .children(id as NodeId)
                .map(|child| spans[child as usize])
                .sum::<u32>()
        } else {
            1
        };
    }
    spans.into_boxed_slice()
}

#[derive(Clone, Copy)]
struct Run {
    first: usize,
    row: Row,
    depth: u8,
    line: Option<u32>,
    count: u32,
    comma: bool,
    array_total: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct RowInfo {
    pub row: Row,
    pub depth: u8,
    pub line: Option<u32>,
    pub comma: bool,
}

#[derive(Default)]
pub(super) struct Projection {
    runs: Vec<Run>,
    // Только открывающие/скалярные реальные теги в порядке DFS.
    tags: Vec<(NodeId, usize)>,
    pub count: usize,
}

impl Projection {
    fn push(&mut self, row: Row, depth: u8, line: Option<u32>, comma: bool) {
        if let Row::Tag(id) = row {
            self.tags.push((id, self.runs.len()));
        }
        self.runs.push(Run {
            first: self.count,
            row,
            depth,
            line,
            count: 1,
            comma,
            array_total: 0,
        });
        self.count += 1;
    }

    pub fn build(
        doc: &NbtDocument,
        spans: &[u32],
        expanded: &HashSet<NodeId>,
        pages: &HashMap<NodeId, u32>,
    ) -> Self {
        struct Builder<'a> {
            projection: Projection,
            doc: &'a NbtDocument,
            spans: &'a [u32],
            expanded: &'a HashSet<NodeId>,
            pages: &'a HashMap<NodeId, u32>,
        }
        impl Builder<'_> {
            fn visit(&mut self, id: NodeId, depth: u8, line: u32, comma: bool) {
                let Some(node) = self.doc.node(id) else {
                    return;
                };
                let open =
                    node.child_count > 0 && container(node.kind) && self.expanded.contains(&id);
                self.projection
                    .push(Row::Tag(id), depth, Some(line), comma && !open);
                if !open {
                    return;
                }
                if node.kind.is_array() {
                    let page =
                        ArrayPage::new(node.child_count, self.pages.get(&id).copied().unwrap_or(0));
                    if page.start > 0 {
                        self.projection
                            .push(Row::Gap(id, false), depth + 1, None, false);
                    }
                    if page.count > 0 {
                        self.projection.runs.push(Run {
                            first: self.projection.count,
                            row: Row::Element(id, page.start),
                            depth: depth + 1,
                            line: Some(line + 1 + page.start),
                            count: page.count,
                            comma: false,
                            array_total: page.total,
                        });
                        self.projection.count += page.count as usize;
                    }
                    if page.start + page.count < page.total {
                        self.projection
                            .push(Row::Gap(id, true), depth + 1, None, false);
                    }
                } else {
                    let doc = self.doc;
                    let mut children = doc.children(id).peekable();
                    let mut child_line = line + 1;
                    while let Some(child) = children.next() {
                        self.visit(child, depth + 1, child_line, children.peek().is_some());
                        child_line += self.spans[child as usize];
                    }
                }
                self.projection.push(
                    Row::Close(id),
                    depth,
                    Some(line + self.spans[id as usize] - 1),
                    comma,
                );
            }
        }
        let mut builder = Builder {
            projection: Self::default(),
            doc,
            spans,
            expanded,
            pages,
        };
        builder.visit(doc.root(), 0, 1, false);
        builder.projection
    }

    pub fn row(&self, index: usize) -> Option<RowInfo> {
        if index >= self.count {
            return None;
        }
        let run = self.runs[self.runs.partition_point(|run| run.first <= index) - 1];
        let local = (index - run.first) as u32;
        if let Row::Element(id, start) = run.row {
            let index = start + local;
            return Some(RowInfo {
                row: Row::Element(id, index),
                depth: run.depth,
                line: run.line.map(|line| line + local),
                comma: index + 1 < run.array_total,
            });
        }
        Some(RowInfo {
            row: run.row,
            depth: run.depth,
            line: run.line,
            comma: run.comma,
        })
    }

    pub fn index(&self, row: Row) -> Option<usize> {
        let (_, start) = self.tags[self
            .tags
            .binary_search_by_key(&row.node(), |(id, _)| *id)
            .ok()?];
        if matches!(row, Row::Tag(_)) {
            return Some(self.runs[start].first);
        }
        for run in &self.runs[start + 1..] {
            if run.row == row {
                return Some(run.first);
            }
            if let (Row::Element(id, index), Row::Element(run_id, start)) = (row, run.row)
                && id == run_id
                && index >= start
                && index - start < run.count
            {
                return Some(run.first + (index - start) as usize);
            }
            // Элементы и пропуски непосредственно следуют за открывающим тегом массива.
            if !matches!(row, Row::Close(_)) && run.row.node() != row.node() {
                break;
            }
        }
        None
    }

    #[cfg(test)]
    pub fn run_count(&self) -> usize {
        self.runs.len()
    }
}
