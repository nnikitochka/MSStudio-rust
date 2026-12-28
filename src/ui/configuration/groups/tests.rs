use eframe::egui::{
    Align, Context, Event, FullOutput, Key, Layout, Modifiers, MouseWheelSource, MouseWheelUnit,
    PointerButton, Pos2, RawInput, ScrollArea, Shape, TouchPhase, pos2, scroll_area::State,
};

use crate::{
    presentation::ConfigurationGroupRow,
    theme::ISLAND_DARK,
    ui::{scroll, test_support::HeadlessContextExt},
};

use super::*;

const CONTENT: &str = "configuration-content-test";

struct Fixture {
    context: Context,
    model: ConfigurationModel,
    width: f32,
    time: f64,
}

impl Fixture {
    fn new(width: f32) -> Self {
        let root = serde_json::from_str::<ServerRootId>("1").unwrap();
        let group = ConfigurationGroup::General;
        Self {
            context: Context::default(),
            model: ConfigurationModel {
                active: true,
                root: Some(root),
                groups: ConfigurationGroup::ALL
                    .into_iter()
                    .map(|kind| ConfigurationGroupRow {
                        group: kind,
                        selected: kind == group,
                        action: Action::SelectConfigurationGroup(kind),
                    })
                    .collect(),
                selected: Some(group),
                fields: vec![],
                notice: None,
                loading: false,
            },
            width,
            time: 0.,
        }
    }

    fn frame(&mut self, events: Vec<Event>, enabled: bool) -> (FullOutput, Vec<Action>) {
        self.time += 0.035;
        let mut actions = Vec::new();
        let rect = Rect::from_min_size(pos2(32., 24.), vec2(self.width, 290.));
        let output = self.context.run_headless_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(640., 400.))),
                time: Some(self.time),
                events,
                ..Default::default()
            },
            |ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    let body = show(
                        ui,
                        rect,
                        &self.model,
                        Localization::russian(),
                        &ISLAND_DARK,
                        &mut actions,
                    );
                    // Проверяем независимость ленты и прокручиваемой формы.
                    let (mut child, form) = scroll::section(
                        ui,
                        CONTENT,
                        self.model.root,
                        body,
                        Layout::top_down(Align::Min),
                        ScrollArea::vertical().auto_shrink([false, false]),
                        None,
                    );
                    form.show(&mut child, |ui| {
                        ui.allocate_exact_size(vec2(32., 1200.), Sense::hover());
                    });
                });
            },
        );
        (output, actions)
    }

    fn settle(&mut self, enabled: bool) -> FullOutput {
        let mut output = self.frame(vec![], enabled).0;
        for _ in 0..15 {
            output = self.frame(vec![], enabled).0;
        }
        output
    }

    fn wheel(&mut self, y: f32, delta: f32, enabled: bool) -> FullOutput {
        self.frame(
            vec![
                Event::PointerMoved(pos2(90., y)),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0., delta),
                    modifiers: Modifiers::NONE,
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Wheel,
                },
            ],
            enabled,
        );
        self.settle(enabled)
    }

    fn click(&mut self, pos: Pos2) -> Vec<Action> {
        self.frame(vec![Event::PointerMoved(pos)], true);
        let press = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        assert!(self.frame(vec![press(true)], true).1.is_empty());
        self.frame(vec![press(false)], true).1
    }

    fn key(&mut self, key: Key) -> Vec<Action> {
        self.frame(
            vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            true,
        )
        .1
    }

    fn offset(&self) -> f32 {
        State::load(&self.context, scroll::state_id(ROLE, self.model.root))
            .unwrap()
            .clamped_offset()
            .x
    }

    fn form_offset(&self) -> f32 {
        State::load(&self.context, scroll::state_id(CONTENT, self.model.root))
            .unwrap()
            .clamped_offset()
            .y
    }

    fn select(&mut self, group: ConfigurationGroup) {
        self.model.selected = Some(group);
        for row in &mut self.model.groups {
            row.selected = row.group == group;
        }
    }
}

fn fully_visible_label(output: &FullOutput, group: ConfigurationGroup) -> Option<Pos2> {
    let label = Localization::russian().text(group.label());
    output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            Shape::Text(text)
                if text.galley.text() == label
                    && clipped
                        .clip_rect
                        .contains_rect(text.galley.rect.translate(text.pos.to_vec2())) =>
            {
                Some(text.pos + text.galley.rect.center().to_vec2())
            }
            _ => None,
        })
}

#[test]
fn narrow_groups_scroll_and_select_without_the_form_following() {
    use ConfigurationGroup::{General, Security};

    let mut fixture = Fixture::new(192.);
    let initial = fixture.frame(vec![], true).0;
    assert!(fully_visible_label(&initial, General).is_some());
    assert!(fully_visible_label(&initial, Security).is_none());
    assert_eq!(fixture.offset(), 0.);

    let last = fixture.wheel(48., -500., true);
    let pos = fully_visible_label(&last, Security).expect("последняя вкладка видна целиком");
    let scrolled = fixture.offset();
    assert!(scrolled > 100.);
    assert_eq!(fixture.form_offset(), 0.);

    assert_eq!(
        fixture.click(pos),
        [Action::SelectConfigurationGroup(Security)]
    );
    fixture.select(Security);
    let selected = fixture.settle(true);
    assert!(fully_visible_label(&selected, Security).is_some());
    assert_eq!(fixture.offset(), scrolled);

    fixture.wheel(127., -220., true);
    assert!(fixture.form_offset() > 0.);
    assert_eq!(fixture.offset(), scrolled);
    let frozen = fixture.wheel(48., 500., false);
    assert!(fully_visible_label(&frozen, Security).is_some());
    assert_eq!(fixture.offset(), scrolled);

    fixture.wheel(48., 500., true);
    assert_eq!(fixture.offset(), 0., "ручной скролл не отбирается");
    fixture.width = 184.;
    let shrunk = fixture.settle(true);
    assert!(fully_visible_label(&shrunk, Security).is_some());
    assert!(fixture.offset() > 100.);

    fixture.width = 540.;
    let wide = fixture.settle(true);
    assert_eq!(fixture.offset(), 0.);
    for group in ConfigurationGroup::ALL {
        assert!(fully_visible_label(&wide, group).is_some());
    }
}

#[test]
fn replacing_the_root_retires_its_scroll_state_and_reveals_current_selection() {
    use ConfigurationGroup::{General, Security};

    let mut fixture = Fixture::new(192.);
    fixture.frame(vec![], true);
    fixture.wheel(48., -500., true);
    assert!(fixture.offset() > 100.);
    let previous = scroll::state_id(ROLE, fixture.model.root);

    fixture.model.root = Some(serde_json::from_str::<ServerRootId>("2").unwrap());
    let new_root = fixture.settle(true);
    assert!(State::load(&fixture.context, previous).is_none());
    assert_eq!(fixture.offset(), 0.);
    assert!(fully_visible_label(&new_root, General).is_some());

    fixture.select(Security);
    let other_selection = fixture.settle(true);
    assert!(fixture.offset() > 100.);
    assert!(fully_visible_label(&other_selection, Security).is_some());
}

#[test]
fn group_click_anchors_tab_and_enter_keyboard_navigation() {
    use ConfigurationGroup::{General, Worlds};

    let mut fixture = Fixture::new(540.);
    let (initial, _) = fixture.frame(vec![], true);
    let general = fully_visible_label(&initial, General).unwrap();
    assert_eq!(
        fixture.click(general),
        [Action::SelectConfigurationGroup(General)]
    );
    fixture.frame(vec![Event::PointerMoved(pos2(600., 120.))], true);
    assert!(fixture.key(Key::Tab).is_empty());
    assert_eq!(
        fixture.key(Key::Enter),
        [Action::SelectConfigurationGroup(Worlds)]
    );
}
