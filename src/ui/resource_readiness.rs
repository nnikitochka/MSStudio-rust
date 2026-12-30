//! Готовность ресурсов выбранной сборки. Окно и кнопка только наблюдают
//! модель; ни чтения диска, ни запуска загрузки из функции рисования.
use super::{
    Action, Key, Studio,
    dialog_geometry::Geometry,
    icons::{Icon, glyph},
    scroll::IslandScrollArea,
    widgets::{
        PopupTab, action_focus, color, control_response, floating_popup_chrome, single_line,
    },
};
use crate::presentation::{ResourceAction, ResourcePart, ResourceReadiness};
use crate::theme::metrics;
use eframe::egui::{
    self, Align, Color32, Frame, Id, Layout, Modal, Rect, ScrollArea, Ui, pos2, vec2,
};
use msstudio::session::DialogWindowKind;

#[derive(Default)]
pub(super) struct Window {
    bounds: Option<Rect>,
    keyboard: bool,
}

fn id() -> Id {
    super::dialog_geometry::dialog_id(DialogWindowKind::ResourceReadiness)
}

fn label(status: ResourceReadiness) -> Key {
    use ResourceReadiness as R;
    match status {
        R::Unknown => Key::ReadinessUnknown,
        R::Checking => Key::ReadinessChecking,
        R::Missing => Key::ReadinessMissing,
        R::Partial => Key::ReadinessPartial,
        R::NeedsUpgrade => Key::ReadinessNeedsUpgrade,
        R::Cached => Key::ReadinessCached,
        R::Downloading => Key::ReadinessDownloading,
        R::WaitingForPlayback => Key::ResourcesPreloadPausedForPlayback,
        R::Paused => Key::ReadinessPaused,
        R::Ready => Key::ReadinessReady,
        R::Failed => Key::ReadinessFailed,
        R::Unavailable => Key::ReadinessUnavailable,
    }
}

fn action_label(status: ResourceReadiness) -> Key {
    match status {
        ResourceReadiness::NeedsUpgrade => Key::ReadinessUpdate,
        ResourceReadiness::Cached => Key::ReadinessVerify,
        ResourceReadiness::Failed => Key::ReadinessRetry,
        ResourceReadiness::Paused => Key::ReadinessResume,
        ResourceReadiness::Downloading | ResourceReadiness::WaitingForPlayback => {
            Key::ReadinessCancel
        }
        _ => Key::ReadinessDownload,
    }
}

impl Studio {
    pub(super) fn resource_readiness_button(&self, ui: &mut Ui, at: Rect) -> bool {
        let open = self.presentation.resource_readiness_open();
        let title = self.localization.text(Key::ReadinessTitle);
        let b = control_response(ui, "resource-readiness-button", at, title, true);
        if open || b.hovered() {
            ui.painter().rect_filled(at, 4., color(self.palette.hover));
        }
        glyph(
            ui.painter(),
            Icon::Package,
            at.center(),
            16.,
            if open {
                self.palette.primary
            } else {
                self.palette.muted
            },
        );
        action_focus(ui.painter(), at, &b, true, self.palette);
        b.on_hover_text(title).clicked()
    }

    fn resources_own_keyboard(&self, ctx: &egui::Context) -> bool {
        self.resource_readiness.keyboard
            && self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
            && !self.color_preview.progress.opened()
            && matches!(
                self.presentation.visible_dialog_window_kind(),
                None | Some(DialogWindowKind::Settings)
            )
            && ctx.memory(|m| m.top_modal_layer().is_none_or(|layer| layer.id == id()))
    }

    pub(super) fn workbench_with_resources(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if self.presentation.resource_readiness_open() {
            let at = ctx.input(|i| {
                i.pointer
                    .any_pressed()
                    .then(|| i.pointer.interact_pos())
                    .flatten()
            });
            if let Some(at) = at {
                self.resource_readiness.keyboard = self
                    .resource_readiness
                    .bounds
                    .is_some_and(|r| r.contains(at))
                    && ctx.layer_id_at(at).is_some_and(|layer| layer.id == id());
            }
            if self.resources_own_keyboard(&ctx)
                && ctx.input(|i| i.events.iter().any(super::widgets::is_keyboard_event))
            {
                self.resource_window(ui);
                ctx.input_mut(|i| {
                    i.events.retain(|e| !super::widgets::is_keyboard_event(e));
                    i.raw
                        .events
                        .retain(|e| !super::widgets::is_keyboard_event(e));
                });
                self.workbench_with_progress(ui);
                return;
            }
        } else if self.resource_readiness.bounds.take().is_some() {
            self.resource_readiness.keyboard = false;
            super::dialog_geometry::clear(&ctx, id());
        }
        self.workbench_with_progress(ui);
        if self.presentation.resource_readiness_open() {
            self.resource_window(ui);
        }
    }

    fn resource_window(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx();
        let screen = ctx.content_rect();
        let size = vec2(396., 207.).min(screen.size());
        let anchor = pos2(
            (screen.right() - size.x - 19.).max(screen.left()),
            (screen.bottom() - metrics::STATUS_HEIGHT - size.y - 11.).max(screen.top()),
        );
        let g = Geometry::prepare_processes(
            ctx,
            id(),
            self.presentation.saved_resource_window_geometry(),
            Rect::from_min_size(anchor, size),
        );
        let r = g.rect();
        let t = self.localization;
        let model = self.presentation.resource_readiness_model();
        let title = model.version.map_or_else(
            || std::borrow::Cow::Borrowed(t.text(Key::ReadinessTitle)),
            |v| std::borrow::Cow::Owned(t.text(Key::ReadinessVersionTitle).replace("{version}", v)),
        );
        let mut action = None;
        let first = self.resource_readiness.bounds.is_none();
        if first {
            self.resource_readiness.keyboard = true;
        }
        let keyboard = self.resources_own_keyboard(ctx);
        let tab = PopupTab::take(ctx, keyboard);
        let mut controls = [None; 4];
        let close = keyboard
            && !g.dragging
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let mut draw = |ui: &mut Ui| {
            ui.set_min_size(r.size());
            let outer = Rect::from_min_size(ui.min_rect().min, r.size());
            let chrome = floating_popup_chrome(
                ui,
                outer,
                &title,
                t.text(Key::DownloadProgressHide),
                self.palette,
            );
            controls[0] = Some((chrome.hide.id, None));
            if chrome.hide.clicked() || close {
                action = Some(ResourceAction::CloseReadiness);
            }
            let mut list = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("readiness-list")
                    .max_rect(chrome.body)
                    .layout(Layout::top_down(Align::Min)),
            );
            list.set_clip_rect(chrome.body.intersect(ui.clip_rect()));
            list.spacing_mut().item_spacing.y = 0.;
            ScrollArea::vertical()
                .id_salt("rows")
                .auto_shrink([false, false])
                .show_island_reserved(&mut list, 14., |ui| {
                    ui.add_space(6.);
                    for (index, (part, status, enabled)) in model.rows.into_iter().enumerate() {
                        let font_busy =
                            part == ResourcePart::Font && self.color_preview.progress.active();
                        let status = if font_busy
                            && model
                                .version
                                .is_some_and(|v| self.color_preview.progress.has_version(v))
                        {
                            ResourceReadiness::Downloading
                        } else {
                            status
                        };
                        let enabled = enabled && !font_busy;
                        let title = t.text(match part {
                            ResourcePart::Font => Key::ReadinessFont,
                            ResourcePart::Catalog => Key::ReadinessCatalog,
                            ResourcePart::Sounds => Key::ReadinessSounds,
                        });
                        let (row, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), 48.),
                            egui::Sense::hover(),
                        );
                        let row = row.shrink2(vec2(13., 3.));
                        let right = if enabled {
                            let name = t.text(action_label(status));
                            let width = (super::widgets::text_width(
                                ui.painter(),
                                name,
                                metrics::BODY_SIZE,
                            ) + 22.)
                                .min(row.width() * 0.48);
                            let button = Rect::from_center_size(
                                pos2(row.right() - width / 2., row.center().y),
                                vec2(width, 25.),
                            );
                            let b = ui.place(button, super::modal_action::dialog_button(name));
                            controls[index + 1] = Some((b.id, Some(row)));
                            if b.clicked() {
                                action =
                                    Some(ResourceAction::ManageReadiness(model.revision, part));
                            }
                            button.left() - 8.
                        } else {
                            row.right()
                        };
                        let texts = row.with_max_x(right.max(row.left()));
                        single_line(
                            ui.painter(),
                            texts.with_max_y(texts.center().y),
                            title,
                            metrics::BODY_SIZE,
                            self.palette.primary,
                            Align::Min,
                        );
                        let ink = match status {
                            ResourceReadiness::Ready => self.palette.success,
                            ResourceReadiness::Failed => self.palette.danger,
                            _ => self.palette.muted,
                        };
                        single_line(
                            ui.painter(),
                            texts.with_min_y(texts.center().y),
                            t.text(label(status)),
                            metrics::SMALL_SIZE,
                            ink,
                            Align::Min,
                        );
                    }
                    ui.add_space(8.);
                    if let Some(tab) = tab {
                        tab.apply(ui, controls.into_iter().flatten());
                    }
                });
            g.handles(ui, id(), outer, chrome.draggable_header, None);
            outer
        };
        let parent_modal =
            self.presentation.visible_dialog_window_kind() == Some(DialogWindowKind::Settings);
        let outer = if parent_modal {
            Modal::new(id())
                .area(g.area(id()))
                .frame(Frame::NONE)
                .backdrop_color(Color32::TRANSPARENT)
                .show(ctx, &mut draw)
                .inner
        } else {
            g.popup_area(id()).show(ctx, &mut draw).inner
        };
        self.resource_readiness.bounds = Some(outer);
        if first && keyboard && tab.is_none() {
            ctx.memory_mut(|m| m.request_focus(id()));
        }
        if let Some(state) = g.window_commit() {
            let edit = self
                .presentation
                .set_dialog_window_geometry(DialogWindowKind::ResourceReadiness, state);
            self.apply_effect(ctx, edit);
        }
        if let Some(action) = action {
            self.apply_actions(ctx, vec![Action::Resource(action)]);
        }
    }
}
