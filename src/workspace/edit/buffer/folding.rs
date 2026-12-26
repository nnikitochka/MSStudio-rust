//! Per-buffer folding choices and immutable sparse projection. No syntax work
//! or allocation proportional to source rows in the UI/presentation snapshot.
use msstudio::{
    editor_engine::{DocumentSnapshot, EditorBuffer, Revision},
    folding::{FoldIndex, FoldProjection, FoldRegion, FoldState},
};
use std::{ops::Range, sync::Arc};

#[derive(Clone)]
pub(crate) struct FoldView {
    pub revision: Revision,
    pub index: FoldIndex,
    pub projection: Arc<FoldProjection>,
    pub current: bool,
}

impl FoldView {
    pub(crate) fn is_collapsed(&self, region: &FoldRegion) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        presentation::{Action, Effect, Presentation},
        workspace::{EditorBatch, EditorInput, FileId, LoadedDocument},
    };
    use std::{path::Path, time::Instant};
    const TEXT: &str = "prefix: a\nroot:\n  first: one\n  second: two\nother: yes\n";
    fn setup() -> (Presentation, FileId) {
        let mut state = Presentation::default();
        let id = FileId::ServerProperties;
        assert!(state.workspace.insert_loaded(
            id,
            LoadedDocument::new(TEXT.into(), Ok(None), Path::new("probe.yml"))
        ));
        (state, id)
    }
    fn toggle(state: &mut Presentation, id: FileId) -> Effect {
        let model = state.model().editor.document.unwrap();
        let view = model.folding.unwrap();
        let i=view.index.regions().iter().position(|r| matches!(&r.label,msstudio::folding::FoldLabel::Collection{prefix:Some(p),..} if p.as_ref()=="root: ")).unwrap();
        state.dispatch(Action::ToggleFold(
            id,
            model.epoch,
            model.generation,
            view.revision,
            view.index.token(),
            i,
        ))
    }
    #[test]
    fn typed_fold_is_visual_only_and_hidden_find_jump_reveals_exact_selection() {
        let (mut state, id) = setup();
        let before = state.workspace.document(id).unwrap().text;
        assert_eq!(toggle(&mut state, id), Effect::Changed);
        let model = state.model().editor.document.unwrap();
        let view = model.folding.unwrap();
        assert!(view.current);
        assert_eq!(view.projection.line_count(), 4);
        assert_eq!(view.projection.effective_regions().count(), 1);
        assert!(before.same_identity(&state.workspace.document(id).unwrap().text));
        assert!(state.next_save(Instant::now(), true).0.is_none());
        let start = TEXT.find("second").unwrap();
        let feedback = state.workspace.apply_editor_batch(
            EditorBatch {
                id,
                epoch: model.epoch,
                generation: model.generation,
                revision: view.revision,
                commands: vec![EditorInput::FindJump {
                    range: start..start + 6,
                    select: true,
                }],
            },
            Instant::now(),
        );
        assert!(feedback.changed && feedback.reveal_caret);
        let after = state.model().editor.document.unwrap();
        assert_eq!(
            after
                .folding
                .unwrap()
                .projection
                .effective_regions()
                .count(),
            0
        );
        assert_eq!(
            after.editor_buffer.unwrap().primary.range(),
            start..start + 6
        );
        assert!(before.same_identity(&after.document.text));
        assert!(state.next_save(Instant::now(), true).0.is_none());
    }
    #[test]
    fn exact_outside_edit_remaps_pending_fold_but_old_marker_action_is_rejected() {
        let (mut state, id) = setup();
        assert_eq!(toggle(&mut state, id), Effect::Changed);
        let model = state.model().editor.document.unwrap();
        let view = model.folding.unwrap();
        let old = view.projection.effective_regions().next().unwrap().range();
        let feedback = state.workspace.apply_editor_batch(
            EditorBatch {
                id,
                epoch: model.epoch,
                generation: model.generation,
                revision: view.revision,
                commands: vec![
                    EditorInput::SetCaret {
                        byte: 1,
                        extend: false,
                    },
                    EditorInput::Insert("x".into()),
                ],
            },
            Instant::now(),
        );
        assert!(feedback.text_changed);
        let pending = state.model().editor.document.unwrap();
        let folds = pending.folding.unwrap();
        assert!(!folds.current);
        assert_eq!(
            folds.projection.effective_regions().next().unwrap().range(),
            old.start + 1..old.end + 1
        );
        assert_eq!(
            &*pending.document.text,
            "pxrefix: a\nroot:\n  first: one\n  second: two\nother: yes\n"
        );
        assert_eq!(
            state.dispatch(Action::ToggleFold(
                id,
                model.epoch,
                model.generation,
                view.revision,
                view.index.token(),
                0
            )),
            Effect::None
        );
        let range = folds.projection.effective_regions().next().unwrap().range();
        assert_eq!(
            state.dispatch(Action::ExpandFold(
                id,
                pending.epoch,
                pending.generation,
                folds.revision,
                range.start,
                range.end
            )),
            Effect::Changed
        );
        assert!(state.model().editor.document.unwrap().folding.is_none());
    }
}
