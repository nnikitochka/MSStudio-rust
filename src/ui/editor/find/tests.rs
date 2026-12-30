use crate::ui::editor::test_fixture;
use crate::ui::test_support::HeadlessContextExt;
use eframe::egui::{
    FullOutput, Modifiers, PointerButton, RawInput, Shape, os::OperatingSystem, pos2,
};
use msstudio::editor_engine::Selection;

use super::*;
use crate::{
    presentation::Action,
    ui::Studio,
    workspace::{FileId, PreviewText, Workspace},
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
    workspace: Workspace,
    observed_actions: Vec<Action>,
}

impl Harness {
    fn new(text: &str, editable: bool) -> Self {
        Self::with_path(text, "find.txt", editable)
    }

    fn with_path(text: &str, path: &str, editable: bool) -> Self {
        let context = Context::default();
        context.set_os(OperatingSystem::Nix);
        let studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let (workspace, doc) = test_fixture::editor(text, path, editable);
        let mut harness = Self {
            context,
            studio,
            doc,
            workspace,
            observed_actions: Vec::new(),
        };
        harness.frame(vec![], Modifiers::NONE);
        harness
    }

    fn widget(&self) -> Id {
        widget_id(self.doc.epoch, self.doc.id, self.doc.generation)
    }

    fn frame(&mut self, events: Vec<Event>, modifiers: Modifiers) {
        self.draw_frame(AREA, events, modifiers)
            .drop_without_applying_deltas();
    }

    fn draw_frame(
        &mut self,
        area: Rect,
        mut events: Vec<Event>,
        modifiers: Modifiers,
    ) -> FullOutput {
        events.insert(0, Event::ModifiersChanged(modifiers));
        let mut result = None;
        let mut actions = Vec::new();
        self.context.run_headless_ui(
            RawInput {
                screen_rect: Some(area),
                events,
                ..Default::default()
            },
            |ui| {
                result = self
                    .studio
                    .virtual_document(ui, area, &self.doc, true, &mut actions);
                self.observed_actions.extend(actions.iter().copied());
                test_fixture::apply(
                    ui.ctx(),
                    &mut self.workspace,
                    &mut self.doc,
                    result.take(),
                    std::mem::take(&mut actions),
                );
            },
        )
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

    fn click_control(&mut self, name: &str) {
        let point = self
            .context
            .read_response(self.widget().with(name))
            .unwrap()
            .rect
            .center();
        self.click(point.x, point.y);
    }

    fn select(&mut self, end: usize) {
        let byte = char_to_byte(&self.doc.document.text, end);
        test_fixture::select(
            &mut self.workspace,
            &mut self.doc,
            Selection {
                anchor: 0,
                head: byte,
            },
        );
    }

    fn source(&self) -> &str {
        &self.doc.document.text
    }
}

#[test]
fn find_and_replace_use_the_platform_primary_modifier() {
    for os in [
        OperatingSystem::Nix,
        OperatingSystem::Windows,
        OperatingSystem::Mac,
    ] {
        let mut h = Harness::new("alpha: needle\n", true);
        h.context.set_os(os);
        let mac = os == OperatingSystem::Mac;
        let cmd = Modifiers::MAC_CMD | Modifiers::COMMAND;
        let (primary, other) = if mac {
            (cmd, Modifiers::CTRL)
        } else {
            (CTRL, cmd)
        };
        h.key(KeyboardKey::F, other);
        h.key(KeyboardKey::R, other);
        h.key(KeyboardKey::F, CTRL | Modifiers::ALT);
        assert!(h.state().mode.is_none());
        h.key(KeyboardKey::F, primary);
        assert_eq!(h.state().mode, Some(Mode::Find));
        h.key(KeyboardKey::R, primary);
        assert_eq!(h.state().mode, Some(Mode::Replace));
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
fn search_reveal_paints_eof_inside_bounds_on_its_first_frame() {
    for middle in [0, 180] {
        let source = format!("needle_start\n{}needle_end", "filler\n".repeat(middle));
        let mut h = Harness::new(&source, true);
        h.key(KeyboardKey::F, CTRL);
        h.text("needle");
        assert_eq!(h.doc.caret.0, 1);
        for height in [300., 400., 150.] {
            let area = AREA.with_max_y(height);
            // Сначала непосредственно событие перехода, затем тот кадр,
            // на котором Workspace передаёт флаг reveal_caret в редактор.
            h.draw_frame(
                area,
                vec![key_press(KeyboardKey::F3, Modifiers::NONE)],
                Modifiers::NONE,
            )
            .drop_without_applying_deltas();
            assert_eq!(h.doc.caret.0, middle + 2);
            let release = Event::Key {
                key: KeyboardKey::F3,
                modifiers: Modifiers::NONE,
                physical_key: None,
                pressed: false,
                repeat: false,
            };
            let first = h.draw_frame(area, vec![release], Modifiers::NONE);
            let eof_y = |output: &FullOutput| {
                output
                    .shapes
                    .iter()
                    .find_map(|clipped| match &clipped.shape {
                        Shape::Text(text) if text.galley.text() == "needle_end" => {
                            Some(text.pos.y + text.galley.size().y)
                        }
                        _ => None,
                    })
                    .expect("последняя строка должна быть отрисована уже в первом кадре reveal")
            };
            let first_y = eof_y(&first);
            let viewport_top = 44.;
            let line_height = crate::theme::metrics::EDITOR_LINE_HEIGHT;
            let viewport_height = area.height() - viewport_top;
            let max_offset = crate::ui::editor::viewport::max_scroll_y(
                (middle + 2) as f32 * line_height,
                viewport_height,
                crate::ui::editor::typography::Typography::from_context(
                    &eframe::egui::Context::default(),
                ),
            );
            let expected =
                ((middle + 1) as f32 * line_height - viewport_height * 0.4).clamp(0., max_offset);
            assert_eq!(h.doc.scroll.unwrap()[1], expected.round() as u32);
            assert!(first_y <= area.bottom() + 1.);
            if middle == 180 {
                let tail = f32::from(crate::ui::scroll::editor_bottom_inset(viewport_height));
                assert!(
                    first_y >= area.bottom() - tail - line_height - 1.
                        && first_y <= area.bottom() - crate::theme::metrics::SCROLLBAR_WIDTH + 1.,
                    "последняя строка должна быть видна над полосой: {first_y}"
                );
            }
            first.drop_without_applying_deltas();
            let stable = h.draw_frame(area, vec![], Modifiers::NONE);
            assert!(
                (first_y - eof_y(&stable)).abs() <= 1.,
                "после первого кадра не должно быть обратного скачка"
            );
            stable.drop_without_applying_deltas();
            h.key(KeyboardKey::F3, Modifiers::SHIFT);
            assert_eq!(h.doc.caret.0, 1);
            assert_eq!(h.doc.scroll.unwrap()[1], 0);
        }
        assert_eq!(h.source(), source);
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
            folding: None,
            nbt_edit: None,
            epoch: doc.epoch,
            generation: doc.generation,
            id,
            document_editable: doc.document_editable,
            editable: doc.editable,
            editor_buffer: None,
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
    let replace_all = h
        .context
        .read_response(h.widget().with("replace-all-button"))
        .unwrap()
        .rect
        .center();
    h.click(replace_all.x, replace_all.y);
    assert_eq!(h.source(), " \n");
    h.key(KeyboardKey::Escape, Modifiers::NONE);
    h.key(KeyboardKey::Z, CTRL);
    assert_eq!(h.source(), original);
    h.key(KeyboardKey::Z, CTRL | Modifiers::SHIFT);
    assert_eq!(h.source(), " \n");
}

#[test]
fn temporary_write_lock_preserves_replace_bar_without_allowing_writes() {
    let source = "alpha alpha";
    let mut h = Harness::new(source, true);
    h.select(5);
    h.key(KeyboardKey::R, CTRL);
    h.focus("find-replacement");
    h.text("beta");
    let replacement = h.widget().with("find-replacement");
    let geometry = h.context.read_response(replacement).unwrap().rect;
    h.doc.editable = false;
    h.frame(vec![], Modifiers::NONE);
    assert_eq!(h.state().mode, Some(Mode::Replace));
    assert_eq!(h.context.read_response(replacement).unwrap().rect, geometry);
    h.focus("find-replacement");
    h.key(KeyboardKey::Enter, Modifiers::NONE);
    h.click_control("replace-all-button");
    assert_eq!(h.source(), source);
    assert_eq!(h.state().mode, Some(Mode::Replace));
    assert_eq!(h.state().replacement, "beta");
    h.doc.editable = true;
    h.frame(vec![], Modifiers::NONE);
    assert_eq!(h.context.read_response(replacement).unwrap().rect, geometry);
    h.click_control("replace-all-button");
    assert_eq!(h.source(), "beta beta");

    // Настоящий переход к документу только для чтения, в отличие от
    // временной блокировки ввода, по-прежнему убирает режим замены.
    h.doc.editable = false;
    h.doc.document_editable = false;
    h.frame(vec![], Modifiers::NONE);
    assert_eq!(h.state().mode, Some(Mode::Find));
}

#[test]
fn islands_controls_toggle_options_mode_clear_fields_and_keep_keyboard_focus() {
    let source = "alpha ALPHA alphabet alpha";
    let mut h = Harness::new(source, true);
    h.key(KeyboardKey::F, CTRL);
    h.text("alpha");
    let matches = |h: &Harness| h.state().snapshot.unwrap().matches.ranges.len();
    assert_eq!(matches(&h), 4);

    h.click_control("find-case-button");
    assert!(h.state().options.case);
    assert_eq!(matches(&h), 3);
    assert!(
        h.context
            .memory(|mem| mem.has_focus(h.widget().with("find-query")))
    );
    h.click_control("find-words-button");
    assert!(h.state().options.words);
    assert_eq!(matches(&h), 2);

    h.click_control("find-mode-button");
    assert_eq!(h.state().mode, Some(Mode::Replace));
    assert_eq!(h.state().query, "alpha");
    h.focus("find-replacement");
    h.text("other");
    h.click_control("clear-replacement-button");
    assert!(h.state().replacement.is_empty());
    assert!(
        h.context
            .memory(|mem| mem.has_focus(h.widget().with("find-replacement")))
    );

    h.click_control("find-mode-button");
    assert_eq!(h.state().mode, Some(Mode::Find));
    assert_eq!(h.state().query, "alpha");
    assert!(
        h.context
            .memory(|mem| mem.has_focus(h.widget().with("find-query")))
    );
    h.click_control("clear-query-button");
    assert!(h.state().query.is_empty());
    assert_eq!(matches(&h), 0);
    h.click_control("find-close-button");
    assert!(h.state().mode.is_none());
    assert_eq!(h.source(), source);
    // Вне поля поиска логическое владение вводом принадлежит Surface.
    // egui может удалить временный ID фокуса после завершения кадра.
    assert!(!h.context.memory(|mem| {
        mem.has_focus(h.widget().with("find-query"))
            || mem.has_focus(h.widget().with("find-replacement"))
    }));
    h.text("!");
    assert_ne!(h.source(), source);
    assert_eq!(h.source().matches('!').count(), 1);
    h.key(KeyboardKey::Z, CTRL);
    assert_eq!(h.source(), source);
}

#[test]
fn keyboard_option_focus_never_routes_tab_or_space_to_document() {
    let source = "alpha ALPHA alphabet alpha";
    let mut h = Harness::new(source, true);
    h.key(KeyboardKey::F, CTRL);
    h.text("alpha");
    h.key(KeyboardKey::Tab, Modifiers::NONE);
    assert!(
        h.context
            .memory(|mem| mem.has_focus(h.widget().with("find-case-button")))
    );
    h.key(KeyboardKey::Space, Modifiers::NONE);
    assert!(h.state().options.case);
    assert!(
        h.context
            .memory(|mem| mem.has_focus(h.widget().with("find-case-button")))
    );
    h.key(KeyboardKey::Tab, Modifiers::NONE);
    assert!(
        h.context
            .memory(|mem| mem.has_focus(h.widget().with("find-words-button")))
    );
    h.key(KeyboardKey::Space, Modifiers::NONE);
    assert!(h.state().options.words);
    assert!(
        h.context
            .memory(|mem| mem.has_focus(h.widget().with("find-words-button")))
    );
    h.key(KeyboardKey::Tab, Modifiers::SHIFT);
    assert!(
        h.context
            .memory(|mem| mem.has_focus(h.widget().with("find-case-button")))
    );
    assert_eq!(h.source(), source);
    assert_eq!(h.state().query, "alpha");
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
    let range = h.doc.editor_buffer.as_ref().unwrap().primary.range();
    assert_eq!(range, 3..5);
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
fn editor_find_identity_does_not_hold_the_text_buffer_or_reuse_stale_ranges() {
    use msstudio::editor_engine::{EditorBuffer, Replacement, Selection, TextLimit};
    let mut buffer = EditorBuffer::new("one one".to_owned(), TextLimit::default()).unwrap();
    let mut state = State {
        query: "one".into(),
        ..Default::default()
    };
    let original = buffer.text().as_ptr();
    {
        let source = TextSource::Buffer(buffer.view().clone());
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
    let source = TextSource::Buffer(buffer.view().clone());
    assert!(state.refresh(&source, 0));
    let ranges = &state.snapshot.as_ref().unwrap().matches.ranges;
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0], 4..7);
}

#[test]
fn log_uses_shared_find_only_open_and_close_without_replace() {
    let ctx = Context::default();
    ctx.set_os(OperatingSystem::Windows);
    let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    let source: Arc<str> = "Alpha alpha beta".into();
    let widget = log_widget(77);
    let frame = |events: Vec<Event>, mods: Modifiers| {
        let mut mark_count = 0;
        ctx.run_headless_ui(
            RawInput {
                screen_rect: Some(AREA),
                events: std::iter::once(Event::ModifiersChanged(mods))
                    .chain(events)
                    .collect(),
                ..Default::default()
            },
            |ui| {
                let (_, view) = render_log(
                    ui,
                    AREA,
                    LogFindTarget {
                        widget: log_widget(77),
                        text: &source,
                        editor_active: true,
                        seed: None,
                        initial_byte: 0,
                        loaded_scope: false,
                    },
                    Localization::russian(),
                    &crate::theme::ISLAND_DARK,
                );
                mark_count = view.marks.as_ref().map_or(0, |m| m.ranges().len());
            },
        )
        .drop_without_applying_deltas();
        mark_count
    };
    let get = || ctx.data(|d| d.get_temp::<State>(state_id(widget)));
    assert_eq!(frame(vec![], Modifiers::NONE), 0);
    assert!(get().is_none());
    frame(vec![key_press(KeyboardKey::R, CTRL)], CTRL);
    assert!(get().is_none());
    frame(vec![key_press(KeyboardKey::F, CTRL)], CTRL);
    assert_eq!(get().unwrap().mode, Some(Mode::Find));
    frame(vec![Event::Text("alpha".into())], Modifiers::NONE);
    assert_eq!(frame(vec![], Modifiers::NONE), 2);
    frame(vec![key_press(KeyboardKey::R, CTRL)], CTRL);
    assert_eq!(get().unwrap().mode, Some(Mode::Find));
    frame(
        vec![key_press(KeyboardKey::Escape, Modifiers::NONE)],
        Modifiers::NONE,
    );
    assert_eq!(get().unwrap().mode, None);
    assert_eq!(source.as_ref(), "Alpha alpha beta");
    retain_log_viewer(&ctx, Some(77));
    retain_log_viewer(&ctx, None);
    assert!(get().is_none());
}

fn occurrence_rects(output: FullOutput, rgb: u32) -> Vec<Rect> {
    fn gather(shape: &Shape, fill: eframe::egui::Color32, result: &mut Vec<Rect>) {
        match shape {
            Shape::Rect(shape) if shape.fill == fill => result.push(shape.rect),
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| gather(shape, fill, result)),
            _ => {}
        }
    }

    let mut result = Vec::new();
    for shape in &output.shapes {
        gather(&shape.shape, crate::ui::widgets::color(rgb), &mut result);
    }
    output.drop_without_applying_deltas();
    result
}

fn occurrence_stripes(h: &mut Harness) -> Vec<Rect> {
    occurrence_rects(h.draw_frame(AREA, vec![], Modifiers::NONE), 0x5B786A)
}

#[test]
fn selection_occurrences_paint_text_and_short_document_marks_and_jump() {
    // Обычный просмотр с полным каноническим буфером тоже поддерживает метки.
    let mut h = Harness::new("one\ntwo ONE\nTHREE one\n", false);
    h.select(3);
    let background = occurrence_rects(h.draw_frame(AREA, vec![], Modifiers::NONE), 0x373B39);
    assert_eq!(background.len(), 2);
    assert!(background.iter().all(|rect| rect.height() == 22.));
    assert_eq!(background[0].bottom(), background[1].top());
    let stripe = occurrence_stripes(&mut h);
    assert_eq!(stripe.len(), 2);
    assert!(
        stripe
            .iter()
            .all(|rect| rect.width() == 14. && rect.height() == 2.)
    );
    assert!(stripe.iter().all(|rect| rect.right() == AREA.right()));
    assert!((stripe[1].top() - stripe[0].top() - 22.).abs() <= 1.);
    let at = pos2(stripe[1].left() + 2., stripe[1].center().y);
    h.click(at.x, at.y);
    let expected = h.source().rfind("one").unwrap();
    let selected = h.doc.editor_buffer.as_ref().unwrap().primary;
    assert_eq!(selected.range(), expected..expected);
    assert!(occurrence_stripes(&mut h).is_empty());
}

#[test]
fn selection_occurrences_fill_scaled_rows_without_covering_the_original_selection() {
    use crate::{theme::ISLAND_DARK, ui::editor::typography::Typography};
    use msstudio::appearance::AppearanceScale;

    for scale in [AppearanceScale::Percent100, AppearanceScale::Percent125] {
        let mut h = Harness::new("needle\nneedle\nneedle\n", true);
        Typography::apply(&h.context, scale);
        h.select(6);
        let line_height = Typography::from_context(&h.context).line_height();
        let marks = occurrence_rects(h.draw_frame(AREA, vec![], Modifiers::NONE), 0x373B39);
        assert_eq!(marks.len(), 2);
        assert!(marks.iter().all(|rect| rect.height() == line_height));
        assert_eq!(marks[0].bottom(), marks[1].top());
        assert_eq!(marks[0].x_range(), marks[1].x_range());
    }

    // Перекрывающиеся буквальные попадания по краям исходного выделения
    // — реальная ситуация, в которой важен порядок отрисовки слоёв.
    let mut h = Harness::new("aaaaa", true);
    h.context.memory_mut(|mem| mem.request_focus(h.widget()));
    test_fixture::select(
        &mut h.workspace,
        &mut h.doc,
        Selection { anchor: 1, head: 3 },
    );
    let output = h.draw_frame(AREA, vec![], Modifiers::NONE);
    let color = crate::ui::widgets::color;
    let marks: Vec<_> = output
        .shapes
        .iter()
        .enumerate()
        .filter_map(|(i, shape)| match &shape.shape {
            Shape::Rect(rect) if rect.fill == color(ISLAND_DARK.editor.selection_occurrence) => {
                Some((i, rect.rect))
            }
            _ => None,
        })
        .collect();
    assert_eq!(marks.len(), 2);
    let (selection_layer, selection_rect) = output
        .shapes
        .iter()
        .enumerate()
        .find_map(|(i, shape)| match &shape.shape {
            Shape::Mesh(mesh)
                if mesh.vertices.iter().any(|vertex| {
                    vertex.color == color(ISLAND_DARK.editor.selection)
                        || vertex.color == color(ISLAND_DARK.editor.inactive_selection)
                }) =>
            {
                Some((i, mesh.calc_bounds()))
            }
            _ => None,
        })
        .expect("видимое исходное выделение");
    for (layer, mark) in marks {
        assert!(selection_rect.intersects(mark));
        assert!(
            layer < selection_layer,
            "исходное выделение поверх совпадений"
        );
    }
    output.drop_without_applying_deltas();
}

#[test]
fn selection_occurrences_respect_find_options_and_not_find_selection_on_close() {
    let mut h = Harness::new("one\nONE\nnone\none\n", true);
    h.select(3);
    assert_eq!(occurrence_stripes(&mut h).len(), 3);

    h.key(KeyboardKey::F, CTRL);
    h.click_control("find-case-button");
    h.click_control("find-words-button");
    assert!(occurrence_stripes(&mut h).is_empty());
    h.key(KeyboardKey::Escape, Modifiers::NONE);
    assert!(occurrence_stripes(&mut h).is_empty());
    h.select(0);
    h.frame(vec![], Modifiers::NONE);
    h.select(3);
    assert_eq!(occurrence_stripes(&mut h).len(), 1);
    h.select(5);
    assert!(occurrence_stripes(&mut h).is_empty());
}

#[test]
fn selection_occurrences_mark_click_centers_offscreen_line() {
    let source = format!(
        "begin needle\n{}needle target\n{}",
        "row\n".repeat(90),
        "row\n".repeat(60)
    );
    let mut h = Harness::new(&source, true);
    test_fixture::select(
        &mut h.workspace,
        &mut h.doc,
        Selection {
            anchor: 6,
            head: 12,
        },
    );
    let marks = occurrence_stripes(&mut h);
    assert_eq!(marks.len(), 1);
    // Правая половина делит область со штатным бегунком. Возврат
    // указателя на исходную метку после drag не должен превратиться в клик.
    let at = pos2(marks[0].right() - 3., marks[0].center().y);
    let button = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    h.frame(vec![Event::PointerMoved(at)], Modifiers::NONE);
    h.frame(vec![button(true)], Modifiers::NONE);
    let pressed_offset = h.doc.scroll.unwrap();
    h.frame(
        vec![Event::PointerMoved(at + eframe::egui::vec2(0., 40.))],
        Modifiers::NONE,
    );
    assert_ne!(
        h.doc.scroll.unwrap()[1],
        pressed_offset[1],
        "штатный drag бегунка"
    );
    h.frame(vec![Event::PointerMoved(at)], Modifiers::NONE);
    h.frame(vec![button(false)], Modifiers::NONE);
    assert_eq!(h.doc.editor_buffer.as_ref().unwrap().primary.range(), 6..12);
    assert_eq!(h.doc.scroll.unwrap()[0], 0);

    h.click(at.x, at.y);
    let expected = source.rfind("needle").unwrap();
    assert_eq!(
        h.doc.editor_buffer.as_ref().unwrap().primary.range(),
        expected..expected
    );
    let offset = h.doc.scroll.unwrap()[1] as f32;
    assert!((91. * 22. - offset - AREA.height() * 0.5).abs() <= 4.);
}

fn diagnostic_stripes(h: &mut Harness) -> Vec<Rect> {
    occurrence_rects(h.draw_frame(AREA, vec![], Modifiers::NONE), 0xD64D5B)
        .into_iter()
        .filter(|r| r.right() == AREA.right() && r.width() == 14. && r.height() >= 2.)
        .collect()
}

#[test]
fn diagnostic_stripe_independent_of_selection_find_and_occurrence_collision() {
    let source = r#"{
  "first": "needle",
  "broken": "needle\q",
  "last": "needle"
}"#;
    let mut h = Harness::with_path(source, "stripe.json", true);
    let mark = diagnostic_stripes(&mut h);
    assert_eq!(mark.len(), 1);
    assert_eq!(mark[0].height(), 2.);
    let start = source.find("needle").unwrap();
    test_fixture::select(
        &mut h.workspace,
        &mut h.doc,
        Selection {
            anchor: start,
            head: start + 6,
        },
    );
    let green = occurrence_stripes(&mut h);
    assert_eq!(green.len(), 2);
    assert!(green.iter().any(|r| r.intersects(mark[0])));
    assert_eq!(diagnostic_stripes(&mut h), mark);
    h.key(KeyboardKey::F, CTRL);
    assert!(occurrence_stripes(&mut h).is_empty());
    assert_eq!(diagnostic_stripes(&mut h).len(), 1);
    h.key(KeyboardKey::Escape, Modifiers::NONE);
    let mark = diagnostic_stripes(&mut h)[0];
    let byte = h
        .doc
        .document
        .analysis()
        .unwrap()
        .diagnostics()
        .find(|d| d.kind.is_error())
        .unwrap()
        .range
        .start;
    let revision = h.doc.editor_buffer.as_ref().unwrap().revision;
    h.observed_actions.clear();
    h.click(mark.left() + 2., mark.center().y);
    assert!(h.observed_actions.contains(&Action::NavigateDiagnosticAt(
        h.doc.id,
        h.doc.generation,
        Some(revision),
        byte
    )));
}

#[test]
fn diagnostic_stripe_uses_folded_rows_and_does_not_navigate_projected_error() {
    let source =
        "{\n  \"before\": {\n    \"a\": 1,\n    \"b\": 2\n  },\n  \"broken\": ,\n  \"last\": 3\n}";
    let mut h = Harness::with_path(source, "folded.json", true);
    let mark = diagnostic_stripes(&mut h)[0];
    let view = h.workspace.editor_folding(h.doc.id).unwrap();
    let region = view
        .index
        .regions()
        .iter()
        .position(|r| r.range().start < source.find("broken").unwrap())
        .unwrap();
    assert!(h.workspace.toggle_editor_fold(
        h.doc.id,
        h.doc.epoch,
        h.doc.generation,
        view.revision,
        view.index.token(),
        region
    ));
    test_fixture::sync(&h.workspace, &mut h.doc);
    let folded = diagnostic_stripes(&mut h)[0];
    assert!(folded.top() < mark.top());
    let at = pos2(folded.left() + 2., folded.center().y);
    h.frame(vec![Event::PointerMoved(at)], Modifiers::NONE);
    h.frame(
        vec![Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
    );
    h.observed_actions.clear();
    // В промежуточном визуальном снимке нельзя принять старую ошибку за
    // действительную цель; отпускание прежней отметки не должно прыгать.
    h.doc.document = h
        .doc
        .document
        .projected_for_test(source.replace("\"broken\": ,", "\"broken\": 0,").into());
    // Байты запятой не изменились: visual может сохранить её отметку.
    // Это не подтверждённая цель, даже если на неё уже нажата кнопка.
    assert!(!h.doc.document.diagnostics_current());
    assert_eq!(diagnostic_stripes(&mut h).len(), 1);
    h.frame(
        vec![Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
    );
    assert!(
        !h.observed_actions
            .iter()
            .any(|a| matches!(a, Action::NavigateDiagnosticAt(..)))
    );
}

#[test]
fn diagnostic_stripe_readonly_virtual_view_uses_current_action_without_caret_click() {
    let mut h = Harness::with_path("key=\\uXYZQ\n", "probe.properties", false);
    h.doc.editor_buffer = None;
    let mark = diagnostic_stripes(&mut h)[0];
    let byte = h
        .doc
        .document
        .analysis()
        .unwrap()
        .diagnostics()
        .find(|d| d.kind.is_error())
        .unwrap()
        .range
        .start;
    h.observed_actions.clear();
    h.click(mark.left() + 2., mark.center().y);
    assert!(h.observed_actions.contains(&Action::NavigateDiagnosticAt(
        h.doc.id,
        h.doc.generation,
        None,
        byte
    )));
    assert!(
        !h.observed_actions
            .iter()
            .any(|a| matches!(a, Action::SetCaret(..)))
    );
}
