//! Per-buffer folding choices and immutable sparse projection. No syntax work
//! or allocation proportional to source rows in the UI/presentation snapshot.
use crate::domain::{
    editor_engine::{DocumentSnapshot, EditorBuffer, Revision},
    folding::{FoldGroup, FoldIndex, FoldPlan, FoldProjection, FoldRegion, FoldState},
};
use std::{ops::Range, sync::Arc};

#[derive(Clone)]
pub struct FoldView {
    pub revision: Revision,
    pub index: FoldIndex,
    pub projection: Arc<FoldProjection>,
    pub current: bool,
}

impl FoldView {
    pub fn is_collapsed(&self, region: &FoldRegion) -> bool {
        self.projection.is_effective(region)
    }
}

#[derive(Default)]
pub(super) struct BufferFolds {
    state: FoldState,
    view: Option<FoldView>,
}
impl BufferFolds {
    pub(super) fn new(snapshot: &DocumentSnapshot, index: Option<&FoldIndex>) -> Self {
        let mut folds = Self::default();
        folds.install(snapshot, index);
        folds
    }
    pub(super) fn view(&self) -> Option<&FoldView> {
        self.view.as_ref()
    }
    pub(super) fn install(&mut self, snapshot: &DocumentSnapshot, index: Option<&FoldIndex>) {
        let Some(index) = index.filter(|index| !index.regions().is_empty()) else {
            self.clear();
            return;
        };
        self.state.install(snapshot.revision(), index);
        self.publish(snapshot, index.clone());
    }
    fn clear(&mut self) {
        self.state.clear();
        self.view = None;
    }
    fn publish(&mut self, snapshot: &DocumentSnapshot, index: FoldIndex) {
        let Some(projection) = self.state.projection(snapshot) else {
            self.clear();
            return;
        };
        let current = self.state.is_current(snapshot.revision());
        if !current && projection.effective_regions().next().is_none() {
            self.clear();
            return;
        }
        self.view = Some(FoldView {
            revision: snapshot.revision(),
            index,
            projection: Arc::new(projection),
            current,
        });
    }
    fn refresh(&mut self, snapshot: &DocumentSnapshot) {
        if let Some(view) = &self.view {
            self.publish(snapshot, view.index.clone());
        }
    }
    pub(super) fn changed(&mut self, buffer: &EditorBuffer, from: Revision) {
        if self.view.is_none() {
            return;
        }
        if let Some(change) = buffer.change_from(from) {
            self.state.rebase_edit(
                change.from,
                change.to,
                change.old.clone(),
                change.inserted_len,
            );
            self.refresh(buffer.view());
        } else {
            self.clear();
        }
    }
    pub(super) fn reveal_offsets(
        &mut self,
        snapshot: &DocumentSnapshot,
        offsets: impl IntoIterator<Item = usize>,
    ) -> bool {
        let mut changed = false;
        for offset in offsets {
            changed |= self.state.expand_at(snapshot.revision(), offset);
        }
        if changed {
            self.refresh(snapshot);
        }
        changed
    }
    pub(super) fn reveal_range(
        &mut self,
        snapshot: &DocumentSnapshot,
        range: Range<usize>,
    ) -> bool {
        let changed = self.state.expand_region(snapshot.revision(), range);
        if changed {
            self.refresh(snapshot);
        }
        changed
    }
    pub(super) fn prepare_toggle(
        &self,
        revision: Revision,
        token: u64,
        id: usize,
    ) -> Option<(&FoldRegion, bool)> {
        let view = self.view.as_ref().filter(|view| {
            view.current && view.revision == revision && view.index.token() == token
        })?;
        let region = view.index.regions().get(id)?;
        // A collapsed ancestor hides this gutter marker, even when both
        // descriptors have exactly the same start byte.
        if view.projection.effective_regions().any(|ancestor| {
            let r = region.range();
            let a = ancestor.range();
            a != r && a.start <= r.start && r.end <= a.end
        }) {
            return None;
        }
        Some((region, !self.state.is_collapsed(region)))
    }
    pub(super) fn toggle(&mut self, snapshot: &DocumentSnapshot, id: usize) -> bool {
        let Some(view) = &self.view else {
            return false;
        };
        let changed = self.state.toggle(snapshot.revision(), &view.index, id);
        if changed {
            self.refresh(snapshot);
        }
        changed
    }
    fn current_group_view(
        &self,
        revision: Revision,
        token: u64,
        group: FoldGroup,
    ) -> Option<&FoldView> {
        let view = self.view.as_ref().filter(|view| {
            view.current && view.revision == revision && view.index.token() == token
        })?;
        if let FoldGroup::Subtree(region) = group {
            self.prepare_toggle(revision, token, region as usize)?;
        }
        Some(view)
    }

    pub(super) fn group_changes(
        &self,
        revision: Revision,
        token: u64,
        group: FoldGroup,
        selection: Range<usize>,
        collapse: bool,
        permits: impl Fn(Range<usize>) -> bool,
    ) -> bool {
        self.current_group_view(revision, token, group)
            .is_some_and(|view| {
                self.state
                    .group_changes(revision, &view.index, group, selection, collapse, permits)
            })
    }

    pub(super) fn plan_group(
        &self,
        revision: Revision,
        token: u64,
        group: FoldGroup,
        selection: Range<usize>,
        collapse: bool,
    ) -> Option<FoldPlan> {
        let view = self.current_group_view(revision, token, group)?;
        self.state
            .plan_group(revision, &view.index, group, selection, collapse)
    }

    pub(super) fn apply_group(&mut self, snapshot: &DocumentSnapshot, plan: FoldPlan) -> bool {
        if self.state.apply_group(plan) {
            self.refresh(snapshot);
            true
        } else {
            false
        }
    }

    pub(super) fn expand(&mut self, snapshot: &DocumentSnapshot, range: Range<usize>) -> bool {
        let Some(view) = &self.view else {
            return false;
        };
        if view.revision != snapshot.revision()
            || !view
                .projection
                .effective_regions()
                .any(|region| region.range() == range)
        {
            return false;
        }
        let changed = self.state.expand_fold(snapshot.revision(), range);
        if changed {
            self.refresh(snapshot);
        }
        changed
    }
    pub(super) fn bytes(&self) -> usize {
        self.state.bytes()
            + self.view.as_ref().map_or(0, |view| {
                view.projection
                    .bytes()
                    .max(self.state.projection_reserve_bytes())
                    + if view.current { 0 } else { view.index.bytes() }
            })
    }
    /// A parent expansion may make every previously collapsed child effective.
    /// Reserve that worst-case additional state before changing the view.
    pub(super) fn toggle_headroom(&self) -> usize {
        self.state.bytes() + 2048
    }
}
