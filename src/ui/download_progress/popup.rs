//! Немодальное окно «Процессы». Показывает живой снимок тех же операций,
//! что и status bar; при исчезновении последней открытое окно закрывается.
use super::*;
use crate::ui::{dialog_geometry::Geometry, scroll::IslandScrollArea, widgets::single_line};
use egui::{Key as EKey, ScrollArea, Vec2};
use msstudio::session::DialogWindowKind;
use std::borrow::Cow;

const HEADER: f32 = crate::ui::widgets::FLOATING_POPUP_HEADER;
const PAD: f32 = 13.;
const ROW: f32 = 50.;
const DETAIL: f32 = 16.;
const SEP: f32 = 25.;

pub(super) fn id() -> Id {
    Id::unique("download-progress-docked")
}

impl Task<'_> {
    fn detail_text(self, t: Localization) -> Cow<'static, str> {
        match self.detail {
            TaskDetail::Font(s) if s.progress.bytes > 0 || s.progress.total.is_some() => {
                let ready = s.progress.bytes as f64 / 1_000_000.;
                Cow::Owned(s.progress.total.map_or_else(
                    || format!("{ready:.2} МБ"),
                    |total| format!("{ready:.2} / {:.2} МБ", total as f64 / 1_000_000.),
                ))
            }
            TaskDetail::Preload(_, model, _) if model.progress.total > 0 => {
                let p = model.progress;
                let files = t
                    .text(Key::ResourcesPreloadCount)
                    .replace("{completed}", &p.completed.to_string())
                    .replace("{total}", &p.total.to_string());
                let bytes = t
                    .text(Key::ResourcesPreloadBytes)
                    .replace(
                        "{ready}",
                        &format!("{:.2}", p.ready_bytes as f64 / 1_000_000.),
                    )
                    .replace(
                        "{total}",
                        &format!("{:.2}", p.total_bytes as f64 / 1_000_000.),
                    );
                Cow::Owned(format!("{files} · {bytes}"))
            }
            _ if !self.version.is_empty() => Cow::Owned(format!(
                "{} {}",
                t.text(Key::ResourcesVersion),
                self.version
            )),
            _ => Cow::Borrowed(""),
        }
    }
}

fn initial(screen: Rect, content_width: f32, content_height: f32) -> Rect {
    let size = vec2(
        content_width.clamp(300., 500.) + 2.,
        content_height.max(100.) + HEADER + 2.,
    )
    .min(screen.size());
    let pos = pos2(
        (screen.right() - 19. - size.x).max(screen.left()),
        (screen.bottom() - metrics::STATUS_HEIGHT - 11. - size.y).max(screen.top()),
    );
    Rect::from_min_size(pos, size)
}

impl Studio {
    /// Enter/Escape и текст не должны одновременно обрабатываться карточкой
    /// процесса и редактором/терминалом под ней. Клик снаружи немедленно
    /// возвращает владельца ввода, не закрывая окно и не отменяя задачу.
    pub(in crate::ui) fn workbench_with_progress(&mut self, ui: &mut Ui) {
        if !self.download_status.docked() {
            self.workbench(ui);
            if self.download_status.docked() {
                self.download_progress_docked(ui);
            }
            return;
        }
        let ctx = ui.ctx().clone();
        if self.download_status.docked()
            && let Some(p) = ctx.input(|i| {
                i.pointer
                    .any_pressed()
                    .then(|| i.pointer.interact_pos())
                    .flatten()
            })
        {
            self.download_status.keyboard.set(
                self.download_status
                    .bounds
                    .get()
                    .is_some_and(|r| r.contains(p))
                    && ctx.layer_id_at(p).is_some_and(|layer| layer.id == id()),
            );
        }
        let owns = self.processes_own_keyboard(&ctx);
        if owns && ctx.input(|i| i.events.iter().any(crate::ui::widgets::is_keyboard_event)) {
            // Отдаём тот же пакет событий окну один раз, до глобальных
            // горячих клавиш и прямого ввода редактора; указатель не изымаем.
            self.download_progress_docked(ui);
            ctx.input_mut(|i| {
                i.events
                    .retain(|e| !crate::ui::widgets::is_keyboard_event(e));
                i.raw
                    .events
                    .retain(|e| !crate::ui::widgets::is_keyboard_event(e));
            });
            self.workbench(ui);
        } else {
            self.workbench(ui);
            self.download_progress_docked(ui);
        }
    }

    fn processes_own_keyboard(&self, ctx: &egui::Context) -> bool {
        self.download_status.docked()
            && self.download_status.keyboard.get()
            && ctx.memory(|m| m.top_modal_layer().is_none())
            && self.presentation.visible_dialog_window_kind().is_none()
            && self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
            && !self.color_preview.progress.opened()
    }

    pub(super) fn download_progress_docked(&mut self, ui: &mut Ui) {
        if !self.download_status.docked() || self.color_preview.progress.opened() {
            return;
        }
        let tasks = self.download_progress_tasks();
        if tasks.iter().flatten().next().is_none() {
            self.hide_download_progress(ui.ctx());
            return;
        }
        let ctx = ui.ctx();
        let kind = DialogWindowKind::Processes;
        let t = self.localization;
        let saved = self.presentation.saved_process_window_geometry();
        // PreferredSize нужен только при первом открытии. После этого
        // содержимое прокручивается, не пересчитывая размеры окна каждый кадр.
        let first = self.download_status.initial.get().unwrap_or_else(|| {
            let rect = self.download_status.bounds.get().unwrap_or_else(|| {
                let mut preferred_width = 0_f32;
                let mut content_height = 28.;
                for (n, task) in tasks.iter().flatten().enumerate() {
                    let detail = task.detail_text(t);
                    for line in [t.text(task.title), t.text(task.caption), detail.as_ref()] {
                        preferred_width = preferred_width
                            .max(text_width(ui.painter(), line, metrics::BODY_SIZE) + 65.);
                    }
                    content_height += ROW
                        + if detail.is_empty() { 0. } else { DETAIL }
                        + if n == 0 { 0. } else { SEP };
                }
                initial(ctx.content_rect(), preferred_width, content_height)
            });
            self.download_status.initial.set(Some(rect));
            rect
        });
        let g = Geometry::prepare_processes(ctx, id(), saved, first);
        let rect = g.rect();
        let mut actions = Vec::new();
        let mut close = false;
        let mut ordered_controls = [None; 5];
        let just_opened = self.download_status.focus_on_open.replace(false);
        let mut hide_id = None;
        let keyboard = self.processes_own_keyboard(ctx);
        let esc = keyboard
            && !g.dragging
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, EKey::Escape));
        if esc {
            self.hide_download_progress(ui.ctx());
            return;
        }
        // egui планирует перенос фокуса ещё при begin_pass. Снимаем его
        // до регистрации кнопок, иначе соседний элемент рабочего окна
        // перехватит Tab даже после явного request_focus в конце кадра.
        let tab = if keyboard {
            ctx.input_mut(|i| {
                if i.consume_key(egui::Modifiers::SHIFT, EKey::Tab) {
                    Some(false)
                } else if i.consume_key(egui::Modifiers::NONE, EKey::Tab) {
                    Some(true)
                } else {
                    None
                }
            })
            .map(|forward| {
                ctx.memory_mut(|m| {
                    let old = m.focused();
                    m.move_focus(egui::FocusDirection::None);
                    (forward, old)
                })
            })
        } else {
            None
        };
        let result = g.popup_area(id()).show(ctx, |ui| {
            ui.set_min_size(rect.size());
            let outer = Rect::from_min_size(ui.min_rect().min, rect.size());
            let chrome = crate::ui::widgets::floating_popup_chrome(
                ui,
                outer,
                t.text(Key::DownloadProgressTitle),
                t.text(Key::DownloadProgressHide),
                self.palette,
            );
            let body = chrome.body;
            hide_id = Some(chrome.hide.id);
            close |= chrome.hide.clicked();
            if body.is_positive() {
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("process-list")
                        .max_rect(body)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                child.set_clip_rect(body.intersect(ui.clip_rect()));
                child.spacing_mut().item_spacing = Vec2::ZERO;
                ScrollArea::vertical()
                    .id_salt("process-list-scroll")
                    .auto_shrink([false, false])
                    .show_island_reserved(&mut child, 14., |ui| {
                        ui.add_space(10.);
                        for (n, task) in tasks.iter().flatten().copied().enumerate() {
                            if n > 0 {
                                let (area, _) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), SEP),
                                    Sense::hover(),
                                );
                                ui.painter().hline(
                                    area.x_range(),
                                    area.top() + 14.,
                                    egui::Stroke::new(1., color(0x33353B)),
                                );
                            }
                            let detail = task.detail_text(t);
                            let (r, _) = ui.allocate_exact_size(
                                vec2(
                                    ui.available_width(),
                                    ROW + if detail.is_empty() { 0. } else { DETAIL },
                                ),
                                Sense::hover(),
                            );
                            let left = r.left() + PAD;
                            let right = r.right() - PAD;
                            let line = |start: f32| {
                                Rect::from_min_max(
                                    pos2(left, r.top() + start),
                                    pos2((right - 39.).max(left), r.top() + start + 17.),
                                )
                            };
                            single_line(
                                ui.painter(),
                                line(0.),
                                t.text(task.title),
                                metrics::BODY_SIZE,
                                self.palette.primary,
                                egui::Align::Min,
                            );
                            let stop = Rect::from_min_size(
                                pos2(right - 16., r.top() + 18.),
                                vec2(16., 16.),
                            );
                            let control = self.process_control(ui, stop, task, &mut actions);
                            let hovered = control.as_ref().is_some_and(|b| b.hovered());
                            if let Some(b) = control {
                                if b.gained_focus() {
                                    b.scroll_to_me_animation(
                                        None,
                                        egui::style::ScrollAnimation::none(),
                                    );
                                }
                                ordered_controls[n] = Some(b.id);
                            }
                            let rail = Rect::from_min_max(
                                pos2(left, r.top() + 23.),
                                pos2((right - 26.).max(left), r.top() + 27.),
                            );
                            if ui.is_rect_visible(rail) {
                                paint_bar(ui, ui.painter(), rail, task.bar);
                            }
                            ui.interact(
                                rail,
                                ui.make_persistent_id(("progress-value", task.widget_id())),
                                Sense::hover(),
                            )
                            .widget_info(|| {
                                let mut info = egui::WidgetInfo::labeled(
                                    egui::Role::ProgressIndicator,
                                    true,
                                    t.text(task.title),
                                );
                                info.value = task.bar.fraction.map(|f| f64::from(f) * 100.);
                                info
                            });
                            let caption = if hovered {
                                task.resume()
                                    .map_or(Key::DownloadProgressCancelProcess, |(k, _)| k)
                            } else {
                                task.caption
                            };
                            single_line(
                                ui.painter(),
                                line(33.),
                                t.text(caption),
                                metrics::BODY_SIZE,
                                0x73767C,
                                egui::Align::Min,
                            );
                            if !detail.is_empty() {
                                single_line(
                                    ui.painter(),
                                    line(49.),
                                    &detail,
                                    metrics::BODY_SIZE,
                                    0x73767C,
                                    egui::Align::Min,
                                );
                            }
                        }
                        ui.add_space(18.);
                    });
            }
            g.handles(ui, id(), outer, chrome.draggable_header, None);
        });
        self.download_status.bounds.set(Some(result.response.rect));
        if just_opened {
            ctx.memory_mut(|m| m.request_focus(id()));
        }
        if let Some((forward, old)) = tab {
            let mut available = ordered_controls.into_iter().flatten().collect::<Vec<_>>();
            if available.is_empty() {
                available.extend(hide_id);
            }
            if !available.is_empty() {
                let at = available.iter().position(|v| Some(*v) == old);
                let next = if forward {
                    at.map_or(0, |i| (i + 1) % available.len())
                } else {
                    at.map_or(available.len() - 1, |i| {
                        (i + available.len() - 1) % available.len()
                    })
                };
                ctx.memory_mut(|m| m.request_focus(available[next]));
            }
        }
        if let Some(state) = g.window_commit() {
            let effect = self.presentation.set_dialog_window_geometry(kind, state);
            self.apply_effect(ctx, effect);
        }
        if close {
            self.hide_download_progress(ui.ctx());
        }
        self.apply_actions(ctx, actions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    use egui::{Context, Event, RawInput};
    #[test]
    fn one_process_popup_uses_native_content_size_and_anchor() {
        let screen = Rect::from_min_size(pos2(0., 0.), vec2(1340., 860.));
        let one = initial(screen, 250., 94.);
        assert_eq!(one.size(), vec2(302., 141.));
        assert_eq!(screen.right() - one.right(), 19.);
        assert_eq!(screen.bottom() - one.bottom(), metrics::STATUS_HEIGHT + 11.);
        let two = initial(screen, 900., 185.);
        assert_eq!(two.size(), vec2(502., 226.));
        let tiny = screen.with_max_x(150.).with_max_y(100.);
        assert_eq!(initial(tiny, 500., 280.), tiny);
    }

    #[test]
    fn opened_on_active_process_closes_on_completion_and_hidden_window_never_cancels() {
        let ctx = Context::default();
        let mut studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        studio.color_preview.progress.start("test".into());
        studio.color_preview.progress.hide();
        studio.download_status.open();
        let frame = |s: &mut Studio| {
            ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(1180., 760.))),
                    ..Default::default()
                },
                |ui| s.download_progress_docked(ui),
            )
            .drop_without_applying_deltas();
        };
        frame(&mut studio);
        frame(&mut studio);
        assert!(studio.download_status.docked());
        assert_eq!(studio.download_status.bounds.get().unwrap().height(), 141.);
        studio.hide_download_progress(&ctx);
        assert!(!studio.color_preview.progress.take_cancel());
        assert!(studio.color_preview.progress.active());
        studio.download_status.open();
        frame(&mut studio);
        studio.color_preview.progress.finish(Ok(false));
        frame(&mut studio);
        assert!(!studio.download_status.docked());
    }
    #[test]
    fn tab_and_shift_tab_stay_on_the_only_process_action_and_enter_triggers_it() {
        let ctx = Context::default();
        let mut studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        studio.color_preview.progress.start("test".into());
        studio.color_preview.progress.hide();
        studio.download_status.open();
        let frame = |studio: &mut Studio, event: Option<(EKey, egui::Modifiers, bool)>| {
            let mut events = Vec::new();
            if let Some((key, modifiers, pressed)) = event {
                events.push(Event::ModifiersChanged(modifiers));
                events.push(Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                });
            }
            ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(1180., 760.))),
                    events,
                    ..Default::default()
                },
                |ui| studio.workbench_with_progress(ui),
            )
            .drop_without_applying_deltas();
        };
        frame(&mut studio, None);
        frame(&mut studio, None);
        let mut target = None;
        for mods in [
            egui::Modifiers::NONE,
            egui::Modifiers::NONE,
            egui::Modifiers::SHIFT,
            egui::Modifiers::SHIFT,
        ] {
            for pressed in [true, false] {
                frame(&mut studio, Some((EKey::Tab, mods, pressed)));
                let focused = ctx
                    .memory(|m| m.focused())
                    .expect("process action should have focus");
                assert_ne!(focused, id());
                assert_eq!(*target.get_or_insert(focused), focused);
            }
        }
        for pressed in [true, false] {
            frame(
                &mut studio,
                Some((EKey::Enter, egui::Modifiers::NONE, pressed)),
            );
        }
        assert!(studio.color_preview.progress.take_cancel());
    }

    #[test]
    fn status_opens_on_press_and_close_gestures_cancel_only_the_pointed_operation() {
        use egui::{Modifiers, PointerButton};
        let ctx = Context::default();
        let mut studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        studio.color_preview.progress.start("test".into());
        studio.color_preview.progress.hide();
        let screen = Rect::from_min_size(pos2(0., 0.), vec2(1180., 760.));
        let region = Rect::from_min_max(pos2(300., 720.), pos2(920., 749.));
        let mut hit = pos2(0., 0.);
        let frame =
            |s: &mut Studio, mut events: Vec<Event>, hit: &mut egui::Pos2, modifiers: Modifiers| {
                events.insert(0, Event::ModifiersChanged(modifiers));
                let raw = RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                };
                ctx.run_headless_ui(raw, |ui| {
                    let mut a = Vec::new();
                    let width = s.download_progress_inline(ui, region, &mut a);
                    if width > 0. {
                        *hit = pos2(region.right() - width + 32., region.center().y);
                    }
                    s.apply_actions(ui.ctx(), a);
                    s.download_progress_docked(ui);
                })
                .drop_without_applying_deltas();
            };
        frame(&mut studio, vec![], &mut hit, Modifiers::NONE);
        frame(
            &mut studio,
            vec![Event::PointerMoved(hit)],
            &mut hit,
            Modifiers::NONE,
        );
        let pointer = |p, button, pressed, modifiers| Event::PointerButton {
            pos: p,
            button,
            pressed,
            modifiers,
        };
        let p = hit;
        frame(
            &mut studio,
            vec![pointer(p, PointerButton::Primary, true, Modifiers::NONE)],
            &mut hit,
            Modifiers::NONE,
        );
        assert!(
            studio.download_status.docked(),
            "opens on press, not release"
        );
        frame(
            &mut studio,
            vec![pointer(p, PointerButton::Primary, false, Modifiers::NONE)],
            &mut hit,
            Modifiers::NONE,
        );
        assert!(
            studio.download_status.docked(),
            "release is not another activation"
        );
        studio.hide_download_progress(&ctx);
        for (button, mods) in [
            (PointerButton::Middle, Modifiers::NONE),
            (PointerButton::Primary, Modifiers::SHIFT),
        ] {
            studio.color_preview.progress.start("test".into());
            studio.color_preview.progress.hide();
            frame(&mut studio, vec![], &mut hit, mods);
            let p = hit;
            frame(&mut studio, vec![Event::PointerMoved(p)], &mut hit, mods);
            frame(
                &mut studio,
                vec![pointer(p, button, true, mods)],
                &mut hit,
                mods,
            );
            assert!(!studio.download_status.docked());
            assert!(
                studio.color_preview.progress.take_cancel(),
                "compact cancel {button:?}"
            );
            frame(
                &mut studio,
                vec![pointer(p, button, false, mods)],
                &mut hit,
                mods,
            );
        }
    }
}
