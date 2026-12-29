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

#[test]
fn editor_popup_caps_commands_to_current_editability_selection_and_fold_identity() {
    use crate::{
        localization::Key,
        presentation::{EditorFoldGroup, EditorMenuEntry, EditorPopupOwner},
    };
    fn labels(entries: &[EditorMenuEntry]) -> Vec<Key> {
        entries
            .iter()
            .filter_map(|entry| match entry {
                EditorMenuEntry::Command { label, .. } | EditorMenuEntry::Submenu(label, _) => {
                    Some(*label)
                }
                EditorMenuEntry::Separator => None,
            })
            .collect()
    }
    fn folds(entries: &[EditorMenuEntry]) -> Vec<Key> {
        labels(entries)
            .into_iter()
            .filter(|key| {
                matches!(
                    key,
                    Key::FoldExpand | Key::FoldCollapse | Key::EditorMenuFoldCollapseAll
                )
            })
            .collect()
    }
    let (mut state, id) = setup();
    let document = state.model().editor.document.unwrap();
    let owner = EditorPopupOwner::from_document(&document).unwrap();
    let view = document.folding.as_ref().unwrap();
    let root = view
        .index
        .regions()
        .iter()
        .find(|region| {
            matches!(&region.label, crate::domain::folding::FoldLabel::Collection {
            prefix: Some(prefix), ..
        } if prefix.as_ref() == "root: ")
        })
        .unwrap()
        .range();
    let before = state.editor_popup_entries(&document, owner, false, Some(&root));
    assert!(!labels(&before).contains(&Key::EditorMenuCopy));
    assert!(folds(&before) == [Key::FoldCollapse, Key::EditorMenuFoldCollapseAll]);
    let inside = TEXT.find("second").unwrap();
    state.apply_editor_batch(
        owner.batch(vec![EditorInput::SetSelection {
            anchor: inside,
            head: inside + 3,
        }]),
        Instant::now(),
    );
    let selected = state.model().editor.document.unwrap();
    let guarded = state.editor_popup_entries(&selected, owner, false, Some(&root));
    assert!(folds(&guarded).is_empty());
    assert_eq!(toggle(&mut state, id), Effect::None);
    let from_outside = state.editor_popup_entries(&selected, owner, true, Some(&root));
    assert!(folds(&from_outside) == [Key::FoldCollapse, Key::EditorMenuFoldCollapseAll]);
    state.apply_editor_batch(
        owner.batch(vec![EditorInput::SetCaret {
            byte: 0,
            extend: false,
        }]),
        Instant::now(),
    );
    let token = view.index.token();
    assert_eq!(toggle(&mut state, id), Effect::Changed);
    let document = state.model().editor.document.unwrap();
    let after = state.editor_popup_entries(&document, owner, false, Some(&root));
    assert!(folds(&after) == [Key::FoldExpand]);
    state.apply_editor_batch(
        owner.batch(vec![EditorInput::SetSelection { anchor: 0, head: 6 }]),
        Instant::now(),
    );
    let mut document = state.model().editor.document.unwrap();
    let with_selection = state.editor_popup_entries(&document, owner, false, None);
    assert!(
        labels(&with_selection)[..3]
            == [
                Key::EditorMenuCut,
                Key::EditorMenuCopy,
                Key::EditorMenuPaste,
            ]
    );
    let outside = state.editor_popup_entries(&document, owner, true, None);
    assert!(labels(&outside)[0] == Key::EditorMenuPaste);
    document.editable = false;
    let read_only = state.editor_popup_entries(&document, owner, false, None);
    assert!(labels(&read_only)[0] == Key::EditorMenuCopy);
    assert!(!labels(&read_only).contains(&Key::EditorMenuCut));
    assert!(!labels(&read_only).contains(&Key::EditorMenuPaste));
    state.apply_editor_batch(
        owner.batch(vec![EditorInput::Insert("replaced".into())]),
        Instant::now(),
    );
    assert_eq!(
        state.dispatch(owner.group_action(token, EditorFoldGroup::ExpandAll)),
        Effect::None
    );
}

#[test]
fn menu_folds_real_regions_without_editing_each_supported_format() {
    use crate::{
        localization::Key,
        presentation::{EditorMenuEntry, EditorMenuIntent, EditorPopupOwner},
    };
    fn command(entries: &[EditorMenuEntry], key: Key) -> Action {
        entries
            .iter()
            .find_map(|entry| match entry {
                EditorMenuEntry::Command {
                    label,
                    intent: EditorMenuIntent::Dispatch(action),
                    enabled: true,
                    ..
                } if *label == key => Some(*action),
                _ => None,
            })
            .expect("доступна команда, соответствующая проекции секции")
    }
    let fixtures = [
        ("probe.yml", TEXT),
        ("probe.json", "{\n  \"items\": [\n    1,\n    2\n  ]\n}\n"),
        ("probe.toml", "[items]\nalpha = 1\nbeta = [1, 2]\n"),
        ("probe.conf", "items {\n  alpha = 1\n  beta = 2\n}\n"),
        (
            "probe.properties",
            "#region Items\nalpha=1\nbeta=2\n#endregion\n",
        ),
        ("probe.md", "# Items\n\nAlpha\n\n## More\n\nBeta\n"),
    ];
    for (name, text) in fixtures {
        let mut state = Presentation::default();
        let id = FileId::ServerProperties;
        assert!(state.workspace.insert_loaded(
            id,
            LoadedDocument::new(text.into(), Ok(None), Path::new(name))
        ));
        let view = || panic!("не найден редактор или реальная область в {name}");
        let document = state.model().editor.document.unwrap_or_else(view);
        let owner = EditorPopupOwner::from_document(&document).unwrap();
        let range = document
            .folding
            .as_ref()
            .and_then(|view| view.index.regions().last())
            .unwrap_or_else(|| panic!("не найдена область в {name}"))
            .range();
        let entries = state.editor_popup_entries(&document, owner, false, Some(&range));
        assert_eq!(
            state.dispatch(command(&entries, Key::FoldCollapse)),
            Effect::Changed,
            "{name}"
        );
        let collapsed = state.model().editor.document.unwrap();
        assert!(
            collapsed
                .folding
                .as_ref()
                .unwrap()
                .projection
                .effective_regions()
                .any(|region| region.range() == range),
            "{name}"
        );
        let entries = state.editor_popup_entries(&collapsed, owner, false, Some(&range));
        assert_eq!(
            state.dispatch(command(&entries, Key::FoldExpand)),
            Effect::Changed,
            "{name}"
        );
        let expanded = state.model().editor.document.unwrap();
        assert_eq!(
            expanded
                .folding
                .unwrap()
                .projection
                .effective_regions()
                .count(),
            0,
            "{name}"
        );
        assert!(
            expanded
                .document
                .text
                .same_identity(&document.document.text),
            "{name}"
        );
        assert!(state.next_save(Instant::now(), true).0.is_none(), "{name}");
    }
}

#[test]
fn yaml_fold_commands_keep_proven_regions_usable_around_error() {
    use crate::{
        localization::Key,
        presentation::{EditorMenuEntry, EditorMenuIntent, EditorPopupOwner},
    };
    let source = "before:\n  items:\n    - one\n    - two\nbroken:\n  msg: 'first\n  continuation\n  last'\nafter:\n  items:\n    - three\n    - four\n";
    let mut state = Presentation::default();
    let id = FileId::ServerProperties;
    assert!(state.workspace.insert_loaded(
        id,
        LoadedDocument::new(source.into(), Ok(None), Path::new("probe.yml"))
    ));
    assert!(state.model().editor.syntax().unwrap().errors > 0);
    let original = state.model().editor.document.unwrap();
    let ranges: Vec<_> = original
        .folding
        .as_ref()
        .unwrap()
        .index
        .regions()
        .iter()
        .map(|region| region.range())
        .collect();
    assert_eq!(ranges.len(), 4);
    let command = |entries: &[EditorMenuEntry], key: Key| {
        entries
            .iter()
            .find_map(|entry| match entry {
                EditorMenuEntry::Command {
                    label,
                    intent: EditorMenuIntent::Dispatch(action),
                    enabled: true,
                    ..
                } if *label == key => Some(*action),
                _ => None,
            })
            .expect("доступна команда для достоверной секции")
    };
    for range in ranges {
        let document = state.model().editor.document.unwrap();
        let owner = EditorPopupOwner::from_document(&document).unwrap();
        let entries = state.editor_popup_entries(&document, owner, false, Some(&range));
        assert_eq!(
            state.dispatch(command(&entries, Key::FoldCollapse)),
            Effect::Changed
        );
        let collapsed = state.model().editor.document.unwrap();
        assert!(
            collapsed
                .folding
                .as_ref()
                .unwrap()
                .projection
                .effective_regions()
                .any(|region| region.range() == range)
        );
        let entries = state.editor_popup_entries(&collapsed, owner, false, Some(&range));
        assert_eq!(
            state.dispatch(command(&entries, Key::FoldExpand)),
            Effect::Changed
        );
        assert_eq!(
            state
                .model()
                .editor
                .document
                .unwrap()
                .folding
                .unwrap()
                .projection
                .effective_regions()
                .count(),
            0
        );
        assert!(state.model().editor.syntax().unwrap().errors > 0);
    }
    let after = state.model().editor.document.unwrap();
    assert!(after.document.text.same_identity(&original.document.text));
    assert!(state.next_save(Instant::now(), true).0.is_none());
}

#[test]
fn menu_has_direct_fold_commands_and_only_useful_global_collapse() {
    use crate::{
        localization::Key,
        presentation::{EditorMenuEntry, EditorMenuIntent, EditorPopupOwner},
    };
    fn commands(entries: &[EditorMenuEntry]) -> Vec<(Key, Action)> {
        entries
            .iter()
            .filter_map(|entry| match entry {
                EditorMenuEntry::Command {
                    label,
                    intent: EditorMenuIntent::Dispatch(action),
                    enabled: true,
                    ..
                } if matches!(
                    label,
                    Key::FoldCollapse | Key::FoldExpand | Key::EditorMenuFoldCollapseAll
                ) =>
                {
                    Some((*label, *action))
                }
                _ => None,
            })
            .collect()
    }
    let mut state = Presentation::default();
    let id = FileId::ServerProperties;
    let text = "alpha:\n  a: first\n  b: second\nbeta:\n  a: third\n  b: fourth\n";
    assert!(state.workspace.insert_loaded(
        id,
        LoadedDocument::new(text.into(), Ok(None), Path::new("probe.yml"))
    ));
    let document = state.model().editor.document.unwrap();
    let owner = EditorPopupOwner::from_document(&document).unwrap();
    let range = document.folding.as_ref().unwrap().index.regions()[0].range();
    let outside = commands(&state.editor_popup_entries(&document, owner, false, None));
    assert!(
        outside
            .iter()
            .map(|(key, _)| *key)
            .eq([Key::EditorMenuFoldCollapseAll])
    );
    let on_section = commands(&state.editor_popup_entries(&document, owner, false, Some(&range)));
    assert!(
        on_section
            .iter()
            .map(|(key, _)| *key)
            .eq([Key::FoldCollapse, Key::EditorMenuFoldCollapseAll])
    );
    assert_eq!(state.dispatch(on_section[0].1), Effect::Changed);
    let collapsed = state.model().editor.document.unwrap();
    let menu = commands(&state.editor_popup_entries(&collapsed, owner, false, Some(&range)));
    assert!(
        menu.iter()
            .map(|(key, _)| *key)
            .eq([Key::FoldExpand, Key::EditorMenuFoldCollapseAll])
    );
    assert_eq!(state.dispatch(menu[1].1), Effect::Changed);
    let all = state.model().editor.document.unwrap();
    assert_eq!(
        all.folding
            .as_ref()
            .unwrap()
            .projection
            .effective_regions()
            .count(),
        2
    );
    assert!(commands(&state.editor_popup_entries(&all, owner, false, None)).is_empty());
    assert!(all.document.text.same_identity(&document.document.text));
    assert!(state.next_save(Instant::now(), true).0.is_none());
}
