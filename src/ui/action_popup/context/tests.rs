use eframe::egui::{
    FullOutput, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, RawInput, Rect, Sense,
    Shape, TouchPhase, pos2,
};

use super::*;
use crate::theme::ISLAND_DARK;

struct MenuHarness {
    ctx: Context,
    screen: Rect,
    owner: Id,
}

impl MenuHarness {
    fn new(height: f32) -> Self {
        let ctx = Context::default();
        crate::ui::widgets::configure_theme(&ctx, &ISLAND_DARK);
        Self {
            ctx,
            screen: Rect::from_min_size(Pos2::ZERO, vec2(430., height)),
            owner: Id::unique("context-menu-test-owner"),
        }
    }

    fn frame(
        &self,
        events: Vec<Event>,
        entries: impl Fn() -> Vec<Entry<'static, &'static str>>,
    ) -> (FullOutput, Option<&'static str>) {
        let mut selected = None;
        let output = self.ctx.run_ui(
            RawInput {
                screen_rect: Some(self.screen),
                events,
                ..Default::default()
            },
            |ui| {
                let owner = ui.interact(self.screen, self.owner, Sense::click());
                if let Some(action) = context_menu(&owner, Trigger::Widget, &ISLAND_DARK, &entries)
                {
                    selected = Some(action);
                }
            },
        );
        (output, selected)
    }

    fn open(&self, entries: impl Fn() -> Vec<Entry<'static, &'static str>>) -> FullOutput {
        let p = pos2(20., 25.);
        self.frame(vec![Event::PointerMoved(p)], &entries)
            .0
            .drop_without_applying_deltas();
        self.frame(vec![button(p, PointerButton::Secondary, true)], &entries)
            .0
            .drop_without_applying_deltas();
        self.frame(vec![button(p, PointerButton::Secondary, false)], &entries)
            .0
            .drop_without_applying_deltas();
        self.frame(Vec::new(), &entries).0
    }

    fn is_open(&self) -> bool {
        Popup::is_id_open(&self.ctx, self.owner.with("popup"))
    }

    fn click(
        &self,
        p: Pos2,
        entries: impl Fn() -> Vec<Entry<'static, &'static str>>,
    ) -> Option<&'static str> {
        self.frame(
            vec![
                Event::PointerMoved(p),
                button(p, PointerButton::Primary, true),
            ],
            &entries,
        )
        .0
        .drop_without_applying_deltas();
        let (output, action) = self.frame(vec![button(p, PointerButton::Primary, false)], &entries);
        output.drop_without_applying_deltas();
        action
    }
}

fn button(p: Pos2, button: PointerButton, pressed: bool) -> Event {
    Event::PointerButton {
        pos: p,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn escape(pressed: bool) -> Event {
    Event::Key {
        key: Key::Escape,
        physical_key: Some(Key::Escape),
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

/// Сверяется видимый, а не только разбитый на строки текст:
/// отрезанное окно может продолжать создавать shapes за границей clip.
fn visible_text(output: &FullOutput, text: &str) -> Option<Pos2> {
    output.shapes.iter().find_map(|clipped| {
        let Shape::Text(shape) = &clipped.shape else {
            return None;
        };
        let rect = shape.galley.rect.translate(shape.pos.to_vec2());
        (shape.galley.text() == text && clipped.clip_rect.contains_rect(rect))
            .then(|| rect.center())
    })
}

#[test]
fn shared_context_disabled_item_does_not_dispatch_or_close() {
    let harness = MenuHarness::new(220.);
    let entries = || {
        vec![
            Entry::Command {
                label: "Недоступно",
                icon: Some(Icon::Copy),
                enabled: false,
                shortcut: Some("F9".into()),
                action: "wrong",
            },
            Entry::Separator,
            Entry::command("Копировать", "copy"),
        ]
    };
    let output = harness.open(entries);
    let unavailable = visible_text(&output, "Недоступно").unwrap();
    let copy = visible_text(&output, "Копировать").unwrap();
    assert!(visible_text(&output, "F9").is_some());
    output.drop_without_applying_deltas();
    assert!(harness.is_open());
    assert_eq!(harness.click(unavailable, entries), None);
    assert!(harness.is_open());
    assert_eq!(harness.click(copy, entries), Some("copy"));
    assert!(!harness.is_open());
}

#[test]
fn oversized_context_scrolls_to_real_last_command() {
    let harness = MenuHarness::new(150.);
    let entries = || {
        let mut entries = vec![Entry::command("Начало", "start")];
        for _ in 0..10 {
            entries.push(Entry::command("Промежуточный пункт", "middle"));
        }
        entries.push(Entry::Separator);
        entries.push(Entry::command("Последняя команда", "finish"));
        entries
    };
    let output = harness.open(entries);
    let start = visible_text(&output, "Начало").unwrap();
    assert!(visible_text(&output, "Последняя команда").is_none());
    output.drop_without_applying_deltas();
    harness
        .frame(
            vec![
                Event::PointerMoved(start),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0., -720.),
                    modifiers: Modifiers::NONE,
                    source: MouseWheelSource::Wheel,
                    phase: TouchPhase::Move,
                },
            ],
            entries,
        )
        .0
        .drop_without_applying_deltas();
    let (output, _) = harness.frame(Vec::new(), entries);
    let finish = visible_text(&output, "Последняя команда").unwrap();
    assert!(harness.screen.contains(finish));
    assert!(visible_text(&output, "Начало").is_none());
    output.drop_without_applying_deltas();
    assert_eq!(harness.click(finish, entries), Some("finish"));
}

#[test]
fn escape_closes_cascade_before_root_without_hover_reopening() {
    let harness = MenuHarness::new(220.);
    let entries = || {
        vec![Entry::Submenu {
            label: "Открыть в…",
            enabled: true,
            entries: vec![Entry::command("Другой редактор", "external")],
        }]
    };
    let output = harness.open(entries);
    let parent = visible_text(&output, "Открыть в…").unwrap();
    output.drop_without_applying_deltas();
    harness
        .frame(vec![Event::PointerMoved(parent)], entries)
        .0
        .drop_without_applying_deltas();
    let (output, _) = harness.frame(Vec::new(), entries);
    assert!(visible_text(&output, "Другой редактор").is_some());
    output.drop_without_applying_deltas();
    harness
        .frame(vec![escape(true)], entries)
        .0
        .drop_without_applying_deltas();
    let (output, _) = harness.frame(vec![escape(false)], entries);
    assert!(harness.is_open());
    assert!(visible_text(&output, "Другой редактор").is_none());
    output.drop_without_applying_deltas();
    harness
        .frame(vec![escape(true)], entries)
        .0
        .drop_without_applying_deltas();
    assert!(!harness.is_open());
}

#[test]
fn path_preview_cascade_preserves_parent_and_copies_only_chosen_row() {
    let harness = MenuHarness::new(220.);
    let entries = || {
        vec![
            Entry::Submenu {
                label: "Копировать путь/ссылку",
                enabled: true,
                entries: vec![
                    Entry::Preview {
                        label: "Имя файла",
                        enabled: true,
                        shortcut: None,
                        text: "config.yml".into(),
                        activate: None,
                        action: "name",
                    },
                    Entry::Separator,
                    Entry::Preview {
                        label: "Путь от корня сборки",
                        enabled: true,
                        shortcut: None,
                        text: format!("{}/config.yml", "very-large-component/".repeat(30)),
                        activate: None,
                        action: "relative",
                    },
                ],
            },
            Entry::command("Открыть", "open"),
        ]
    };
    let output = harness.open(entries);
    let parent = visible_text(&output, "Копировать путь/ссылку").unwrap();
    let sibling = visible_text(&output, "Открыть").unwrap();
    output.drop_without_applying_deltas();
    harness
        .frame(vec![Event::PointerMoved(parent)], entries)
        .0
        .drop_without_applying_deltas();
    let (output, action) = harness.frame(Vec::new(), entries);
    let child = visible_text(&output, "Имя файла").unwrap();
    assert!(
        child.x > parent.x + 100.,
        "дочернее меню не поверх родителя"
    );
    assert!(visible_text(&output, "Путь от корня сборки").is_some());
    assert_eq!(visible_text(&output, "Открыть"), Some(sibling));
    assert_eq!(action, None);
    output.drop_without_applying_deltas();
    assert!(harness.is_open());
    assert_eq!(harness.click(child, entries), Some("name"));
    assert!(!harness.is_open());
}
