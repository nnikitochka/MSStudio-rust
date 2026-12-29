//! Поле номеров закреплено по X, но использует те же видимые строки, что и текст.

use eframe::egui::{
    Align2, Color32, FontId, Painter, Rect, Ui, Vec2, pos2, style::ScrollAnimation,
};

use crate::theme::EditorPalette;

use super::color;

// IU-262: отступы обычного файлового редактора, включая начальную зону
// иконок (17 px). Вместо отладчиков в ней живёт наша отметка диагностики.
const LEFT_PADDING: f32 = 8.;
const MIN_NUMBER_WIDTH: f32 = 14.;
const NUMBER_TO_DIVIDER: f32 = 42.;
const DIAGNOSTIC_CENTER: f32 = 4. + 4. + 17. * 0.5;
pub(super) const TEXT_INSET: i8 = 2;

pub(super) struct Gutter {
    rect: Rect,
    content: Rect,
    painter: Painter,
    number_right: f32,
    number_font: FontId,
    number: Color32,
    active_number: Color32,
    error: Color32,
    current_line: Color32,
    fold_icon: Color32,
}

impl Gutter {
    pub(super) fn new(ui: &Ui, editor: Rect, line_count: usize, palette: &EditorPalette) -> Self {
        let font = FontId::monospace(
            super::typography::Typography::from_context(ui.ctx()).font_size() - 1.,
        );
        // Шрифт и его реальный advance совпадают с отрисовкой меток.
        // Размер не зависит от строк, которые сейчас попали во viewport.
        let width = ui
            .painter()
            .layout_no_wrap(line_count.max(1).to_string(), font.clone(), Color32::WHITE)
            .size()
            .x;
        let number_right = editor.left() + LEFT_PADDING + width.max(MIN_NUMBER_WIDTH);
        let ppp = ui.pixels_per_point();
        let divider_width = ppp.round().max(1.) / ppp;
        let divider = (((number_right + NUMBER_TO_DIVIDER) * ppp).round() / ppp)
            .min(editor.right() - divider_width)
            .max(editor.left());
        let content_left = divider + divider_width;
        let clip = ui.clip_rect().intersect(editor);
        ui.painter().with_clip_rect(clip).rect_filled(
            Rect::from_min_max(
                pos2(divider, editor.top()),
                pos2(content_left, editor.bottom()),
            ),
            0.,
            color(palette.gutter_divider),
        );
        let rect = editor.with_max_x(divider);
        Self {
            rect,
            content: editor.with_min_x(content_left),
            painter: ui.painter().with_clip_rect(clip.intersect(rect)),
            number_right,
            number_font: font,
            number: color(palette.gutter),
            active_number: color(palette.gutter_active),
            error: color(palette.error),
            current_line: color(palette.current_line),
            fold_icon: color(palette.fold_icon),
        }
    }

    pub(super) fn rect(&self) -> Rect {
        self.rect
    }

    pub(super) fn content(&self) -> Rect {
        self.content
    }

    fn row_rect(&self, row: Rect) -> Rect {
        Rect::from_min_max(
            pos2(self.rect.left(), row.top()),
            pos2(self.rect.right(), row.bottom()),
        )
    }

    pub(super) fn hit_rect(&self, row: Rect) -> Rect {
        self.row_rect(row).intersect(self.painter.clip_rect())
    }

    pub(super) fn highlight(&self, row: Rect) {
        self.painter
            .rect_filled(self.row_rect(row), 0., self.current_line);
    }

    pub(super) fn number(&self, line: usize, y: f32, active: bool) {
        self.number_on(&self.painter, line, y, active);
    }

    pub(super) fn number_on(&self, painter: &Painter, line: usize, y: f32, active: bool) {
        painter.text(
            pos2(self.number_right, y),
            Align2::RIGHT_CENTER,
            line.to_string(),
            self.number_font.clone(),
            if active {
                self.active_number
            } else {
                self.number
            },
        );
    }

    pub(super) fn folding_marker(
        &self,
        ui: &Ui,
        row: Rect,
        id: eframe::egui::Id,
        marker: super::folding::Marker,
        tooltip: &str,
        hit_clip: Rect,
    ) -> eframe::egui::Response {
        // NewUI AllIcons.Gutter.{Fold,Unfold}: exact 9×9 paths and neutral
        // dark stroke. Existing gutter already reserves the separator gap.
        let center = pos2(self.rect.right() - 8., row.center().y);
        let hit = Rect::from_center_size(center, eframe::egui::vec2(11., row.height()))
            .intersect(self.painter.clip_rect())
            .intersect(hit_clip);
        let response = ui
            .interact(hit, id, eframe::egui::Sense::click())
            .on_hover_text(tooltip);
        let expanded = matches!(marker, super::folding::Marker::Top);
        let show = !expanded
            || ui.input(|input| {
                input
                    .pointer
                    .hover_pos()
                    .is_some_and(|p| self.rect.contains(p))
            });
        if show {
            let start = center - eframe::egui::vec2(4.5, 4.5);
            let point = |x, y| start + eframe::egui::vec2(x, y);
            let points = if expanded {
                vec![point(8., 2.75), point(4.5, 6.25), point(1., 2.75)]
            } else {
                vec![point(3., 8.), point(6.5, 4.5), point(3., 1.)]
            };
            self.painter.add(eframe::egui::Shape::line(
                points,
                eframe::egui::Stroke::new(1., self.fold_icon),
            ));
        }
        response.on_hover_cursor(eframe::egui::CursorIcon::PointingHand)
    }

    pub(super) fn diagnostic(&self, y: f32) {
        self.painter.circle_filled(
            pos2(self.number_right + DIAGNOSTIC_CENTER, y),
            3.,
            self.error,
        );
    }

    pub(super) fn forward_wheel(&self, parent: &Ui, content: &Ui) {
        // Поле больше не входит в ScrollArea, но колесо над номерами
        // должно по-прежнему прокручивать тот же документ.
        if content.is_enabled() && parent.rect_contains_pointer(self.painter.clip_rect()) {
            let delta = content.input_mut(|input| std::mem::take(&mut input.smooth_scroll_delta));
            if delta != Vec2::ZERO {
                content.scroll_with_delta_animation(delta, ScrollAnimation::none());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::test_support::HeadlessContextExt;
    use std::path::Path;

    use eframe::egui::{
        Context, Event, FullOutput, Key, Modifiers, MouseWheelSource, MouseWheelUnit, RawInput,
        Shape, TouchPhase, ViewportId, epaint::TextShape, vec2,
    };

    use crate::{
        localization::Localization,
        presentation::EditorDocument,
        theme::ISLAND_DARK,
        workspace::{FileId, PreviewText},
    };

    use super::super::{Studio, test_fixture};
    use super::*;
    use crate::workspace::Workspace;

    const BODY: Rect = Rect {
        min: eframe::egui::Pos2 { x: 13., y: 29. },
        max: eframe::egui::Pos2 { x: 393., y: 233. },
    };

    struct Editor {
        context: Context,
        studio: Studio,
        active: EditorDocument,
        workspace: Option<Workspace>,
        scale: f32,
    }

    impl Editor {
        fn new(text: String, preview: bool, scale: f32) -> Self {
            let context = Context::default();
            let (workspace, active) = if preview {
                (
                    None,
                    EditorDocument {
                        folding: None,
                        nbt_edit: None,
                        epoch: 1,
                        id: FileId::Live(1),
                        generation: 1,
                        document_editable: false,
                        editable: false,
                        editor_buffer: None,
                        document: PreviewText::for_path(text, Path::new("gutter.txt")),
                        caret: (1, 1),
                        scroll: None,
                        restore_scroll: false,
                        reveal_caret: false,
                    },
                )
            } else {
                let (workspace, active) = test_fixture::editor(&text, "gutter.txt", true);
                (Some(workspace), active)
            };
            Self {
                studio: Studio::demo(&context, Localization::russian(), false, false, false),
                context,
                active,
                workspace,
                scale,
            }
        }

        fn frame(&mut self, events: Vec<Event>) -> FullOutput {
            let mut input = RawInput {
                screen_rect: Some(BODY.expand(20.)),
                events,
                focused: true,
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(self.scale);
            self.context.run_headless_ui(input, |ui| {
                let mut actions = Vec::new();
                let result =
                    self.studio
                        .virtual_document(ui, BODY, &self.active, true, &mut actions);
                if let Some(workspace) = &mut self.workspace {
                    test_fixture::apply(ui.ctx(), workspace, &mut self.active, result, actions);
                } else {
                    assert!(result.is_none());
                    test_fixture::scroll_actions(&mut self.active, actions);
                }
            })
        }
    }

    fn text_where(output: &FullOutput, predicate: impl Fn(&str) -> bool) -> (&TextShape, Rect) {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Text(shape) if predicate(shape.galley.text()) => {
                    Some((shape, clipped.clip_rect))
                }
                _ => None,
            })
            .expect("видимая текстовая фигура")
    }

    fn separator(output: &FullOutput) -> Rect {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Rect(shape) if shape.fill == color(ISLAND_DARK.editor.gutter_divider) => {
                    Some(shape.rect)
                }
                _ => None,
            })
            .expect("разделитель редактора")
    }

    #[test]
    fn editor_and_preview_measure_the_whole_document_and_reserve_clearance() {
        for scale in [1_f32, 1.25, 2.] {
            for preview in [false, true] {
                let mut previous_width = 0.;
                for lines in [1, 9, 10, 99, 100, 999, 1000, 1001] {
                    let mut editor =
                        Editor::new(format!("{}a", "a\n".repeat(lines - 1)), preview, scale);
                    let output = editor.frame(vec![]);
                    let bar = separator(&output);
                    let width = bar.left() - BODY.left();
                    assert_eq!(bar.top(), BODY.top());
                    assert_eq!(bar.bottom(), BODY.bottom());
                    assert!((bar.width() * scale - scale.round()).abs() < 0.01);
                    let (contents, clip) = text_where(&output, |text| text.starts_with('a'));
                    assert!(clip.left() >= bar.right());
                    assert!(
                        (contents.pos.x - bar.right() - f32::from(TEXT_INSET)).abs() <= 0.6,
                        "preview={preview}, scale={scale}, lines={lines}, text={:?}, divider={bar:?}",
                        contents.pos
                    );
                    let (label, clip) = text_where(&output, |text| text == "1");
                    let right = label.pos.x + label.galley.size().x;
                    assert!(clip.right() <= bar.left());
                    assert!((bar.left() - right - NUMBER_TO_DIVIDER).abs() <= 0.6);
                    assert!(label.pos.x >= BODY.left() + LEFT_PADDING - 0.6);
                    if matches!(lines, 100 | 1000) {
                        assert!(width > previous_width);
                    } else if lines == 10 {
                        assert!(width >= previous_width); // 14 px minimum IDEA
                    } else if previous_width > 0. {
                        assert_eq!(width, previous_width);
                    }
                    previous_width = width;
                }
            }
        }
    }

    #[test]
    fn live_edit_reflows_at_the_digit_boundary_and_then_stabilizes() {
        let mut editor = Editor::new(format!("{}a", "a\n".repeat(98)), false, 1.);
        let before = editor.frame(vec![]);
        let _ = editor.frame(vec![Event::Key {
            key: Key::Enter,
            physical_key: Some(Key::Enter),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        assert_eq!(editor.active.document.line_count(), 100);
        let after = editor.frame(vec![]);
        let stable = editor.frame(vec![]);
        assert!(separator(&after).left() > separator(&before).left());
        assert_eq!(separator(&after), separator(&stable));
    }

    #[test]
    fn horizontal_scroll_pins_numbers_and_wheel_works_on_the_gutter() {
        for preview in [false, true] {
            let mut editor =
                Editor::new(format!("{}\n", "a".repeat(130)).repeat(250), preview, 1.25);
            let before = editor.frame(vec![]);
            editor.active.scroll = Some([200, 0]);
            editor.active.restore_scroll = true;
            let after = editor.frame(vec![]);
            assert_eq!(separator(&before), separator(&after));
            assert_eq!(
                text_where(&before, |text| text == "1").0.pos,
                text_where(&after, |text| text == "1").0.pos
            );
            let content = |output: &FullOutput| text_where(output, |s| s.starts_with('a')).0.pos.x;
            assert!((content(&before) - content(&after) - 200.).abs() <= 0.6);
            editor.active.restore_scroll = false;
            let _ = editor.frame(vec![
                Event::PointerMoved(pos2(BODY.left() + 8., BODY.center().y)),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0., -168.),
                    modifiers: Modifiers::NONE,
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Wheel,
                },
            ]);
            for _ in 0..4 {
                let _ = editor.frame(vec![]);
            }
            assert!(editor.active.scroll.is_some_and(|[x, y]| x == 200 && y > 0));
        }
    }

    #[test]
    fn click_a_line_number_uses_mode_specific_caret() {
        for preview in [false, true] {
            let mut editor = Editor::new("abcdef\n".repeat(12), preview, 1.);
            let first = editor.frame(vec![]);
            let (label, _) = text_where(&first, |text| text == "4");
            let pos = label.pos + label.galley.size() * 0.5;
            for pressed in [true, false] {
                let _ = editor.frame(vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: eframe::egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ]);
            }
            assert_eq!(editor.active.caret, (if preview { 4 } else { 5 }, 1));
        }
    }

    #[test]
    fn huge_preview_virtualizes_line_numbers_and_keeps_caret_reveal() {
        let mut editor = Editor::new(
            format!("{}{}", "a\n".repeat(30_004), "a".repeat(100_000)),
            true,
            1.,
        );
        assert!(editor.active.document.pathological_editor_size());
        editor.active.caret = (30_005, 96_533);
        editor.active.reveal_caret = true;
        let _ = editor.frame(vec![]);
        editor.active.reveal_caret = false;
        let output = editor.frame(vec![]);
        assert!(editor.active.scroll.is_some_and(|[x, y]| x > 0 && y > 0));
        let labels = output
            .shapes
            .iter()
            .filter(|clipped| match &clipped.shape {
                Shape::Text(shape) => shape.galley.text().parse::<usize>().is_ok(),
                _ => false,
            })
            .count();
        assert!(labels > 0 && labels <= 12, "отрисовано {labels} меток");
        let (last, clip) = text_where(&output, |text| text == "30005");
        assert!(last.pos.x >= BODY.left() + LEFT_PADDING - 0.6);
        assert!(last.pos.y <= clip.bottom());
    }
}
