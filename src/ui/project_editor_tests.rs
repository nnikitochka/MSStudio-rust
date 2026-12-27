use crate::{
    presentation::{Action, Presentation, ProjectAction},
    workspace::TreeId,
};
use msstudio_app::project_io::fixtures::{EditingFixture, action, project_action};
use std::fs;
#[test]
fn editor_same_frame_tab_shortcut_cannot_edit_either_file() {
    use eframe::egui::{Event, Key, Modifiers};

    let mut f = EditingFixture::config();
    let original = "\u{feff}value: old\r\n";
    let other_original = "value: second\r\n";
    fs::write(f.root.join("second.yml"), other_original).unwrap();
    action(&mut f.state, &f.repo, Action::ManageProjects);
    project_action(&mut f.state, &f.repo, ProjectAction::Open(f.project_id));
    let id_for = |state: &Presentation, label: &str| {
        let model = state.model();
        let TreeId::File(id) = model
            .project
            .unwrap()
            .rows
            .iter()
            .find(|row| row.label.as_ref() == label)
            .unwrap()
            .id
        else {
            panic!("обычный файл")
        };
        id
    };
    let first = id_for(&f.state, "config.yml");
    let second = id_for(&f.state, "second.yml");
    action(&mut f.state, &f.repo, Action::OpenFile(second));
    action(&mut f.state, &f.repo, Action::OpenFile(first));
    assert!(f.state.model().editor.active);
    assert!(
        f.state
            .model()
            .editor
            .document
            .unwrap()
            .editor_buffer
            .is_some()
    );
    let keys = vec![
        Event::ModifiersChanged(Modifiers::ALT),
        Event::Key {
            key: Key::ArrowRight,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::ALT,
        },
        Event::ModifiersChanged(Modifiers::NONE),
        Event::Text("не попадёт в старый файл".into()),
    ];
    let (state, output) = crate::ui::workbench_frames_for_test(f.state, [vec![], keys]);
    output.drop_without_applying_deltas();
    f.state = state;
    let after = f.state.model().editor.document.unwrap();
    assert_eq!(after.id, second, "смена вкладки всё равно выполняется");
    assert_eq!(after.document.text.as_ref(), "value: second\n");
    assert!(
        f.state
            .next_save(std::time::Instant::now(), true)
            .0
            .is_none()
    );
    assert!(matches!(
        f.state.project_status(),
        Some((crate::localization::Key::EditorInputInterrupted, _))
    ));
    action(&mut f.state, &f.repo, Action::OpenFile(first));
    let after = f.state.model().editor.document.unwrap();
    assert_eq!(after.id, first);
    assert_eq!(after.document.text.as_ref(), "value: old\n");
    assert_eq!(
        fs::read_to_string(f.root.join("config.yml")).unwrap(),
        original
    );
    assert_eq!(
        fs::read_to_string(f.root.join("second.yml")).unwrap(),
        other_original
    );
}

#[test]
fn clicking_unchanged_caret_reclaims_focus_from_visible_terminal() {
    use crate::presentation::PanelId;
    use eframe::egui::{Event, Modifiers, PointerButton, pos2};

    let mut f = EditingFixture::for_file("config.yml", "value: old\n");
    let active = f.state.model().editor.document.unwrap();
    assert_eq!(active.editor_buffer.unwrap().primary.head, 0);
    assert!(active.editable);
    f.state.dispatch(Action::ActivatePanel(PanelId::Terminal));
    assert!(f.state.terminal_focus());

    enum Frame {
        Idle,
        Type(&'static str),
        AtCaret(Option<bool>),
    }
    use Frame::{AtCaret, Idle, Type};
    let (state, output) = crate::ui::workbench_resolved_frames_for_test(
        f.state,
        [
            Idle,
            Type("not for the editor"),
            AtCaret(None),
            AtCaret(Some(true)),
            AtCaret(Some(false)),
            Idle,
            Type("# "),
        ],
        |context, owner, frame| match frame {
            Idle => vec![],
            Type(text) => vec![Event::Text(text.into())],
            AtCaret(pressed) => {
                let number = context
                    .read_response(owner.unwrap().with(("preview-line-number", 0_usize)))
                    .unwrap()
                    .rect;
                // Начало первой текстовой строки, не поле номера и не
                // фон панели. Клик не должен менять координату каретки.
                let pos = pos2(number.right() + 3., number.center().y);
                vec![match pressed {
                    Some(pressed) => Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                    None => Event::PointerMoved(pos),
                }]
            }
        },
    );
    output.drop_without_applying_deltas();
    assert!(state.terminal_visible());
    assert!(state.model().editor.active);
    let active = state.model().editor.document.unwrap();
    assert_eq!(active.document.text.as_ref(), "# value: old\n");
    assert_eq!(active.editor_buffer.unwrap().primary.head, 2);
}

#[test]
fn editor_keyboard_edits_are_shaped_in_the_input_frame_once() {
    use eframe::egui::{Event, Key, Modifiers, Shape};

    let f = EditingFixture::config();
    assert!(f.state.model().editor.active);
    let keys = vec![
        Event::Key {
            key: Key::Z,
            physical_key: Some(Key::Z),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
        Event::Text("Ж".into()),
        Event::Key {
            key: Key::ArrowLeft,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
        Event::Paste("🚀".into()),
    ];
    let (state, output) = crate::ui::workbench_frames_for_test(f.state, [vec![], keys]);
    let updated = state.model().editor.document.unwrap();
    assert_eq!(updated.document.text.as_ref(), "🚀Жvalue: old\n");
    assert!(
        output.shapes.iter().any(|entry| {
            matches!(&entry.shape, Shape::Text(text) if text.galley.text() == "🚀Жvalue: old")
        }),
        "отрисованная строка должна содержать этот ввод, не снимок прошлого кадра"
    );
    output.drop_without_applying_deltas();
    assert!(state.next_save(std::time::Instant::now(), true).0.is_some());
}

#[test]
fn editor_find_routes_same_frame_query_and_restores_selected_result() {
    use eframe::egui::{Event, Key, Modifiers};
    let f = EditingFixture::for_file("config.yml", "\u{feff}value: old old\r\n");
    let key = |key, modifiers| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    let (state, output) = crate::ui::workbench_frames_for_test(
        f.state,
        [
            vec![],
            vec![key(Key::F, ctrl), Event::Text("old".into())],
            vec![],
            vec![key(Key::Enter, Modifiers::NONE)],
            vec![],
            vec![key(Key::Escape, Modifiers::NONE)],
            vec![],
            vec![Event::Text("new".into())],
        ],
    );
    output.drop_without_applying_deltas();
    assert_eq!(
        state
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        "value: old new\n"
    );
    assert!(state.next_save(std::time::Instant::now(), true).0.is_some());
}

#[test]
fn editor_find_replace_one_and_all_from_actual_toolbar() {
    use eframe::egui::{Event, Key, Modifiers, PointerButton};

    let f = EditingFixture::for_file("config.yml", "\u{feff}value: old old old\r\n");
    let key = |key, modifiers| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    enum Frame {
        Events(Vec<Event>),
        Control(&'static str, Option<bool>),
    }
    use Frame::{Control, Events};
    let (state, output) = crate::ui::workbench_resolved_frames_for_test(
        f.state,
        [
            Events(vec![]),
            Events(vec![key(Key::R, ctrl), Event::Text("old".into())]),
            Events(vec![]),
            Control("find-replacement", None),
            Control("find-replacement", Some(true)),
            Control("find-replacement", Some(false)),
            Events(vec![Event::Text("new".into())]),
            Events(vec![]),
            Events(vec![key(Key::Enter, Modifiers::NONE)]),
            Events(vec![]),
            Control("replace-all-button", None),
            Control("replace-all-button", Some(true)),
            Control("replace-all-button", Some(false)),
            Events(vec![]),
            Events(vec![key(Key::Escape, Modifiers::NONE)]),
            Events(vec![]),
            Events(vec![key(Key::Z, ctrl)]),
        ],
        |context, owner, frame| match frame {
            Events(events) => events,
            Control(name, pressed) => {
                let pos = context
                    .read_response(owner.unwrap().with(name))
                    .unwrap()
                    .rect
                    .center();
                vec![if let Some(pressed) = pressed {
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    }
                } else {
                    Event::PointerMoved(pos)
                }]
            }
        },
    );
    output.drop_without_applying_deltas();
    assert_eq!(
        state
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        "value: new old old\n"
    );
}

#[test]
fn editor_structural_keys_keep_displayed_origin_and_publish_primary() {
    use eframe::egui::{Event, Key, Modifiers, OutputCommand};
    let source = "server:\n  name: \"hello world\"\n  port: 25565\nother: true\n";
    let mut f = EditingFixture::for_file("server.yml", source);
    f.state.dispatch(Action::SetCaret(f.file, 2, 12));
    let key = |shrink| Event::Key {
        key: Key::W,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::CTRL
            | if shrink {
                Modifiers::SHIFT
            } else {
                Modifiers::NONE
            },
    };
    let (state, output) = crate::ui::workbench_frames_for_test(
        f.state,
        [
            vec![],
            vec![key(false)],
            vec![],
            vec![key(false)],
            vec![],
            vec![key(true)],
        ],
    );
    let model = state.model().editor.document.unwrap();
    let selection = model.editor_buffer.unwrap();
    assert_eq!(&model.document.text[selection.primary.range()], "hello");
    assert_eq!(model.caret, (2, 12));
    assert_eq!(selection.displayed_caret, source.find("hello").unwrap() + 2);
    assert!(output.platform_output.commands.iter().any(|command| {
        matches!(command, OutputCommand::TextSelectionSettled(text) if text == "hello")
    }));
    output.drop_without_applying_deltas();
    assert_eq!(model.document.text.as_ref(), source);
    assert!(state.next_save(std::time::Instant::now(), true).0.is_none());
}
