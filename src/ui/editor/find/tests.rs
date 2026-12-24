use eframe::egui::{Modifiers, PointerButton, RawInput, text_edit::TextEditState};

use super::*;
use crate::{
    presentation::Action,
    ui::{Studio, editor::editable::EditorUpdate},
    workspace::{FileId, PreviewText, TextEncoding},
};

const AREA: Rect = Rect::from_min_max(pos2(0., 0.), pos2(680., 420.));
const CTRL: Modifiers = Modifiers {
    ctrl: true,
    command: true,
    ..Modifiers::NONE
};

struct Harness {
    context: Context,
    studio: Studio,
    doc: EditorDocument,
}

impl Harness {
    fn new(text: &str, editable: bool) -> Self {
        let context = Context::default();
        let studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let doc = EditorDocument {
            epoch: 1,
            id: FileId::Plugin,
            generation: 1,
            editable,
            experimental: None,
            encoding: Some(TextEncoding::Lf { bom: false }),
            document: PreviewText::new(text.to_owned()),
            caret: (1, 1),
            scroll: None,
            restore_scroll: false,
            reveal_caret: false,
        };
        let mut harness = Self {
            context,
            studio,
            doc,
        };
        harness.frame(vec![], Modifiers::NONE);
        harness
    }

    fn widget(&self) -> Id {
        widget_id(self.doc.epoch, self.doc.id, self.doc.generation)
    }

    fn frame(&mut self, mut events: Vec<Event>, modifiers: Modifiers) {
        events.insert(0, Event::ModifiersChanged(modifiers));
        let mut result = None;
        let mut actions = Vec::new();
        self.context
            .run_ui(
                RawInput {
                    screen_rect: Some(AREA),
                    events,
                    ..Default::default()
                },
                |ui| {
                    result = self
                        .studio
                        .editable_document(ui, AREA, &self.doc, true, &mut actions);
                },
            )
            .drop_without_applying_deltas();
        if let Some(update) = result {
            match update {
                EditorUpdate::Changed {
                    document, caret, ..
                } => {
                    self.doc.document = document;
                    self.doc.caret = caret;
                }
                EditorUpdate::Rejected(reason) => panic!(
                    "unexpected editor rejection: {}",
                    Localization::russian().text(reason)
                ),
            }
        }
        for action in actions {
            match action {
                Action::SetCaret(id, line, col) if id == self.doc.id => {
                    self.doc.caret = (line, col)
                }
                Action::SetEditorScroll(id, x, y) if id == self.doc.id => {
                    self.doc.scroll = Some([x, y])
                }
                _ => {}
            }
        }
    }

    fn state(&self) -> State {
        self.context
            .data_mut(|data| data.get_temp(state_id(self.widget())))
            .unwrap_or_default()
    }

    fn focus(&self, field: &str) {
        self.context
            .memory_mut(|mem| mem.request_focus(self.widget().with(field)));
    }

    fn key(&mut self, key: KeyboardKey, m: Modifiers) {
        self.frame(vec![key_press(key, m)], m);
        self.frame(
            vec![Event::Key {
                key,
                modifiers: m,
                physical_key: None,
                pressed: false,
                repeat: false,
            }],
            m,
        );
        self.frame(vec![], Modifiers::NONE);
    }

    fn text(&mut self, text: &str) {
        self.frame(vec![Event::Text(text.to_owned())], Modifiers::NONE);
        self.frame(vec![], Modifiers::NONE);
    }

    fn click(&mut self, x: f32, y: f32) {
        let pos = pos2(x, y);
        self.frame(vec![Event::PointerMoved(pos)], Modifiers::NONE);
        for pressed in [true, false] {
            self.frame(
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
                Modifiers::NONE,
            );
        }
        self.frame(vec![], Modifiers::NONE);
    }

    fn select(&self, end: usize) {
        let mut state = TextEditState::load(&self.context, self.widget()).unwrap();
        state
            .cursor
            .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(end))));
        state.store(&self.context, self.widget());
    }

    fn source(&self) -> &str {
        &self.doc.document.text
    }
}

fn key_press(key: KeyboardKey, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        modifiers,
        physical_key: None,
        pressed: true,
        repeat: false,
    }
}

#[test]
fn find_bars_keep_file_state_and_navigate_by_real_egui_keys() {
    let mut h = Harness::new("Ёж\nк нам пришёл ёж\n", true);
    h.key(KeyboardKey::F, CTRL);
    h.text("ёж");
    assert_eq!(h.state().match_range(), Some(0..4));
    let source = h.doc.document.text.clone();
    h.key(KeyboardKey::Enter, Modifiers::NONE);
    assert_eq!(h.state().current, Some(1));
    assert_eq!(h.doc.caret.0, 2);
    h.key(KeyboardKey::Enter, Modifiers::SHIFT);
    assert_eq!(h.state().current, Some(0));
    h.key(KeyboardKey::F3, Modifiers::SHIFT);
    assert_eq!(h.state().current, Some(1));
    assert!(source.same_identity(&h.doc.document.text));

    let old_doc = RcDoc::replace(&mut h.doc, FileId::Commands, "не искать в другом файле");
    h.frame(vec![], Modifiers::NONE);
    assert!(h.state().mode.is_none());
    h.doc = old_doc;
    h.frame(vec![], Modifiers::NONE);
    assert_eq!(h.state().query, "ёж");
    assert_eq!(h.state().current, Some(1));

    h.focus("find-query");
    h.frame(
        vec![
            key_press(KeyboardKey::Escape, Modifiers::NONE),
            Event::Text("лишний ввод".into()),
        ],
        Modifiers::NONE,
    );
    assert!(h.state().mode.is_none());
    assert!(h.context.memory(|mem| mem.has_focus(h.widget())));
    assert!(source.same_identity(&h.doc.document.text));
}

struct RcDoc;
impl RcDoc {
    fn replace(doc: &mut EditorDocument, id: FileId, text: &str) -> EditorDocument {
        let mut new = EditorDocument {
            epoch: doc.epoch,
            generation: doc.generation,
            id,
            editable: doc.editable,
            experimental: None,
            encoding: doc.encoding,
            document: PreviewText::new(text.into()),
            caret: (1, 1),
            scroll: None,
            restore_scroll: false,
            reveal_caret: false,
        };
        std::mem::swap(&mut new, doc);
        new
    }
}

#[test]
fn replace_selected_result_and_replace_all_each_have_one_atomic_undo() {
    let original = "кот кот\nкот";
    let mut h = Harness::new(original, true);
    h.select(3);
    h.key(KeyboardKey::R, CTRL);
    assert_eq!(h.state().query, "кот");
    assert_eq!(h.state().current, Some(0));
    assert_eq!(h.source(), original);

    h.focus("find-replacement");
    h.text("котик");
    h.key(KeyboardKey::Enter, Modifiers::NONE);
    assert_eq!(h.source(), "котик кот\nкот");
    assert_eq!(h.state().current, Some(1));

    h.key(KeyboardKey::Escape, Modifiers::NONE);
    h.key(KeyboardKey::Z, CTRL);
    assert_eq!(h.source(), original);
    h.key(KeyboardKey::R, CTRL);
    assert_eq!(h.state().mode, Some(Mode::Replace));
    h.focus("find-replacement");
    // Удаляем целый результат, проверяя, что пустая замена допустима.
    h.key(KeyboardKey::A, CTRL);
    h.key(KeyboardKey::Backspace, Modifiers::NONE);
    h.click(605., 44.);
    assert_eq!(h.source(), " \n");
    h.key(KeyboardKey::Escape, Modifiers::NONE);
    h.key(KeyboardKey::Z, CTRL);
    assert_eq!(h.source(), original);
    h.key(KeyboardKey::Z, CTRL | Modifiers::SHIFT);
    assert_eq!(h.source(), " \n");
}

#[test]
fn read_only_overlong_selection_and_ime_do_not_modify_the_document() {
    let mut readonly = Harness::new("read-only read-only", false);
    readonly.key(KeyboardKey::R, CTRL);
    readonly.text("read-only");
    assert_eq!(readonly.state().mode, Some(Mode::Find));
    assert_eq!(readonly.state().current, Some(0));

    let long = "x".repeat(QUERY_LIMIT + 1);
    let mut h = Harness::new(&long, true);
    h.select(long.len());
    h.key(KeyboardKey::R, CTRL);
    assert!(h.state().query.is_empty());
    assert_eq!(h.source(), long);

    let mut h = Harness::new("a a", true);
    h.key(KeyboardKey::R, CTRL);
    h.text("a");
    h.focus("find-replacement");
    h.frame(
        vec![Event::Ime(ImeEvent::Preedit {
            text: "è".into(),
            active_range_chars: None,
        })],
        Modifiers::NONE,
    );
    h.frame(
        vec![
            key_press(KeyboardKey::Enter, Modifiers::NONE),
            Event::Ime(ImeEvent::Commit("è".into())),
        ],
        Modifiers::NONE,
    );
    assert_eq!(h.source(), "a a");
}

#[test]
fn restored_focus_keeps_found_word_selected_and_typing_replaces_it() {
    let mut h = Harness::new("aa aa", true);
    h.key(KeyboardKey::F, CTRL);
    h.text("aa");
    h.key(KeyboardKey::Enter, Modifiers::NONE);
    h.key(KeyboardKey::Escape, Modifiers::NONE);
    let range = TextEditState::load(&h.context, h.widget())
        .unwrap()
        .cursor
        .char_range()
        .unwrap();
    assert_eq!(range.sorted_cursors().map(|cursor| cursor.index.0), [3, 5]);
    h.text("x");
    assert_eq!(h.source(), "aa x");
    h.key(KeyboardKey::Z, CTRL);
    assert_eq!(h.source(), "aa aa");
}

#[test]
fn enter_replaces_with_field_value_at_the_time_of_the_event() {
    for enter_first in [true, false] {
        let mut h = Harness::new("a a", true);
        h.key(KeyboardKey::R, CTRL);
        h.text("a");
        h.focus("find-replacement");
        h.text("B");
        let mut events = vec![
            key_press(KeyboardKey::Enter, Modifiers::NONE),
            Event::Text("C".into()),
        ];
        if !enter_first {
            events.reverse();
        }
        h.frame(events, Modifiers::NONE);
        assert_eq!(h.state().replacement, "BC");
        assert_eq!(h.source(), if enter_first { "B a" } else { "BC a" });
    }
}

#[test]
fn opening_find_and_typing_in_one_frame_edits_only_the_query() {
    let source = "ж
ё";
    let mut h = Harness::new(source, true);
    h.frame(
        vec![key_press(KeyboardKey::F, CTRL), Event::Text("ж".into())],
        CTRL,
    );
    assert_eq!(h.state().query, "ж");
    assert_eq!(h.source(), source);
    h.key(KeyboardKey::Escape, Modifiers::NONE);
    h.select(source.chars().count());
    h.key(KeyboardKey::R, CTRL);
    assert!(
        h.state().query.is_empty(),
        "multiline selection must not reuse the previous query"
    );
    assert_eq!(h.source(), source);
}

#[test]
fn candidate_find_identity_does_not_hold_the_text_buffer_or_reuse_stale_ranges() {
    use msstudio::editor_engine::{EditorBuffer, Replacement, Selection, TextLimit};
    let mut buffer = EditorBuffer::new("one one".to_owned(), TextLimit::default()).unwrap();
    let mut state = State {
        query: "one".into(),
        ..Default::default()
    };
    let original = buffer.text().as_ptr();
    {
        let source = TextSource::Experimental(buffer.view().clone());
        assert!(state.refresh(&source, 0));
        assert_eq!(
            state.snapshot.as_ref().unwrap().matches.ranges,
            [0..3, 4..7]
        );
        assert!(!state.refresh(&source, 0));
    }
    let old_revision = buffer.revision();
    buffer
        .apply(
            old_revision,
            &[Replacement {
                range: 0..3,
                text: "two",
            }],
            &[Selection::caret(3)],
            0,
        )
        .unwrap();
    assert_eq!(
        buffer.text().as_ptr(),
        original,
        "поиск не удерживает Arc рабочего текста"
    );
    let source = TextSource::Experimental(buffer.view().clone());
    assert!(state.refresh(&source, 0));
    let ranges = &state.snapshot.as_ref().unwrap().matches.ranges;
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0], 4..7);
}
