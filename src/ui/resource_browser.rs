//! Браузер ресурсов: типизированные действия, виртуализированные строки,
//! общая геометрия боковых инструментов. Ни файлового I/O, ни аудиодекода.
use eframe::egui::{
    Align, Button, FontId, Key as KeyboardKey, Layout, Margin, Modifiers, ProgressBar, Rect,
    Response, RichText, ScrollArea, Sense, Slider, TextEdit, Ui, style::ScrollAnimation, vec2,
};

use super::{
    Studio,
    scroll::{self, IslandScrollArea, panel_bottom_margin, tabs},
    tool_windows::Heading,
    widgets::{color, control_action, header_divider, section},
};
use crate::{
    localization::{Key, Localization},
    presentation::{
        Action, Control, Icon, PanelId, ResourceAction, ResourceHandle, ResourcePreloadModel,
        ResourcePreloadPhase, ResourceTab, ResourcesModel,
    },
    theme::{Palette, metrics},
};

const ROW: f32 = 26.;
const INSET: f32 = 8.;
const TAB_ROLE: &str = "resource-groups";

fn row_id(handle: ResourceHandle) -> (&'static str, u64, u32) {
    ("resource-row", handle.revision, handle.index)
}

fn control(
    label: Key,
    icon: Icon,
    action: ResourceAction,
    selected: bool,
    enabled: bool,
) -> Control {
    Control {
        label,
        icon,
        action: Action::Resource(action),
        enabled,
        selected,
        active: false,
    }
}

fn tabs_for(model: &ResourcesModel, pane: &Ui, header: Rect) -> bool {
    if !pane.is_enabled() {
        return false;
    }
    let scale = pane.pixels_per_point();
    let key = (model.tab, (header.width() * scale).round(), scale);
    pane.ctx().data_mut(|data| {
        let id = eframe::egui::Id::unique("resource-groups-last");
        let previous = data.get_temp::<(ResourceTab, f32, f32)>(id);
        data.insert_temp(id, key);
        previous != Some(key)
    })
}

/// Egui Slider горизонтально объединяет дорожку и DragValue, поэтому сам
/// компонент не умеет переноситься после подписи. Проверяем оставшееся
/// место для обеих частей по фактическим метрикам числового поля.
fn resource_volume_control(
    ui: &mut Ui,
    label: &str,
    volume: &mut u8,
    stop: impl FnOnce(&mut Ui),
) -> eframe::egui::Response {
    const MIN_RAIL: f32 = 24.;
    const MAX_RAIL: f32 = 110.;
    let value_font = ui.style().drag_value_text_style.resolve(ui.style());
    let value_text = ui.painter().layout_no_wrap(
        "100%".to_owned(),
        value_font,
        eframe::egui::Color32::PLACEHOLDER,
    );
    let value_width = (value_text.size().x + 2. * ui.spacing().button_padding.x)
        .max(ui.spacing().interact_size.x)
        + ui.spacing().item_spacing.x;
    // В horizontal_wrapped available_width() означает ширину с учётом
    // следующей строки. Для составного регулятора нужна оставшаяся
    // область именно текущей строки, ограниченная фактическим clip.
    let current_row_width = |ui: &Ui| {
        ui.available_rect_before_wrap()
            .intersect(ui.clip_rect())
            .width()
            .max(0.)
    };
    let mut draw_slider = |ui: &mut Ui| {
        ui.spacing_mut().slider_width = (current_row_width(ui) - value_width).clamp(1., MAX_RAIL);
        ui.add(Slider::new(volume, 0..=100).suffix("%"))
            .on_hover_text(label)
    };
    let mut inline = None;
    ui.horizontal_wrapped(|ui| {
        stop(ui);
        ui.label(label);
        if current_row_width(ui) >= MIN_RAIL + value_width {
            inline = Some(draw_slider(ui));
        }
    });
    inline.unwrap_or_else(|| ui.horizontal(draw_slider).inner)
}

/// Предзагрузка — независима от проигрывателя. Статус и кнопки не занимают
/// весь остров и не блокируют поиск, избранное или явное воспроизведение.
fn resource_preload_controls(
    ui: &mut Ui,
    model: &ResourcePreloadModel,
    shown_notice: Option<Key>,
    t: Localization,
    palette: &Palette,
) -> Option<(Response, ResourceAction)> {
    use ResourcePreloadPhase::{
        Downloading, Failed, Idle, Paused, PausedForPlayback, Preparing, Ready,
    };
    let (label, action) = match model.phase {
        Idle => (
            Key::ResourcesPreloadIdle,
            Some((Key::ResourcesPreloadStart, ResourceAction::StartPreload)),
        ),
        Preparing => (
            Key::ResourcesPreloadPreparing,
            Some((Key::ResourcesPreloadCancel, ResourceAction::CancelPreload)),
        ),
        Downloading => (
            Key::ResourcesPreloadDownloading,
            Some((Key::ResourcesPreloadCancel, ResourceAction::CancelPreload)),
        ),
        Paused => (
            Key::ResourcesPreloadPaused,
            Some((Key::ResourcesPreloadResume, ResourceAction::ResumePreload)),
        ),
        PausedForPlayback => (
            Key::ResourcesPreloadPausedForPlayback,
            Some((Key::ResourcesPreloadCancel, ResourceAction::CancelPreload)),
        ),
        Ready => (Key::ResourcesPreloadReady, None),
        Failed => (
            Key::ResourcesPreloadFailed,
            Some((Key::ResourcesPreloadRetry, ResourceAction::ResumePreload)),
        ),
    };
    let progress = &model.progress;
    let active = matches!(model.phase, Preparing | Downloading);
    let known = progress.total > 0;
    ui.horizontal_wrapped(|ui| {
        // Нет периодической анимации в состоянии покоя или паузы.
        if active && !known {
            ui.spinner();
        }
        ui.label(
            RichText::new(t.text(label)).color(color(if matches!(model.phase, Failed) {
                palette.danger
            } else {
                palette.muted
            })),
        );
    });
    if let Some(error) = model.error.filter(|error| Some(*error) != shown_notice) {
        ui.colored_label(color(palette.danger), t.text(error));
    }
    if known {
        let count = t
            .text(Key::ResourcesPreloadCount)
            .replace(
                "{completed}",
                &progress.completed.min(progress.total).to_string(),
            )
            .replace("{total}", &progress.total.to_string());
        // Пользовательские мегабайты десятичные. Считаем уже проверенные
        // объекты, а не незафиксированные байты незавершённого запроса.
        let bytes = t
            .text(Key::ResourcesPreloadBytes)
            .replace(
                "{ready}",
                &format!(
                    "{:.2}",
                    progress.ready_bytes.min(progress.total_bytes) as f64 / 1_000_000.
                ),
            )
            .replace(
                "{total}",
                &format!("{:.2}", progress.total_bytes as f64 / 1_000_000.),
            );
        ui.horizontal_wrapped(|ui| {
            ui.label(count);
            ui.label(bytes);
        });
        if !matches!(model.phase, Idle | Ready) {
            let fraction = if progress.total_bytes > 0 {
                progress.ready_bytes.min(progress.total_bytes) as f64 / progress.total_bytes as f64
            } else {
                progress.completed.min(progress.total) as f64 / progress.total as f64
            };
            let width = ui
                .available_rect_before_wrap()
                .intersect(ui.clip_rect())
                .width()
                .max(0.);
            if width > 0. {
                ui.add(
                    ProgressBar::new(fraction as f32)
                        .desired_width(width)
                        .animate(false),
                );
            }
        }
    } else if matches!(model.phase, Ready) {
        ui.label(t.text(Key::ResourcesPreloadEmpty));
    }
    action.map(|(key, action)| {
        let label = t.text(key);
        // Отдельная подписанная кнопка, а не та же пиктограмма Stop,
        // которая управляет уже воспроизводимым звуком.
        let response = ui
            .push_id("resources-preload-action", |ui| {
                ui.add(Button::new(label).wrap()).on_hover_text(label)
            })
            .inner;
        (response, action)
    })
}

impl Studio {
    pub(super) fn resource_browser_panel(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &ResourcesModel,
        actions: &mut Vec<Action>,
        query_edit: &mut Option<String>,
    ) {
        let t = self.localization;
        let mut pane = section(ui, "resources-pane", rect, Layout::top_down(Align::Min));
        let header = self.tool_window_heading(
            &mut pane,
            rect,
            Heading {
                title: t.text(Key::ResourcesTitle),
                hide: Control {
                    label: Key::ResourcesHide,
                    icon: Icon::HideToolWindow,
                    action: Action::HidePanel(PanelId::Resources),
                    enabled: true,
                    selected: false,
                    active: false,
                },
                focus: Action::FocusPanel(PanelId::Resources),
                maximize: Action::TogglePanelMaximized(PanelId::Resources),
                active: model.active,
                title_width: None,
            },
            actions,
        );
        header_divider(&pane, header, self.palette);
        let body = rect.with_min_y(header.bottom());
        let Some(header) = tabs::label_header(&pane, body) else {
            return;
        };
        let reveal = tabs_for(model, &pane, header);
        tabs::LabelStrip {
            role: TAB_ROLE,
            header,
            palette: self.palette,
            active: model.active,
            reveal,
        }
        .show(
            &mut pane,
            (),
            [
                (
                    ResourceTab::Sounds,
                    t.text(Key::ResourcesSounds),
                    model.tab == ResourceTab::Sounds,
                ),
                (
                    ResourceTab::Favorites,
                    t.text(Key::ResourcesFavorites),
                    model.tab == ResourceTab::Favorites,
                ),
            ],
            |tab, clicked| {
                actions.push(if clicked {
                    Action::Resource(ResourceAction::Tab(tab))
                } else {
                    Action::FocusPanel(PanelId::Resources)
                });
            },
        );
        let body = body.with_min_y(header.bottom()).shrink2(vec2(INSET, INSET));
        // Поддерживаем общую компрессию островов. При экстремальной ширине
        // не создаём невидимые активные кнопки, остаются заголовок и лента.
        if !body.is_positive() || body.width() < 76. || body.height() < ROW {
            return;
        }
        let mut controls = section(
            &mut pane,
            "resource-controls",
            body,
            Layout::top_down(Align::Min),
        );
        let controls_max = (body.height() - 2. * ROW).max(ROW);
        ScrollArea::vertical()
            .id_salt("resources-controls-scroll")
            .max_height(controls_max)
            .auto_shrink([false, true])
            .show_island(&mut controls, |controls| {
                controls.spacing_mut().item_spacing.y = 5.;
                controls.horizontal_wrapped(|ui| {
                    if let Some(version) = &model.version {
                        let caption = format!("{} {version}", t.text(Key::ResourcesVersion));
                        ui.label(RichText::new(caption).color(color(self.palette.muted)))
                            .on_hover_text(version.as_ref());
                        // Метаданные автоматически приходят с анализом сборки.
                        // Кнопка повторяет только неудавшийся запрос каталога,
                        // а загрузка файлов звука — отдельное явное действие.
                        if !model.catalog_ready && !model.loading {
                            let label = t.text(Key::ResourcesRetryCatalog);
                            if ui
                                .add(Button::new(label).wrap())
                                .on_hover_text(label)
                                .clicked()
                            {
                                actions.push(Action::Resource(ResourceAction::Refresh));
                            }
                        }
                    } else {
                        ui.label(t.text(Key::ResourcesNoVersion));
                    }
                });
                let mut query = model.query.to_string();
                let search = controls.add_sized(
                    vec2(controls.available_width(), metrics::DIALOG_CONTROL_HEIGHT),
                    TextEdit::singleline(&mut query)
                        .id_salt("resources-search")
                        .hint_text(t.text(Key::ResourcesSearch))
                        .char_limit(192),
                );
                if search.changed() {
                    *query_edit = Some(query);
                    controls.ctx().data_mut(|data| {
                        data.remove::<eframe::egui::scroll_area::State>(scroll::state_id(
                            "resource-events",
                            model.tab,
                        ))
                    });
                }
                if search.clicked()
                    || search.gained_focus()
                    || (search.has_focus() && !model.active)
                {
                    actions.push(Action::FocusPanel(PanelId::Resources));
                }
                if model.loading {
                    controls.horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label(t.text(Key::ResourcesLoading));
                    });
                } else if let Some(notice) = model.notice {
                    controls.colored_label(
                        color(
                            if !matches!(
                                notice,
                                Key::ResourcesNoAssets
                                    | Key::ResourcesNoVersion
                                    | Key::ResourcesPreloadNeedDownload
                            ) {
                                self.palette.danger
                            } else {
                                self.palette.muted
                            },
                        ),
                        t.text(notice),
                    );
                }
                if model.cache_checking {
                    controls.horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label(t.text(Key::ResourcesCacheChecking));
                    });
                }
                if let Some(preload) = model.preload.as_ref().filter(|preload| {
                    model.catalog_ready
                        && (preload.phase != ResourcePreloadPhase::Idle
                            || model.tab == ResourceTab::Sounds)
                }) && let Some((response, action)) = resource_preload_controls(
                    controls,
                    preload,
                    model.notice.filter(|_| !model.loading),
                    t,
                    self.palette,
                ) && response.clicked()
                {
                    actions.push(Action::Resource(action));
                }
                let mut volume = model.volume;
                if resource_volume_control(
                    controls,
                    t.text(Key::ResourcesVolume),
                    &mut volume,
                    |ui| {
                        let enabled = model.playing.is_some();
                        let (hit, _) = ui.allocate_exact_size(vec2(ROW, ROW), Sense::hover());
                        actions.extend(control_action(
                            ui,
                            "resource-stop",
                            hit,
                            control(
                                Key::ResourcesStop,
                                Icon::Stop,
                                ResourceAction::Stop,
                                false,
                                enabled,
                            ),
                            t,
                            self.palette,
                            15.,
                        ));
                    },
                )
                .changed()
                {
                    actions.push(Action::Resource(ResourceAction::Volume(volume)));
                }
                if model.play_loading || model.playing.is_some() {
                    controls.horizontal_wrapped(|ui| {
                        if model.play_loading {
                            ui.spinner();
                        }
                        ui.label(t.text(if model.play_loading {
                            Key::ResourcesVariantLoading
                        } else {
                            Key::ResourcesPlaying
                        }));
                    });
                }
            });
        let content = body.with_min_y(controls.cursor().min.y.max(body.top()).min(body.bottom()));
        if content.height() < ROW {
            return;
        }
        self.resource_events(&mut pane, content, model, actions);
    }

    fn resource_events(
        &self,
        pane: &mut Ui,
        rect: Rect,
        model: &ResourcesModel,
        actions: &mut Vec<Action>,
    ) {
        if !rect.is_positive() {
            return;
        }
        let owner = model.tab;
        let (mut list, area) = scroll::section(
            pane,
            "resource-events",
            owner,
            rect,
            Layout::top_down(Align::Min),
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .content_margin(Margin {
                    right: (metrics::SCROLLBAR_WIDTH + metrics::SCROLLBAR_EDGE_INSET) as i8,
                    ..panel_bottom_margin()
                }),
            None,
        );
        list.spacing_mut().item_spacing.y = 0.;
        if model.rows.is_empty() {
            if model.catalog_ready && !model.loading {
                list.label(self.localization.text(Key::ResourcesNoMatches));
            }
            return;
        }
        let expanded = model.selected_row.filter(|&index| {
            model
                .rows
                .get(index)
                .is_some_and(|row| Some(row.handle) == model.selected)
        });
        let extra = expanded.map_or(0, |_| model.variants.len().max(1));
        let count = model.rows.len().saturating_add(extra);
        area.show_island_rows(&mut list, ROW, count, |ui, rows| {
            for virtual_index in rows {
                let i = if let Some(selected) = expanded {
                    if (selected + 1..=selected + extra).contains(&virtual_index) {
                        self.resource_variant(ui, model, virtual_index - selected - 1, actions);
                        continue;
                    }
                    if virtual_index > selected + extra {
                        virtual_index - extra
                    } else {
                        virtual_index
                    }
                } else {
                    virtual_index
                };
                let Some(row) = model.rows.get(i) else {
                    break;
                };
                let (bounds, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                if !bounds.is_positive() {
                    continue;
                }
                let action_left = (bounds.right() - 2. * ROW).max(bounds.left());
                let label_rect = bounds.with_max_x(action_left);
                let response = ui.interact(
                    label_rect,
                    ui.make_persistent_id(row_id(row.handle)),
                    Sense::click(),
                );
                let selected = model.selected == Some(row.handle);
                response.widget_info(|| {
                    eframe::egui::WidgetInfo::selected(
                        eframe::egui::Role::Button,
                        ui.is_enabled(),
                        selected,
                        row.id.as_ref(),
                    )
                });
                if selected || response.hovered() {
                    let fill = if selected {
                        if model.active {
                            self.palette.selection
                        } else {
                            self.palette.inactive_selection
                        }
                    } else {
                        self.palette.row_hover
                    };
                    ui.painter()
                        .rect_filled(bounds, metrics::CONTROL_RADIUS, color(fill));
                }
                if label_rect.width() > 8. {
                    // Clipped galley avoids changing layout to fit a long namespace.
                    let text = ui.painter().layout_no_wrap(
                        row.id.to_string(),
                        FontId::proportional(metrics::BODY_SIZE),
                        color(if row.available {
                            self.palette.primary
                        } else {
                            self.palette.muted
                        }),
                    );
                    ui.painter()
                        .with_clip_rect(label_rect.shrink2(vec2(4., 0.)).intersect(ui.clip_rect()))
                        .galley(
                            label_rect.left_center() + vec2(4., -text.size().y * 0.5),
                            text,
                            color(self.palette.primary),
                        );
                }
                if response.clicked_by(eframe::egui::PointerButton::Primary) {
                    response.request_focus();
                }
                if response.clicked() {
                    actions.push(Action::Resource(ResourceAction::Select(row.handle)));
                } else if response.has_focus() && !model.active {
                    actions.push(Action::FocusPanel(PanelId::Resources));
                }
                if response.has_focus() && ui.is_enabled() {
                    let target = ui.input_mut(|input| {
                        if input.consume_key(Modifiers::NONE, KeyboardKey::ArrowUp) {
                            Some(i.saturating_sub(1))
                        } else if input.consume_key(Modifiers::NONE, KeyboardKey::ArrowDown) {
                            Some((i + 1).min(model.rows.len() - 1))
                        } else if input.consume_key(Modifiers::NONE, KeyboardKey::Home) {
                            Some(0)
                        } else if input.consume_key(Modifiers::NONE, KeyboardKey::End) {
                            Some(model.rows.len() - 1)
                        } else {
                            None
                        }
                    });
                    if let Some(target) = target.filter(|&target| target != i) {
                        let handle = model.rows[target].handle;
                        actions.push(Action::Resource(ResourceAction::Select(handle)));
                        let id = ui.make_persistent_id(row_id(handle));
                        ui.memory_mut(|memory| memory.request_focus(id));
                        ui.scroll_to_rect_animation(
                            bounds
                                .translate(vec2(0., (target as f32 - virtual_index as f32) * ROW)),
                            None,
                            ScrollAnimation::none(),
                        );
                    }
                }
                response.on_hover_text(row.id.as_ref());
                let copy_rect = bounds
                    .with_min_x(action_left)
                    .with_max_x((action_left + ROW).min(bounds.right()));
                let favorite_rect = bounds.with_min_x(copy_rect.right());
                for (id, hit, spec) in [
                    (
                        "copy",
                        copy_rect,
                        control(
                            Key::ResourcesCopyId,
                            Icon::Copy,
                            ResourceAction::CopyId(row.handle),
                            false,
                            true,
                        ),
                    ),
                    (
                        "favorite",
                        favorite_rect,
                        control(
                            if row.favorite {
                                Key::ResourcesFavoriteRemove
                            } else {
                                Key::ResourcesFavoriteAdd
                            },
                            Icon::Favorite,
                            ResourceAction::ToggleFavorite(row.handle),
                            row.favorite,
                            true,
                        ),
                    ),
                ] {
                    if hit.width() >= 16. {
                        actions.extend(control_action(
                            ui,
                            (id, row.handle.revision, row.handle.index),
                            hit,
                            spec,
                            self.localization,
                            self.palette,
                            15.,
                        ));
                    }
                }
            }
        });
    }

    fn resource_variant(
        &self,
        ui: &mut Ui,
        model: &ResourcesModel,
        index: usize,
        actions: &mut Vec<Action>,
    ) {
        let Some(handle) = model.selected else {
            return;
        };
        let (bounds, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        let bounds = bounds.with_min_x((bounds.left() + INSET).min(bounds.right()));
        let Some(variant) = model.variants.get(index) else {
            let mut label = section(
                ui,
                "resource-variant-empty",
                bounds,
                Layout::left_to_right(Align::Center),
            );
            label.add(
                eframe::egui::Label::new(self.localization.text(Key::ResourcesVariantUnavailable))
                    .truncate(),
            );
            return;
        };
        let active = model.playing == Some((handle, variant.index));
        let button = bounds.with_max_x((bounds.left() + ROW).min(bounds.right()));
        actions.extend(control_action(
            ui,
            ("variant-play", handle.revision, handle.index, variant.index),
            button,
            control(
                if active {
                    Key::ResourcesStop
                } else if model.loading {
                    Key::ResourcesLoading
                } else if !variant.available {
                    Key::ResourcesVariantUnavailable
                } else if variant.playable {
                    Key::ResourcesPlay
                } else if model.cache_checking {
                    Key::ResourcesCacheChecking
                } else {
                    Key::ResourcesPreloadNeedDownload
                },
                if active { Icon::Stop } else { Icon::Run },
                if active {
                    ResourceAction::Stop
                } else {
                    ResourceAction::Play(handle, variant.index)
                },
                active,
                active || (variant.available && variant.playable && !model.loading),
            ),
            self.localization,
            self.palette,
            14.,
        ));
        let label_rect = bounds.with_min_x(button.right());
        if label_rect.is_positive() {
            let mut label = section(
                ui,
                (
                    "variant-label",
                    handle.revision,
                    handle.index,
                    variant.index,
                ),
                label_rect,
                Layout::left_to_right(Align::Center),
            );
            let name = RichText::new(variant.id.as_ref()).color(color(if variant.available {
                self.palette.primary
            } else {
                self.palette.muted
            }));
            label
                .add(eframe::egui::Label::new(name).truncate())
                .on_hover_text(variant.id.as_ref());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    use eframe::egui::{Context, RawInput, pos2};

    fn preload_fixture(phase: ResourcePreloadPhase) -> ResourcePreloadModel {
        use msstudio_projects::resource_browser::SoundPreloadProgress;
        let progress = if matches!(phase, ResourcePreloadPhase::Preparing) {
            SoundPreloadProgress {
                completed: 0,
                total: 0,
                ready_bytes: 0,
                total_bytes: 0,
            }
        } else {
            SoundPreloadProgress {
                completed: 3,
                total: 12,
                ready_bytes: 900_000,
                total_bytes: 4_000_000,
            }
        };
        ResourcePreloadModel {
            phase,
            progress,
            error: None,
        }
    }

    #[test]
    fn preload_controls_fit_narrow_and_wide_panel_and_keep_distinct_actions() {
        use ResourcePreloadPhase::{
            Downloading, Failed, Idle, Paused, PausedForPlayback, Preparing, Ready,
        };
        let t = Localization::russian();
        let cases = [
            (Idle, Some(ResourceAction::StartPreload)),
            (Preparing, Some(ResourceAction::CancelPreload)),
            (Downloading, Some(ResourceAction::CancelPreload)),
            (Paused, Some(ResourceAction::ResumePreload)),
            (PausedForPlayback, Some(ResourceAction::CancelPreload)),
            (Ready, None),
            (Failed, Some(ResourceAction::ResumePreload)),
        ];
        for width in [114., 198., 300.] {
            for (phase, expected) in cases {
                let ctx = Context::default();
                let mut model = preload_fixture(phase);
                if matches!(phase, Failed) {
                    model.error = Some(Key::ResourcesErrorNetwork);
                }
                let _ = ctx.run_headless_ui(RawInput::default(), |root| {
                    let bounds = Rect::from_min_size(pos2(0., 0.), vec2(width, 300.));
                    let mut panel = section(
                        root,
                        "preload-fixture",
                        bounds,
                        Layout::top_down(Align::Min),
                    );
                    let control = resource_preload_controls(
                        &mut panel,
                        &model,
                        None,
                        t,
                        &crate::theme::ISLAND_DARK,
                    );
                    assert_eq!(control.as_ref().map(|(_, action)| *action), expected);
                    assert!(
                        panel.min_rect().right() <= bounds.right() + 0.1,
                        "panel {:?}, bounds {:?}",
                        panel.min_rect(),
                        bounds
                    );
                    let following = panel.allocate_exact_size(vec2(1., ROW), Sense::hover()).0;
                    if let Some((button, _)) = control {
                        assert!(!button.clicked());
                        assert!(bounds.expand(0.1).contains_rect(button.rect));
                        assert!(following.top() >= button.rect.bottom() - 0.1);
                    }
                });
            }
        }
    }

    #[test]
    fn resource_volume_keeps_rail_and_numeric_field_inside_narrow_and_wide_panel() {
        let ctx = Context::default();
        for (width, compact) in [(114., Some(true)), (198., None), (260., Some(false))] {
            let _output = ctx.run_headless_ui(RawInput::default(), |root| {
                let bounds = Rect::from_min_size(pos2(0., 0.), vec2(width, 120.));
                let mut panel = section(
                    root,
                    ("volume-fixture", width as u32),
                    bounds,
                    Layout::top_down(Align::Min),
                );
                let mut volume = 100;
                let mut stop_rect = Rect::NOTHING;
                let slider =
                    resource_volume_control(&mut panel, "Громкость", &mut volume, |ui| {
                        stop_rect = ui.allocate_exact_size(vec2(ROW, ROW), Sense::hover()).0;
                    });
                assert!(
                    slider.rect.right() <= bounds.right() + 0.1,
                    "slider {:?}, panel {:?}",
                    slider.rect,
                    bounds
                );
                assert!(slider.rect.width() > 40.);
                if compact == Some(true) {
                    assert!(slider.rect.top() >= stop_rect.bottom() - 0.1);
                } else if compact == Some(false) {
                    assert!(slider.rect.left() >= stop_rect.right());
                    assert!(slider.rect.top() < stop_rect.bottom());
                }
                assert!(panel.cursor().min.y >= slider.rect.bottom() - 0.1);
            });
        }
    }
}
