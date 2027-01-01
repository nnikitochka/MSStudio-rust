use super::*;

const OTHER: Platform = Platform::Other;
const MAC: Platform = Platform::Mac;

fn ctrl(key: KeyCode) -> Binding {
    Binding::Stroke(Stroke {
        key,
        modifiers: Modifiers::CTRL,
    })
}

#[test]
fn standard_actions_use_unambiguous_platform_defaults() {
    let map = Keymap::default();
    for platform in [OTHER, MAC] {
        for &action in ActionId::ALL {
            for &binding in map.bindings(action, platform) {
                assert!(
                    map.conflict(action, platform, binding).is_none(),
                    "{platform:?}: {action:?} {binding:?}"
                );
            }
        }
    }
    assert_eq!(
        map.bindings(ActionId::ExpandSelection, OTHER),
        &[ctrl(KeyCode::W)]
    );
    assert_eq!(
        map.bindings(ActionId::CloseContent, OTHER),
        &[ctrl(KeyCode::F4)]
    );
    assert_eq!(
        map.bindings(ActionId::SearchEverywhere, OTHER),
        &[Binding::DoubleShift]
    );
}

#[test]
fn applying_and_resetting_a_binding_respects_overlapping_owners() {
    use ActionId::*;
    let mut map = Keymap::default();
    let chord = ctrl(KeyCode::W);
    assert_eq!(
        map.assign(CloseContent, OTHER, chord),
        Err(KeymapIssue::Conflict(ExpandSelection))
    );
    assert!(map.unbind(ExpandSelection, OTHER));
    assert_eq!(map.assign(CloseContent, OTHER, chord), Ok(true));
    assert_eq!(
        map.reset(ExpandSelection, OTHER),
        Err(KeymapIssue::Conflict(CloseContent))
    );
    assert!(map.bindings(ExpandSelection, OTHER).is_empty());
    assert_eq!(map.bindings(CloseContent, OTHER), &[chord]);
    assert_eq!(map.bindings(CloseContent, MAC), CloseContent.defaults(MAC));
    assert_eq!(map.reset(CloseContent, OTHER), Ok(true));
    assert_eq!(map.reset(ExpandSelection, OTHER), Ok(true));
    assert!(map.is_default());

    let undo = ctrl(KeyCode::Z);
    assert_eq!(map.conflict(Undo, OTHER, undo), None);
    assert_eq!(map.conflict(TreeUndo, OTHER, undo), None);
    assert_eq!(map.conflict(ColorsUndo, OTHER, undo), None);
}

#[test]
fn persistence_distinguishes_unbound_and_default_and_ignores_unknown_ids() {
    use ActionId::*;
    let mut map = Keymap::default();
    map.unbind(ExpandSelection, OTHER);
    map.assign(CloseContent, OTHER, ctrl(KeyCode::W)).unwrap();
    map.unbind(TerminalPaste, MAC);
    let mut json = serde_json::to_value(&map).unwrap();
    json["other"]["new_action"] = serde_json::Value::Bool(true);
    json["other"]["zoom_reset"] = serde_json::Value::String("повреждено".into());
    let restored: Keymap = serde_json::from_value(json).unwrap();
    assert_eq!(restored, map);

    let mut conflicted = serde_json::to_value(&map).unwrap();
    let close = conflicted["other"]["close_content"].clone();
    conflicted["other"]["switcher_next"] = close;
    let restored: Keymap = serde_json::from_value(conflicted).unwrap();
    assert!(restored.bindings(ExpandSelection, OTHER).is_empty());
    assert_eq!(restored.bindings(SwitcherNext, OTHER), &[ctrl(KeyCode::W)]);
    assert_eq!(
        restored.bindings(CloseContent, OTHER),
        CloseContent.defaults(OTHER)
    );
}

#[test]
fn keyboard_text_and_terminal_control_codes_are_not_remapped_by_accident() {
    use ActionId::*;
    let mut map = Keymap::default();
    for (action, chord) in [
        (TerminalCopy, ctrl(KeyCode::C)),
        (ToggleProject, ctrl(KeyCode::Z)),
        (OpenSettings, ctrl(KeyCode::V)),
        (
            Find,
            Binding::Stroke(Stroke {
                key: KeyCode::A,
                modifiers: Modifiers::NONE,
            }),
        ),
        (CloseContent, Binding::DoubleShift),
    ] {
        assert_eq!(map.assign(action, OTHER, chord), Err(KeymapIssue::Reserved));
    }
    assert!(map.is_default());
}

#[test]
fn terminal_select_all_is_the_only_contextual_ctrl_a_exception() {
    use ActionId::*;
    let mut map = Keymap::default();
    let ctrl_a = ctrl(KeyCode::A);
    let explicit = Binding::Stroke(Stroke {
        key: KeyCode::A,
        modifiers: Modifiers::CTRL_SHIFT,
    });
    assert_eq!(map.bindings(TerminalSelectAll, OTHER), &[explicit, ctrl_a]);
    assert_eq!(map.conflict(TerminalSelectAll, OTHER, ctrl_a), None);
    assert_eq!(
        map.assign(TerminalCopy, OTHER, ctrl_a),
        Err(KeymapIssue::Reserved)
    );
    assert_eq!(map.assign(TerminalSelectAll, OTHER, ctrl_a), Ok(true));
    assert_eq!(map.bindings(TerminalSelectAll, OTHER), &[ctrl_a]);
    assert_eq!(map.reset(TerminalSelectAll, OTHER), Ok(true));
    assert!(map.is_default());
}
