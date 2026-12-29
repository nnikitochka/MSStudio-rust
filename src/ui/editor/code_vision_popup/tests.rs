use super::*;
use std::path::Path;

fn site(path: &str, line: usize, column: usize) -> HoconUsageSite {
    HoconUsageSite::fixture(Path::new(path), line, column, "a = ${key}", 4..10)
}

#[test]
fn separate_occurrences_on_one_line_count_twice_but_offer_one_navigation_row() {
    let sites = [
        site("z.conf", 4, 1),
        site("a.conf", 4, 5),
        site("a.conf", 4, 2),
        site("a.conf", 3, 6),
    ];
    assert_eq!(&*rows(&sites, None), &[3, 2, 0]);
    assert_eq!(&*rows(&sites, Some(Path::new("a.conf"))), &[3, 2]);
    assert!(rows(&sites, Some(Path::new("other.conf"))).is_empty());
}

#[test]
fn russian_usage_count_distinguishes_zero_one_and_teens() {
    let l = Localization::russian();
    for (count, text) in [
        (0, "Нет использований"),
        (1, "1 использование"),
        (2, "2 использования"),
        (11, "11 использований"),
        (21, "21 использование"),
        (112, "112 использований"),
    ] {
        assert_eq!(label(l, count), text);
    }
    assert_eq!(partial_label(l, 1), "≥ 1 использование");
}

/// Настоящий worker и проектная область, а не подставленная строка по имени.
/// Проверяем путь от щелчка по счётчику до guarded action и координат в буфере.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn popup_enter_uses_selected_exact_occurrence_escape_does_not_change_the_document() {
    use crate::{
        project_io::{IoHost, ProjectIo},
        ui::test_support::HeadlessContextExt,
    };
    use msstudio_app::project_io::fixtures::EditingFixture;
    use std::{cell::Cell, sync::mpsc::channel, time::Duration};

    // Воспроизводим прокручиваемое окно из нативной проверки (15 ссылок).
    let mut source = String::from("root_key = 1024\nfirst = ${root_key}\nsecond = ${root_key}\n");
    let second_byte = source.rfind("root_key").unwrap();
    for i in 0..13 {
        source.push_str(&format!("extra_{i} = ${{root_key}}\n"));
    }
    let mut fixture = EditingFixture::for_file("test.conf", &source);
    let mut io = ProjectIo::new(Ok(fixture.repo.clone()));
    let (wake, woken) = channel();
    let host = IoHost {
        wake: Arc::new(move || {
            let _ = wake.send(());
        }),
        choose_directory: |_| panic!("unexpected picker"),
        open_external: |_, _| panic!("unexpected launch"),
    };
    loop {
        io.poll_hocon_graph(&host, &mut fixture.state);
        if fixture
            .state
            .model()
            .editor
            .document
            .as_ref()
            .and_then(|d| d.document.hocon_usage_lenses())
            .is_some_and(|s| {
                s.complete
                    && s.declarations
                        .first()
                        .is_some_and(|d| d.complete && d.usages.len() == 15)
            })
        {
            break;
        }
        woken
            .recv_timeout(Duration::from_secs(8))
            .expect("HOCON worker completed");
    }
    let ctx = Context::default();
    let mut studio = Studio::with_state(
        &ctx,
        Localization::russian(),
        false,
        false,
        false,
        fixture.state,
        io,
    );
    let doc = studio.presentation.model().editor.document.unwrap();
    let snap = doc.document.hocon_usage_lenses().unwrap();
    let decl = snap
        .declarations
        .iter()
        .position(|d| d.range.start == 0)
        .unwrap();
    let owner = super::super::surface::widget_id(doc.epoch, doc.id, doc.generation);
    let key = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let clock = Cell::new(0.);
    let frame = |open: bool, events, studio: &Studio| {
        let mut actions = vec![];
        clock.set(clock.get() + 0.3);
        let output = ctx.run_headless_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1024., 720.))),
                time: Some(clock.get()),
                events,
                ..Default::default()
            },
            |ui| {
                if open && ui.ctx().current_pass_index() == 0 {
                    activate(ui, owner, &doc, decl, egui::pos2(30., 80.), &mut actions);
                }
                render(studio, ui, owner, &doc, &mut actions, None);
            },
        );
        // Проверяем сформированные команды рисования, не внутреннюю модель.
        fn gather(shape: &egui::Shape, fill: egui::Color32, rows: &mut Vec<Rect>) {
            match shape {
                egui::Shape::Rect(r) if r.fill == fill && r.rect.height() == table::ROW => {
                    rows.push(r.rect);
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        gather(shape, fill, rows);
                    }
                }
                _ => {}
            }
        }
        let mut highlights = vec![];
        let fill = crate::ui::widgets::color(studio.palette.selection);
        for shape in &output.shapes {
            gather(&shape.shape, fill, &mut highlights);
        }
        output.drop_without_applying_deltas();
        (actions, highlights)
    };
    let selected_rect = |highlights: Vec<Rect>| {
        assert_eq!(
            highlights.len(),
            1,
            "ровно одна выделенная строка: {highlights:?}"
        );
        highlights[0]
    };
    assert!(frame(true, vec![], &studio).0.is_empty());
    assert!(bounds(&ctx, owner).is_some());
    // Первый проход может только вычислить геометрию, затем завершится
    // штатная анимация появления egui Popup.
    frame(false, vec![], &studio);
    let first = selected_rect(frame(false, vec![], &studio).1);
    let second = first.translate(egui::vec2(0., table::ROW));
    let (actions, selected) = frame(false, vec![key(Key::ArrowDown)], &studio);
    assert!(actions.is_empty());
    assert_eq!(
        selected_rect(selected),
        second,
        "Down меняет именно нарисованный фон"
    );
    assert_eq!(
        selected_rect(frame(false, vec![key(Key::ArrowUp)], &studio).1),
        first
    );
    // Курсор на предыдущей строке не мешает навигации с клавиатуры.
    frame(false, vec![Event::PointerMoved(first.center())], &studio);
    assert_eq!(
        selected_rect(frame(false, vec![key(Key::ArrowDown)], &studio).1),
        second
    );
    // Движение мыши выбирает строку, как в IDEA, без двух подсвеченных строк.
    assert_eq!(
        selected_rect(
            frame(
                false,
                vec![Event::PointerMoved(first.center() + egui::vec2(1., 0.))],
                &studio
            )
            .1
        ),
        first
    );
    assert_eq!(
        selected_rect(frame(false, vec![Event::PointerMoved(second.center())], &studio).1),
        second
    );
    // Совмещённый ввод не должен вернуть выделение под оставшийся указатель.
    assert_eq!(
        selected_rect(
            frame(
                false,
                vec![
                    key(Key::ArrowUp),
                    Event::PointerMoved(second.center() + egui::vec2(1., 0.))
                ],
                &studio
            )
            .1
        ),
        first
    );
    for _ in 0..5 {
        assert_eq!(selected_rect(frame(false, vec![], &studio).1), first);
    }
    assert!(
        ctx.repaint_causes()
            .iter()
            .all(|cause| !cause.file.ends_with("code_vision_popup.rs")),
        "статичное окно не запрашивает кадры постоянно"
    );
    assert!(
        frame(false, vec![Event::Text("second".into())], &studio)
            .0
            .is_empty()
    );
    assert_eq!(
        ctx.data(|d| d.get_temp::<Table>(slot())).unwrap().selected,
        1
    );
    // Escape first closes speed search, then closes the popup without navigation.
    assert!(frame(false, vec![key(Key::Escape)], &studio).0.is_empty());
    assert!(Popup::is_id_open(&ctx, popup_id(owner)));
    assert!(frame(false, vec![key(Key::Escape)], &studio).0.is_empty());
    assert!(!Popup::is_id_open(&ctx, popup_id(owner)));
    assert!(frame(true, vec![], &studio).0.is_empty());
    assert!(
        frame(false, vec![key(Key::ArrowDown)], &studio)
            .0
            .is_empty()
    );
    let (actions, _) = frame(false, vec![key(Key::Enter)], &studio);
    assert_eq!(
        actions,
        vec![Action::OpenHoconUsage {
            file: doc.id,
            snapshot: snap.stamp,
            declaration: decl,
            usage: 1
        }]
    );
    studio.presentation.dispatch(actions[0]);
    let target = studio.presentation.model().editor.document.unwrap();
    assert_eq!(target.editor_buffer.unwrap().displayed_caret, second_byte);
    assert_eq!(&*target.document.text, source.as_str());
}
