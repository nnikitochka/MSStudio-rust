//! Общая оболочка, раскладка и навигация контекстных меню.
use eframe::egui::{
    Align, Context, Event, FocusDirection, Frame, Id, Key, Layout, Popup, PopupCloseBehavior,
    PopupKind, Pos2, Rect, RectAlign, Response, ScrollArea, SetOpenCommand, Ui, Vec2,
    containers::{
        menu::{MenuConfig, MenuState, SubMenu},
        scroll_area::ScrollBarVisibility,
    },
    vec2,
};

use super::{
    Icon, MenuRow, Palette, RowStyle, Trailing, context_separator, context_style, metrics,
};

pub(in crate::ui) enum Entry<'a, T> {
    Command {
        label: &'a str,
        icon: Option<Icon>,
        enabled: bool,
        shortcut: Option<String>,
        action: T,
    },
    Preview {
        label: &'a str,
        enabled: bool,
        shortcut: Option<String>,
        text: String,
        activate: Option<fn(&Ui) -> bool>,
        action: T,
    },
    Submenu {
        label: &'a str,
        enabled: bool,
        entries: Vec<Self>,
    },
    Separator,
}

impl<'a, T> Entry<'a, T> {
    pub fn command(label: &'a str, action: T) -> Self {
        Self::Command {
            label,
            icon: None,
            enabled: true,
            shortcut: None,
            action,
        }
    }

    fn height(&self) -> f32 {
        match self {
            Self::Separator => metrics::EDITOR_MENU_SEPARATOR_HEIGHT,
            _ => metrics::PROJECT_MENU_ROW_HEIGHT,
        }
    }
}

pub(in crate::ui) enum Trigger {
    Widget,
    Container,
}

pub(in crate::ui) fn cursor_anchor(position: Pos2) -> Pos2 {
    position - vec2(0., metrics::EDITOR_MENU_CURSOR_TOP)
}

pub(in crate::ui) fn window_focused(ctx: &Context) -> bool {
    ctx.input(|input| {
        input.focused
            && !input
                .events
                .iter()
                .any(|event| matches!(event, Event::WindowFocused(false)))
    })
}

pub(in crate::ui) fn context_menu<'a, T>(
    response: &Response,
    trigger: Trigger,
    palette: &Palette,
    entries: impl FnOnce() -> Vec<Entry<'a, T>>,
) -> Option<T> {
    let (opening, clicked) = match trigger {
        Trigger::Widget => (response.secondary_clicked(), response.clicked()),
        Trigger::Container => (
            response.container_secondary_clicked(),
            response.container_clicked(),
        ),
    };
    let ctx = &response.ctx;
    let id = Popup::default_response_id(response);
    if !opening && !Popup::is_id_open(ctx, id) {
        return None;
    }
    if (!opening && clicked) || !response.enabled() || !window_focused(ctx) {
        Popup::close_id(ctx, id);
        return None;
    }
    let anchor_id = Id::unique("action-popup-pointer-anchor");
    let position = if opening {
        let position = cursor_anchor(ctx.pointer_hover_pos()?);
        ctx.data_mut(|data| data.insert_temp(anchor_id, (id, position)));
        response.request_focus();
        position
    } else {
        ctx.data(|data| data.get_temp::<(Id, Pos2)>(anchor_id))
            .filter(|(owner, _)| *owner == id)?
            .1
    };
    let popup = Popup::new(id, ctx.clone(), position, response.layer_id)
        .anchor_widget(response.id)
        .open_memory(opening.then_some(SetOpenCommand::Bool(true)));
    let result = show_context(popup, ctx, palette, opening, entries);
    if result.escape {
        response.request_focus();
    }
    result.action
}

#[derive(Clone, Copy, Default)]
struct Navigation {
    child: Option<Id>,
    suppressed_hover: Option<Id>,
}

pub(in crate::ui) struct MenuResult<T> {
    pub action: Option<T>,
    pub escape: bool,
}

pub(in crate::ui) fn show_context<'a, T>(
    popup: Popup<'_>,
    ctx: &Context,
    palette: &Palette,
    opening: bool,
    entries: impl FnOnce() -> Vec<Entry<'a, T>>,
) -> MenuResult<T> {
    let id = popup.get_id();
    let state_id = id.with("action-popup-navigation");
    let mut nav = if opening {
        MenuState::from_id(ctx, id, |state| state.open_item = None);
        Navigation::default()
    } else {
        ctx.data(|data| data.get_temp(state_id)).unwrap_or_default()
    };
    let mut escape = ctx.input(|input| input.key_pressed(Key::Escape));
    let back = if escape {
        Some(Key::Escape)
    } else {
        ctx.input(|input| input.key_pressed(Key::ArrowLeft).then_some(Key::ArrowLeft))
    };
    if let Some(key) = back
        && let Some(control) = nav.child.take()
    {
        ctx.input_mut(|input| {
            input.consume_key(input.modifiers, key);
        });
        MenuState::from_id(ctx, id, |state| state.open_item = None);
        ctx.memory_mut(|mem| {
            mem.move_focus(FocusDirection::None);
            mem.request_focus(control);
        });
        // Неподвижная мышь не открывает только что закрытый каскад.
        nav.suppressed_hover = Some(control);
        escape = false;
    } else if ctx.input(|input| {
        input.pointer.delta() != Vec2::ZERO
            || input.pointer.any_pressed()
            || [Key::ArrowRight, Key::Enter, Key::Space]
                .iter()
                .any(|key| input.key_pressed(*key))
    }) {
        nav.suppressed_hover = None;
    }
    let mut action = None;
    nav.child = popup
        .kind(PopupKind::Menu)
        .align(RectAlign::BOTTOM_START)
        .layout(Layout::top_down_justified(Align::Min))
        .style(context_style)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            draw(
                ui,
                palette,
                entries(),
                &mut action,
                nav.suppressed_hover,
                None,
            )
        })
        .and_then(|shown| shown.inner);
    let open = Popup::is_id_open(ctx, id);
    ctx.data_mut(|data| {
        if open {
            data.insert_temp(state_id, nav);
        } else {
            data.remove::<Navigation>(state_id);
        }
    });
    MenuResult { action, escape }
}

fn draw<T>(
    ui: &mut Ui,
    palette: &Palette,
    entries: Vec<Entry<'_, T>>,
    chosen: &mut Option<T>,
    suppressed_hover: Option<Id>,
    cascade_anchor: Option<Rect>,
) -> Option<Id> {
    let style = RowStyle::context(
        entries
            .iter()
            .any(|entry| matches!(entry, Entry::Command { icon: Some(_), .. })),
    );
    let wanted = entries.iter().fold(0.0_f32, |width, entry| {
        width.max(match entry {
            Entry::Command {
                label, shortcut, ..
            } => style.width(ui, label, shortcut.as_deref(), false),
            Entry::Preview {
                label,
                shortcut,
                text,
                ..
            } => {
                let base = style.width(ui, label, shortcut.as_deref(), false);
                (base + style.text_width(ui, text).ceil() + metrics::PROJECT_MENU_COLUMN_GAP)
                    .min(metrics::PROJECT_PATH_PREVIEW_MAX_WIDTH)
            }
            Entry::Submenu { label, .. } => style.width(ui, label, None, true),
            Entry::Separator => 0.,
        })
    });
    let margin = Frame::popup(ui.style()).total_margin().sum();
    let viewport = ui.ctx().content_rect();
    let mut available = (viewport.size() - margin).max(Vec2::splat(1.));
    if let Some(anchor) = cascade_anchor {
        // Сжимаем именно предпросмотр раньше, чем egui придётся менять
        // расположение. В совсем тесном окне название команды важнее.
        let label_width = entries.iter().fold(0.0_f32, |width, entry| {
            if let Entry::Preview { label, .. } = entry {
                width.max(style.width(ui, label, None, false))
            } else {
                width
            }
        });
        if label_width > 0. {
            let side = (anchor.left() - viewport.left()).max(viewport.right() - anchor.right());
            let gap = margin.x * 0.5 + metrics::EDITOR_MENU_SUBMENU_OVERLAP;
            available.x = available.x.min((side - gap - margin.x).max(label_width));
        }
    }
    let needs_scroll = entries.iter().map(Entry::height).sum::<f32>() > available.y;
    if needs_scroll {
        // Полоса получает собственную колонку только при переполнении.
        // Подсказки клавиш и стрелка не скрываются под ползунком.
        ui.spacing_mut().scroll.floating = false;
        let scroll_width = ui.spacing().scroll.allocated_width();
        let width = wanted.ceil().min((available.x - scroll_width).max(1.));
        ui.set_width(width + scroll_width);
        ScrollArea::vertical()
            .max_height(available.y)
            .scroll_bar_visibility(ScrollBarVisibility::AlwaysVisible)
            .animated(false)
            .show(ui, |ui| {
                ui.set_width(width);
                draw_rows(
                    ui,
                    palette,
                    entries,
                    chosen,
                    suppressed_hover,
                    style,
                    width,
                    true,
                )
            })
            .inner
    } else {
        let width = wanted.ceil().min(available.x);
        ui.set_width(width);
        draw_rows(
            ui,
            palette,
            entries,
            chosen,
            suppressed_hover,
            style,
            width,
            false,
        )
    }
}

#[expect(clippy::too_many_arguments)]
fn draw_rows<T>(
    ui: &mut Ui,
    palette: &Palette,
    entries: Vec<Entry<'_, T>>,
    chosen: &mut Option<T>,
    suppressed_hover: Option<Id>,
    style: RowStyle,
    width: f32,
    scrollable: bool,
) -> Option<Id> {
    let mut child = None;
    for entry in entries {
        match entry {
            Entry::Command {
                label,
                icon,
                enabled,
                shortcut,
                action,
            } => {
                let response = style.row(
                    ui,
                    palette,
                    width,
                    MenuRow {
                        label,
                        icon,
                        enabled,
                        trailing: shortcut
                            .as_deref()
                            .map_or(Trailing::None, Trailing::Shortcut),
                    },
                );
                scroll_to_focused(&response, scrollable);
                if enabled && response.clicked() {
                    *chosen = Some(action);
                    ui.close();
                    break;
                }
            }
            Entry::Preview {
                label,
                enabled,
                shortcut,
                text,
                activate,
                action,
            } => {
                let response = style
                    .row(
                        ui,
                        palette,
                        width,
                        MenuRow {
                            label,
                            icon: None,
                            enabled,
                            trailing: Trailing::Preview {
                                text: &text,
                                shortcut: shortcut.as_deref(),
                            },
                        },
                    )
                    .on_hover_text(text);
                scroll_to_focused(&response, scrollable);
                if enabled
                    && (response.clicked()
                        || (!ui.is_sizing_pass() && activate.is_some_and(|activate| activate(ui))))
                {
                    *chosen = Some(action);
                    ui.close();
                    break;
                }
            }
            Entry::Submenu {
                label,
                enabled,
                entries,
            } => {
                let response = style.row(
                    ui,
                    palette,
                    width,
                    MenuRow {
                        label,
                        icon: None,
                        enabled,
                        trailing: Trailing::Arrow,
                    },
                );
                scroll_to_focused(&response, scrollable);
                if !enabled
                    || suppressed_hover == Some(response.id)
                    || (scrollable && !ui.clip_rect().intersects(response.rect))
                {
                    continue;
                }
                let shown = SubMenu::new()
                    .config(
                        MenuConfig::new()
                            .style(context_style)
                            .submenu_gap(metrics::EDITOR_MENU_SUBMENU_OVERLAP),
                    )
                    .show(ui, &response, |ui| {
                        draw(
                            ui,
                            palette,
                            entries,
                            chosen,
                            None,
                            Some(response.interact_rect),
                        );
                    });
                if shown.is_some()
                    && MenuState::from_ui(ui, |state, _| {
                        state.open_item == Some(SubMenu::id_from_widget_id(response.id))
                    })
                {
                    child = Some(response.id);
                }
            }
            Entry::Separator => context_separator(ui, width),
        }
    }
    child
}

fn scroll_to_focused(response: &Response, scrollable: bool) {
    if scrollable && response.gained_focus() && !response.hovered() {
        response.scroll_to_me(Some(Align::Center));
    }
}

#[cfg(test)]
mod tests;
