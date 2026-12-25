use super::*;
use crate::ui::test_support::HeadlessContextExt;
use crate::{
    localization::{Key, Localization},
    presentation::PanelId,
    workspace::{FileId, FileKind},
};
use eframe::egui::scroll_area::State;
use eframe::egui::{
    Context, Event, Modifiers, MouseWheelSource, MouseWheelUnit, RawInput, TouchPhase,
};

fn model(rows: usize, selected: usize) -> SwitcherModel {
    let entry = |target, label, selected| SwitcherEntry {
        target,
        label,
        selected,
        action: Action::ChooseSwitcher(target),
    };
    SwitcherModel {
        title: Key::SwitcherTitle,
        recent_files_title: Key::SwitcherRecentFiles,
        tool_windows_title: Key::SwitcherToolWindows,
        tools: [PanelId::Project, PanelId::Terminal]
            .into_iter()
            .map(|panel| {
                entry(
                    SwitchTarget::Panel(panel),
                    SwitcherLabel::Text(Key::ProjectTitle),
                    false,
                )
            })
            .collect(),
        files: (0..rows)
            .map(|row| {
                entry(
                    SwitchTarget::File(FileId::Live(row as u32)),
                    SwitcherLabel::File(format!("config-{row}.yml").into(), FileKind::Yaml),
                    row == selected,
                )
            })
            .collect(),
    }
}

fn render(
    context: &Context,
    studio: &Studio,
    window: Rect,
    model: &SwitcherModel,
    actions: &mut Vec<Action>,
    events: Vec<Event>,
) {
    context
        .run_headless_ui(
            RawInput {
                screen_rect: Some(window),
                events,
                ..Default::default()
            },
            |ui| studio.switcher_popup(ui, window, model, actions),
        )
        .drop_without_applying_deltas();
}

fn state(context: &Context) -> State {
    State::load(context, scroll::state_id(SCROLL_ROLE, "files")).unwrap()
}

fn visible(context: &Context, window: Rect, count: usize, selected: usize) {
    let rect = context
        .memory(|memory| memory.area_rect(Id::unique("editor-switcher")))
        .unwrap();
    assert!(window.contains_rect(rect), "{rect:?} outside {window:?}");
    let height = columns(popup_rect(window, count.max(3)))[1].height() - COLUMN_HEADER;
    let offset = state(context).clamped_offset().y;
    let top = selected as f32 * metrics::TREE_ROW_HEIGHT;
    assert!(
        offset <= top + 0.1 && offset + height + 0.1 >= top + metrics::TREE_ROW_HEIGHT,
        "selected {selected}, offset {offset}, height {height}"
    );
}

#[test]
fn popup_and_selected_row_fit_for_1_40_and_64_tabs_even_at_minimum_window() {
    for (count, size) in [
        (1, vec2(1180., 860.)),
        (40, vec2(1180., 860.)),
        (64, vec2(680., 420.)),
    ] {
        let context = Context::default();
        let studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let window = Rect::from_min_size(pos2(0., 0.), size);
        let mdl = model(count, count - 1);
        for _ in 0..3 {
            render(&context, &studio, window, &mdl, &mut Vec::new(), Vec::new());
        }
        visible(&context, window, count, count - 1);
    }
}

#[test]
fn selection_reveals_once_after_navigation_resize_and_reopen() {
    let context = Context::default();
    let studio = Studio::demo(&context, Localization::russian(), false, false, false);
    let window = Rect::from_min_size(pos2(0., 0.), vec2(1180., 860.));
    let mdl = model(64, 63);
    for _ in 0..3 {
        render(&context, &studio, window, &mdl, &mut Vec::new(), Vec::new());
    }
    visible(&context, window, 64, 63);
    let body = columns(popup_rect(window, 64))[1];
    let before = state(&context).clamped_offset().y;
    // Ручная прокрутка не должна тут же прыгать назад к выбранному пункту.
    render(
        &context,
        &studio,
        window,
        &mdl,
        &mut Vec::new(),
        vec![
            Event::PointerMoved(body.center()),
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(0., 250.),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Wheel,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    render(&context, &studio, window, &mdl, &mut Vec::new(), Vec::new());
    assert!(state(&context).clamped_offset().y < before);
    // Следующий выбор клавиатурой снова становится видимым уже в этом кадре.
    let moved = model(64, 62);
    render(
        &context,
        &studio,
        window,
        &moved,
        &mut Vec::new(),
        Vec::new(),
    );
    visible(&context, window, 64, 62);
    let narrow = Rect::from_min_size(pos2(0., 0.), vec2(680., 420.));
    render(
        &context,
        &studio,
        narrow,
        &moved,
        &mut Vec::new(),
        Vec::new(),
    );
    visible(&context, narrow, 64, 62);
    render(
        &context,
        &studio,
        narrow,
        &moved,
        &mut vec![Action::Escape],
        Vec::new(),
    );
    assert!(
        context
            .data(|data| data.get_temp::<(SwitchTarget, usize, f32)>(
                Id::unique("editor-switcher").with("selection-view")
            ))
            .is_none()
    );
    render(
        &context,
        &studio,
        narrow,
        &moved,
        &mut Vec::new(),
        Vec::new(),
    );
    visible(&context, narrow, 64, 62);
}
