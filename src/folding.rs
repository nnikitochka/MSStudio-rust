//! Semantic folding independent of GUI, syntax colors and text mutation.
//! Every region addresses the original UTF-8 snapshot; folded placeholders
//! are projection tokens, never edits or clipboard data.

use std::{
    cmp::Reverse,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use crate::editor_engine::{DocumentSnapshot, Revision};

mod projection;
mod sticky;
use sticky::StickyBuilder;
pub use sticky::{StickyIndex, StickyScope};
pub(crate) mod regions;
pub use projection::{FoldProjection, RowPart, VisualRow};

pub const MAX_FOLD_REGIONS: usize = 4096;
const MAX_LABEL_BYTES: usize = 512;
static NEXT_INDEX: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FoldKind {
    Object,
    Array,
    Table,
    Scalar,
    Comment,
    Region,
    Document,
    Heading,
    Paragraph,
    List,
    Quote,
    Fence,
    Link,
    FrontMatter,
}

/// The UI supplies translated plural forms; punctuation and excerpts are
/// language-independent. The default counts follow the actual IDEA builders.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CollectionStyle {
    JsonObject,
    JsonArray,
    YamlMapping,
    YamlBlockSequence,
    YamlFlowSequence,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MarkdownLabel {
    Heading(u8),
    OrderedList,
    UnorderedList,
    Quote,
    Table,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FoldLabel {
    /// Punctuation-only, e.g. `[...]`, `{...}`, `# ...`, or user-provided
    /// bounded source excerpt. Excerpts do not carry application strings.
    Fixed(&'static str),
    Text(Arc<str>),
    Collection {
        style: CollectionStyle,
        count: u32,
        prefix: Option<Arc<str>>,
    },
    Markdown {
        label: MarkdownLabel,
        excerpt: Arc<str>,
    },
}

impl FoldLabel {
    fn heap_bytes(&self) -> usize {
        match self {
            Self::Fixed(_) => 0,
            Self::Text(text) | Self::Markdown { excerpt: text, .. } => text.len(),
            Self::Collection { prefix, .. } => prefix.as_ref().map_or(0, |text| text.len()),
        }
    }

    fn valid(&self) -> bool {
        let text = match self {
            Self::Fixed(text) => Some(*text),
            Self::Text(text) | Self::Markdown { excerpt: text, .. } => Some(text.as_ref()),
            Self::Collection { prefix, .. } => prefix.as_deref(),
        };
        text.is_none_or(|text| text.len() <= MAX_LABEL_BYTES && !text.contains(['\n', '\r']))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FoldRegion {
    start: u32,
    end: u32,
    pub kind: FoldKind,
    pub label: FoldLabel,
}

impl FoldRegion {
    pub fn range(&self) -> Range<usize> {
        self.start as usize..self.end as usize
    }

    fn same_key(&self, other: &Self) -> bool {
        self.start == other.start && self.end == other.end && self.kind == other.kind
    }

    fn key(&self) -> (u32, Reverse<u32>) {
        (self.start, Reverse(self.end))
    }
}

/// Exact, sorted noncrossing region descriptors of a single analyzed source.
/// The snapshot owner is responsible for matching its revision before use.
#[derive(Clone, Debug, Default)]
pub struct FoldIndex {
    serial: u64,
    regions: Arc<[FoldRegion]>,
    sticky: StickyIndex,
}

impl FoldIndex {
    /// Correlation token for a concrete analysis index; copies retain it.
    pub fn token(&self) -> u64 {
        self.serial
    }

    pub fn regions(&self) -> &[FoldRegion] {
        &self.regions
    }

    pub fn sticky(&self) -> &StickyIndex {
        &self.sticky
    }

    pub fn bytes(&self) -> usize {
        self.sticky.bytes()
            + self.regions.len() * size_of::<FoldRegion>()
            + self
                .regions
                .iter()
                .map(|region| region.label.heap_bytes())
                .sum::<usize>()
    }

    pub(crate) fn shift(&mut self, offset: usize) {
        self.sticky.shift(offset);
        let Ok(offset) = u32::try_from(offset) else {
            self.regions = Arc::default();
            return;
        };
        if self
            .regions
            .iter()
            .any(|region| region.end.checked_add(offset).is_none())
        {
            self.regions = Arc::default();
            return;
        }
        for region in Arc::make_mut(&mut self.regions) {
            region.start += offset;
            region.end += offset;
        }
    }

    fn find(&self, region: &FoldRegion) -> Option<&FoldRegion> {
        self.regions
            .binary_search_by_key(&region.key(), FoldRegion::key)
            .ok()
            .map(|index| &self.regions[index])
            .filter(|candidate| candidate.same_key(region))
    }
}

/// Used in bounded analysis workers, not in frame rendering. A resource limit
/// drops folding evidence only, never the existing syntax/diagnostic result.
#[derive(Default)]
pub(crate) struct FoldBuilder {
    candidates: Vec<FoldRegion>,
    limited: bool,
    sticky: StickyBuilder,
}

impl FoldBuilder {
    pub(crate) fn push_sticky(&mut self, range: Range<usize>) {
        self.sticky.push(range);
    }

    pub(crate) fn push(&mut self, range: Range<usize>, kind: FoldKind, label: FoldLabel) {
        if self.limited || range.is_empty() || range.end > u32::MAX as usize || !label.valid() {
            return;
        }
        if self.candidates.len() == MAX_FOLD_REGIONS {
            self.limited = true;
            return;
        }
        self.candidates.push(FoldRegion {
            start: range.start as u32,
            end: range.end as u32,
            kind,
            label,
        });
    }

    pub(crate) fn finish(mut self, source: &str) -> FoldIndex {
        let sticky = self.sticky.finish(source);
        if self.limited {
            return FoldIndex {
                sticky,
                ..FoldIndex::default()
            };
        }
        // Syntax ranges are normally nested. Custom user markers can cross a
        // structural boundary; keep the earliest outer descriptor and omit the
        // crossing one. For identical ranges prefer actual language structure.
        self.candidates
            .retain(|region| source.get(region.range()).is_some());
        self.candidates
            .sort_by_key(|region| (region.key(), region.kind == FoldKind::Region));
        self.candidates
            .dedup_by(|left, right| left.start == right.start && left.end == right.end);
        let mut accepted: Vec<FoldRegion> = Vec::with_capacity(self.candidates.len());
        let mut parents: Vec<u32> = Vec::new();
        for candidate in self.candidates {
            while parents.last().is_some_and(|&end| end <= candidate.start) {
                parents.pop();
            }
            if parents.last().is_some_and(|&end| end < candidate.end) {
                continue;
            }
            parents.push(candidate.end);
            accepted.push(candidate);
        }
        FoldIndex {
            serial: NEXT_INDEX.fetch_add(1, Ordering::Relaxed),
            regions: accepted.into(),
            sticky,
        }
    }
}

/// Per opened document (not per global panel) user expansion choices.
/// A child stays collapsed when its parent is collapsed then expanded.
#[derive(Debug, Default)]
pub struct FoldState {
    revision: Option<Revision>,
    current: bool,
    index_serial: u64,
    collapsed: Vec<FoldRegion>,
}

impl FoldState {
    /// Publish only a complete exact analysis of `revision`. A changed region
    /// or missing proof is removed; projected syntax is not an index.
    pub fn install(&mut self, revision: Revision, index: &FoldIndex) {
        if self.revision != Some(revision) {
            self.collapsed.clear();
        } else {
            self.collapsed.retain_mut(|region| {
                if let Some(candidate) = index.find(region) {
                    *region = candidate.clone();
                    true
                } else {
                    false
                }
            });
        }
        self.revision = Some(revision);
        self.current = true;
        self.index_serial = index.serial;
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn is_current(&self, revision: Revision) -> bool {
        self.current && self.revision == Some(revision)
    }

    pub fn is_collapsed(&self, region: &FoldRegion) -> bool {
        self.collapsed
            .binary_search_by_key(&region.key(), FoldRegion::key)
            .is_ok_and(|index| self.collapsed[index].same_key(region))
    }

    /// No new fold can be created from stale/projected analysis. Explicit
    /// expansion/reveal is also available on a remapped pending projection.
    pub fn toggle(&mut self, revision: Revision, index: &FoldIndex, id: usize) -> bool {
        if !self.is_current(revision) || self.index_serial != index.serial {
            return false;
        }
        let Some(region) = index.regions.get(id) else {
            return false;
        };
        match self
            .collapsed
            .binary_search_by_key(&region.key(), FoldRegion::key)
        {
            Ok(position) => {
                self.collapsed.remove(position);
            }
            Err(position) => {
                self.collapsed.insert(position, region.clone());
            }
        }
        true
    }

    /// Reopen only this collapsed token (including a pending projection).
    /// Nested choices stay intact, unlike a navigation-driven reveal.
    pub fn expand_fold(&mut self, revision: Revision, range: Range<usize>) -> bool {
        if self.revision != Some(revision) {
            return false;
        }
        let count = self.collapsed.len();
        self.collapsed.retain(|region| region.range() != range);
        count != self.collapsed.len()
    }

    pub fn bytes(&self) -> usize {
        self.collapsed.capacity() * size_of::<FoldRegion>()
    }

    pub fn projection_reserve_bytes(&self) -> usize {
        FoldProjection::max_bytes(self.collapsed.len())
    }

    pub fn expand_at(&mut self, revision: Revision, source_offset: usize) -> bool {
        if self.revision != Some(revision) {
            return false;
        }
        let count = self.collapsed.len();
        self.collapsed.retain(|region| {
            !(region.range().start < source_offset && source_offset < region.range().end)
        });
        count != self.collapsed.len()
    }

    pub fn expand_region(&mut self, revision: Revision, range: Range<usize>) -> bool {
        if self.revision != Some(revision) {
            return false;
        }
        let count = self.collapsed.len();
        // An edit/match may intersect more than one collapsed component. A
        // zero-length edit strictly inside a fold also reveals its ancestors.
        self.collapsed.retain(|region| {
            let fold = region.range();
            !(fold.start < range.end && range.start < fold.end)
        });
        count != self.collapsed.len()
    }

    /// Carry only established user choices across an actual, exact contiguous
    /// TextBuffer edit (or conservative enclosing range of a batch). The
    /// caller supplies old source coordinates, not visual/placeholder offsets.
    /// Touched ranges and adjacent boundaries expand. Untouched bytes may keep
    /// their old projection pending analysis, but there are no new fold actions
    /// until `install` certifies their exact ranges in the new revision.
    pub fn rebase_edit(
        &mut self,
        from: Revision,
        to: Revision,
        old: Range<usize>,
        inserted_len: usize,
    ) {
        if self.revision != Some(from)
            || !from.same_document(to)
            || from == to
            || old.start > old.end
        {
            self.clear();
            return;
        }
        self.revision = Some(to);
        self.current = false;
        let (Ok(inserted), Ok(removed)) = (i64::try_from(inserted_len), i64::try_from(old.len()))
        else {
            self.clear();
            return;
        };
        let delta = inserted - removed;
        self.collapsed.retain_mut(|region| {
            let range = region.range();
            if old.end < range.start {
                let (Some(start), Some(end)) = (
                    i64::from(region.start)
                        .checked_add(delta)
                        .and_then(|n| u32::try_from(n).ok()),
                    i64::from(region.end)
                        .checked_add(delta)
                        .and_then(|n| u32::try_from(n).ok()),
                ) else {
                    return false;
                };
                region.start = start;
                region.end = end;
                true
            } else {
                old.start > range.end
            }
        });
    }

    pub fn projection(&self, snapshot: &DocumentSnapshot) -> Option<FoldProjection> {
        (self.revision == Some(snapshot.revision()))
            .then(|| FoldProjection::build(snapshot, &self.collapsed))
    }
}

/// Bound source excerpts independently of the size of the enclosing region.
/// Replace physical line separators in placeholders with spaces; the collapsed
/// projection has one visual row and the canonical source retains all bytes.
pub(crate) fn excerpt(text: &str, max_chars: usize, tail: usize) -> Arc<str> {
    let sanitize = |ch: char| if ch.is_control() { ' ' } else { ch };
    if max_chars == 0 {
        return Arc::from("");
    }
    if text.chars().take(max_chars + 1).count() <= max_chars {
        return text.chars().map(sanitize).collect::<String>().into();
    }
    let tail = tail.min(max_chars.saturating_sub(1));
    let mut result: String = text
        .chars()
        .take(max_chars - tail - 1)
        .map(sanitize)
        .collect();
    result.push('…');
    let suffix: Vec<_> = text.chars().rev().take(tail).map(sanitize).collect();
    result.extend(suffix.into_iter().rev());
    result.into()
}

#[cfg(test)]
mod tests;
