//! Только отрисовка и намерения полосы поиска; совпадения и замены остаются в find.
mod layout;

use eframe::egui::{
    Align, Align2, Color32, CursorIcon, FontId, Frame, Id, Layout, Margin, Painter, PointerButton,
    Rect, Response, Role, Sense, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, vec2,
};
use msstudio::keymap::ActionId;

use crate::{
    localization::{Key, Localization},
    theme::{Palette, metrics},
    ui::{
        keymap,
        widgets::{color, section, text_width},
    },
};

use super::{
    Intent, Mode, State,
    query::{QUERY_LIMIT, REPLACEMENT_LIMIT},
    selection, status,
};
use layout::{Field, Geometry};

const FOCUS_ORDER: [&str; 10] = [
    "find-mode-button",
    "find-query",
    "find-case-button",
    "find-words-button",
    "find-replacement",
    "find-previous-button",
    "find-next-button",
    "replace-current-button",
    "replace-all-button",
    "find-close-button",
];

pub(super) fn focused(context: &eframe::egui::Context, widget: Id) -> Option<Id> {
    context.memory(|memory| memory.focused()).filter(|id| {
        FOCUS_ORDER
            .into_iter()
            .chain([
                "clear-query-button",
                "clear-replacement-button",
                "find-splitter",
            ])
            .any(|name| widget.with(name) == *id)
    })
}

/// Tab/Shift+Tab остаются внутри полосы. Недоступные и обрезанные
/// при сужении controls пропускаются.
pub(super) fn tab_target(
    context: &eframe::egui::Context,
    widget: Id,
    backwards: bool,
) -> Option<Id> {
    let current = focused(context, widget)?;
    let order = FOCUS_ORDER
        .into_iter()
        .map(|name| widget.with(name))
        .filter(|id| {
            context
                .read_response(*id)
                .is_some_and(|r| r.enabled() && r.sense.is_focusable() && r.rect.is_positive())
        })
        .collect::<Vec<_>>();
    let Some(index) = order.iter().position(|id| *id == current) else {
        return Some(widget.with("find-query"));
    };
    Some(
        order[if backwards {
            (index + order.len() - 1) % order.len()
        } else {
            (index + 1) % order.len()
        }],
    )
}

pub(super) struct Appearance<'a> {
    pub widget: Id,
    pub language: Localization,
    pub theme: &'a Palette,
    pub document_editable: bool,
    pub editable: bool,
    pub composing: bool,
    pub loaded_scope: bool,
}

#[derive(Clone, Copy)]
enum Glyph {
    Expand,
    Collapse,
    Search,
    Clear,
    Close,
    Case,
    Words,
    Previous,
    Next,
}

fn glyph(painter: &Painter, icon: Glyph, rect: Rect, rgb: u32) {
    // Координаты контуров из 16×16 expui/general и inline (Apache-2.0 IDEA).
    // Нет текстур, дополнительного SVG-движка или зависимости от шрифта иконок.
    let side = metrics::FIND_ICON_SIZE.min(rect.width()).min(rect.height());
    let scale = side / 16.;
    let pt = |(x, y): (f32, f32)| rect.center() + vec2((x - 8.) * scale, (y - 8.) * scale);
    let path = |points: &[(f32, f32)], width: f32| {
        painter.line(
            points.iter().copied().map(pt).collect(),
            Stroke::new(width * scale, color(rgb)),
        );
    };
    match icon {
        Glyph::Expand => path(&[(6., 11.5), (9.5, 8.), (6., 4.5)], 1.),
        Glyph::Collapse => path(&[(11.5, 6.25), (8., 9.75), (4.5, 6.25)], 1.),
        Glyph::Search => {
            painter.circle_stroke(pt((7., 7.)), 4.5 * scale, Stroke::new(scale, color(rgb)));
            path(&[(10.2, 10.2), (13.5, 13.5)], 1.);
        }
        Glyph::Clear | Glyph::Close => {
            let at = if matches!(icon, Glyph::Clear) {
                4.5
            } else {
                3.5
            };
            path(&[(at, at), (16. - at, 16. - at)], 1.);
            path(&[(at, 16. - at), (16. - at, at)], 1.);
        }
        Glyph::Previous => {
            path(&[(4., 6.7), (8., 2.7), (12., 6.7)], 1.);
            path(&[(8., 2.7), (8., 13.5)], 1.);
        }
        Glyph::Next => {
            path(&[(4., 9.3), (8., 13.3), (12., 9.3)], 1.);
            path(&[(8., 2.5), (8., 13.3)], 1.);
        }
        Glyph::Case => {
            // Inline matchCase в New UI — Cc, а не произвольное Aa.
            path(
                &[
                    (7.9, 6.1),
                    (7.2, 5.1),
                    (6.1, 4.5),
                    (4.5, 4.2),
                    (3.1, 4.6),
                    (1.9, 5.7),
                    (1.3, 7.3),
                    (1.3, 9.3),
                    (2.0, 10.9),
                    (3.1, 11.9),
                    (4.5, 12.4),
                    (6.1, 12.1),
                    (7.2, 11.4),
                    (7.9, 10.5),
                ],
                1.25,
            );
            path(
                &[
                    (15.2, 7.8),
                    (14.6, 7.1),
                    (13.5, 6.6),
                    (12.3, 6.7),
                    (11.2, 7.3),
                    (10.4, 8.5),
                    (10.2, 9.5),
                    (10.4, 10.7),
                    (11.2, 11.8),
                    (12.3, 12.4),
                    (13.5, 12.3),
                    (14.6, 11.9),
                    (15.2, 11.1),
                ],
                1.2,
            );
        }
        Glyph::Words => path(
            &[(2., 3.9), (5., 12.3), (7.9, 4.5), (10.9, 12.3), (14., 3.9)],
            1.3,
        ),
    }
}

fn response(
    ui: &Ui,
    id: Id,
    rect: Rect,
    label: &str,
    enabled: bool,
    selected: bool,
    focusable: bool,
) -> Response {
    let rect = rect.intersect(ui.clip_rect());
    let enabled = enabled && ui.is_enabled() && rect.is_positive();
    let result = ui.interact(
        rect,
        id,
        if enabled {
            if focusable {
                Sense::click()
            } else {
                Sense::CLICK
            }
        } else {
            Sense::hover()
        },
    );
    result.widget_info(|| WidgetInfo::selected(Role::Button, enabled, selected, label));
    result.on_hover_text(label)
}

fn hover_fill(ui: &Ui, rect: Rect, response: &Response, selected: bool, theme: &Palette) {
    let palette = &theme.editor;
    if selected {
        let rgb = if response.hovered() {
            palette.find_toggle_hover
        } else {
            palette.find_toggle
        };
        ui.painter()
            .rect_filled(rect, metrics::FIND_BUTTON_RADIUS, color(rgb));
    } else if response.hovered() && response.sense.senses_click() {
        let alpha = if response.is_pointer_button_down_on() {
            palette.find_pressed_alpha
        } else {
            palette.find_hover_alpha
        };
        ui.painter().rect_filled(
            rect,
            metrics::FIND_BUTTON_RADIUS,
            Color32::from_white_alpha(alpha),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn icon_button(
    ui: &Ui,
    id: Id,
    rect: Rect,
    icon: Glyph,
    label: &str,
    enabled: bool,
    selected: bool,
    theme: &Palette,
) -> bool {
    let clear = matches!(icon, Glyph::Clear);
    let response = response(ui, id, rect, label, enabled, selected, !clear);
    let active = enabled && ui.is_enabled();
    if clear {
        // ClearAction uses the same closeSmall/closeSmallHovered asset as
        // editor tabs, not a rectangular toolbar hover background.
        if active && response.hovered() {
            let [r, g, b, a] = theme.tab_close_hover_background.to_be_bytes();
            ui.painter().circle_filled(
                rect.center(),
                metrics::FIND_ICON_SIZE.min(rect.width()) * 0.5,
                Color32::from_rgba_unmultiplied(r, g, b, a),
            );
        }
    } else {
        hover_fill(ui, rect, &response, selected, theme);
    }
    let rgb = if !active {
        theme.editor.find_disabled_icon
    } else if clear {
        if response.hovered() {
            theme.tab_close_icon_hover
        } else {
            theme.tab_close_icon
        }
    } else if matches!(icon, Glyph::Expand | Glyph::Collapse) {
        theme.editor.find_chevron
    } else {
        theme.editor.find_icon
    };
    glyph(ui.painter(), icon, rect, rgb);
    if active && response.has_focus() && matches!(icon, Glyph::Case | Glyph::Words) {
        ui.painter().rect_stroke(
            rect,
            metrics::FIND_BUTTON_RADIUS,
            Stroke::new(1., color(theme.accent)),
            StrokeKind::Inside,
        );
    }
    response.clicked()
}

fn text_button(ui: &Ui, id: Id, rect: Rect, label: &str, enabled: bool, theme: &Palette) -> bool {
    let result = response(ui, id, rect, label, enabled, false, true);
    hover_fill(ui, rect, &result, false, theme);
    let border = if enabled {
        theme.editor.find_control_border
    } else {
        theme.outline
    };
    ui.painter().rect_stroke(
        rect,
        metrics::FIND_FIELD_RADIUS,
        Stroke::new(1., color(border)),
        StrokeKind::Inside,
    );
    ui.painter_at(rect.intersect(ui.clip_rect())).text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(metrics::BODY_SIZE),
        color(if enabled {
            theme.primary
        } else {
            theme.menu_disabled
        }),
    );
    result.clicked()
}

#[allow(clippy::too_many_arguments)]
fn text_field(
    ui: &mut Ui,
    layout: Field,
    id: Id,
    value: &mut String,
    hint: &str,
    limit: usize,
    theme: &Palette,
    error: bool,
) {
    let focused = ui.memory(|mem| mem.has_focus(id));
    // Само поле egui занимает только место текста. Общая рамка
    // охватывает лупу и встроенные переключатели, как SearchTextArea.
    let text_rect = layout.text.intersect(ui.clip_rect());
    if !text_rect.is_positive() {
        return;
    }
    let mut field = section(
        ui,
        id.with("text-clip"),
        text_rect,
        Layout::left_to_right(Align::Center),
    );
    field.put(
        text_rect,
        TextEdit::singleline(value)
            .id(id)
            .hint_text(if focused { hint } else { "" })
            .char_limit(limit)
            .font(FontId::proportional(metrics::BODY_SIZE))
            .text_color(color(if error {
                theme.editor.find_error_text
            } else {
                theme.primary
            }))
            .align(Align2::LEFT_CENTER)
            .return_key(None)
            .event_filter(eframe::egui::EventFilter {
                escape: true,
                vertical_arrows: true,
                horizontal_arrows: true,
                tab: false,
            })
            .frame(Frame::new().inner_margin(Margin::ZERO))
            .margin(Margin::ZERO)
            .desired_width(text_rect.width().max(1.))
            .min_size(text_rect.size()),
    );
    let focused = ui.memory(|mem| mem.has_focus(id));
    // DarculaNewUIUtil: normal 1px внутрь, focus 2px с расширением на 1px.
    ui.painter().rect_stroke(
        if focused {
            layout.frame.expand(1.)
        } else {
            layout.frame
        },
        metrics::FIND_FIELD_RADIUS,
        Stroke::new(
            if focused { 2. } else { 1. },
            color(if focused {
                theme.accent
            } else {
                theme.editor.find_control_border
            }),
        ),
        StrokeKind::Inside,
    );
    if let Some(rect) = layout.magnifier {
        // History пока отсутствует: обычный значок без фальшивой стрелки.
        glyph(ui.painter(), Glyph::Search, rect, theme.editor.find_icon);
    }
}

pub(super) fn render(
    ui: &mut Ui,
    body: Rect,
    state: &mut State,
    appearance: Appearance<'_>,
) -> (Rect, Intent) {
    let Appearance {
        widget,
        language,
        theme,
        document_editable,
        editable,
        composing,
        loaded_scope,
    } = appearance;
    let replacing = state.mode == Some(Mode::Replace);
    let (mut caption, error) = status(state, language);
    if loaded_scope {
        if !caption.is_empty() {
            caption.push_str(" · ");
        }
        caption.push_str(language.text(Key::LargeTextFindScope));
    }
    let width_sample = language
        .text(Key::EditorFindCount)
        .replace("{current}", "9888")
        .replace("{count}", "9888");
    let status_width = text_width(ui.painter(), &width_sample, metrics::BODY_SIZE).max(text_width(
        ui.painter(),
        &caption,
        metrics::BODY_SIZE,
    )) + 6.;
    let replace_labels = [
        language.text(Key::EditorFindReplace),
        language.text(Key::EditorFindReplaceAll),
    ];
    let replace_widths = replace_labels
        .map(|label| (text_width(ui.painter(), label, metrics::BODY_SIZE) + 20.).max(72.));
    let g = Geometry::new(
        body,
        document_editable,
        replacing,
        state.field_width,
        status_width,
        replace_widths,
    );
    let mut bar = section(
        ui,
        widget.with("find-bar"),
        g.area,
        Layout::left_to_right(Align::Center),
    );
    bar.painter().rect_filled(
        g.outer,
        metrics::FIND_WRAPPER_RADIUS,
        color(theme.editor.find_field),
    );
    bar.painter().rect_stroke(
        g.outer,
        metrics::FIND_WRAPPER_RADIUS,
        Stroke::new(1., color(theme.editor.find_border)),
        StrokeKind::Inside,
    );

    if let Some(splitter) = g.splitter {
        state.field_width.get_or_insert(splitter.width);
        let hit = bar
            .interact(
                splitter.hit.intersect(bar.clip_rect()),
                widget.with("find-splitter"),
                Sense::drag(),
            )
            .on_hover_cursor(CursorIcon::ResizeHorizontal);
        if hit.dragged_by(PointerButton::Primary) {
            bar.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if hit.drag_started_by(PointerButton::Primary) {
            state.splitter_start = Some(splitter.width);
        }
        if hit.dragged_by(PointerButton::Primary)
            && let Some(start) = state.splitter_start
            && let Some(delta) = hit.total_drag_delta()
        {
            let width = (start + delta.x).clamp(splitter.min, splitter.max);
            if state.field_width != Some(width) {
                state.field_width = Some(width);
                bar.ctx().request_repaint();
            }
        }
        if hit.drag_stopped_by(PointerButton::Primary)
            || !bar.input(|input| input.pointer.primary_down())
        {
            state.splitter_start = None;
        }
    } else {
        state.splitter_start = None;
    }

    let mut intent = Intent::default();
    let query_id = widget.with("find-query");
    let replacement_id = widget.with("find-replacement");
    if let Some(rect) = g.mode {
        let shortcut = keymap::label(
            bar.ctx(),
            if replacing {
                ActionId::Find
            } else {
                ActionId::Replace
            },
        );
        let label = language.text(if replacing {
            Key::EditorFindCollapse
        } else {
            Key::EditorFindExpand
        });
        let label = if shortcut.is_empty() {
            label.replace(" ({shortcut})", "")
        } else {
            label.replace("{shortcut}", &shortcut)
        };
        intent.toggle_mode = icon_button(
            &bar,
            widget.with("find-mode-button"),
            rect,
            if replacing {
                Glyph::Collapse
            } else {
                Glyph::Expand
            },
            &label,
            editable && !composing,
            false,
            theme,
        );
    }

    text_field(
        &mut bar,
        g.query,
        query_id,
        &mut state.query,
        language.text(if loaded_scope {
            Key::LargeTextFindQuery
        } else {
            Key::EditorFindQuery
        }),
        QUERY_LIMIT,
        theme,
        error,
    );

    if let Some(rect) = g.query.clear
        && !state.query.is_empty()
        && icon_button(
            &bar,
            widget.with("clear-query-button"),
            rect,
            Glyph::Clear,
            language.text(Key::EditorFindClearQuery),
            !composing,
            false,
            theme,
        )
    {
        state.query.clear();
        selection(&bar, query_id, &state.query);
        intent.focus = Some(query_id);
    }
    if let Some(rect) = g.query.case.or(g.compact_case)
        && icon_button(
            &bar,
            widget.with("find-case-button"),
            rect,
            Glyph::Case,
            language.text(Key::EditorFindCase),
            true,
            state.options.case,
            theme,
        )
    {
        state.options.case = !state.options.case;
        intent.keep_focus = true;
    }
    if let Some(rect) = g.query.words.or(g.compact_words)
        && icon_button(
            &bar,
            widget.with("find-words-button"),
            rect,
            Glyph::Words,
            language.text(Key::EditorFindWords),
            true,
            state.options.words,
            theme,
        )
    {
        state.options.words = !state.options.words;
        intent.keep_focus = true;
    }

    let has_matches = state
        .snapshot
        .as_ref()
        .is_some_and(|snapshot| !snapshot.matches.ranges.is_empty());
    let complete = state
        .snapshot
        .as_ref()
        .is_some_and(|snapshot| !snapshot.matches.limited);
    if g.status.is_positive() {
        if loaded_scope {
            bar.interact(g.status, widget.with("large-find-scope"), Sense::hover())
                .on_hover_text(language.text(Key::LargeTextFindQuery));
        }
        bar.painter_at(g.status.intersect(bar.clip_rect())).text(
            g.status.center(),
            Align2::CENTER_CENTER,
            caption,
            FontId::proportional(metrics::BODY_SIZE),
            color(if error {
                theme.editor.find_error_text
            } else {
                theme.secondary
            }),
        );
    }
    for (rect, back, icon, key, name) in [
        (
            g.previous,
            true,
            Glyph::Previous,
            Key::EditorFindPrevious,
            "find-previous-button",
        ),
        (
            g.next,
            false,
            Glyph::Next,
            Key::EditorFindNext,
            "find-next-button",
        ),
    ] {
        let shortcut = keymap::label(
            bar.ctx(),
            if back {
                ActionId::FindPrevious
            } else {
                ActionId::FindNext
            },
        );
        let alternate = if shortcut.is_empty() {
            String::new()
        } else {
            format!(" / {shortcut}")
        };
        let label = language.text(key).replace("{alternate}", &alternate);
        if icon_button(
            &bar,
            widget.with(name),
            rect,
            icon,
            &label,
            has_matches && !composing,
            false,
            theme,
        ) {
            intent.move_back = Some(back);
        }
    }
    intent.close = icon_button(
        &bar,
        widget.with("find-close-button"),
        g.close,
        Glyph::Close,
        language.text(Key::EditorFindClose),
        !composing,
        false,
        theme,
    );

    if let Some(field) = g.replacement {
        text_field(
            &mut bar,
            field,
            replacement_id,
            &mut state.replacement,
            language.text(Key::EditorFindReplacement),
            REPLACEMENT_LIMIT,
            theme,
            false,
        );
        if let Some(rect) = field.clear
            && !state.replacement.is_empty()
            && icon_button(
                &bar,
                widget.with("clear-replacement-button"),
                rect,
                Glyph::Clear,
                language.text(Key::EditorFindClearReplacement),
                !composing,
                false,
                theme,
            )
        {
            state.replacement.clear();
            selection(&bar, replacement_id, &state.replacement);
            intent.focus = Some(replacement_id);
        }
        for (rect, all, label, enabled, name) in [
            (
                g.replace,
                false,
                replace_labels[0],
                has_matches,
                "replace-current-button",
            ),
            (
                g.replace_all,
                true,
                replace_labels[1],
                has_matches && complete,
                "replace-all-button",
            ),
        ] {
            if let Some(rect) = rect
                && text_button(
                    &bar,
                    widget.with(name),
                    rect,
                    label,
                    enabled && editable && !composing,
                    theme,
                )
            {
                intent.replace = Some(all);
            }
        }
    }
    (g.area, intent)
}
