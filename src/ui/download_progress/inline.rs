//! Компактное представление той же коллекции процессов, что и плавающее окно.
use super::*;
use crate::ui::widgets::single_line;

const BAR: f32 = 104.;
const EDGE: f32 = 8.;
const ACTION: f32 = 16.;
const COUNT_PAD: f32 = 4.;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Rail,
    Icon,
    Hide,
}

struct Slots {
    mode: Mode,
    bounds: Rect,
    body: Rect,
    count: Rect,
    action: Option<Rect>,
}

fn slots(region: Rect, stage: f32, count: f32, can_act: bool, open: bool) -> Slots {
    let desired = stage + 8. + BAR + 4. + 2. + ACTION + 2. * EDGE + count;
    // InlineProgressPanel: длинный статус допускает сокращение, если есть
    // место для двух длин полосы; иначе весь индикатор сменяется иконкой.
    let mode = if open {
        Mode::Hide
    } else if desired <= region.width() || (stage > 2. * BAR && region.width() > 2. * BAR) {
        Mode::Rail
    } else {
        Mode::Icon
    };
    let width = match mode {
        Mode::Rail => desired,
        Mode::Icon => 16. + count + EDGE * 2.,
        Mode::Hide => stage + count + EDGE * 2.,
    }
    .min(region.width().max(0.));
    let bounds = region.with_min_x(region.right() - width);
    let right = bounds.right() - EDGE;
    let counter = bounds.with_min_x(right - count).with_max_x(right);
    let end = counter.left();
    let action = (mode == Mode::Rail && can_act).then(|| {
        Rect::from_center_size(
            pos2(end - ACTION / 2., bounds.center().y),
            vec2(ACTION, ACTION),
        )
    });
    let body = bounds
        .with_min_x(bounds.left() + EDGE)
        .with_max_x(end - if mode == Mode::Rail { ACTION + 2. } else { 0. });
    Slots {
        mode,
        bounds,
        body,
        count: counter,
        action,
    }
}

/// SpinningProgressIcon в узком статус-баре: восемь закруглённых
/// сегментов 2×4; следующий кадр нужен только при видимой анимации.
fn activity_icon(ui: &Ui, painter: &Painter, center: egui::Pos2) {
    const ALPHA: [u8; 8] = [255, 237, 199, 176, 158, 122, 97, 77];
    let frame = ui.input(|i| (i.time * 8.).floor().rem_euclid(8.) as usize);
    for n in 0..8 {
        let a = -(n as f32) * std::f32::consts::FRAC_PI_4;
        let dir = vec2(a.sin(), -a.cos());
        let c = Color32::from_rgba_unmultiplied(0x6F, 0x73, 0x7A, ALPHA[(n + frame) % 8]);
        let a = center + dir * 4.;
        let b = center + dir * 6.;
        painter.line_segment([a, b], egui::Stroke::new(2., c));
        painter.circle_filled(a, 1., c);
        painter.circle_filled(b, 1., c);
    }
    ui.ctx().request_repaint_after(Duration::from_millis(125));
}

/// Один и тот же доступный элемент для списка и статуса; нажатие связано
/// с идентификатором задачи, а не с номером строки или текущим primary.
impl Studio {
    pub(super) fn process_control(
        &self,
        ui: &mut Ui,
        rect: Rect,
        task: Task<'_>,
        actions: &mut Vec<Action>,
    ) -> Option<egui::Response> {
        let t = self.localization;
        let palette = self.palette;
        let resume = task.resume();
        let cancel = task.cancel();
        if resume.is_none() && cancel.is_none() {
            return None;
        }
        let label = t.text(resume.map_or(Key::DownloadProgressCancelProcess, |(label, _)| label));
        let response = control_response(
            ui,
            ("process-control", task.widget_id(), resume.is_some()),
            rect,
            label,
            true,
        );
        let painter = ui.painter();
        let c = rect.center();
        let ink = egui::Stroke::new(1., color(0x868A91));
        painter.circle_filled(
            c,
            8.,
            Color32::from_rgba_unmultiplied(
                240,
                241,
                242,
                if response.hovered() { 48 } else { 33 },
            ),
        );
        if resume.is_some() {
            painter.add(egui::Shape::closed_line(
                vec![c + vec2(-2.5, -4.), c + vec2(4., 0.), c + vec2(-2.5, 4.)],
                ink,
            ));
        } else {
            painter.line_segment([c + vec2(-3.7, -3.7), c + vec2(3.7, 3.7)], ink);
            painter.line_segment([c + vec2(-3.7, 3.7), c + vec2(3.7, -3.7)], ink);
        }
        action_focus(painter, rect, &response, true, palette);
        if response.clicked() {
            if let Some((_, action)) = resume {
                actions.push(Action::Resource(action));
            } else {
                self.cancel_download_task(task, actions);
            }
            ui.ctx().request_repaint();
        }
        Some(response)
    }

    pub(in crate::ui) fn download_progress_inline(
        &self,
        ui: &mut Ui,
        region: Rect,
        actions: &mut Vec<Action>,
    ) -> f32 {
        if !region.is_positive() {
            return 0.;
        }
        let tasks = self.download_progress_tasks();
        let Some(task) = tasks
            .iter()
            .flatten()
            .copied()
            .find(|t| t.bar.tone != Tone::Paused)
            .or_else(|| tasks.iter().flatten().copied().next())
        else {
            return 0.;
        };
        let n = tasks.iter().flatten().count();
        let t = self.localization;
        let open = self.download_status.docked();
        let caption = if open {
            std::borrow::Cow::Owned(
                t.text(Key::DownloadProgressHideCount)
                    .replace("{count}", &n.to_string()),
            )
        } else {
            std::borrow::Cow::Borrowed(t.text(task.caption))
        };
        let size = metrics::BODY_SIZE;
        let reserve = text_width(ui.painter(), "+9", size).ceil() + COUNT_PAD;
        let s = slots(
            region,
            text_width(ui.painter(), &caption, size).ceil(),
            reserve,
            task.cancel().is_some() || task.resume().is_some(),
            open,
        );
        let painter = ui.painter().with_clip_rect(region);
        let hovered = ui.is_enabled() && ui.rect_contains_pointer(s.bounds);
        if hovered {
            let outer = s.bounds.shrink2(vec2(0., 2.));
            let excess = if n == 1 || open {
                reserve - COUNT_PAD
            } else {
                0.
            };
            painter.rect_filled(
                outer.with_max_x(outer.right() - excess),
                4.,
                color(0x393A3E),
            );
        }
        let ink = if hovered {
            self.palette.primary
        } else {
            0x9FA2A8
        };
        if s.mode == Mode::Rail {
            let rail = Rect::from_center_size(
                pos2(s.body.right() - 4. - BAR / 2., s.body.center().y),
                vec2(BAR, STRIPE),
            );
            single_line(
                &painter,
                s.body.with_max_x(rail.left() - 8.),
                &caption,
                size,
                ink,
                egui::Align::Max,
            );
            paint_bar(ui, &painter, rail, task.bar);
        } else if s.mode == Mode::Hide {
            single_line(&painter, s.body, &caption, size, ink, egui::Align::Max);
        } else {
            activity_icon(ui, &painter, s.body.center());
        }
        if !open && n > 1 {
            let count = format!("+{}", n - 1);
            single_line(
                &painter,
                s.count.with_min_x(s.count.left() + COUNT_PAD),
                &count,
                size,
                ink,
                egui::Align::Min,
            );
        }
        let hint = t.text(Key::DownloadProgressOpenHint);
        // Управление виджетом зарегистрировано первым, локальная кнопка —
        // вторым виджетом поверх него. egui отдаёт нажатие только одному.
        let response = control_response(ui, "download-progress-open", s.bounds, &caption, true);
        action_focus(&painter, s.bounds, &response, true, self.palette);
        if !open
            && response.hovered()
            && !ui.input(|i| i.pointer.any_down())
            && !s.action.is_some_and(|r| ui.rect_contains_pointer(r))
        {
            response
                .clone()
                .on_hover_text(format!("{}. {}", t.text(task.title), hint));
        }
        let over_action = s.action.is_some_and(|r| ui.rect_contains_pointer(r));
        let cancel_gesture = ui.is_enabled()
            && !open
            && s.mode == Mode::Rail
            && response.contains_pointer()
            && !over_action
            && ui.rect_contains_pointer(s.body)
            && ui.input(|i| {
                i.pointer.button_pressed(egui::PointerButton::Middle)
                    || i.modifiers.shift && i.pointer.button_pressed(egui::PointerButton::Primary)
            });
        if cancel_gesture {
            self.cancel_download_task(task, actions);
        }
        let pressed = ui.is_enabled()
            && !over_action
            && (response.hovered() || response.is_pointer_button_down_on())
            && ui.input(|i| {
                i.pointer.button_pressed(egui::PointerButton::Primary) && !i.modifiers.shift
            });
        if pressed || (response.clicked() && !response.clicked_by(egui::PointerButton::Primary)) {
            if open {
                self.hide_download_progress(ui.ctx());
            } else {
                self.download_status.open();
            }
            ui.ctx().request_repaint();
        }
        if let Some(r) = s.action
            && let Some(control) = self.process_control(ui, r, task, actions)
        {
            let label = t.text(
                task.resume()
                    .map_or(Key::DownloadProgressCancelProcess, |(k, _)| k),
            );
            control.on_hover_text(label);
        }
        s.bounds.width() + 4.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inline_switches_to_icon_instead_of_squeezing_rail_and_hides_controls_while_open() {
        let region = Rect::from_min_size(pos2(0., 0.), vec2(500., 29.));
        let wide = slots(region, 95., 21., true, false);
        assert_eq!(wide.mode, Mode::Rail);
        assert_eq!(wide.action.unwrap().size(), vec2(16., 16.));
        let narrow = slots(region.with_max_x(100.), 95., 21., true, false);
        assert_eq!(narrow.mode, Mode::Icon);
        assert!(narrow.action.is_none());
        let compressed = slots(region.with_max_x(280.), 450., 21., true, false);
        assert_eq!(compressed.mode, Mode::Rail);
        assert!(compressed.body.width() >= BAR + 12.);
        let open = slots(region, 98., 21., true, true);
        assert_eq!(open.mode, Mode::Hide);
        assert!(open.action.is_none());
    }
}
