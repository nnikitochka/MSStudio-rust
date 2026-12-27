//! Sparse line/byte mapping for disjoint effective collapsed regions. No
//! projected document string or per-physical-line table is allocated.
use std::ops::Range;

use super::FoldRegion;
use crate::editor_engine::{DocumentSnapshot, Revision};

#[derive(Debug)]
struct Hidden {
    region: FoldRegion,
    first: usize,
    last: usize,
    visual: usize,
    removed: usize,
}

#[derive(Debug)]
pub struct FoldProjection {
    revision: Revision,
    physical_rows: usize,
    removed_rows: usize,
    hidden: Vec<Hidden>,
}

impl FoldProjection {
    pub(super) fn build(snapshot: &DocumentSnapshot, collapsed: &[FoldRegion]) -> Self {
        let mut hidden: Vec<Hidden> = Vec::new();
        let mut removed_rows = 0;
        for region in collapsed {
            let range = region.range();
            // Nested choices remain in FoldState; only outer effective spans
            // are projected. A midline suffix is joined on the same row.
            if snapshot.text().get(range.clone()).is_none()
                || hidden
                    .last()
                    .is_some_and(|last| last.region.range().end > range.start)
            {
                continue;
            }
            let (Some(first), Some(last)) =
                (snapshot.line_at(range.start), snapshot.line_at(range.end))
            else {
                continue;
            };
            let visual = first - removed_rows;
            removed_rows += last - first;
            hidden.push(Hidden {
                region: region.clone(),
                first,
                last,
                visual,
                removed: removed_rows,
            });
        }
        Self {
            revision: snapshot.revision(),
            physical_rows: snapshot.line_count(),
            removed_rows,
            hidden,
        }
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }
    pub fn line_count(&self) -> usize {
        self.physical_rows - self.removed_rows
    }

    pub fn bytes(&self) -> usize {
        self.hidden.capacity() * size_of::<Hidden>()
    }

    pub(super) fn max_bytes(count: usize) -> usize {
        if count == 0 {
            0
        } else {
            (2 * count).max(4) * size_of::<Hidden>()
        }
    }

    pub fn effective_regions(&self) -> impl Iterator<Item = &FoldRegion> {
        self.hidden.iter().map(|fold| &fold.region)
    }

    /// The end line may still have a visible suffix on the same folded row.
    pub fn visual_row(&self, physical: usize) -> Option<usize> {
        if physical >= self.physical_rows {
            return None;
        }
        let index = self.hidden.partition_point(|fold| fold.first <= physical);
        Some(match index.checked_sub(1).map(|i| &self.hidden[i]) {
            Some(fold) if physical <= fold.last => fold.visual,
            Some(fold) => physical - fold.removed,
            None => physical,
        })
    }

    pub fn physical_row(&self, visual: usize) -> Option<usize> {
        if visual >= self.line_count() {
            return None;
        }
        let index = self.hidden.partition_point(|fold| fold.visual < visual);
        Some(
            if let Some(fold) = self.hidden.get(index).filter(|fold| fold.visual == visual) {
                fold.first
            } else {
                visual + index.checked_sub(1).map_or(0, |i| self.hidden[i].removed)
            },
        )
    }

    pub fn is_effective(&self, region: &FoldRegion) -> bool {
        self.hidden
            .binary_search_by_key(&region.range().start, |fold| fold.region.range().start)
            .is_ok_and(|index| self.hidden[index].region.same_key(region))
    }

    pub fn hidden_at(&self, source_offset: usize) -> Option<&FoldRegion> {
        let index = self
            .hidden
            .partition_point(|fold| fold.region.range().start < source_offset);
        index
            .checked_sub(1)
            .map(|i| &self.hidden[i].region)
            .filter(|region| source_offset < region.range().end)
    }

    /// The source spans and atomic placeholder tokens that share one visual
    /// logical row. The UI can wrap/measure them while using real source byte
    /// offsets for caret/selection/hit-test/clipboard. No placeholder text is
    /// returned as source text.
    pub fn row<'a>(&'a self, snapshot: &DocumentSnapshot, visual: usize) -> Option<VisualRow<'a>> {
        if snapshot.revision() != self.revision {
            return None;
        }
        let first = self.physical_row(visual)?;
        let begin = self.hidden.partition_point(|fold| fold.visual < visual);
        let end = self.hidden.partition_point(|fold| fold.visual <= visual);
        let folds = &self.hidden[begin..end];
        let last = folds.last().map_or(first, |fold| fold.last);
        let start = snapshot.line_range(first)?.start;
        let end = snapshot.line_range(last)?.end;
        Some(VisualRow {
            first,
            last,
            source: start..end,
            folds,
        })
    }
}

pub struct VisualRow<'a> {
    pub first: usize,
    pub last: usize,
    source: Range<usize>,
    folds: &'a [Hidden],
}

#[derive(Debug)]
pub enum RowPart<'a> {
    Source(Range<usize>),
    Placeholder(&'a FoldRegion),
}

impl<'a> VisualRow<'a> {
    pub fn parts(&self) -> impl Iterator<Item = RowPart<'a>> + '_ {
        let mut position = self.source.start;
        let end = self.source.end;
        let folds: &'a [Hidden] = self.folds;
        let mut remaining = folds.iter().peekable();
        let mut emitted = false;
        std::iter::from_fn(move || {
            if let Some(fold) = remaining.peek() {
                let range = fold.region.range();
                if position < range.start {
                    let source = position..range.start;
                    position = range.start;
                    emitted = true;
                    return Some(RowPart::Source(source));
                }
                let fold = remaining.next().expect("peeked region");
                position = range.end;
                emitted = true;
                return Some(RowPart::Placeholder(&fold.region));
            }
            if position < end || !emitted {
                let source = position.min(end)..end;
                position = end;
                emitted = true;
                return Some(RowPart::Source(source));
            }
            None
        })
    }
}
