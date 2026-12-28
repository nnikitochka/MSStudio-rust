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

fn title_button(right: f32, middle: f32) -> Rect {
    let width = metrics::TITLE_BUTTON_SIZE;
    let height = metrics::HEADER_HEIGHT;
    Rect::from_min_size(
        pos2(right - width, middle - height * 0.5),
        vec2(width, height),
    )
}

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
        let safe_window = ui.max_rect().shrink(resize_inset(ui.ctx()));
        for control in controls {
            let rect = title_button(right, middle);
            right = rect.left();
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
            glyph(
                ui.painter(),
                icon,
                rect.center(),
                metrics::TITLE_ICON_SIZE,
                self.palette.icon,
            );
            if response.on_hover_text(label).clicked() && control.enabled {
                actions.push(control.action);
            }
        }
        right
    }

    /// Модальный диалог блокирует команды рабочего экрана, но не оконный менеджер.
    /// При захвате композитором начало жеста должно приходить из первичного
    /// нажатия, а не из Response виджета под модальным слоем.
    pub(super) fn project_modal_window_input(&self, ui: &mut Ui, rect: Rect, controls: &[Control]) {
        self.resize_window(ui, rect);
        let ctx = ui.ctx();
        let inset = resize_inset(ctx);
        let hit = |position: Pos2| {
            controls.iter().enumerate().find_map(|(index, control)| {
                let Action::Window(action) = control.action else {
                    return None;
                };
                let right = rect.right() - index as f32 * metrics::TITLE_BUTTON_SIZE;
                let bounds = title_button(right, rect.top() + metrics::HEADER_HEIGHT * 0.5);
                (bounds.intersect(rect.shrink(inset)).contains(position)
                    && !(inset > 0. && resize_hit(rect, position).is_some()))
                .then_some((bounds, action, control.icon))
            })
        };
        if let Some(position) = ui.input(|input| input.pointer.hover_pos())
            && let Some((bounds, action, icon)) = hit(position)
        {
            let fill = if action == WindowAction::Close {
                self.palette.danger
            } else {
                self.palette.toolbar_hover
            };
            ui.painter().rect_filled(bounds, 0, color(fill));
            let icon = if action == WindowAction::ToggleMaximize
                && ui.input(|input| input.viewport().maximized == Some(true))
            {
                Icon::Restore
            } else {
                icon
            };
            glyph(
                ui.painter(),
                icon,
                bounds.center(),
                metrics::TITLE_ICON_SIZE,
                self.palette.icon,
            );
        }
        if ctx.current_pass_index() != 0 {
            return;
        }
        // Глобальный Modal перехватывает Responses, поэтому отслеживаем только
        // первичное нажатие/клик системных кнопок, сохраняя исходную цель.
        let (press, release) = ui.input(|input| {
            let mut press = None;
            let mut release = None;
            for event in &input.events {
                if let eframe::egui::Event::PointerButton {
                    pos,
                    button: eframe::egui::PointerButton::Primary,
                    pressed,
                    ..
                } = event
                {
                    if *pressed {
                        press = Some(*pos);
                    } else {
                        release = Some(*pos);
                    }
                }
            }
            (press, release.filter(|_| input.pointer.primary_clicked()))
        });
        let id = Id::unique("modal-window-control-press");
        let button = ctx.data_mut(|data| {
            if let Some(position) = press {
                data.insert_temp(id, hit(position).map(|(_, action, _)| action));
            }
            release.and_then(|position| {
                let origin = data.get_temp::<Option<WindowAction>>(id).flatten();
                data.remove::<Option<WindowAction>>(id);
                hit(position)
                    .map(|(_, action, _)| action)
                    .filter(|action| Some(*action) == origin)
            })
        });
        if let Some(action) = button
            && !(self.presentation.file_mutation_running() && action == WindowAction::Close)
        {
            apply_window_action(ctx, action);
        } else if ui.input(|input| modal_drag_press(rect, input)) {
            ctx.stop_dragging();
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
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

pub(in crate::ui) const RESIZE_EDGE: f32 = 4.0;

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

fn fresh_primary_press(input: &InputState) -> Option<Pos2> {
    if !input.focused || !input.pointer.primary_down() || !input.pointer.primary_pressed() {
        return None;
    }
    // Берём координату первичного press, а не текущую позицию после движения
    // или сохранённый результат drag hit-test предыдущего кадра.
    input.events.iter().rev().find_map(|event| match event {
        eframe::egui::Event::PointerButton {
            pos,
            button: eframe::egui::PointerButton::Primary,
            pressed: true,
            ..
        } => Some(*pos),
        _ => None,
    })
}

fn resize_press(rect: Rect, input: &InputState) -> Option<ResizeDirection> {
    if !resize_available(input) {
        return None;
    }
    resize_hit(rect, fresh_primary_press(input)?).map(|region| region.direction)
}

/// Пока модальный диалог открыт, рабочая панель toolbar недоступна.
/// Заголовок до системных кнопок остаётся нативной зоной перемещения.
fn modal_drag_press(rect: Rect, input: &InputState) -> bool {
    if input.viewport().fullscreen == Some(true) {
        return false;
    }
    let inset = if resize_available(input) {
        RESIZE_EDGE
    } else {
        0.
    };
    let title = Rect::from_min_max(
        pos2(rect.left() + inset, rect.top() + inset),
        pos2(
            rect.right() - 3. * metrics::TITLE_BUTTON_SIZE,
            rect.top() + metrics::HEADER_HEIGHT,
        ),
    );
    fresh_primary_press(input).is_some_and(|position| {
        title.contains(position) && !(inset > 0. && resize_hit(rect, position).is_some())
    })
}

/// Щелчок по рамке/заголовку не является щелчком по подложке диалога.
pub(super) fn modal_chrome_contains(ctx: &Context, rect: Rect, position: Pos2) -> bool {
    rect.contains(position)
        && (position.y <= rect.top() + metrics::HEADER_HEIGHT
            || ctx.input(resize_available) && resize_hit(rect, position).is_some())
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

/// Восстанавливаем нормальный размер, затем флаг максимизации. Wayland не
/// предоставляет абсолютную позицию окна, поэтому её там не запрашиваем.
pub(super) fn restore_session_window(context: &Context, saved: &msstudio::session::WindowState) {
    let info = context.input(|input| input.viewport().clone());
    // Состояние окна хранится в нативных логических единицах, независимо от масштаба UI.
    let zoom = context.zoom_factor();
    let monitor = info
        .monitor_size
        .map(|size| size * zoom)
        .unwrap_or(vec2(32_768., 32_768.));
    let size = vec2(
        saved.inner_size[0].clamp(680., monitor.x.max(680.)),
        saved.inner_size[1].clamp(420., monitor.y.max(420.)),
    );
    context.send_viewport_cmd(ViewportCommand::InnerSize(size / zoom));
    if let Some([x, y]) = saved.outer_position
        && info.outer_rect.is_some()
        && x >= 0.
        && y >= 0.
        && x + 40. < monitor.x
        && y + 40. < monitor.y
    {
        context.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(x / zoom, y / zoom)));
    }
    context.send_viewport_cmd(ViewportCommand::Maximized(saved.maximized));
}

/// Не перезаписываем нормальный размер при максимизации или минимизации.
pub(super) fn capture_session_window(
    context: &Context,
    content: Rect,
    previous: &msstudio::session::WindowState,
) -> msstudio::session::WindowState {
    let mut state = previous.clone();
    let info = context.input(|input| input.viewport().clone());
    if let Some(maximized) = info.maximized {
        state.maximized = maximized;
    }
    if !state.maximized && info.minimized != Some(true) && info.fullscreen != Some(true) {
        let zoom = context.zoom_factor();
        let size = content.size() * zoom;
        if size.x.is_finite() && size.y.is_finite() && size.x >= 680. && size.y >= 420. {
            state.inner_size = [size.x.round().min(32_768.), size.y.round().min(32_768.)];
            state.outer_position = info
                .outer_rect
                .map(|outer| [(outer.left() * zoom).round(), (outer.top() * zoom).round()])
                .filter(|position| {
                    position
                        .iter()
                        .all(|coordinate| coordinate.is_finite() && coordinate.abs() <= 65_536.)
                });
        }
    }
    state
}

#[cfg(test)]
mod tests {
    use crate::ui::test_support::HeadlessContextExt;
    use eframe::egui::{Event, Modifiers, PointerButton, RawInput, ViewportId, vec2};

    use super::*;

    fn window() -> Rect {
        Rect::from_min_size(pos2(0., 0.), vec2(1180., 760.))
    }

    #[test]
    fn caption_buttons_tile_the_header_from_the_right_edge() {
        let rect = window();
        let mut right = rect.right();
        for offset in [20., 60., 100.] {
            let button = title_button(right, rect.top() + metrics::HEADER_HEIGHT * 0.5);
            assert_eq!(button.right(), right);
            assert_eq!(
                button.center(),
                pos2(
                    rect.right() - offset,
                    rect.top() + metrics::HEADER_HEIGHT * 0.5
                )
            );
            assert_eq!(button.top(), rect.top());
            assert_eq!(button.height(), metrics::HEADER_HEIGHT);
            assert_eq!(button.width(), metrics::TITLE_BUTTON_SIZE);
            right = button.left();
        }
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
            .run_headless_ui(input, |ui| {
                result = ui.input(|input| resize_press(window(), input));
            })
            .drop_without_applying_deltas();
        result
    }

    #[test]
    fn modal_drag_uses_native_title_without_resize_edges_or_content() {
        for (point, expected) in [
            (pos2(590., 20.), true), // title
            (pos2(590., 2.), false), // resize edge takes precedence
            (pos2(590., 4.), false), // inclusive shared pixel
            (pos2(4., 20.), false),
            (pos2(2., 20.), false),    // resize edge
            (pos2(1160., 20.), false), // system button
            (pos2(590., 380.), false), // modal content
        ] {
            let context = Context::default();
            let raw = RawInput {
                screen_rect: Some(window()),
                events: vec![pointer(point, PointerButton::Primary, true)],
                focused: true,
                ..Default::default()
            };
            let mut actual = false;
            context
                .run_headless_ui(raw, |ui| {
                    actual = ui.input(|input| modal_drag_press(window(), input));
                })
                .drop_without_applying_deltas();
            assert_eq!(actual, expected);
        }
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
