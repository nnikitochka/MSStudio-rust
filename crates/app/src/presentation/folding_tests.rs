use super::{Action, Effect, Presentation};
use crate::workspace::{EditorBatch, EditorInput, FileId, LoadedDocument};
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
    let i=view.index.regions().iter().position(|r| matches!(&r.label,crate::domain::folding::FoldLabel::Collection{prefix:Some(p),..} if p.as_ref()=="root: ")).unwrap();
    state.dispatch(Action::ToggleFold(
        id,
        model.epoch,
        model.generation,
        view.revision,
        view.index.token(),
        u32::try_from(i).unwrap(),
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
            u32::try_from(range.start).unwrap(),
            u32::try_from(range.end).unwrap()
        )),
        Effect::Changed
    );
    assert!(state.model().editor.document.unwrap().folding.is_none());
}
