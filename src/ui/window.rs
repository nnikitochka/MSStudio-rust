use super::{
    Studio,
    icons::{Icon, glyph},
    widgets::{color, control_response},
};
use crate::{
    presentation::{Action, Control, WindowAction},
    theme::metrics,
};
use eframe::egui::{
    Context, CursorIcon, Id, InputState, Pos2, Rect, Sense, Ui, ViewportCommand, pos2, vec2,
    viewport::ResizeDirection,
};

impl Studio {
    pub(super) fn window_controls(
        &self,
        ui: &mut Ui,
        mut right: f32,
        middle: f32,
        controls: &[Control],
        actions: &mut Vec<Action>,
    ) -> f32 {
        let maximized = ui.input(|input| input.viewport().maximized == Some(true));
        let side = metrics::TITLE_BUTTON_SIZE;
        let safe_window = ui.max_rect().shrink(resize_inset(ui.ctx()));
        for control in controls {
            right -= side;
            let rect = Rect::from_min_size(pos2(right, middle - side * 0.5), vec2(side, side));
            let icon =
                if maximized && control.action == Action::Window(WindowAction::ToggleMaximize) {
                    Icon::Restore
                } else {
                    control.icon
                };
            let label = self.localization.text(control.label);
            let response = control_response(
                ui,
                ("window", control.action),
                rect.intersect(safe_window),
                label,
                control.enabled,
            );
            if response.hovered() {
                let fill = if control.action == Action::Window(WindowAction::Close) {
                    self.palette.danger
                } else {
                    self.palette.toolbar_hover
                };
                ui.painter().rect_filled(rect, 0, color(fill));
            }
            glyph(ui.painter(), icon, rect.center(), 16., self.palette.icon);
            if response.on_hover_text(label).clicked() && control.enabled {
                actions.push(control.action);
            }
        }
        right
    }

    /// Передаём перетаскивание рамки оконному менеджеру, не вычисляя размер окна сами.
    pub(super) fn resize_window(&self, ui: &mut Ui, rect: Rect) {
        if ui.input(|input| !resize_available(input)) {
            return;
        }

        // Рамка резервирует области hit-test, но начало native resize берём
        // непосредственно из свежего нажатия. Wayland-композитор может забрать
        // pointer grab и не вернуть release: Response::drag_started тогда
        // пропускает следующий жест, считая предыдущий ещё активным.
        for region in resize_regions(rect) {
            ui.interact(
                region.bounds,
                Id::unique(("resize", region.direction as u8)),
                Sense::drag(),
            );
        }

        if let Some(region) = ui.input(|input| {
            input
                .pointer
                .hover_pos()
                .and_then(|position| resize_hit(rect, position))
        }) {
            ui.ctx().set_cursor_icon(region.cursor);
        }
        if ui.ctx().current_pass_index() == 0
            && let Some(direction) = ui.input(|input| resize_press(rect, input))
        {
            // Отныне жест принадлежит оконному менеджеру, а не виджетам egui.
            ui.ctx().stop_dragging();
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::BeginResize(direction));
        }
    }
}

const RESIZE_EDGE: f32 = 4.0;

#[derive(Clone, Copy)]
struct ResizeRegion {
    bounds: Rect,
    direction: ResizeDirection,
    cursor: CursorIcon,
}

fn resize_available(input: &InputState) -> bool {
    input.viewport().maximized != Some(true) && input.viewport().fullscreen != Some(true)
}

/// Заголовок не должен начинать нативное перемещение окна поверх зоны resize.
pub(super) fn resize_inset(context: &Context) -> f32 {
    if context.input(resize_available) {
        RESIZE_EDGE
    } else {
        0.0
    }
}

fn resize_regions(rect: Rect) -> [ResizeRegion; 8] {
    let edge = |bounds, direction, cursor| ResizeRegion {
        bounds,
        direction,
        cursor,
    };
    let inner = rect.shrink(RESIZE_EDGE);
    [
        // Приоритет углов обеспечивает однозначный hit-test на общих границах.
        edge(
            Rect::from_min_max(rect.min, inner.min),
            ResizeDirection::NorthWest,
            CursorIcon::ResizeNwSe,
        ),
        edge(
            Rect::from_min_max(
                pos2(inner.right(), rect.top()),
                pos2(rect.right(), inner.top()),
            ),
            ResizeDirection::NorthEast,
            CursorIcon::ResizeNeSw,
        ),
        edge(
            Rect::from_min_max(
                pos2(rect.left(), inner.bottom()),
                pos2(inner.left(), rect.bottom()),
            ),
            ResizeDirection::SouthWest,
            CursorIcon::ResizeNeSw,
        ),
        edge(
            Rect::from_min_max(inner.max, rect.max),
            ResizeDirection::SouthEast,
            CursorIcon::ResizeNwSe,
        ),
        edge(
            Rect::from_min_max(
                pos2(inner.left(), rect.top()),
                pos2(inner.right(), inner.top()),
            ),
            ResizeDirection::North,
            CursorIcon::ResizeVertical,
        ),
        edge(
            Rect::from_min_max(
                pos2(inner.left(), inner.bottom()),
                pos2(inner.right(), rect.bottom()),
            ),
            ResizeDirection::South,
            CursorIcon::ResizeVertical,
        ),
        edge(
            Rect::from_min_max(
                pos2(rect.left(), inner.top()),
                pos2(inner.left(), inner.bottom()),
            ),
            ResizeDirection::West,
            CursorIcon::ResizeHorizontal,
        ),
        edge(
            Rect::from_min_max(
                pos2(inner.right(), inner.top()),
                pos2(rect.right(), inner.bottom()),
            ),
            ResizeDirection::East,
            CursorIcon::ResizeHorizontal,
        ),
    ]
}

fn resize_hit(rect: Rect, position: Pos2) -> Option<ResizeRegion> {
    resize_regions(rect)
        .into_iter()
        .find(|region| region.bounds.contains(position))
}

fn resize_press(rect: Rect, input: &InputState) -> Option<ResizeDirection> {
    if !resize_available(input)
        || !input.focused
        || !input.pointer.primary_down()
        || !input.pointer.primary_pressed()
    {
        return None;
    }
    // Берём координату первичного press, а не текущую позицию после движения
    // или сохранённый результат drag hit-test предыдущего кадра.
    let origin = input.events.iter().rev().find_map(|event| match event {
        eframe::egui::Event::PointerButton {
            pos,
            button: eframe::egui::PointerButton::Primary,
            pressed: true,
            ..
        } => Some(*pos),
        _ => None,
    })?;
    resize_hit(rect, origin).map(|region| region.direction)
}

/// Единственный адаптер семантических действий к командам нативного окна.
pub(super) fn apply_window_action(context: &eframe::egui::Context, action: WindowAction) {
    let command = match action {
        WindowAction::Minimize => ViewportCommand::Minimized(true),
        WindowAction::Close => ViewportCommand::Close,
        WindowAction::ToggleMaximize => {
            let maximized = context.input(|input| input.viewport().maximized.unwrap_or(false));
            ViewportCommand::Maximized(!maximized)
        }
    };
    context.send_viewport_cmd(command);
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Event, Modifiers, PointerButton, RawInput, ViewportId, vec2};

    use super::*;

    fn window() -> Rect {
        Rect::from_min_size(pos2(0., 0.), vec2(1180., 760.))
    }

    fn pointer(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    fn request(
        context: &Context,
        events: Vec<Event>,
        focused: bool,
        maximized: bool,
        fullscreen: bool,
    ) -> Option<ResizeDirection> {
        let mut input = RawInput {
            screen_rect: Some(window()),
            events,
            focused,
            ..Default::default()
        };
        let info = input.viewports.get_mut(&ViewportId::ROOT).unwrap();
        info.maximized = Some(maximized);
        info.fullscreen = Some(fullscreen);
        let mut result = None;
        context
            .run_ui(input, |ui| {
                result = ui.input(|input| resize_press(window(), input));
            })
            .drop_without_applying_deltas();
        result
    }

    #[test]
    fn edges_and_corners_have_exact_logical_hit_regions() {
        for (point, expected, cursor) in [
            (
                pos2(590., 2.),
                ResizeDirection::North,
                CursorIcon::ResizeVertical,
            ),
            (
                pos2(590., 758.),
                ResizeDirection::South,
                CursorIcon::ResizeVertical,
            ),
            (
                pos2(2., 380.),
                ResizeDirection::West,
                CursorIcon::ResizeHorizontal,
            ),
            (
                pos2(1178., 380.),
                ResizeDirection::East,
                CursorIcon::ResizeHorizontal,
            ),
            (
                pos2(2., 2.),
                ResizeDirection::NorthWest,
                CursorIcon::ResizeNwSe,
            ),
            (
                pos2(1178., 2.),
                ResizeDirection::NorthEast,
                CursorIcon::ResizeNeSw,
            ),
            (
                pos2(2., 758.),
                ResizeDirection::SouthWest,
                CursorIcon::ResizeNeSw,
            ),
            (
                pos2(1178., 758.),
                ResizeDirection::SouthEast,
                CursorIcon::ResizeNwSe,
            ),
        ] {
            let hit = resize_hit(window(), point).unwrap();
            assert_eq!(hit.direction, expected);
            assert_eq!(hit.cursor, cursor);
        }
        for point in [
            pos2(-1., 0.),
            pos2(590., 20.),
            pos2(21., 60.),
            pos2(1159., 20.),
            pos2(590., 380.),
        ] {
            assert!(resize_hit(window(), point).is_none());
        }
    }

    #[test]
    fn fresh_press_resizes_even_when_compositor_consumed_previous_release() {
        let context = Context::default();
        let press = |point| pointer(point, PointerButton::Primary, true);
        assert_eq!(
            request(&context, vec![press(pos2(1178., 380.))], true, false, false),
            Some(ResizeDirection::East)
        );
        // Нативный Wayland grab забирает release. Никакого синтетического
        // отпускания и сброса всей UI-модели между двумя реальными жестами.
        assert_eq!(
            request(&context, vec![Event::PointerGone], true, false, false),
            None
        );
        assert_eq!(
            request(
                &context,
                vec![Event::PointerMoved(pos2(2., 380.))],
                true,
                false,
                false
            ),
            None
        );
        assert_eq!(
            request(&context, vec![press(pos2(2., 380.))], true, false, false),
            Some(ResizeDirection::West)
        );
        assert_eq!(
            request(
                &context,
                vec![Event::PointerMoved(pos2(20., 380.))],
                true,
                false,
                false
            ),
            None
        );
    }

    #[test]
    fn resize_rejects_non_primary_released_and_unavailable_window_presses() {
        let pos = pos2(2., 2.);
        let press = pointer(pos, PointerButton::Primary, true);
        assert_eq!(
            request(
                &Context::default(),
                vec![pointer(pos, PointerButton::Secondary, true)],
                true,
                false,
                false
            ),
            None
        );
        assert_eq!(
            request(
                &Context::default(),
                vec![press.clone(), pointer(pos, PointerButton::Primary, false)],
                true,
                false,
                false
            ),
            None
        );
        for (focused, maximized, fullscreen) in [
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            assert_eq!(
                request(
                    &Context::default(),
                    vec![press.clone()],
                    focused,
                    maximized,
                    fullscreen
                ),
                None
            );
        }
    }
}
